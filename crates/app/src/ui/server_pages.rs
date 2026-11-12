//! The Server Settings pages for the audit log, AutoMod, webhooks,
//! integrations, events and the welcome screen. Each shows what Discord
//! returns for it, with the actions Discord's own pages offer most.

use std::rc::Rc;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone as _, Utc};
use crabcord_api::Snowflake;
use crabcord_store::Store;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use crate::theme::palette;

/// Something a page asks the settings view to do.
#[derive(Debug, Clone)]
pub enum PageAction {
    SetRuleEnabled(Snowflake, bool),
    DeleteRule(Snowflake),
    CreateWebhook(Snowflake),
    DeleteWebhook(Snowflake),
    RemoveIntegration(Snowflake),
    DeleteEvent(Snowflake),
    CreateEvent,
    SetWelcomeEnabled(bool),
    SaveWelcome,
}

pub type OnAction = Rc<dyn Fn(PageAction, &mut App)>;

/// The fields of a new event.
pub struct EventDraft {
    pub name: Entity<InputState>,
    pub location: Entity<InputState>,
    /// `YYYY-MM-DD HH:MM`, local time.
    pub start: Entity<InputState>,
}

impl EventDraft {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let tomorrow = (Local::now() + chrono::Duration::days(1)).format("%Y-%m-%d 18:00");
        Self {
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Event name")),
            location: cx.new(|cx| InputState::new(window, cx).placeholder("Where is it?")),
            start: cx.new(|cx| InputState::new(window, cx).default_value(tomorrow.to_string())),
        }
    }

    /// The event as Discord's create request takes it: somewhere outside
    /// Discord, an hour long. None until it has a name, place and time.
    pub fn request(&self, cx: &App) -> Option<Value> {
        let name = self.name.read(cx).value().trim().to_owned();
        let location = self.location.read(cx).value().trim().to_owned();
        let start = parse_local(self.start.read(cx).value().trim())?;
        if name.is_empty() || location.is_empty() {
            return None;
        }
        let end = start + chrono::Duration::hours(1);
        Some(serde_json::json!({
            "name": name,
            "privacy_level": 2,
            "scheduled_start_time": start.to_rfc3339(),
            "scheduled_end_time": end.to_rfc3339(),
            "entity_type": 3,
            "entity_metadata": { "location": location },
        }))
    }
}

/// `2026-01-31 18:00` in local time.
fn parse_local(text: &str) -> Option<DateTime<Utc>> {
    let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").ok()?;
    Local
        .from_local_datetime(&naive)
        .single()
        .map(|t| t.with_timezone(&Utc))
}

fn row(id: impl Into<ElementId>) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .p_3()
        .rounded_md()
        .bg(palette.panel)
        .flex()
        .items_center()
        .gap_3()
}

fn faint(text: impl Into<SharedString>) -> Div {
    div()
        .text_sm()
        .text_color(palette().text_muted)
        .child(text.into())
}

fn id(value: &Value) -> Option<Snowflake> {
    value.as_str()?.parse().ok().map(Snowflake)
}

fn act(
    on_action: &OnAction,
    action: PageAction,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let on_action = on_action.clone();
    move |_, _, cx| on_action(action.clone(), cx)
}

/// What an audit log action type did, in Discord's words.
fn audit_action(kind: u64) -> &'static str {
    match kind {
        1 => "updated the server",
        10 => "created a channel",
        11 => "updated a channel",
        12 => "deleted a channel",
        13..=15 => "changed channel permissions",
        20 => "kicked a member",
        21 => "pruned members",
        22 => "banned a member",
        23 => "unbanned a member",
        24 => "updated a member",
        25 => "changed a member's roles",
        26 => "moved a member",
        27 => "disconnected a member",
        28 => "added a bot",
        30 => "created a role",
        31 => "updated a role",
        32 => "deleted a role",
        40 => "created an invite",
        41 => "updated an invite",
        42 => "deleted an invite",
        50 => "created a webhook",
        51 => "updated a webhook",
        52 => "deleted a webhook",
        60 => "created an emoji",
        61 => "updated an emoji",
        62 => "deleted an emoji",
        72 => "deleted a message",
        73 => "deleted messages",
        74 => "pinned a message",
        75 => "unpinned a message",
        80..=82 => "changed an integration",
        83..=85 => "changed a stage",
        90..=92 => "changed a sticker",
        100..=102 => "changed an event",
        110..=112 => "changed a thread",
        121 => "changed command permissions",
        140..=145 => "changed AutoMod",
        _ => "made a change",
    }
}

/// When a Discord ID was made, for audit entries, which carry no time.
fn id_time(id: Snowflake) -> String {
    let ms = (id.0 >> 22) + 1_420_070_400_000;
    DateTime::<Utc>::from_timestamp_millis(ms as i64)
        .map(|t| t.with_timezone(&Local).format("%b %-d, %H:%M").to_string())
        .unwrap_or_default()
}

pub fn audit_log(log: &Value) -> AnyElement {
    let users = log["users"].as_array().map_or(&[][..], Vec::as_slice);
    let name = |user: &Value| {
        users
            .iter()
            .find(|u| u["id"] == *user)
            .and_then(|u| u["global_name"].as_str().or_else(|| u["username"].as_str()))
            .unwrap_or("Someone")
            .to_owned()
    };
    let entries = log["audit_log_entries"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if entries.is_empty() {
        return faint("Nothing has happened here yet.").into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(entries.iter().enumerate().map(|(index, entry)| {
            let what = audit_action(entry["action_type"].as_u64().unwrap_or(0));
            let when = id(&entry["id"]).map(id_time).unwrap_or_default();
            row(ElementId::Integer(index as u64))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .child(format!("{} {what}", name(&entry["user_id"]))),
                        )
                        .children(
                            entry["reason"]
                                .as_str()
                                .map(|r| faint(format!("Reason: {r}"))),
                        ),
                )
                .child(faint(when))
        }))
        .into_any_element()
}

pub fn automod(rules: &Value, on_action: &OnAction) -> AnyElement {
    let rules = rules.as_array().map_or(&[][..], Vec::as_slice);
    if rules.is_empty() {
        return faint("No AutoMod rules. Discord's own settings page creates them.")
            .into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(rules.iter().filter_map(|rule| {
            let rule_id = id(&rule["id"])?;
            let enabled = rule["enabled"].as_bool().unwrap_or(false);
            let toggle = on_action.clone();
            Some(
                row(ElementId::Integer(rule_id.0))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .child(rule["name"].as_str().unwrap_or("Rule").to_owned()),
                    )
                    .child(
                        Switch::new(SharedString::from(format!("rule-{rule_id}")))
                            .checked(enabled)
                            .on_click(move |on, _, cx| {
                                toggle(PageAction::SetRuleEnabled(rule_id, *on), cx);
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("delete-rule-{rule_id}")))
                            .small()
                            .danger()
                            .label("Delete")
                            .on_click(act(on_action, PageAction::DeleteRule(rule_id))),
                    ),
            )
        }))
        .into_any_element()
}

pub fn webhooks(
    hooks: &Value,
    store: &Store,
    guild: Snowflake,
    on_action: &OnAction,
) -> AnyElement {
    let hooks = hooks.as_array().map_or(&[][..], Vec::as_slice);
    // New webhooks go in the first text channel, as Discord's page does.
    let first_channel = store
        .channel_groups(guild)
        .into_iter()
        .flat_map(|g| g.channels)
        .find(|c| c.kind == crabcord_api::models::ChannelType::GuildText)
        .map(|c| c.id);
    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(first_channel.map(|channel| {
            div().child(
                Button::new("new-webhook")
                    .primary()
                    .label("New Webhook")
                    .on_click(act(on_action, PageAction::CreateWebhook(channel))),
            )
        }))
        .when(hooks.is_empty(), |s| s.child(faint("No webhooks yet.")))
        .children(hooks.iter().filter_map(|hook| {
            let hook_id = id(&hook["id"])?;
            let channel = id(&hook["channel_id"])
                .and_then(|c| store.channels.get(&c))
                .and_then(|c| c.name.clone())
                .map(|n| format!("#{n}"))
                .unwrap_or_default();
            let url = hook["token"]
                .as_str()
                .map(|token| format!("https://discord.com/api/webhooks/{hook_id}/{token}"));
            Some(
                row(ElementId::Integer(hook_id.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .child(hook["name"].as_str().unwrap_or("Webhook").to_owned()),
                            )
                            .child(faint(channel)),
                    )
                    .children(url.map(|url| {
                        Button::new(SharedString::from(format!("copy-webhook-{hook_id}")))
                            .small()
                            .ghost()
                            .label("Copy URL")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                            })
                    }))
                    .child(
                        Button::new(SharedString::from(format!("delete-webhook-{hook_id}")))
                            .small()
                            .danger()
                            .label("Delete")
                            .on_click(act(on_action, PageAction::DeleteWebhook(hook_id))),
                    ),
            )
        }))
        .into_any_element()
}

pub fn integrations(list: &Value, on_action: &OnAction) -> AnyElement {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    if list.is_empty() {
        return faint("No apps or integrations.").into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(list.iter().filter_map(|integration| {
            let integration_id = id(&integration["id"])?;
            let kind = integration["type"].as_str().unwrap_or_default().to_owned();
            Some(
                row(ElementId::Integer(integration_id.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div().text_sm().child(
                                    integration["name"]
                                        .as_str()
                                        .unwrap_or("Integration")
                                        .to_owned(),
                                ),
                            )
                            .child(faint(kind)),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "remove-integration-{integration_id}"
                        )))
                        .small()
                        .danger()
                        .label("Remove")
                        .on_click(act(
                            on_action,
                            PageAction::RemoveIntegration(integration_id),
                        )),
                    ),
            )
        }))
        .into_any_element()
}

pub fn events(list: &Value, draft: &EventDraft, on_action: &OnAction, cx: &App) -> AnyElement {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    let ready = draft.request(cx).is_some();
    let existing = list.iter().filter_map(|event| {
        let event_id = id(&event["id"])?;
        let when = event["scheduled_start_time"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| {
                t.with_timezone(&Local)
                    .format("%a %b %-d, %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let going = event["user_count"].as_u64().unwrap_or(0);
        Some(
            row(ElementId::Integer(event_id.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .child(event["name"].as_str().unwrap_or("Event").to_owned()),
                        )
                        .child(faint(format!("{when} · {going} interested"))),
                )
                .child(
                    Button::new(SharedString::from(format!("delete-event-{event_id}")))
                        .small()
                        .danger()
                        .label("Delete")
                        .on_click(act(on_action, PageAction::DeleteEvent(event_id))),
                ),
        )
    });
    div()
        .flex()
        .flex_col()
        .gap_2()
        .when(list.is_empty(), |s| s.child(faint("No upcoming events.")))
        .children(existing)
        .child(
            div()
                .mt_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("New Event"),
                )
                .child(Input::new(&draft.name))
                .child(Input::new(&draft.location))
                .child(Input::new(&draft.start))
                .child(faint(
                    "Starts at the time above (YYYY-MM-DD HH:MM) and lasts an hour.",
                ))
                .child(
                    div().child(
                        Button::new("create-event")
                            .primary()
                            .label("Create Event")
                            .disabled(!ready)
                            .on_click(act(on_action, PageAction::CreateEvent)),
                    ),
                ),
        )
        .into_any_element()
}

pub fn welcome_screen(
    screen: &Value,
    description: &Entity<InputState>,
    on_action: &OnAction,
) -> AnyElement {
    let enabled = screen["enabled"].as_bool().unwrap_or(false);
    let toggle = on_action.clone();
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .child("Show the welcome screen to new members"),
                )
                .child(
                    Switch::new("welcome-enabled")
                        .checked(enabled)
                        .on_click(move |on, _, cx| toggle(PageAction::SetWelcomeEnabled(*on), cx)),
                ),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Description"),
        )
        .child(Input::new(description))
        .child(
            div().child(
                Button::new("save-welcome")
                    .primary()
                    .label("Save")
                    .on_click(act(on_action, PageAction::SaveWelcome)),
            ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{audit_action, id_time, parse_local};
    use crabcord_api::Snowflake;

    #[test]
    fn audit_actions_read_in_discords_words() {
        assert_eq!(
            [audit_action(22), audit_action(999)],
            ["banned a member", "made a change"]
        );
    }

    #[test]
    fn event_times_parse_as_local_time() {
        assert_eq!(
            (
                parse_local("2026-01-31 18:00").is_some(),
                parse_local("tomorrow")
            ),
            (true, None)
        );
    }

    #[test]
    fn ids_carry_their_creation_time() {
        assert!(!id_time(Snowflake(175_928_847_299_117_063)).is_empty());
    }
}

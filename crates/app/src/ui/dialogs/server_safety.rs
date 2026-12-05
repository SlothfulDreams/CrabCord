//! The server menu's safety dialogs, as Discord has them: Privacy Settings
//! (per-server DMs, message requests and activity), and for moderators
//! Security Actions (pausing invites and DMs) and Report Raid.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use chrono::{DateTime, Utc};
use crabcord_api::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;

/// Privacy Settings' switches: the account setting listing the servers
/// where each is off, Discord's title and its description.
const PRIVACY: [(&str, &str, &str); 4] = [
    (
        "restricted_guilds",
        "Direct Messages",
        "Allow DMs from other members in this server",
    ),
    (
        "message_request_restricted_guild_ids",
        "Message requests",
        "Filter messages from server members you may not know.",
    ),
    (
        "activity_restricted_guild_ids",
        "Share my activity",
        "Share activity information from games and connected apps I use.",
    ),
    (
        "activity_joining_restricted_guild_ids",
        "Activity joining",
        "Allow users to join your activity in this server",
    ),
];

/// Discord's Privacy Settings for one server.
pub fn open_privacy(session: Entity<Session>, guild: Snowflake, window: &mut Window, cx: &mut App) {
    let name = guild_name(&session, guild, cx);
    let view = cx.new(|cx| PrivacySettings::new(session, guild, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(440.))
            .title(format!("Privacy Settings — {name}"))
            .child(view.clone())
            .footer(
                DialogFooter::new().child(
                    Button::new("privacy-done")
                        .primary()
                        .label("Done")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
}

struct PrivacySettings {
    session: Entity<Session>,
    guild: Snowflake,
    /// The account's settings once loaded; switched lists change here at
    /// once.
    settings: Option<serde_json::Value>,
    failed: bool,
    _load: Task<()>,
}

impl PrivacySettings {
    fn new(session: Entity<Session>, guild: Snowflake, cx: &mut Context<Self>) -> Self {
        let client = session.read(cx).client.clone();
        let load = cx.spawn(async move |this, cx| {
            let loaded = on_tokio(async move { client.legacy_settings().await }).await;
            this.update(cx, |this, cx| {
                match loaded {
                    Ok(settings) => this.settings = Some(settings),
                    Err(err) => {
                        tracing::warn!("couldn't load privacy settings: {err}");
                        this.failed = true;
                    }
                }
                cx.notify();
            })
            .ok();
        });
        Self {
            session,
            guild,
            settings: None,
            failed: false,
            _load: load,
        }
    }

    /// Whether `key`'s list holds this server, i.e. its switch is off.
    fn restricted(&self, key: &str) -> bool {
        let guild = self.guild.to_string();
        self.settings
            .as_ref()
            .and_then(|s| s[key].as_array())
            .is_some_and(|list| list.iter().any(|id| id.as_str() == Some(&guild)))
    }

    /// Turns `key`'s switch on (the server leaves its list) or off.
    fn set(&mut self, key: &'static str, on: bool, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.as_mut() else {
            return;
        };
        let guild = self.guild.to_string();
        let mut list: Vec<serde_json::Value> =
            settings[key].as_array().cloned().unwrap_or_default();
        list.retain(|id| id.as_str() != Some(&guild));
        if !on {
            list.push(serde_json::Value::String(guild));
        }
        settings[key] = serde_json::Value::Array(list.clone());
        let client = self.session.read(cx).client.clone();
        let body = serde_json::json!({ key: list });
        cx.spawn(async move |_, _| {
            if let Err(err) =
                on_tokio(async move { client.update_legacy_settings(body).await }).await
            {
                tracing::warn!("couldn't change {key}: {err}");
            }
        })
        .detach();
        cx.notify();
    }
}

impl Render for PrivacySettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        if self.failed {
            return div()
                .text_sm()
                .text_color(palette.danger)
                .child("Couldn't load your privacy settings.")
                .into_any_element();
        }
        if self.settings.is_none() {
            return div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("Loading…")
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(PRIVACY.map(|(key, title, description)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.strong)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.text_muted)
                                    .child(description),
                            ),
                    )
                    .child(Switch::new(key).checked(!self.restricted(key)).on_click(
                        cx.listener(move |this, on: &bool, _, cx| this.set(key, *on, cx)),
                    ))
            }))
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("Learn about enhanced safety measures in Community Servers here."),
            )
            .into_any_element()
    }
}

/// Security Actions' pause lengths, in hours.
const PAUSE_HOURS: [i64; 6] = [1, 2, 4, 6, 12, 24];

/// Discord's Security Actions: pausing invites and DMs for a while.
pub fn open_security_actions(
    session: Entity<Session>,
    guild: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| SecurityActions::new(session, guild, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        let save = view.clone();
        dialog
            .w(px(440.))
            .title("Security Actions")
            .child(view.clone())
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("security-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("security-save")
                            .primary()
                            .label("Save")
                            .on_click(move |_, window, cx| {
                                save.update(cx, |this, cx| this.save(cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

struct SecurityActions {
    session: Entity<Session>,
    guild: Snowflake,
    /// Whether invites and DMs are to be paused, once what's in force has
    /// loaded.
    paused: Option<(bool, bool)>,
    hours: i64,
    _load: Task<()>,
}

impl SecurityActions {
    fn new(session: Entity<Session>, guild: Snowflake, cx: &mut Context<Self>) -> Self {
        let client = session.read(cx).client.clone();
        let load = cx.spawn(async move |this, cx| {
            let loaded = on_tokio(async move { client.guild_incidents(guild).await }).await;
            this.update(cx, |this, cx| {
                let incidents = loaded
                    .inspect_err(|err| tracing::warn!("couldn't load security actions: {err}"))
                    .unwrap_or_default();
                let active = |key: &str| {
                    incidents[key]
                        .as_str()
                        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                        .is_some_and(|until| until > Utc::now())
                };
                this.paused = Some((
                    active("invites_disabled_until"),
                    active("dms_disabled_until"),
                ));
                cx.notify();
            })
            .ok();
        });
        Self {
            session,
            guild,
            paused: None,
            hours: 24,
            _load: load,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some((invites, dms)) = self.paused else {
            return;
        };
        let until = Utc::now() + chrono::Duration::hours(self.hours);
        let (client, guild) = (self.session.read(cx).client.clone(), self.guild);
        let session = self.session.clone();
        cx.spawn(async move |_, cx| {
            let saved = on_tokio(async move {
                client
                    .set_guild_incident_actions(
                        guild,
                        invites.then_some(until),
                        dms.then_some(until),
                    )
                    .await
            })
            .await;
            let notice = match saved {
                Ok(()) => "Security actions saved".to_owned(),
                Err(err) => format!("Couldn't save security actions: {err}"),
            };
            session.update(cx, |_, cx| cx.emit(SessionEvent::Notice(notice.into())));
        })
        .detach();
    }
}

impl Render for SecurityActions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let Some((invites, dms)) = self.paused else {
            return div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("Loading…")
                .into_any_element();
        };
        let toggle = |id: &'static str,
                      title: &'static str,
                      description: &'static str,
                      on: bool,
                      which: usize| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.strong)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(palette.text_muted)
                                .child(description),
                        ),
                )
                .child(Switch::new(id).checked(on).on_click(cx.listener(
                    move |this, on: &bool, _, cx| {
                        if let Some(paused) = this.paused.as_mut() {
                            if which == 0 {
                                paused.0 = *on;
                            } else {
                                paused.1 = *on;
                            }
                        }
                        cx.notify();
                    },
                )))
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(PAUSE_HOURS.map(|hours| {
                        let label = if hours == 1 {
                            "1 hour".to_owned()
                        } else {
                            format!("{hours} hours")
                        };
                        Button::new(SharedString::from(format!("pause-{hours}")))
                            .small()
                            .map(|b| if self.hours == hours { b.primary() } else { b.ghost() })
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hours = hours;
                                cx.notify();
                            }))
                    })),
            )
            .child(toggle(
                "pause-invites",
                "Pause Invites",
                "Temporarily stop new members from joining this server via invite or vanity links.",
                invites,
                0,
            ))
            .child(toggle(
                "pause-dms",
                "Pause DMs",
                "Temporarily stop new direct messages from being sent between members in your server. Friends can still DM each other, moderators can still DM members, and your Apps can still DM members.",
                dms,
                1,
            ))
            .into_any_element()
    }
}

/// Report Raid's choices, as Discord words them.
const RAID_KINDS: [&str; 5] = [
    "Spamming channels",
    "Spamming DMs",
    "Changing server and channel settings",
    "Nothing yet, but suspicious new members",
    "Other",
];

/// Discord's Report Raid: what the raid is doing, then the report.
pub fn open_report_raid(
    session: Entity<Session>,
    guild: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let picked = Rc::new(RefCell::new(Vec::<&'static str>::new()));
    let sent = Rc::new(Cell::new(false));
    window.open_dialog(cx, move |dialog, _, _| {
        let palette = palette();
        let (session, submit_picked, sent) = (session.clone(), picked.clone(), sent.clone());
        let nothing_picked = picked.borrow().is_empty();
        dialog
            .w(px(440.))
            .title("Report a Raid")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child("Which behavior best describes how this raid is currently disrupting your server?"),
                    )
                    .children(RAID_KINDS.map(|kind| {
                        let checked = picked.borrow().contains(&kind);
                        let picked = picked.clone();
                        Checkbox::new(SharedString::from(format!("raid-{kind}")))
                            .label(kind)
                            .checked(checked)
                            .on_click(move |on, window, _| {
                                let mut picked = picked.borrow_mut();
                                picked.retain(|k| *k != kind);
                                if *on {
                                    picked.push(kind);
                                }
                                window.refresh();
                            })
                    })),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("raid-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("raid-submit")
                            .danger()
                            .label("Submit")
                            .disabled(nothing_picked)
                            .on_click(move |_, window, cx| {
                                if sent.replace(true) || submit_picked.borrow().is_empty() {
                                    return;
                                }
                                report_raid(session.clone(), guild, cx);
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

fn report_raid(session: Entity<Session>, guild: Snowflake, cx: &mut App) {
    let client = session.read(cx).client.clone();
    cx.spawn(async move |cx| {
        let reported = on_tokio(async move { client.report_raid(guild).await }).await;
        let notice = match reported {
            Ok(()) => "Raid report submitted".to_owned(),
            Err(err) => format!("Couldn't report the raid: {err}"),
        };
        session.update(cx, |_, cx| cx.emit(SessionEvent::Notice(notice.into())));
    })
    .detach();
}

fn guild_name(session: &Entity<Session>, guild: Snowflake, cx: &App) -> String {
    session
        .read(cx)
        .store
        .guilds
        .get(&guild)
        .map_or_default(|g| g.properties.name.clone())
}

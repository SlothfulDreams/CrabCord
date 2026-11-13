//! A community server's ways in: its onboarding questions (Channels &
//! Roles), the channels you pick to see (Browse Channels), and its guide
//! for new members (Server Guide).

use crabcord_api::Snowflake;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::sidebar::SelectChannel;
use crate::session::{NotificationChange, OPT_IN_CHANNELS_ON, OPT_IN_ENABLED, Session, on_tokio};
use crate::theme::palette;

fn id_of(value: &Value) -> Option<Snowflake> {
    value.as_str()?.parse().ok().map(Snowflake)
}

fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(palette().text_muted)
        .child(text.into())
}

/// Something loaded for a dialog: None while loading.
type Loading<T> = Option<Result<T, String>>;

fn loading_or_error<T>(loaded: &Loading<T>) -> Option<AnyElement> {
    match loaded {
        None => Some(div().text_sm().child("Loading…").into_any_element()),
        Some(Err(err)) => Some(
            div()
                .text_sm()
                .text_color(palette().danger)
                .child(format!("Couldn't load it: {err}"))
                .into_any_element(),
        ),
        Some(Ok(_)) => None,
    }
}

/// The onboarding questions, answered again to change your roles and
/// channels.
pub fn open_channels_and_roles(
    session: Entity<Session>,
    guild: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| ChannelsAndRoles::new(session, guild, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(520.))
            .title("Channels & Roles")
            .child(view.clone())
    });
}

struct ChannelsAndRoles {
    session: Entity<Session>,
    guild: Snowflake,
    onboarding: Loading<Value>,
    chosen: Vec<Snowflake>,
}

impl ChannelsAndRoles {
    fn new(session: Entity<Session>, guild: Snowflake, cx: &mut Context<Self>) -> Self {
        let client = session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let loaded = on_tokio(async move { client.onboarding(guild).await }).await;
            this.update(cx, |this, cx| {
                if let Ok(onboarding) = &loaded {
                    this.chosen = onboarding["responses"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(id_of)
                        .collect();
                }
                this.onboarding = Some(loaded.map_err(|err| err.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            session,
            guild,
            onboarding: None,
            chosen: Vec::new(),
        }
    }

    /// Picks or unpicks an option; a one-answer question drops its others.
    fn toggle(&mut self, prompt: &Value, option: Snowflake, cx: &mut Context<Self>) {
        let on = !self.chosen.contains(&option);
        if prompt["single_select"].as_bool() == Some(true) {
            let siblings: Vec<Snowflake> = prompt["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| id_of(&o["id"]))
                .collect();
            self.chosen.retain(|c| !siblings.contains(c));
        } else {
            self.chosen.retain(|c| *c != option);
        }
        if on {
            self.chosen.push(option);
        }
        let (client, guild, chosen) = (
            self.session.read(cx).client.clone(),
            self.guild,
            self.chosen.clone(),
        );
        cx.spawn(async move |_, _| {
            let saved =
                on_tokio(async move { client.set_onboarding_responses(guild, &chosen).await })
                    .await;
            if let Err(err) = saved {
                tracing::warn!("couldn't save your onboarding answers: {err}");
            }
        })
        .detach();
        cx.notify();
    }
}

impl Render for ChannelsAndRoles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let body = loading_or_error(&self.onboarding).unwrap_or_else(|| {
            let Some(Ok(onboarding)) = &self.onboarding else {
                return div().into_any_element();
            };
            let prompts: Vec<Value> = onboarding["prompts"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if prompts.is_empty() {
                return div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("This server has no questions to answer.")
                    .into_any_element();
            }
            div()
                .flex()
                .flex_col()
                .gap_4()
                .children(prompts.into_iter().map(|prompt| {
                    let options: Vec<Value> =
                        prompt["options"].as_array().cloned().unwrap_or_default();
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(heading(
                            prompt["title"].as_str().unwrap_or_default().to_uppercase(),
                        ))
                        .child(div().flex().flex_wrap().gap_2().children(
                            options.iter().filter_map(|option| {
                                let id = id_of(&option["id"])?;
                                let on = self.chosen.contains(&id);
                                let emoji = option["emoji"]["name"]
                                    .as_str()
                                    .filter(|_| option["emoji"]["id"].is_null());
                                let label = match emoji {
                                    Some(emoji) => format!(
                                        "{emoji} {}",
                                        option["title"].as_str().unwrap_or_default()
                                    ),
                                    None => option["title"].as_str().unwrap_or_default().to_owned(),
                                };
                                let prompt = prompt.clone();
                                Some(
                                    Button::new(SharedString::from(format!("option-{id}")))
                                        .small()
                                        .map(|b| if on { b.primary() } else { b.secondary() })
                                        .label(label)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle(&prompt, id, cx);
                                        })),
                                )
                            }),
                        ))
                }))
                .into_any_element()
        });
        div()
            .id("onboarding")
            .max_h(px(520.))
            .overflow_y_scroll()
            .child(body)
    }
}

/// The server's channels, each to show or not, and whether the list
/// shows only those you've picked.
pub fn open_browse_channels(
    session: Entity<Session>,
    guild: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let palette = palette();
        let store = &session.read(cx).store;
        let settings = store.guild_settings.get(&Some(guild));
        let picked_only = settings.is_some_and(|s| s.flags & OPT_IN_CHANNELS_ON != 0);
        let picked = |id: Snowflake| {
            settings.is_some_and(|s| {
                s.channel_overrides
                    .iter()
                    .any(|o| o.channel_id == id && o.flags & OPT_IN_ENABLED != 0)
            })
        };
        let change = {
            let session = session.clone();
            move |change: NotificationChange, cx: &mut App| {
                session.update(cx, |s, cx| s.change_notifications(Some(guild), change, cx));
            }
        };
        let groups = store.channel_groups(guild).into_iter().map(|group| {
            let rows = group.channels.iter().map(|channel| {
                let (id, on, change) = (channel.id, picked(channel.id), change.clone());
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .child(format!("# {}", channel.name.clone().unwrap_or_default())),
                    )
                    .child(
                        Switch::new(SharedString::from(format!("pick-{id}")))
                            .checked(on)
                            .on_click(move |value, window, cx| {
                                change(NotificationChange::OptIn(id, *value), cx);
                                window.refresh();
                            }),
                    )
            });
            div()
                .flex()
                .flex_col()
                .gap_1()
                .when_some(group.category, |s, category| {
                    s.child(heading(
                        category.name.clone().unwrap_or_default().to_uppercase(),
                    ))
                })
                .children(rows)
        });
        let only = {
            let change = change.clone();
            div()
                .flex()
                .items_center()
                .justify_between()
                .pb_3()
                .border_b_1()
                .border_color(palette.divider)
                .child(div().child("Show only the channels picked here"))
                .child(Switch::new("picked-only").checked(picked_only).on_click(
                    move |value, window, cx| {
                        change(NotificationChange::PickedChannelsOnly(*value), cx);
                        window.refresh();
                    },
                ))
        };
        dialog.w(px(460.)).title("Browse Channels").child(
            div()
                .id("browse-channels")
                .max_h(px(520.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_3()
                .child(only)
                .children(groups),
        )
    });
}

/// The server's welcome for new members: its message, things to do and
/// channels worth reading. Picking one opens its channel.
pub fn open_server_guide(
    session: Entity<Session>,
    guild: Snowflake,
    on_channel: SelectChannel,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| ServerGuide::new(session, guild, on_channel, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(520.)).title("Server Guide").child(view.clone())
    });
}

struct ServerGuide {
    guide: Loading<Option<Value>>,
    on_channel: SelectChannel,
}

impl ServerGuide {
    fn new(
        session: Entity<Session>,
        guild: Snowflake,
        on_channel: SelectChannel,
        cx: &mut Context<Self>,
    ) -> Self {
        let client = session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let guide = on_tokio(async move { client.server_guide(guild).await }).await;
            this.update(cx, |this, cx| {
                this.guide = Some(guide.map_err(|err| err.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            guide: None,
            on_channel,
        }
    }
}

impl Render for ServerGuide {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let body = loading_or_error(&self.guide).unwrap_or_else(|| {
            let Some(Ok(Some(guide))) = &self.guide else {
                return div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("This server has no guide.")
                    .into_any_element();
            };
            let entry =
                |kind: &'static str, item: &Value| {
                    let channel = id_of(&item["channel_id"])?;
                    let on_channel = self.on_channel.clone();
                    let emoji = item["emoji"]["name"].as_str().unwrap_or("•").to_owned();
                    Some(
                        div()
                            .id(SharedString::from(format!("{kind}-{channel}")))
                            .p_2()
                            .rounded_md()
                            .bg(palette.rail)
                            .flex()
                            .gap_3()
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.hover))
                            .child(div().child(emoji))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(
                                        item["title"].as_str().unwrap_or_default().to_owned(),
                                    ))
                                    .child(div().text_xs().text_color(palette.text_muted).child(
                                        item["description"].as_str().unwrap_or_default().to_owned(),
                                    )),
                            )
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                on_channel(channel, window, cx);
                            }),
                    )
                };
            let actions: Vec<Value> = guide["new_member_actions"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let resources: Vec<Value> = guide["resource_channels"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            div()
                .flex()
                .flex_col()
                .gap_3()
                .when_some(
                    guide["welcome_message"]["message"].as_str(),
                    |s, message| s.child(div().text_sm().child(message.to_owned())),
                )
                .when(!actions.is_empty(), |s| {
                    s.child(heading("TO DO"))
                        .children(actions.iter().filter_map(|a| entry("action", a)))
                })
                .when(!resources.is_empty(), |s| {
                    s.child(heading("RESOURCES"))
                        .children(resources.iter().filter_map(|r| entry("resource", r)))
                })
                .into_any_element()
        });
        div()
            .id("server-guide")
            .max_h(px(520.))
            .overflow_y_scroll()
            .child(body)
    }
}

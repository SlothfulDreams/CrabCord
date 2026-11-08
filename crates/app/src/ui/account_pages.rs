//! Account settings beyond the profile: changing your password, Privacy &
//! Safety, and linked accounts (Connections).

use crabcord_api::proto::{
    EVERYONE, FRIENDS_OF_FRIENDS, Privacy, SERVER_MEMBERS, SPAM_FILTER_EVERYONE,
    SPAM_FILTER_NON_FRIENDS, SPAM_FILTER_OFF,
};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use crate::session::{Session, on_tokio};
use crate::theme::palette;

/// Accounts Discord can link, as (type, name), in its Connections order.
const LINKABLE: [(&str, &str); 8] = [
    ("steam", "Steam"),
    ("spotify", "Spotify"),
    ("github", "GitHub"),
    ("twitch", "Twitch"),
    ("youtube", "YouTube"),
    ("xbox", "Xbox"),
    ("battlenet", "Battle.net"),
    ("reddit", "Reddit"),
];

/// Asks for the current password and a new one twice, then changes it.
pub fn open_change_password(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let field = |placeholder: &'static str, window: &mut Window, cx: &mut App| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
        })
    };
    let current = field("Current password", window, cx);
    let new = field("New password", window, cx);
    let again = field("Confirm new password", window, cx);
    current.read(cx).focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, cx| {
        let palette = palette();
        let (now, wanted, repeated) = (
            current.read(cx).value().to_string(),
            new.read(cx).value().to_string(),
            again.read(cx).value().to_string(),
        );
        let mismatch = !repeated.is_empty() && wanted != repeated;
        let ready = !now.is_empty() && !wanted.is_empty() && wanted == repeated;
        let session = session.clone();
        dialog
            .w(px(400.))
            .title("Change Your Password")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Input::new(&current))
                    .child(Input::new(&new))
                    .child(Input::new(&again))
                    .when(mismatch, |s| {
                        s.child(
                            div()
                                .text_sm()
                                .text_color(palette.danger)
                                .child("The new passwords don't match."),
                        )
                    }),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("password-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("password-save")
                            .primary()
                            .label("Done")
                            .on_click(move |_, window, cx| {
                                if !ready {
                                    return;
                                }
                                let (now, wanted) = (now.clone(), wanted.clone());
                                session.update(cx, |s, cx| s.change_password(now, wanted, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

/// Privacy & Safety: who may DM you, message requests, friend requests and
/// the DM spam filter, all kept in Discord's settings.
pub fn privacy(session: &Entity<Session>, current: Privacy) -> AnyElement {
    let palette = palette();
    let set = |change: Privacy| {
        let session = session.clone();
        move |cx: &mut App| session.update(cx, |s, cx| s.set_privacy(change, cx))
    };
    let switch_row =
        |id: &'static str, title: &'static str, on: bool, change: fn(bool) -> Privacy| {
            let apply = session.clone();
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(div().text_sm().child(title))
                .child(Switch::new(id).checked(on).on_click(move |value, _, cx| {
                    let change = change(*value);
                    apply.update(cx, |s, cx| s.set_privacy(change, cx));
                }))
        };
    let sources = current
        .friend_sources
        .unwrap_or(FRIENDS_OF_FRIENDS | SERVER_MEMBERS | EVERYONE);
    let source_row = |id: &'static str, title: &'static str, bit: u32| {
        let apply = session.clone();
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_sm().child(title))
            .child(
                Switch::new(id)
                    .checked(sources & bit != 0)
                    .on_click(move |on, _, cx| {
                        let flags = if *on { sources | bit } else { sources & !bit };
                        let change = Privacy {
                            friend_sources: Some(flags),
                            ..Default::default()
                        };
                        apply.update(cx, |s, cx| s.set_privacy(change, cx));
                    }),
            )
    };
    let filter = current.spam_filter.unwrap_or(SPAM_FILTER_NON_FRIENDS);
    let filter_button = |id: &'static str, label: &'static str, level: u32| {
        let apply = set(Privacy {
            spam_filter: Some(level),
            ..Default::default()
        });
        Button::new(id)
            .small()
            .label(label)
            .map(|b| {
                if filter == level {
                    b.primary()
                } else {
                    b.secondary()
                }
            })
            .on_click(move |_, _, cx| apply(cx))
    };
    let heading = |text: &'static str| {
        div()
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(palette.text_muted)
            .child(text)
    };
    div()
        .flex()
        .flex_col()
        .gap_4()
        .max_w(px(560.))
        .child(heading("DIRECT MESSAGES"))
        .child(switch_row(
            "guild-dms",
            "Allow DMs from other members in your servers",
            current.guild_dms_allowed.unwrap_or(true),
            |on| Privacy {
                guild_dms_allowed: Some(on),
                ..Default::default()
            },
        ))
        .child(switch_row(
            "message-requests",
            "Send DMs from server members you may not know to message requests",
            current.message_requests.unwrap_or(true),
            |on| Privacy {
                message_requests: Some(on),
                ..Default::default()
            },
        ))
        .child(heading("FILTER SPAM IN DIRECT MESSAGES"))
        .child(
            div()
                .flex()
                .gap_2()
                .child(filter_button(
                    "spam-everyone",
                    "From everyone",
                    SPAM_FILTER_EVERYONE,
                ))
                .child(filter_button(
                    "spam-non-friends",
                    "From non-friends",
                    SPAM_FILTER_NON_FRIENDS,
                ))
                .child(filter_button("spam-off", "Off", SPAM_FILTER_OFF)),
        )
        .child(heading("WHO CAN SEND YOU A FRIEND REQUEST"))
        .child(source_row("friends-everyone", "Everyone", EVERYONE))
        .child(source_row(
            "friends-of-friends",
            "Friends of friends",
            FRIENDS_OF_FRIENDS,
        ))
        .child(source_row(
            "friends-servers",
            "Server members",
            SERVER_MEMBERS,
        ))
        .into_any_element()
}

/// Settings → Connections: the accounts you've linked to Discord.
pub struct ConnectionsView {
    session: Entity<Session>,
    connections: Option<Result<Vec<Value>, String>>,
}

impl ConnectionsView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            session,
            connections: None,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let connections = on_tokio(async move { client.connections().await }).await;
            this.update(cx, |this, cx| {
                this.connections = Some(connections.map_err(|e| e.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove(&mut self, kind: String, id: String, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let removed = on_tokio(async move { client.remove_connection(&kind, &id).await }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = removed {
                    tracing::warn!("couldn't remove a connection: {err}");
                }
                this.load(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Linking happens on the service's own sign-in page, in the browser.
    fn link(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |_, cx| {
            let url = on_tokio(async move { client.connection_authorize_url(kind).await }).await;
            match url {
                Ok(url) if !url.is_empty() => {
                    cx.update(|cx| cx.open_url(&url));
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("couldn't start linking {kind}: {err}"),
            }
        })
        .detach();
    }
}

impl Render for ConnectionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let list: AnyElement = match &self.connections {
            None => div()
                .text_color(palette.text_muted)
                .child("Loading…")
                .into_any_element(),
            Some(Err(err)) => div()
                .text_color(palette.danger)
                .child(err.clone())
                .into_any_element(),
            Some(Ok(connections)) if connections.is_empty() => div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("No accounts linked yet.")
                .into_any_element(),
            Some(Ok(connections)) => div()
                .flex()
                .flex_col()
                .gap_2()
                .children(
                    connections
                        .iter()
                        .enumerate()
                        .map(|(index, connection)| {
                            let kind = connection["type"].as_str().unwrap_or_default().to_owned();
                            let id = connection["id"].as_str().unwrap_or_default().to_owned();
                            let service = LINKABLE
                                .iter()
                                .find(|(k, _)| *k == kind)
                                .map_or(kind.clone(), |(_, name)| (*name).to_owned());
                            div()
                                .id(ElementId::Integer(index as u64))
                                .p_3()
                                .rounded_md()
                                .bg(palette.panel)
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .child(
                                            div().text_sm().child(
                                                connection["name"]
                                                    .as_str()
                                                    .unwrap_or_default()
                                                    .to_owned(),
                                            ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child(service),
                                        ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("unlink-{index}")))
                                        .small()
                                        .danger()
                                        .label("Remove")
                                        .on_click(cx.listener(move |_, _, window, cx| {
                                            let (kind, id, this) =
                                                (kind.clone(), id.clone(), cx.weak_entity());
                                            window.open_alert_dialog(cx, move |dialog, _, _| {
                                                let (kind, id, this) =
                                                    (kind.clone(), id.clone(), this.clone());
                                                dialog
                                                    .title("Remove this connection?")
                                                    .description(
                                                        "It will no longer show on your profile.",
                                                    )
                                                    .ok_text("Remove")
                                                    .ok_variant(ButtonVariant::Danger)
                                                    .show_cancel(true)
                                                    .on_ok(move |_, _, cx| {
                                                        this.update(cx, |this, cx| {
                                                            this.remove(
                                                                kind.clone(),
                                                                id.clone(),
                                                                cx,
                                                            )
                                                        })
                                                        .ok();
                                                        true
                                                    })
                                            });
                                        })),
                                )
                        })
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(560.))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.text_muted)
                    .child("ADD ACCOUNTS TO YOUR PROFILE"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(LINKABLE.iter().map(|&(kind, name)| {
                        Button::new(kind)
                            .small()
                            .secondary()
                            .label(name)
                            .on_click(cx.listener(move |this, _, _, cx| this.link(kind, cx)))
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_faint)
                    .child("Linking opens the service's sign-in page in your browser."),
            )
            .child(list)
    }
}

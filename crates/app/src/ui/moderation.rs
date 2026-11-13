//! Kick, ban and timeout menu entries with confirmation dialogs.

use crabcord_api::Snowflake;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{ModerationAction, Session};

fn display_name(session: &Entity<Session>, guild: Snowflake, user: Snowflake, cx: &App) -> String {
    session.read(cx).store.display_name(Some(guild), user)
}

fn confirm(
    session: Entity<Session>,
    title: String,
    description: &'static str,
    ok: &'static str,
    action: ModerationAction,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (session, action) = (session.clone(), action.clone());
        dialog
            .title(title.clone())
            .description(description)
            .ok_text(ok)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                session.update(cx, |s, cx| s.moderate(action.clone(), cx));
                true
            })
    });
}

pub fn kick_item(session: Entity<Session>, guild: Snowflake, user: Snowflake) -> PopupMenuItem {
    PopupMenuItem::new("Kick").on_click(move |_, window, cx| {
        let name = display_name(&session, guild, user, cx);
        confirm(
            session.clone(),
            format!("Kick '{name}' from the server"),
            "They will be able to rejoin with a new invite.",
            "Kick",
            ModerationAction::Kick { guild, user },
            window,
            cx,
        );
    })
}

pub fn ban_item(session: Entity<Session>, guild: Snowflake, user: Snowflake) -> PopupMenuItem {
    PopupMenuItem::new("Ban").on_click(move |_, window, cx| {
        let name = display_name(&session, guild, user, cx);
        confirm(
            session.clone(),
            format!("Ban '{name}'"),
            "This also deletes their messages from the last hour.",
            "Ban",
            ModerationAction::Ban {
                guild,
                user,
                delete_seconds: 3600,
            },
            window,
            cx,
        );
    })
}

pub fn timeout_item(session: Entity<Session>, guild: Snowflake, user: Snowflake) -> PopupMenuItem {
    PopupMenuItem::new("Timeout").on_click(move |_, window, cx| {
        let name = display_name(&session, guild, user, cx);
        let session = session.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            const DURATIONS: [(&str, u32); 7] = [
                ("60 seconds", 60),
                ("5 minutes", 300),
                ("10 minutes", 600),
                ("1 hour", 3600),
                ("1 day", 86_400),
                ("1 week", 604_800),
                ("Remove timeout", 0),
            ];
            dialog.title(format!("Timeout '{name}'")).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(DURATIONS.iter().map(|(label, seconds)| {
                        let session = session.clone();
                        let seconds = *seconds;
                        Button::new(*label).secondary().label(*label).on_click(
                            move |_, window, cx| {
                                session.update(cx, |s, cx| {
                                    s.moderate(
                                        ModerationAction::Timeout {
                                            guild,
                                            user,
                                            seconds,
                                        },
                                        cx,
                                    );
                                });
                                window.close_dialog(cx);
                            },
                        )
                    })),
            )
        });
    })
}

/// "Change Nickname" for someone else, or "Edit Server Profile" for you.
pub fn nickname_item(
    session: Entity<Session>,
    guild: Snowflake,
    user: Snowflake,
    yours: bool,
) -> PopupMenuItem {
    let label = if yours {
        "Edit Server Profile"
    } else {
        "Change Nickname"
    };
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        open_nickname(session.clone(), guild, user, yours, window, cx);
    })
}

/// A nickname to set or clear; for you, also an avatar for this server.
pub fn open_nickname(
    session: Entity<Session>,
    guild: Snowflake,
    user: Snowflake,
    yours: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let current = session
        .read(cx)
        .store
        .member(guild, user)
        .and_then(|member| member.nick.clone())
        .unwrap_or_default();
    let name = display_name(&session, guild, user, cx);
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Nickname")
            .default_value(current)
    });
    input.read(cx).focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, _| {
        let (session, input) = (session.clone(), input.clone());
        let target = (!yours).then_some(user);
        let setter = session.clone();
        let set = move |nick: Option<String>, window: &mut Window, cx: &mut App| {
            setter.update(cx, |s, cx| {
                s.moderate(
                    ModerationAction::Nickname {
                        guild,
                        user: target,
                        nick,
                    },
                    cx,
                );
            });
            window.close_dialog(cx);
        };
        let (save, reset) = (set.clone(), set);
        // Your avatar in this server alone, which needs Nitro.
        let avatar = yours.then(|| {
            let (pick, remove) = (session.clone(), session.clone());
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("server-avatar")
                        .secondary()
                        .small()
                        .label("Change Server Avatar")
                        .on_click(move |_, _, cx| {
                            let picked = super::pick_image(cx);
                            let session = pick.clone();
                            cx.spawn(async move |cx| {
                                let Some((image, _)) = picked.await else {
                                    return;
                                };
                                session.update(cx, |s, cx| {
                                    s.moderate(
                                        ModerationAction::ServerAvatar {
                                            guild,
                                            avatar: Some(image),
                                        },
                                        cx,
                                    );
                                });
                            })
                            .detach();
                        }),
                )
                .child(
                    Button::new("server-avatar-remove")
                        .ghost()
                        .small()
                        .label("Use Your Own Avatar")
                        .on_click(move |_, _, cx| {
                            remove.update(cx, |s, cx| {
                                s.moderate(
                                    ModerationAction::ServerAvatar {
                                        guild,
                                        avatar: None,
                                    },
                                    cx,
                                );
                            });
                        }),
                )
        });
        dialog
            .w(px(400.))
            .title(if yours {
                "Edit Server Profile".to_owned()
            } else {
                format!("Change nickname for {name}")
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Input::new(&input))
                    .children(avatar),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("nick-reset")
                            .ghost()
                            .label("Reset Nickname")
                            .on_click(move |_, window, cx| reset(None, window, cx)),
                    )
                    .child(Button::new("nick-save").primary().label("Save").on_click(
                        move |_, window, cx| {
                            let nick = input.read(cx).value().trim().to_owned();
                            save((!nick.is_empty()).then_some(nick), window, cx);
                        },
                    )),
            )
    });
}

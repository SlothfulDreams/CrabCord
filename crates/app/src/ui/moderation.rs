//! Kick, ban and timeout menu entries with confirmation dialogs.

use crabcord_api::Snowflake;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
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
        let session = session.clone();
        dialog
            .title(title.clone())
            .description(description)
            .ok_text(ok)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                session.update(cx, |s, cx| s.moderate(action, cx));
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

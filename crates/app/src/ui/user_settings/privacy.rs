//! Settings → Privacy & Safety and Activity Privacy.

use crabcord_api::proto::{
    EVERYONE, FRIENDS_OF_FRIENDS, Privacy, SERVER_MEMBERS, SPAM_FILTER_EVERYONE,
    SPAM_FILTER_NON_FRIENDS, SPAM_FILTER_OFF,
};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::devices::row;
use crate::session::Session;
use crate::theme::palette;
use crate::ui::field_label;

/// Privacy & Safety: who may DM you, message requests, friend requests and
/// the DM spam filter, all kept in Discord's settings.
pub fn privacy(session: &Entity<Session>, current: Privacy) -> AnyElement {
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
    div()
        .flex()
        .flex_col()
        .gap_4()
        .max_w(px(560.))
        .child(field_label("DIRECT MESSAGES"))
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
        .child(field_label("FILTER SPAM IN DIRECT MESSAGES"))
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
        .child(field_label("WHO CAN SEND YOU A FRIEND REQUEST"))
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

/// Whether the game you're playing shows on your profile.
pub fn activity_privacy(session: &Entity<Session>, cx: &App) -> AnyElement {
    let palette = palette();
    let showing = session.read(cx).store.settings.show_current_game != Some(false);
    let session = session.clone();
    row()
        .child(
            div()
                .flex_1()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child("Share your activity status"),
                )
                .child(
                    div().text_sm().text_color(palette.text_muted).child(
                        "Show the game you're playing, from Rich Presence, on your profile.",
                    ),
                ),
        )
        .child(
            Switch::new("share-activity")
                .checked(showing)
                .on_click(move |value, _, cx| {
                    let show = *value;
                    session.update(cx, |s, cx| s.set_show_current_game(show, cx));
                }),
        )
        .into_any_element()
}

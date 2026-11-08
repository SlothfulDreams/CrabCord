//! Creating and editing channels, for people who can manage them.

use std::cell::Cell;
use std::rc::Rc;

use crabcord_api::Snowflake;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::theme::palette;

fn label(text: &'static str) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(palette().text_muted)
        .child(text)
}

/// Asks for a name, then creates a text or voice channel in `guild`.
pub fn open_create_channel(
    session: Entity<Session>,
    guild: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("new-channel"));
    let focus_once = Rc::new(Cell::new(true));
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_once.replace(false) {
            name.read(cx).focus_handle(cx).focus(window, cx);
        }
        let create = |id: &'static str, text: &'static str, voice: bool| {
            let (session, name) = (session.clone(), name.clone());
            Button::new(id)
                .primary()
                .label(text)
                .on_click(move |_, window, cx| {
                    let value = name.read(cx).value().trim().to_owned();
                    if value.is_empty() {
                        return;
                    }
                    session.update(cx, |s, cx| s.create_channel(guild, value, voice, cx));
                    window.close_dialog(cx);
                })
        };
        dialog
            .title("Create Channel")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label("CHANNEL NAME"))
                    .child(Input::new(&name)),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("create-channel-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(create("create-voice-channel", "Create Voice Channel", true))
                    .child(create("create-text-channel", "Create Text Channel", false)),
            )
    });
}

/// Edits a channel's name, topic and slowmode (seconds between messages).
pub fn open_edit_channel(
    session: Entity<Session>,
    channel: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(current) = session.read(cx).store.channels.get(&channel).cloned() else {
        return;
    };
    let name = cx.new(|cx| {
        InputState::new(window, cx).default_value(current.name.clone().unwrap_or_default())
    });
    let topic = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Let everyone know how to use this channel!")
            .default_value(current.topic.clone().unwrap_or_default())
    });
    let slowmode = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("0")
            .default_value(current.rate_limit_per_user.unwrap_or(0).to_string())
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let (session, name, topic, slowmode) = (
            session.clone(),
            name.clone(),
            topic.clone(),
            slowmode.clone(),
        );
        dialog
            .title("Edit Channel")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label("CHANNEL NAME"))
                    .child(Input::new(&name))
                    .child(label("CHANNEL TOPIC"))
                    .child(Input::new(&topic))
                    .child(label("SLOWMODE (SECONDS)"))
                    .child(Input::new(&slowmode)),
            )
            .footer(
                DialogFooter::new()
                    .child({
                        let session = session.clone();
                        Button::new("edit-channel-permissions")
                            .ghost()
                            .label("Permissions")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                super::channel_permissions::open_channel_permissions(
                                    session.clone(),
                                    channel,
                                    window,
                                    cx,
                                );
                            })
                    })
                    .child(
                        Button::new("edit-channel-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("edit-channel-save")
                            .primary()
                            .label("Save Changes")
                            .on_click(move |_, window, cx| {
                                let seconds = slowmode
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .parse::<u32>()
                                    .unwrap_or(0)
                                    .min(21_600);
                                let fields = serde_json::json!({
                                    "name": name.read(cx).value().trim(),
                                    "topic": topic.read(cx).value().trim(),
                                    "rate_limit_per_user": seconds,
                                });
                                session.update(cx, |s, cx| s.update_channel(channel, fields, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

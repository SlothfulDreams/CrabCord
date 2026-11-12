//! Forwarding a message: pick where it goes, with an optional comment.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_api::models::Channel;
use crabcord_store::Store;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::theme::palette;

/// How many destinations the list shows at once; searching narrows it.
const SHOWN: usize = 40;

pub fn open_forward(
    session: Entity<Session>,
    channel: Snowflake,
    message: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
    let comment = cx.new(|cx| InputState::new(window, cx).placeholder("Add a message (optional)"));
    let sent: Rc<RefCell<HashSet<Snowflake>>> = Rc::default();
    search.read(cx).focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, cx| {
        let palette = palette();
        let query = search.read(cx).value().trim().to_lowercase();
        let store = &session.read(cx).store;
        let rows: Vec<AnyElement> = store
            .send_targets()
            .into_iter()
            .map(|target| (target.id, label(store, target)))
            .filter(|(_, label)| query.is_empty() || label.to_lowercase().contains(&query))
            .take(SHOWN)
            .map(|(destination, label)| {
                let done = sent.borrow().contains(&destination);
                let (session, comment, sent) = (session.clone(), comment.clone(), sent.clone());
                div()
                    .h(px(36.))
                    .px_2()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .hover(|s| s.bg(palette.hover))
                    .child(div().flex_1().truncate().text_sm().child(label))
                    .child(
                        Button::new(SharedString::from(format!("forward-{destination}")))
                            .small()
                            .when(done, |b| b.ghost().label("Sent").disabled(true))
                            .when(!done, |b| b.primary().label("Send"))
                            .on_click(move |_, window, cx| {
                                let note = comment.read(cx).value().to_string();
                                session.update(cx, |s, cx| {
                                    s.forward_message(channel, message, destination, note, cx);
                                });
                                sent.borrow_mut().insert(destination);
                                window.refresh();
                            }),
                    )
                    .into_any_element()
            })
            .collect();
        dialog.w(px(440.)).title("Forward To").child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(Input::new(&search))
                .child(
                    div()
                        .id("forward-targets")
                        .h(px(320.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .child(Input::new(&comment)),
        )
    });
}

/// "Name" for DMs, "#channel · Server" for server channels.
fn label(store: &Store, channel: &Channel) -> String {
    if channel.kind.is_private() {
        return store.private_channel_name(channel);
    }
    let server = channel
        .guild_id
        .and_then(|g| store.guilds.get(&g))
        .map(|g| g.properties.name.as_str())
        .unwrap_or_default();
    format!(
        "#{} · {server}",
        channel.name.as_deref().unwrap_or_default()
    )
}

//! Who reacted to a message with one emoji.

use crabcord_api::Snowflake;
use crabcord_api::models::{PartialEmoji, User};
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use crate::session::{Session, on_tokio};
use crate::theme::palette;

pub fn open_reactors(
    session: Entity<Session>,
    (channel, message): (Snowflake, Snowflake),
    emoji: PartialEmoji,
    burst: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let title = match (emoji.id, emoji.name.clone()) {
        (Some(_), Some(name)) => format!("Reactions — :{name}:"),
        (_, name) => format!("Reactions — {}", name.unwrap_or_default()),
    };
    let view = cx.new(|cx| Reactors::new(session, channel, message, emoji, burst, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(360.)).title(title.clone()).child(view.clone())
    });
}

struct Reactors {
    session: Entity<Session>,
    /// The message's server, whose nicknames are shown.
    guild: Option<Snowflake>,
    /// None while loading.
    users: Option<Result<Vec<User>, String>>,
}

impl Reactors {
    fn new(
        session: Entity<Session>,
        channel: Snowflake,
        message: Snowflake,
        emoji: PartialEmoji,
        burst: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let client = session.read(cx).client.clone();
        let guild = session
            .read(cx)
            .store
            .channels
            .get(&channel)
            .and_then(|c| c.guild_id);
        cx.spawn(async move |this, cx| {
            let users =
                on_tokio(async move { client.reactors(channel, message, &emoji, burst).await })
                    .await;
            this.update(cx, |this, cx| {
                this.users = Some(users.map_err(|err| err.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            session,
            guild,
            users: None,
        }
    }
}

impl Render for Reactors {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = self.guild;
        let body = match &self.users {
            None => div().text_sm().child("Loading…").into_any_element(),
            Some(Err(err)) => div()
                .text_sm()
                .text_color(palette.danger)
                .child(format!("Couldn't load them: {err}"))
                .into_any_element(),
            Some(Ok(users)) => div()
                .flex()
                .flex_col()
                .gap_2()
                .children(users.iter().map(|user| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(avatar(user.avatar_url(64), px(24.), None))
                        .child(
                            guild
                                .and_then(|g| store.member(g, user.id)?.nick.clone())
                                .unwrap_or_else(|| user.display_name().to_owned()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_faint)
                                .child(user.username.clone()),
                        )
                }))
                .into_any_element(),
        };
        div()
            .id("reactors")
            .max_h(px(420.))
            .overflow_y_scroll()
            .child(body)
    }
}

//! Discord's Reactions dialog: the message's reactions down the left, and
//! everyone who used the one picked on the right.

use std::collections::HashMap;

use crabcord_api::Snowflake;
use crabcord_api::models::{PartialEmoji, User};
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, on_tokio};
use crate::theme::{EMOJI_FONT, palette};
use crate::ui::avatar::avatar;
use crate::ui::{Loading, loaded};

/// Opens the dialog on `emoji`'s reaction (a super reaction if `burst`).
pub fn open_reactors(
    session: Entity<Session>,
    (channel, message): (Snowflake, Snowflake),
    emoji: PartialEmoji,
    burst: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| Reactors::new(session, channel, message, (emoji, burst), cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(440.))
            .p_0()
            .close_button(false)
            .child(view.clone())
    });
}

/// A reaction: its emoji, and whether it's the super kind.
type Kind = (PartialEmoji, bool);

struct Reactors {
    session: Entity<Session>,
    channel: Snowflake,
    message: Snowflake,
    /// The message's server, whose nicknames are shown.
    guild: Option<Snowflake>,
    selected: Kind,
    /// Who used each reaction, by its key and kind, once fetched.
    users: HashMap<(String, bool), Loading<Vec<User>>>,
}

impl Reactors {
    fn new(
        session: Entity<Session>,
        channel: Snowflake,
        message: Snowflake,
        selected: Kind,
        cx: &mut Context<Self>,
    ) -> Self {
        let guild = session
            .read(cx)
            .store
            .channels
            .get(&channel)
            .and_then(|c| c.guild_id);
        let mut this = Self {
            session,
            channel,
            message,
            guild,
            selected: selected.clone(),
            users: HashMap::new(),
        };
        this.select(selected, cx);
        this
    }

    fn select(&mut self, (emoji, burst): Kind, cx: &mut Context<Self>) {
        let key = (emoji.reaction_key(), burst);
        self.selected = (emoji.clone(), burst);
        cx.notify();
        if self.users.contains_key(&key) {
            return;
        }
        self.users.insert(key.clone(), None);
        let client = self.session.read(cx).client.clone();
        let (channel, message) = (self.channel, self.message);
        cx.spawn(async move |this, cx| {
            let users =
                on_tokio(async move { client.reactors(channel, message, &emoji, burst).await })
                    .await;
            this.update(cx, |this, cx| {
                this.users
                    .insert(key, Some(users.map_err(|err| err.to_string())));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// The emoji as drawn in the list: its picture, or the character.
fn emoji_glyph(emoji: &PartialEmoji, size: Pixels) -> AnyElement {
    match emoji.id {
        Some(id) => img(crabcord_api::cdn::emoji(id, emoji.animated, 48))
            .size(size)
            .into_any_element(),
        None => div()
            .font_family(EMOJI_FONT)
            .text_size(size * 0.85)
            .child(emoji.name.clone().unwrap_or_default())
            .into_any_element(),
    }
}

impl Render for Reactors {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let reactions: Vec<(Kind, u32)> = store
            .messages(self.channel)
            .and_then(|m| m.find(self.message))
            .map_or_default(|message| {
                message
                    .reactions
                    .iter()
                    .flat_map(|r| {
                        let normal = r.count.saturating_sub(r.count_details.burst);
                        [
                            ((r.emoji.clone(), false), normal),
                            ((r.emoji.clone(), true), r.count_details.burst),
                        ]
                    })
                    .filter(|(_, count)| *count > 0)
                    .collect()
            });
        let selected_key = (self.selected.0.reaction_key(), self.selected.1);
        let list = reactions
            .into_iter()
            .enumerate()
            .map(|(index, (kind, count))| {
                let selected = (kind.0.reaction_key(), kind.1) == selected_key;
                let glyph = emoji_glyph(&kind.0, px(20.));
                let burst = kind.1;
                div()
                    .id(ElementId::Integer(index as u64))
                    .h_9()
                    .px_2()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(selected, |s| s.bg(palette.selected))
                    .when(!selected, |s| s.hover(|s| s.bg(palette.hover)))
                    .child(glyph)
                    .when(burst, |s| {
                        s.border_1().border_color(palette.accent.opacity(0.5))
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if selected {
                                palette.strong
                            } else {
                                palette.text_muted
                            })
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select(kind.clone(), cx)))
            });
        let guild = self.guild;
        let people = match self.users.get(&selected_key).map(loaded) {
            None => div().into_any_element(),
            Some(Err(status)) => status,
            Some(Ok(users)) => div()
                .flex()
                .flex_col()
                .children(users.iter().map(|user| {
                    div()
                        .h_11()
                        .px_2()
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .gap_3()
                        .hover(|s| s.bg(palette.hover))
                        .child(avatar(user.avatar_url(64), px(24.), None))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.strong)
                                .child(
                                    guild
                                        .and_then(|g| store.member(g, user.id)?.nick.clone())
                                        .unwrap_or_else(|| user.display_name().to_owned()),
                                ),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(palette.text_muted)
                                .child(user.username.clone()),
                        )
                }))
                .into_any_element(),
        };
        div()
            .h(px(400.))
            .flex()
            .rounded(px(8.))
            .overflow_hidden()
            .child(
                div()
                    .id("reaction-list")
                    .flex_none()
                    .w(px(96.))
                    .p_2()
                    .bg(palette.sidebar)
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(list),
            )
            .child(
                div()
                    .id("reactors")
                    .flex_1()
                    .p_2()
                    .overflow_y_scroll()
                    .child(people),
            )
    }
}

//! The bar above the chat, and the banners under it.

use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_api::models::ChannelType;
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ChatEvent, ChatView};
use crate::session::Session;
use crate::theme::palette;
use crate::ui::avatar::avatar_on;
use crate::ui::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::ui::sidebar::channel_icon;
use crate::ui::tip;

impl ChatView {
    pub(super) fn render_header(&self, cx: &Context<Self>) -> Div {
        let palette = palette();
        let store = self.store(cx);
        let channel = store.channels.get(&self.channel);
        let show_members_button =
            channel.is_some_and(|c| c.guild_id.is_some() || c.kind == ChannelType::GroupDm);
        let dm_avatar = channel
            .filter(|c| c.kind.is_private())
            .map(|c| crate::ui::sidebar::private_channel_avatar(store, c));
        let dm_recipient = channel
            .filter(|c| c.kind == ChannelType::Dm)
            .and_then(|c| c.recipient_ids.first().copied());
        // Threads lead with their parent channel, which opens it.
        let parent = channel
            .filter(|c| c.kind.is_thread())
            .and_then(|c| c.parent_id)
            .and_then(|id| Some((id, store.channels.get(&id)?.name.clone()?)));
        let (icon, title, topic) = match channel {
            Some(c) if c.kind.is_private() => (None, store.private_channel_name(c), None),
            Some(c) => (
                Some(channel_icon(c.kind)),
                c.name.clone().unwrap_or_default(),
                c.topic.clone(),
            ),
            None => (None, String::new(), None),
        };
        let topic_title = title.clone();
        div()
            .flex_none()
            .h(px(48.))
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(palette.rail)
            .when_some(icon, |s, icon| {
                s.child(Icon::new(icon).size_5().text_color(palette.text_faint))
            })
            .when_some(dm_avatar, |s, (url, status)| {
                let avatar = avatar_on(url, px(24.), status, palette.chat);
                // A DM's avatar opens the other person's profile.
                match dm_recipient {
                    Some(user) => s.child(
                        div()
                            .id("dm-recipient")
                            .cursor_pointer()
                            .child(avatar)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(ChatEvent::OpenProfile(user));
                            })),
                    ),
                    None => s.child(avatar),
                }
            })
            .when_some(parent, |s, (parent, name)| {
                s.child(
                    div()
                        .id("thread-parent")
                        .flex_none()
                        .text_color(palette.text_muted)
                        .cursor_pointer()
                        .hover(|s| s.text_color(palette.text))
                        .child(name)
                        .on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenChannel(parent))),
                        ),
                )
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size_4()
                        .text_color(palette.text_faint),
                )
            })
            .child(
                div()
                    .id("chat-title")
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title)
                    .when_some(dm_recipient, |s, user| {
                        s.cursor_pointer().on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenProfile(user))),
                        )
                    }),
            )
            .when_some(topic, |s, topic| {
                let first_line = topic.lines().next().unwrap_or_default().to_owned();
                let session = self.session.clone();
                s.child(div().h(px(24.)).w(px(1.)).mx_2().bg(palette.divider))
                    .child(
                        div()
                            .id("channel-topic")
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .cursor_pointer()
                            .hover(|s| s.text_color(palette.text))
                            .child(first_line)
                            .on_click(move |_, window, cx| {
                                open_topic(
                                    session.clone(),
                                    topic_title.clone(),
                                    topic.clone(),
                                    window,
                                    cx,
                                );
                            }),
                    )
            })
            .child(div().flex_1())
            .when(channel.is_some_and(|c| c.kind.is_private()), |s| {
                s.child(
                    header_button("call", IconName::Phone)
                        .tooltip(tip("Start Voice Call"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::StartCall))),
                )
            })
            .child(
                header_button("pins", IconName::Pin)
                    .tooltip(tip("Pinned Messages"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ShowPins))),
            )
            .when(show_members_button, |s| {
                s.child(
                    header_button("toggle-members", IconName::Users)
                        .tooltip(tip("Member List"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ToggleMembers))),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(220.))
                    .ml_2()
                    .child(Input::new(&self.search).small()),
            )
    }

    /// After a jump into older history: a bar leading back to the newest
    /// messages.
    pub(super) fn render_present_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let palette = palette();
        let detached = self
            .store(cx)
            .messages(self.channel)
            .is_some_and(|c| c.has_more_after);
        if !detached {
            return None;
        }
        Some(
            div().flex_none().px_4().child(
                div()
                    .h(px(32.))
                    .px_4()
                    .rounded_t_lg()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(palette.sidebar)
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("You're viewing older messages")
                    .child(
                        div()
                            .id("jump-to-present")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text)
                            .cursor_pointer()
                            .hover(|s| s.text_color(palette.link))
                            .child(if self.returning_to_present {
                                "Loading…"
                            } else {
                                "Jump To Present"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.returning_to_present = true;
                                let channel = this.channel;
                                this.session
                                    .update(cx, |session, cx| session.jump_to_present(channel, cx));
                                cx.notify();
                            })),
                    ),
            ),
        )
    }

    /// In place of the composer in a server being previewed: a way to
    /// join it.
    pub(super) fn render_preview_bar(&self, guild: Snowflake, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        div()
            .h(px(56.))
            .rounded_lg()
            .border_1()
            .border_color(palette.divider)
            .bg(palette.input)
            .px_4()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .text_color(palette.text_muted)
                    .child("You're previewing this server. Join it to start chatting."),
            )
            .child(
                Button::new("join-previewed")
                    .small()
                    .primary()
                    .label("Join Server")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.session
                            .update(cx, |session, cx| session.join_previewed(guild, cx));
                    })),
            )
            .into_any_element()
    }
}

/// The whole channel topic, which the header cuts to its first line.
fn open_topic(
    session: Entity<Session>,
    channel: String,
    topic: String,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let store = &session.read(cx).store;
        let markdown = MarkdownContext {
            store,
            guild: None,
            id: "channel-topic".into(),
            spoilers_revealed: true,
            on_link: Rc::new(|target, window, cx| match target {
                LinkTarget::Url(url) => cx.open_url(&url),
                LinkTarget::MaskedUrl(url) => crate::ui::links::open_masked(url, window, cx),
                _ => {}
            }),
        };
        dialog
            .w(px(480.))
            .title(format!("#{channel}"))
            .close_button(true)
            .child(render_markdown(&topic, &markdown, cx))
    });
}

fn header_button(id: &'static str, icon: IconName) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .p_1p5()
        .rounded_md()
        .cursor_pointer()
        .text_color(palette.text_subtle)
        .hover(|s| s.text_color(palette.text))
        .child(Icon::new(icon).size_5())
}

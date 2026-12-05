//! The bar above the chat, and the banners under it.

use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_api::models::ChannelType;
use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ChatEvent, ChatView};
use crate::session::Session;
use crate::theme::palette;
use crate::ui::avatar::avatar_on;
use crate::ui::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::ui::menus::menu_item;
use crate::ui::sidebar::channel_icon_in;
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
                Some(channel_icon_in(store, c)),
                c.name.clone().unwrap_or_default(),
                c.topic.clone(),
            ),
            None => (None, String::new(), None),
        };
        let topic_title = title.clone();
        let guild_channel = channel
            .filter(|c| c.guild_id.is_some() && !c.kind.is_thread())
            .map(|c| (c.id, store.is_channel_muted(c)));
        let threads: Vec<(Snowflake, String)> = guild_channel.map_or_default(|(id, _)| {
            store
                .threads_of(id)
                .into_iter()
                .map(|t| (t.id, t.name.clone().unwrap_or_default()))
                .collect()
        });
        let members_shown = self
            .aside
            .as_ref()
            .is_some_and(|(_, width)| *width == crate::ui::members::MEMBER_LIST_WIDTH);
        let profile_shown = self
            .aside
            .as_ref()
            .is_some_and(|(_, width)| *width == px(crate::ui::profile::PANEL_WIDTH));
        let one_to_one = channel.is_some_and(|c| c.kind == ChannelType::Dm);
        // In a DM call, the header joins the call's black stage and says so,
        // in place of the buttons that start one.
        let in_call = channel.is_some_and(|c| c.kind.is_private())
            && self
                .session
                .read(cx)
                .voice
                .as_ref()
                .is_some_and(|call| call.channel_id == self.channel);
        div()
            .flex_none()
            .h(px(49.))
            .pl_4()
            .pr_2()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(if in_call { black() } else { palette.divider })
            .when(in_call, |s| s.bg(black()))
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
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.strong)
                    .child(title)
                    .when_some(dm_recipient, |s, user| {
                        s.cursor_pointer().on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenProfile(user))),
                        )
                    }),
            )
            // A DM shows the other person's custom status after their name.
            .when_some(
                dm_recipient
                    .filter(|_| !in_call)
                    .and_then(|user| crate::ui::members::custom_status(store, user)),
                |s, status| {
                    s.child(
                        div()
                            .ml_2()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(status),
                    )
                },
            )
            .when(in_call, |s| {
                s.child(
                    div()
                        .ml_2()
                        .flex()
                        .items_center()
                        .gap_1()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text)
                        .child(
                            Icon::new(IconName::PhoneCall)
                                .size_4()
                                .text_color(palette.online),
                        )
                        .child("In a call"),
                )
            })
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
            .when_some(guild_channel, |s, (channel, muted)| {
                let session = self.session.clone();
                let open = threads.clone();
                s.child(
                    header_menu_button("threads", IconName::MessageSquareText, cx)
                        .tooltip("Threads")
                        .dropdown_menu(move |mut menu, _, _| {
                            if open.is_empty() {
                                return menu.item(menu_item("No threads yet").disabled(true));
                            }
                            for (thread, name) in &open {
                                let (thread, session) = (*thread, session.clone());
                                menu =
                                    menu.item(menu_item(name.clone()).on_click(move |_, _, cx| {
                                        session.update(cx, |_, cx| {
                                            cx.emit(crate::session::SessionEvent::OpenChannel(
                                                thread,
                                            ));
                                        });
                                    }));
                            }
                            menu
                        }),
                )
                .child({
                    let session = self.session.clone();
                    header_menu_button(
                        "notifications",
                        if muted {
                            IconName::BellOff
                        } else {
                            IconName::Bell
                        },
                        cx,
                    )
                    .tooltip("Notification Settings")
                    .dropdown_menu(move |menu, window, cx| {
                        let (mute_session, session) = (session.clone(), session.clone());
                        crate::ui::menus::mute_item(
                            menu,
                            muted,
                            ("Mute Channel", "Unmute Channel"),
                            std::rc::Rc::new(move |mute, cx| {
                                mute_session.update(cx, |s, cx| {
                                    s.set_channel_muted(channel, mute, cx);
                                });
                            }),
                            window,
                            cx,
                        )
                        .item(menu_item("Notification Settings").on_click(
                            move |_, window, cx| {
                                let Some(guild) = session
                                    .read(cx)
                                    .store
                                    .channels
                                    .get(&channel)
                                    .and_then(|c| c.guild_id)
                                else {
                                    return;
                                };
                                crate::ui::dialogs::notifications::open_notification_settings(
                                    session.clone(),
                                    crate::ui::dialogs::notifications::Notifying::Channel {
                                        guild,
                                        channel,
                                    },
                                    window,
                                    cx,
                                );
                            },
                        ))
                    })
                })
            })
            .when(
                channel.is_some_and(|c| c.kind.is_private()) && !in_call,
                |s| {
                    s.child(
                        header_button("call", IconName::Phone)
                            .tooltip(tip("Start Voice Call"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::StartCall))),
                    )
                    .child(
                        header_button("video-call", IconName::Video)
                            .tooltip(tip("Start Video Call"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let channel = this.channel;
                                this.session.update(cx, |s, cx| s.start_call(channel, cx));
                                crate::ui::dialogs::camera_preview::turn_on(
                                    this.session.clone(),
                                    crabcord_voice::VideoSource::Camera(0),
                                    window,
                                    cx,
                                );
                            })),
                    )
                },
            )
            .child(
                header_button("pins", IconName::Pin)
                    .tooltip(tip("Pinned Messages"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ShowPins))),
            )
            .when(channel.is_some_and(|c| c.kind.is_private()), |s| {
                s.child(
                    header_button("add-friends-to-dm", IconName::UserPlus)
                        .tooltip(tip("Add Friends to DM"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            crate::ui::dialogs::group_dm::open(
                                this.session.clone(),
                                this.channel,
                                window,
                                cx,
                            );
                        })),
                )
            })
            .when(one_to_one, |s| {
                s.child(
                    header_button("toggle-profile", IconName::CircleUser)
                        .when(profile_shown, |s| s.text_color(palette.strong))
                        .tooltip(tip(if profile_shown {
                            "Hide User Profile"
                        } else {
                            "Show User Profile"
                        }))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ToggleMembers))),
                )
            })
            .when(show_members_button, |s| {
                s.child(
                    header_button("toggle-members", IconName::Users)
                        .when(members_shown, |s| s.text_color(palette.strong))
                        .tooltip(tip(if members_shown {
                            "Hide Member List"
                        } else {
                            "Show Member List"
                        }))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ToggleMembers))),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(244.))
                    .h_8()
                    .ml_1()
                    .px_1p5()
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .bg(black().opacity(0.08))
                    .border_1()
                    .border_color(palette.text_faint.opacity(0.2))
                    .text_sm()
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .small()
                            .text_sm()
                            .suffix(
                                Icon::new(IconName::Search)
                                    .size_4()
                                    .text_color(palette.text_subtle),
                            ),
                    ),
            )
    }

    /// Discord's search filters, offered under the search box: each one
    /// starts that filter in the box.
    pub(super) fn render_search_filters(
        &self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let filters = [
            (IconName::User, "From a specific user", "from:", "user"),
            (
                IconName::Hash,
                "Sent in a specific channel",
                "in:",
                "channel",
            ),
            (
                IconName::Paperclip,
                "Includes a specific type of data",
                "has:",
                "link, embed or file",
            ),
            (
                IconName::AtSign,
                "Mentions a specific user",
                "mentions:",
                "user",
            ),
        ];
        div()
            .absolute()
            .top(px(81.))
            .right(px(12.))
            .w(px(356.))
            .py_2()
            .rounded(px(8.))
            .bg(palette.card)
            .border_1()
            .border_color(palette.chip)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.search_filters = false;
                cx.notify();
            }))
            .child(
                div()
                    .px_4()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_subtle)
                    .child("Filters"),
            )
            .children(filters.into_iter().map(|(icon, title, prefix, example)| {
                div()
                    .id(prefix)
                    .mx_2()
                    .px_2()
                    .py_1p5()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.chip))
                    .child(Icon::new(icon).size_5().text_color(palette.text_subtle))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .text_sm()
                            .line_height(px(18.))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.strong)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .text_color(palette.text_muted)
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.text)
                                            .child(prefix),
                                    )
                                    .child(example),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.search.update(cx, |search, cx| {
                            let value = search.value().to_string();
                            let spacer = if value.is_empty() || value.ends_with(' ') {
                                ""
                            } else {
                                " "
                            };
                            search.set_value(format!("{value}{spacer}{prefix}"), window, cx);
                            search.focus(window, cx);
                        });
                    }))
            }))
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

/// One of the icons along the header's right side, like Discord's: no
/// backing, brightening on hover.
fn header_button(id: &'static str, icon: IconName) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .flex_none()
        .size_8()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(palette.text_muted)
        .hover(|s| s.text_color(palette.strong))
        .child(Icon::new(icon).size_5())
}

/// A [`header_button`] that opens a menu.
fn header_menu_button(id: &'static str, icon: IconName, cx: &App) -> Button {
    let palette = palette();
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(palette.text_muted)
                .hover(transparent_black())
                .active(transparent_black()),
        )
        .size_8()
        // Flex-none, or the button's own padding squeezes the icon.
        .child(Icon::new(icon).size_5().flex_none())
}

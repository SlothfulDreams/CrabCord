//! A message's right-click menu, and the dialogs it opens.

use crabcord_api::models::{ChannelType, Message};
use crabcord_api::{Permissions, Snowflake};
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::settings::AppSettings;
use crate::theme::{EMOJI_FONT, palette};
use crate::ui::chat::composer::PickerTarget;
use crate::ui::chat::{ChatEvent, ChatView};
use crate::ui::menus::{copy_icon_item, danger_menu_item, icon_menu_item};

/// What a message menu entry does to the session.
type SessionAction = Box<dyn Fn(&mut Session, &mut Context<Session>)>;

impl ChatView {
    /// Builds the right-click menu for a message.
    /// Built when the menu opens, so rows don't work it out every frame.
    pub(crate) fn message_menu(
        &self,
        id: Snowflake,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        move |menu, _, cx| {
            let menu = menu.min_w(px(220.));
            let Some(view) = this.upgrade() else {
                return menu;
            };
            let view = view.read(cx);
            let channel = view.channel;
            let store = view.store(cx);
            let Some(message) = store.messages(channel).and_then(|c| c.find(id)) else {
                return menu;
            };
            let content = message.content.clone();
            let guild = store.channels.get(&channel).and_then(|c| c.guild_id);
            let link = format!(
                "https://discord.com/channels/{}/{channel}/{id}",
                guild.map_or_else(|| "@me".to_owned(), |g| g.to_string())
            );
            let own = message.author.id == store.my_id();
            let permissions = store.permissions_in(channel);
            let can_delete = own || permissions.contains(Permissions::MANAGE_MESSAGES);
            let can_pin = permissions.contains(Permissions::PIN_MESSAGES)
                || permissions.contains(Permissions::MANAGE_MESSAGES)
                || guild.is_none();
            let pinned = message.pinned;
            let editable = own && message.kind.is_regular();
            let developer = AppSettings::get(cx).developer_mode;

            let action =
                |label: &'static str,
                 icon: IconName,
                 f: fn(&mut Self, &mut Window, &mut Context<Self>, Snowflake)| {
                    let this = this.clone();
                    icon_menu_item(label, icon).on_click(move |_, window, cx| {
                        this.update(cx, |view, cx| f(view, window, cx, id)).ok();
                    })
                };
            let session_action = |item: PopupMenuItem, f: SessionAction| {
                let this = this.clone();
                item.on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| view.session.update(cx, |s, cx| f(s, cx)))
                        .ok();
                })
            };
            // Discord's row of the four emoji used most lately, to react
            // with in one click.
            let quick: Vec<_> = AppSettings::get(cx)
                .frequent_emoji
                .iter()
                .take(4)
                .cloned()
                .collect();
            let can_react = permissions.contains(Permissions::ADD_REACTIONS) || guild.is_none();
            let menu = if can_react && !quick.is_empty() {
                let react = this.clone();
                menu.item(PopupMenuItem::element(move |_, _| {
                    let palette = palette();
                    div()
                        .flex()
                        .gap_2()
                        .py_1()
                        .children(quick.iter().map(|emoji| {
                            let face: AnyElement = match emoji.url(64) {
                                Some(url) => {
                                    crate::ui::media::media(url).size_6().into_any_element()
                                }
                                None => div()
                                    .font_family(EMOJI_FONT)
                                    .text_size(px(22.))
                                    .child(emoji.name.clone().unwrap_or_default())
                                    .into_any_element(),
                            };
                            let (react, emoji) = (react.clone(), emoji.clone());
                            div()
                                .id(ElementId::Name(
                                    format!("menu-quick-{}", emoji.reaction_key()).into(),
                                ))
                                .size(px(40.))
                                .rounded(px(8.))
                                .bg(palette.chip.opacity(0.5))
                                .hover(|s| s.bg(palette.chip))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(face)
                                .on_click(move |_, window, cx| {
                                    let emoji = emoji.clone();
                                    react
                                        .update(cx, |view, cx| {
                                            AppSettings::update(cx, |s| s.note_emoji(&emoji));
                                            let channel = view.channel;
                                            view.session.update(cx, |s, cx| {
                                                s.toggle_reaction(channel, id, emoji, false, cx);
                                            });
                                        })
                                        .ok();
                                    window.refresh();
                                })
                        }))
                }))
                .separator()
            } else {
                menu
            };
            // In Discord's order: reacting, then answering, then the rest,
            // with the destructive actions last and in red.
            let mut menu = menu
                .item(action(
                    "Add Reaction",
                    IconName::FaceSlightlySmilingPlus,
                    |view, window, cx, id| view.open_picker(PickerTarget::React(id), window, cx),
                ))
                .item(action(
                    "Add Super Reaction",
                    IconName::Sparkles,
                    |view, window, cx, id| {
                        view.open_picker(PickerTarget::SuperReact(id), window, cx);
                    },
                ));
            if !message.reactions.is_empty() {
                menu = menu.item(action(
                    "View Reactions",
                    IconName::Users,
                    |view, window, cx, id| {
                        let channel = view.channel;
                        let first = view
                            .session
                            .read(cx)
                            .store
                            .messages(channel)
                            .and_then(|m| m.find(id))
                            .and_then(|m| m.reactions.first())
                            .map(|r| (r.emoji.clone(), r.count_details.burst == r.count));
                        if let Some((emoji, burst)) = first {
                            super::reactions::open_reactors(
                                view.session.clone(),
                                (channel, id),
                                emoji,
                                burst,
                                window,
                                cx,
                            );
                        }
                    },
                ));
            }
            menu = menu.separator();
            if editable {
                menu = menu.item(action(
                    "Edit Message",
                    IconName::Pencil,
                    |view, window, cx, id| {
                        view.start_edit(id, window, cx);
                    },
                ));
            }
            menu = menu
                .item(action("Reply", IconName::Reply, |view, window, cx, id| {
                    view.start_reply(id, window, cx);
                }))
                .item(action(
                    "Forward",
                    IconName::Forward,
                    |view, window, cx, id| {
                        let (session, channel) = (view.session.clone(), view.channel);
                        super::forward::open_forward(session, channel, id, window, cx);
                    },
                ));
            let threads_allowed = permissions.contains(Permissions::CREATE_PUBLIC_THREADS)
                && store.channels.get(&channel).is_some_and(|c| {
                    matches!(
                        c.kind,
                        ChannelType::GuildText | ChannelType::GuildAnnouncement
                    )
                });
            if threads_allowed && message.thread.is_none() {
                menu = menu.item(action(
                    "Create Thread",
                    IconName::MessageSquareText,
                    |view, window, cx, id| view.open_create_thread(id, window, cx),
                ));
            }
            menu =
                menu.separator()
                    .item(copy_icon_item("Copy Text", IconName::Copy, content.clone()));
            let announcement = store
                .channels
                .get(&channel)
                .is_some_and(|c| c.kind == ChannelType::GuildAnnouncement);
            let published = message.flags & Message::FLAG_CROSSPOSTED != 0;
            let may_publish = (own && permissions.contains(Permissions::SEND_MESSAGES))
                || permissions.contains(Permissions::MANAGE_MESSAGES);
            if announcement && !published && message.kind.is_regular() && may_publish {
                menu = menu.item(action("Publish", IconName::Megaphone, |view, _, cx, id| {
                    let channel = view.channel;
                    view.session.update(cx, |s, cx| s.publish(channel, id, cx));
                }));
            }
            if can_pin {
                let label = if pinned {
                    "Unpin Message"
                } else {
                    "Pin Message"
                };
                menu = menu.item(session_action(
                    icon_menu_item(label, IconName::Pin),
                    Box::new(move |s, cx| s.set_pinned(channel, id, !pinned, cx)),
                ));
            }
            let saved = store.saved_messages.contains(&id);
            menu = menu
                .item(session_action(
                    icon_menu_item(
                        if saved {
                            "Remove Bookmark"
                        } else {
                            "Bookmark Message"
                        },
                        IconName::Bookmark,
                    ),
                    Box::new(move |s, cx| s.set_saved(channel, id, !saved, cx)),
                ))
                .item(session_action(
                    icon_menu_item("Mark Unread", IconName::MailOpen),
                    Box::new(move |s, cx| s.mark_unread(channel, id, cx)),
                ))
                .item(copy_icon_item("Copy Message Link", IconName::Link, link))
                .item({
                    let spoken = crate::tts::utterance(
                        &store.display_name(guild, message.author.id),
                        &content,
                    );
                    icon_menu_item("Speak Message", IconName::Volume2).on_click(
                        move |_, window, cx| {
                            if crate::tts::available() {
                                crate::tts::speak(&spoken);
                            } else {
                                window.push_notification(crate::tts::MISSING, cx);
                            }
                        },
                    )
                });
            if developer {
                menu = menu.item(copy_icon_item(
                    "Copy Message ID",
                    IconName::Copy,
                    id.to_string(),
                ));
            }
            if !own || can_delete {
                menu = menu.separator();
            }
            if !own {
                let this = this.clone();
                menu = menu.item(
                    danger_menu_item("Report Message", Some(IconName::Flag)).on_click(
                        move |_, window, cx| {
                            this.update(cx, |view, cx| {
                                let reported = crate::ui::dialogs::report::Reported::Message {
                                    channel: view.channel,
                                    message: id,
                                };
                                crate::ui::dialogs::report::open(
                                    view.session.clone(),
                                    reported,
                                    window,
                                    cx,
                                );
                            })
                            .ok();
                        },
                    ),
                );
            }
            if can_delete {
                let this = this.clone();
                menu = menu.item(
                    danger_menu_item("Delete Message", Some(IconName::Trash)).on_click(
                        move |_, window, cx| {
                            this.update(cx, |view, cx| view.confirm_delete(id, window, cx))
                                .ok();
                        },
                    ),
                );
            }
            menu
        }
    }

    /// Asks for a name, suggesting one from the message, then starts a
    /// thread on it and opens the thread.
    fn open_create_thread(
        &mut self,
        message: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = self
            .store(cx)
            .messages(self.channel)
            .and_then(|m| m.find(message))
            .map_or_default(|m| m.content.clone());
        let suggested = crabcord_api::threads::default_name(&content);
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Thread name")
                .default_value(suggested)
        });
        name.read(cx).focus_handle(cx).focus(window, cx);
        let (session, channel, this) = (self.session.clone(), self.channel, cx.weak_entity());
        window.open_dialog(cx, move |dialog, _, _| {
            let (session, name, this) = (session.clone(), name.clone(), this.clone());
            dialog
                .w(px(420.))
                .title("Create Thread")
                .child(Input::new(&name))
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("thread-cancel")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("thread-create")
                                .primary()
                                .label("Create")
                                .on_click(move |_, window, cx| {
                                    let name = name.read(cx).value().trim().to_owned();
                                    if name.is_empty() {
                                        return;
                                    }
                                    let this = this.clone();
                                    session.update(cx, |s, cx| {
                                        s.start_thread(
                                            channel,
                                            message,
                                            name,
                                            move |thread, cx| {
                                                this.update(cx, |_, cx| {
                                                    cx.emit(ChatEvent::OpenChannel(thread));
                                                })
                                                .ok();
                                            },
                                            cx,
                                        );
                                    });
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    pub(super) fn confirm_delete(
        &mut self,
        message: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let channel = self.channel;
        let session = self.session.clone();
        crate::ui::confirm_danger(
            "Delete Message",
            "Are you sure you want to delete this message?",
            "Delete",
            move |cx| {
                session.update(cx, |session, cx| {
                    session.delete_message(channel, message, cx);
                });
            },
            window,
            cx,
        );
    }
}

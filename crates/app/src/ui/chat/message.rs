//! One message: its author, body, reply and forward previews, reactions,
//! toolbar and menu.

use std::rc::Rc;

use chrono::{DateTime, Local, Utc};
use crabcord_api::models::invite_codes;
use crabcord_api::models::{
    Attachment, ChannelType, Message, MessageType, Reaction, SnapshotMessage,
};
use crabcord_api::{Permissions, Snowflake};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::Deserialize as _;

use super::attachments::{render_attachments, render_sticker, video_poster};
use super::composer::PickerTarget;
use super::{ChatEvent, ChatView};
use crate::settings::AppSettings;
use crate::theme::{EMOJI_FONT, palette};
use crate::ui::avatar::avatar;
use crate::ui::markdown::{LinkTarget, MarkdownContext, OnLink, render_markdown};
use crate::ui::menus::copy_item;
use crate::ui::{author_tag, tip};
use components::{ComponentActions, render_components};
use embeds::render_embed;
use invites::render_invite;
use poll::{PollActions, render_poll};

mod components;
mod embeds;
mod forward;
mod invites;
pub mod poll;
mod reactions;

impl ChatView {
    /// Starts loading previews for the invites a message links to, once
    /// per version of the message.
    pub(super) fn fetch_invites(&mut self, id: Snowflake, cx: &mut Context<Self>) {
        let store = self.store(cx);
        let Some(message) = store.messages(self.channel).and_then(|c| c.find(id)) else {
            return;
        };
        if !self.invites_checked.insert((id, message.edited_timestamp)) {
            return;
        }
        let codes: Vec<String> = invite_codes(&message.content)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if codes.is_empty() {
            return;
        }
        self.session.update(cx, |session, cx| {
            for code in codes {
                session.fetch_invite(&code, cx);
            }
        });
    }

    pub(super) fn render_message(
        &self,
        store: &Store,
        message: &Message,
        grouped: bool,
        pending: bool,
        failed: bool,
        cx: &Context<Self>,
    ) -> Div {
        let palette = palette();
        let guild = message
            .guild_id
            .or_else(|| store.channels.get(&self.channel).and_then(|c| c.guild_id));
        let author_id = message.author.id;
        let me = store.my_id();
        let mentioned = author_id != me && (message.mentions_user(me) || message.mention_everyone);
        let highlighted = self.reply_to == Some(message.id) || self.editing == Some(message.id);
        let hovered = !pending && self.hovered == Some(message.id);

        let body = self.render_message_body(store, message, guild, pending, failed, cx);
        let settings = AppSettings::get(cx);
        // Compact messages each carry their time and author on one line.
        let compact = settings.compact;
        let grouped = grouped && !compact;
        let row = div()
            .relative()
            .w_full()
            .px_4()
            .py(px(2.))
            .flex()
            .gap_4()
            .text_size(rems(settings.chat_font_size / 16.0))
            .when(!grouped && !compact, |s| s.mt_4())
            .when(compact, |s| s.gap_2())
            .when(mentioned, |s| {
                s.bg(palette.highlight_bg)
                    .border_l_2()
                    .border_color(palette.idle)
            })
            .when(highlighted, |s| s.bg(palette.mention_bg.opacity(0.4)))
            .when(hovered, |s| {
                s.bg(palette.hover.opacity(0.5))
                    .child(self.render_toolbar(store, message, cx))
            });

        if grouped {
            // Follow-ups show their time in the gutter on hover.
            let time = hovered.then(|| {
                message
                    .timestamp
                    .with_timezone(&Local)
                    .format(crate::settings::time_format(false))
                    .to_string()
            });
            return row
                .child(
                    div()
                        .w(px(40.))
                        .flex_none()
                        .pt(px(4.))
                        .text_size(px(10.))
                        .text_color(palette.text_faint)
                        .whitespace_nowrap()
                        .children(time),
                )
                .child(body);
        }

        let reply = match message.referenced_message.as_deref() {
            Some(reply) => Some(
                self.render_reply_preview(store, guild, reply, cx)
                    .into_any_element(),
            ),
            None if message.kind == MessageType::Reply => Some(
                reply_line()
                    .italic()
                    .child("Original message was deleted")
                    .into_any_element(),
            ),
            None => interaction_line(store, guild, message).map(IntoElement::into_any_element),
        };
        if compact {
            let time = message
                .timestamp
                .with_timezone(&Local)
                .format(crate::settings::time_format(false))
                .to_string();
            let header = self.render_author_header(store, message, guild, cx);
            return div()
                .w_full()
                .flex()
                .flex_col()
                .when_some(reply, |s, reply| s.child(reply))
                .child(
                    row.child(
                        div()
                            .w(px(56.))
                            .flex_none()
                            .pt(px(3.))
                            .text_xs()
                            .text_color(palette.text_faint)
                            .whitespace_nowrap()
                            .child(time),
                    )
                    .child(div().flex_none().child(header))
                    .child(div().flex_1().min_w_0().child(body)),
                );
        }
        let avatar_button = div()
            .id(ElementId::Name(format!("avatar-{}", message.id).into()))
            .flex_none()
            .cursor_pointer()
            .child(crate::ui::avatar::decorated_avatar(
                // Animated avatars play while the message is hovered.
                if hovered && crate::settings::animate_avatars() {
                    message.author.animated_avatar_url(80)
                } else {
                    message.author.avatar_url(80)
                },
                px(40.),
                None,
                palette.chat,
                message.author.avatar_decoration_data.as_ref(),
            ))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenProfile(author_id))))
            .context_menu(self.author_menu(author_id, guild, cx));
        let header = self.render_author_header(store, message, guild, cx);

        div()
            .w_full()
            .flex()
            .flex_col()
            .when_some(reply, |s, reply| s.child(reply))
            .child(
                row.child(avatar_button).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(header)
                        .child(body),
                ),
            )
    }

    /// The menu for a message's author: the same one the member list has.
    fn author_menu(
        &self,
        author: Snowflake,
        guild: Option<Snowflake>,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        let on_profile: crate::ui::members::OnUser = Rc::new({
            let this = this.clone();
            move |user, _, cx| {
                this.update(cx, |_, cx| cx.emit(ChatEvent::OpenProfile(user)))
                    .ok();
            }
        });
        let on_message: crate::ui::members::OnUser = Rc::new({
            let session = self.session.clone();
            move |user, _, cx| {
                let this = this.clone();
                session.update(cx, |s, cx| {
                    s.open_dm(user, cx, move |dm, cx| {
                        this.update(cx, |_, cx| cx.emit(ChatEvent::OpenChannel(dm)))
                            .ok();
                    });
                });
            }
        });
        let menu = crate::ui::menus::user_menu(self.session.clone(), guild, on_profile, on_message);
        move |popup, window, cx| menu(popup, author, window, cx)
    }

    /// The author name, bot badge and timestamp above an ungrouped message.
    fn render_author_header(
        &self,
        store: &Store,
        message: &Message,
        guild: Option<Snowflake>,
        cx: &Context<Self>,
    ) -> Div {
        let palette = palette();
        let author_id = message.author.id;
        let name_color = guild
            .filter(|_| crate::settings::role_colors())
            .and_then(|g| store.member_color(g, author_id))
            .map_or(palette.text, crate::theme::hex);
        let name = store.author_name(message);
        div()
            .flex()
            .items_baseline()
            .gap_2()
            .child(
                div()
                    .id(ElementId::Name(format!("name-{}", message.id).into()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(name_color)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(name)
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenProfile(author_id))),
                    )
                    .context_menu(self.author_menu(author_id, guild, cx)),
            )
            .children(author_tag(&message.author))
            .when(!AppSettings::get(cx).compact, |s| {
                s.child({
                    let full = message
                        .timestamp
                        .with_timezone(&Local)
                        .format(&format!(
                            "%A, %B %-d, %Y at {}",
                            crate::settings::time_format(false)
                        ))
                        .to_string();
                    div()
                        .id(ElementId::Name(format!("time-{}", message.id).into()))
                        .text_xs()
                        .text_color(palette.text_faint)
                        .tooltip(move |window, cx| {
                            component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                        })
                        .child(format_timestamp(message.timestamp))
                })
            })
    }

    /// Using a message's buttons and menus.
    fn component_actions(&self, message: Snowflake, cx: &Context<Self>) -> ComponentActions {
        let view = cx.weak_entity();
        ComponentActions {
            session: self.session.clone(),
            channel: self.channel,
            message,
            picks: self.menu_picks.get(&message).cloned().unwrap_or_default(),
            on_pick: Rc::new(move |menu, values, _, cx| {
                view.update(cx, |this, cx| {
                    let picks = this.menu_picks.entry(message).or_default();
                    Rc::make_mut(picks).insert(menu, values);
                    this.invalidate_rows(cx);
                })
                .ok();
            }),
        }
    }

    /// Picking, voting and showing results on a message's poll.
    fn poll_actions(&self, message: &Message, cx: &Context<Self>) -> PollActions {
        let id = message.id;
        let multiselect = message
            .poll
            .as_ref()
            .and_then(|p| p["allow_multiselect"].as_bool())
            .unwrap_or(false);
        let view = cx.weak_entity();
        let on_pick = {
            let view = view.clone();
            Rc::new(move |answer: u64, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    let picks = this.poll_picks.entry(id).or_default();
                    if let Some(index) = picks.iter().position(|a| *a == answer) {
                        picks.remove(index);
                    } else if multiselect {
                        picks.push(answer);
                    } else {
                        *picks = vec![answer];
                    }
                    this.invalidate_rows(cx);
                })
                .ok();
            }) as poll::OnPick
        };
        let on_vote = {
            let view = view.clone();
            Rc::new(move |answers: Vec<u64>, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    this.poll_picks.remove(&id);
                    this.poll_results.remove(&id);
                    let channel = this.channel;
                    this.session
                        .update(cx, |s, cx| s.vote_poll(channel, id, answers, cx));
                    this.invalidate_rows(cx);
                })
                .ok();
            }) as poll::OnVote
        };
        let on_show_results = Rc::new(move |shown: bool, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                if shown {
                    this.poll_results.insert(id);
                } else {
                    this.poll_results.remove(&id);
                }
                this.invalidate_rows(cx);
            })
            .ok();
        }) as poll::OnShowResults;
        PollActions {
            message: id,
            picked: self.poll_picks.get(&id).cloned().unwrap_or_default(),
            results_shown: self.poll_results.contains(&id),
            on_pick,
            on_vote,
            on_show_results,
        }
    }

    fn render_message_body(
        &self,
        store: &Store,
        message: &Message,
        guild: Option<Snowflake>,
        pending: bool,
        failed: bool,
        cx: &Context<Self>,
    ) -> Div {
        let palette = palette();
        let channel = self.channel;
        let markdown = MarkdownContext {
            store,
            guild,
            id: format!("msg-{}", message.id).into(),
            spoilers_revealed: self.revealed_spoilers.contains(&message.id),
            on_link: self.link_handler(message.id, cx),
        };
        let text_color = if failed {
            palette.danger
        } else if pending {
            palette.text_faint
        } else {
            palette.text
        };

        // Super reactions get a pill of their own beside the normal one.
        let pills = message.reactions.iter().flat_map(|reaction| {
            let details = &reaction.count_details;
            let normal = if details.burst + details.normal == 0 {
                reaction.count
            } else {
                details.normal
            };
            [(true, details.burst), (false, normal)]
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(move |(burst, count)| (reaction, burst, count))
        });
        let reactions = pills.map(|(reaction, burst, count)| {
            let emoji = reaction.emoji.clone();
            let viewed = emoji.clone();
            let message_id = message.id;
            render_reaction(reaction, burst, count)
                .id(ElementId::Name(
                    format!("reaction-{message_id}-{}-{burst}", emoji.reaction_key()).into(),
                ))
                .cursor_pointer()
                .tooltip({
                    let name = match (emoji.id, emoji.name.clone()) {
                        (Some(_), Some(name)) => format!(":{name}:"),
                        (_, name) => name.unwrap_or_default(),
                    };
                    move |window, cx| {
                        component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    let emoji = emoji.clone();
                    this.session.update(cx, |session, cx| {
                        session.toggle_reaction(channel, message_id, emoji, burst, cx);
                    });
                }))
                .context_menu({
                    let (session, emoji) = (self.session.clone(), viewed);
                    move |menu, _, _| {
                        let (session, emoji) = (session.clone(), emoji.clone());
                        menu.item(PopupMenuItem::new("View Reactions").on_click(
                            move |_, window, cx| {
                                reactions::open_reactors(
                                    session.clone(),
                                    (channel, message_id),
                                    emoji.clone(),
                                    burst,
                                    window,
                                    cx,
                                );
                            },
                        ))
                    }
                })
        });

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .when(!message.kind.is_regular(), |s| {
                s.child(
                    div()
                        .text_color(palette.text_muted)
                        .italic()
                        .child(system_text(store, message)),
                )
            })
            .when(
                message.kind.is_regular() && !message.content.is_empty(),
                |s| {
                    s.child(
                        div()
                            .text_color(text_color)
                            .child(render_markdown(&message.content, &markdown, cx))
                            .when_some(message.edited_timestamp, |s, _| {
                                s.child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_faint)
                                        .child("(edited)"),
                                )
                            }),
                    )
                },
            )
            .children(
                message
                    .message_snapshots
                    .iter()
                    .map(|snapshot| render_forward(&snapshot.message, &markdown, cx)),
            )
            .children(
                message
                    .poll
                    .as_ref()
                    .and_then(|poll| render_poll(poll, Some(self.poll_actions(message, cx)))),
            )
            .map(|s| match self.voice_message(message, cx) {
                Some(player) => s.child(player),
                None => {
                    let (audio, other): (Vec<&Attachment>, Vec<&Attachment>) =
                        message.attachments.iter().partition(|a| a.is_audio());
                    let inline = crate::settings::inline_media();
                    let (videos, other): (Vec<&Attachment>, Vec<&Attachment>) =
                        other.into_iter().partition(|a| {
                            inline && a.is_playable_video() && video_poster(a).is_some()
                        });
                    s.children(render_attachments(other.iter().copied()))
                        .children(videos.into_iter().map(|a| self.video_player(a, cx)))
                        .children(audio.into_iter().map(|a| self.audio_player(a.clone(), cx)))
                }
            })
            .children(message.sticker_items.iter().map(render_sticker))
            .when(
                message.flags & Message::FLAG_SUPPRESS_EMBEDS == 0
                    && crate::settings::show_embeds(),
                |s| {
                    s.children(
                        message
                            .embeds
                            .iter()
                            .enumerate()
                            .map(|(index, embed)| render_embed(embed, index, &markdown, cx)),
                    )
                },
            )
            .children(render_components(
                &message.components,
                &markdown,
                Some(&self.component_actions(message.id, cx)),
                cx,
            ))
            .when(self.session.read(cx).interaction_failed(message.id), |s| {
                s.child(
                    div()
                        .text_sm()
                        .text_color(palette.danger)
                        .child("This interaction failed"),
                )
            })
            .children(
                invite_codes(&message.content)
                    .into_iter()
                    .filter_map(|code| {
                        let preview = self.session.read(cx).invite(code)?;
                        render_invite(store, preview, cx)
                    }),
            )
            .when(!message.reactions.is_empty(), |s| {
                s.child(div().flex().flex_wrap().gap_1().children(reactions))
            })
    }

    /// The action buttons that appear when hovering a message.
    fn render_toolbar(
        &self,
        store: &Store,
        message: &Message,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let channel = self.channel;
        let id = message.id;
        let own = message.author.id == store.my_id();
        let permissions = store.permissions_in(channel);
        let can_delete = own || permissions.contains(Permissions::MANAGE_MESSAGES);
        let can_react = permissions.contains(Permissions::ADD_REACTIONS);
        let can_reply =
            permissions.contains(Permissions::SEND_MESSAGES) && message.kind.is_regular();
        let can_edit = own && message.kind.is_regular();

        let button = |name: &'static str, icon: IconName| {
            div()
                .id(ElementId::Name(format!("{name}-{id}").into()))
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .cursor_pointer()
                .text_color(palette.text_muted)
                .hover(|s| s.bg(palette.hover).text_color(palette.text))
                .child(Icon::new(icon).size_5())
        };

        div()
            .absolute()
            .top(-px(14.))
            .right_4()
            .flex()
            .gap_0p5()
            .p_0p5()
            .rounded_md()
            .bg(palette.sidebar)
            .border_1()
            .border_color(palette.divider)
            .when(can_react, |s| {
                s.child(
                    button("react", IconName::FaceSlightlySmilingPlus)
                        .tooltip(tip("Add Reaction"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_picker(PickerTarget::React(id), window, cx);
                        })),
                )
            })
            .when(can_reply, |s| {
                s.child(
                    button("reply", IconName::Reply)
                        .tooltip(tip("Reply"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_reply(id, window, cx);
                        })),
                )
            })
            .when(can_edit, |s| {
                s.child(
                    button("edit", IconName::Pencil)
                        .tooltip(tip("Edit"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_edit(id, window, cx);
                        })),
                )
            })
            .when(can_delete, |s| {
                s.child(
                    button("delete", IconName::Trash)
                        .tooltip(tip("Delete"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_delete(id, window, cx);
                        })),
                )
            })
            // Everything else from the right-click menu.
            .child(
                Button::new(SharedString::from(format!("more-{id}")))
                    .ghost()
                    .icon(Icon::new(IconName::Ellipsis).size_5())
                    .tooltip("More")
                    .dropdown_menu_with_anchor(Anchor::TopRight, self.message_menu(id, cx)),
            )
    }

    fn render_reply_preview(
        &self,
        store: &Store,
        guild: Option<Snowflake>,
        reply: &Message,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let channel = self.channel;
        let target = reply.id;
        if store.is_blocked(reply.author.id) {
            return reply_line()
                .id(ElementId::Name(format!("reply-{target}").into()))
                .italic()
                .child("Blocked message");
        }
        let name_color = guild
            .filter(|_| crate::settings::role_colors())
            .and_then(|g| store.member_color(g, reply.author.id))
            .map_or(palette.text, crate::theme::hex);
        let text = crabcord_markdown::plain_text(&reply.content);
        let snippet: String = text
            .lines()
            .next()
            .unwrap_or("Click to see attachment")
            .chars()
            .take(120)
            .collect();
        reply_line()
            .id(ElementId::Name(format!("reply-{target}").into()))
            .cursor_pointer()
            .hover(|s| s.text_color(palette.text))
            .child(avatar(reply.author.avatar_url(80), px(16.), None))
            .child(
                div()
                    .text_color(name_color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(store.author_name(reply)),
            )
            .child(div().truncate().child(snippet))
            .on_click(cx.listener(move |this, _, _, cx| this.jump_to(channel, target, cx)))
    }

    /// Builds the right-click menu for a message.
    /// Built when the menu opens, so rows don't work it out every frame.
    pub(super) fn message_menu(
        &self,
        id: Snowflake,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        move |menu, _, cx| {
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
                 f: fn(&mut Self, &mut Window, &mut Context<Self>, Snowflake)| {
                    let this = this.clone();
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        this.update(cx, |view, cx| f(view, window, cx, id)).ok();
                    })
                };
            let mut menu = menu
                .item(action("Add Reaction", |view, window, cx, id| {
                    view.open_picker(PickerTarget::React(id), window, cx);
                }))
                .item(action("Add Super Reaction", |view, window, cx, id| {
                    view.open_picker(PickerTarget::SuperReact(id), window, cx);
                }))
                .item(action("Reply", |view, window, cx, id| {
                    view.start_reply(id, window, cx);
                }))
                .item(action("Forward", |view, window, cx, id| {
                    let (session, channel) = (view.session.clone(), view.channel);
                    forward::open_forward(session, channel, id, window, cx);
                }));
            let threads_allowed = permissions.contains(Permissions::CREATE_PUBLIC_THREADS)
                && store.channels.get(&channel).is_some_and(|c| {
                    matches!(
                        c.kind,
                        ChannelType::GuildText | ChannelType::GuildAnnouncement
                    )
                });
            if threads_allowed && message.thread.is_none() {
                menu = menu.item(action("Create Thread", |view, window, cx, id| {
                    view.open_create_thread(id, window, cx);
                }));
            }
            if editable {
                menu = menu.item(action("Edit Message", |view, window, cx, id| {
                    view.start_edit(id, window, cx);
                }));
            }
            let announcement = store
                .channels
                .get(&channel)
                .is_some_and(|c| c.kind == ChannelType::GuildAnnouncement);
            let published = message.flags & Message::FLAG_CROSSPOSTED != 0;
            let may_publish = (own && permissions.contains(Permissions::SEND_MESSAGES))
                || permissions.contains(Permissions::MANAGE_MESSAGES);
            if announcement && !published && message.kind.is_regular() && may_publish {
                menu = menu.item(action("Publish", |view, _, cx, id| {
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
                let this = this.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| {
                        view.session
                            .update(cx, |s, cx| s.set_pinned(channel, id, !pinned, cx));
                    })
                    .ok();
                }));
            }
            let saved = store.saved_messages.contains(&id);
            let this_saved = this.clone();
            menu = menu.item(
                PopupMenuItem::new(if saved {
                    "Remove from Saved"
                } else {
                    "Save Message"
                })
                .on_click(move |_, _, cx| {
                    this_saved
                        .update(cx, |view, cx| {
                            view.session
                                .update(cx, |s, cx| s.set_saved(channel, id, !saved, cx));
                        })
                        .ok();
                }),
            );
            menu = menu
                .item(action("Mark Unread", |view, _, cx, id| {
                    let channel = view.channel;
                    view.session
                        .update(cx, |s, cx| s.mark_unread(channel, id, cx));
                }))
                .item({
                    let spoken = crate::tts::utterance(
                        &store.display_name(guild, message.author.id),
                        &content,
                    );
                    PopupMenuItem::new("Speak Message").on_click(move |_, window, cx| {
                        if crate::tts::available() {
                            crate::tts::speak(&spoken);
                        } else {
                            window.push_notification(crate::tts::MISSING, cx);
                        }
                    })
                })
                .separator()
                .item(copy_item("Copy Text", content))
                .item(copy_item("Copy Message Link", link));
            if developer {
                menu = menu.item(copy_item("Copy Message ID", id.to_string()));
            }
            if !own {
                menu = menu.item(action("Report Message", |view, window, cx, id| {
                    let reported = crate::ui::dialogs::report::Reported::Message {
                        channel: view.channel,
                        message: id,
                    };
                    crate::ui::dialogs::report::open(view.session.clone(), reported, window, cx);
                }));
            }
            if can_delete {
                menu = menu
                    .separator()
                    .item(action("Delete Message", |view, window, cx, id| {
                        view.confirm_delete(id, window, cx);
                    }));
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

    fn link_handler(&self, message: Snowflake, cx: &Context<Self>) -> OnLink {
        let this = cx.weak_entity();
        Rc::new(move |target, window, cx| match target {
            LinkTarget::Url(url) => cx.open_url(&url),
            LinkTarget::MaskedUrl(url) => crate::ui::links::open_masked(url, window, cx),
            LinkTarget::RevealSpoilers => {
                this.update(cx, |this, cx| {
                    this.revealed_spoilers.insert(message);
                    this.invalidate_rows(cx);
                })
                .ok();
            }
            LinkTarget::Channel(channel) => {
                this.update(cx, |_, cx| cx.emit(ChatEvent::OpenChannel(channel)))
                    .ok();
            }
            LinkTarget::User(user) => {
                this.update(cx, |_, cx| cx.emit(ChatEvent::OpenProfile(user)))
                    .ok();
            }
            LinkTarget::Message { channel, message } => {
                this.update(cx, |_, cx| cx.emit(ChatEvent::Jump { channel, message }))
                    .ok();
            }
        })
    }

    fn confirm_delete(&mut self, message: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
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

/// The line above a message that quotes what it replies to, with the spine
/// linking it to the avatar below.
fn reply_line() -> Div {
    let palette = palette();
    div()
        .relative()
        .mt_4()
        .pl(px(72.))
        .pr_4()
        .flex()
        .items_center()
        .gap_1()
        .text_sm()
        .text_color(palette.text_muted)
        .child(
            div()
                .absolute()
                .left(px(36.))
                .top(px(10.))
                .w(px(30.))
                .h(px(14.))
                .border_l_2()
                .border_t_2()
                .rounded_tl(px(6.))
                .border_color(palette.text_faint.opacity(0.5)),
        )
}

/// "Name used /command" above a bot's response to a slash command.
fn interaction_line(store: &Store, guild: Option<Snowflake>, message: &Message) -> Option<Div> {
    let palette = palette();
    let interaction = message.interaction_metadata.as_ref()?;
    let user = crabcord_api::models::User::deserialize(interaction.get("user")?).ok()?;
    let name = guild
        .and_then(|g| store.member(g, user.id))
        .and_then(|m| m.nick.clone())
        .unwrap_or_else(|| user.display_name().to_owned());
    let name_color = guild
        .filter(|_| crate::settings::role_colors())
        .and_then(|g| store.member_color(g, user.id))
        .map_or(palette.text, crate::theme::hex);
    let command = interaction
        .get("name")
        .and_then(|n| n.as_str())
        .map(|command| format!("/{command}"));
    Some(
        reply_line()
            .child(avatar(user.avatar_url(80), px(16.), None))
            .child(
                div()
                    .text_color(name_color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(match command {
                Some(command) => div()
                    .flex()
                    .gap_1()
                    .child("used")
                    .child(div().text_color(palette.link).child(command)),
                None => div().child("used a command"),
            }),
    )
}

pub fn format_timestamp(timestamp: DateTime<Utc>) -> String {
    let local = timestamp.with_timezone(&Local);
    let today = Local::now().date_naive();
    let date = local.date_naive();
    let time = local.format(crate::settings::time_format(false));
    if date == today {
        format!("Today at {time}")
    } else if today.pred_opt() == Some(date) {
        format!("Yesterday at {time}")
    } else {
        let date = local.format("%-m/%-d/%y");
        format!("{date}, {time}")
    }
}

/// A forwarded message: a copy of another message's content under a
/// "Forwarded" label.
pub(crate) fn render_forward(
    message: &SnapshotMessage,
    markdown: &MarkdownContext,
    cx: &App,
) -> Div {
    let palette = palette();
    div()
        .flex()
        .gap_3()
        .child(
            div()
                .flex_none()
                .w(px(4.))
                .rounded_full()
                .bg(palette.divider),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .italic()
                        .text_color(palette.text_muted)
                        .child(Icon::new(IconName::Forward).size_4())
                        .child("Forwarded"),
                )
                .when(!message.content.is_empty(), |s| {
                    s.child(render_markdown(&message.content, markdown, cx))
                })
                .children(render_attachments(message.attachments.iter()))
                .children(message.sticker_items.iter().map(render_sticker))
                .children(
                    message
                        .embeds
                        .iter()
                        .enumerate()
                        .map(|(index, embed)| render_embed(embed, 100 + index, markdown, cx)),
                )
                .when_some(message.timestamp, |s, timestamp| {
                    s.child(
                        div()
                            .text_xs()
                            .text_color(palette.text_faint)
                            .child(format_timestamp(timestamp)),
                    )
                }),
        )
}

/// A reaction pill: normal, or a super reaction outlined in its colour.
fn render_reaction(reaction: &Reaction, burst: bool, count: u32) -> Div {
    let palette = palette();
    let mine = if burst {
        reaction.me_burst
    } else {
        reaction.me
    };
    let glow = reaction
        .burst_colors
        .first()
        .and_then(|c| u32::from_str_radix(c.trim_start_matches('#'), 16).ok())
        .map_or(palette.accent, crate::theme::hex);
    let emoji: AnyElement = match reaction.emoji.url(64) {
        Some(url) => crate::ui::media::media(url)
            .size(px(16.))
            .into_any_element(),
        None => div()
            .font_family(EMOJI_FONT)
            .child(reaction.emoji.name.clone().unwrap_or_default())
            .into_any_element(),
    };
    div()
        .h(px(24.))
        .px_1p5()
        .rounded_md()
        .flex()
        .items_center()
        .gap_1()
        .bg(if mine {
            palette.mention_bg
        } else {
            palette.input
        })
        .border_1()
        .border_color(match (burst, mine) {
            (true, _) => glow,
            (false, true) => palette.mention_text.opacity(0.5),
            (false, false) => palette.input,
        })
        .text_sm()
        .child(emoji)
        .child(
            div()
                .text_color(palette.text_muted)
                .child(count.to_string()),
        )
}

fn system_text(store: &Store, message: &Message) -> String {
    let author = store.author_name(message);
    match message.kind {
        MessageType::UserJoin => format!("{author} joined the server."),
        MessageType::ChannelPinnedMessage => format!("{author} pinned a message to this channel."),
        MessageType::GuildBoost => format!("{author} boosted the server!"),
        MessageType::GuildBoostTier1
        | MessageType::GuildBoostTier2
        | MessageType::GuildBoostTier3 => {
            format!("{author} boosted the server! The server reached a new level!")
        }
        MessageType::RecipientAdd => format!("{author} added someone to the group."),
        MessageType::RecipientRemove => format!("{author} removed someone from the group."),
        MessageType::Call => format!("{author} started a call."),
        MessageType::ChannelNameChange => {
            format!("{author} changed the channel name: {}", message.content)
        }
        MessageType::ChannelIconChange => format!("{author} changed the channel icon."),
        MessageType::ThreadCreated => format!("{author} started a thread: {}", message.content),
        _ => message.content.clone(),
    }
}

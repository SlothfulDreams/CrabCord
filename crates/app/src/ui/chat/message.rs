//! One message: its author, body, reply and forward previews, reactions,
//! toolbar and menu.

use std::rc::Rc;

use chrono::{DateTime, Local, Utc};
use crabcord_api::models::invite_codes;
use crabcord_api::models::{Attachment, Message, MessageType, Reaction, SnapshotMessage};
use crabcord_api::{Permissions, Snowflake};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu};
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
use crate::ui::menus::menu_item;
use crate::ui::{author_tag, tip};

mod components;
mod embeds;
mod forward;
mod invites;
mod menu;
mod players;
pub mod poll;
mod reactions;

use components::{ComponentActions, render_components};
use embeds::render_embed;
use invites::render_invite;
use poll::{PollActions, render_poll};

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
        // The tint, mention bar and hover toolbar cover the whole message,
        // the line it replies to included.
        let decorate = |s: Div| {
            s.relative()
                .when(mentioned, |s| {
                    s.bg(if hovered {
                        palette.highlight_hover_bg
                    } else {
                        palette.highlight_bg
                    })
                    .border_l_2()
                    .border_color(palette.idle)
                })
                .when(hovered && !mentioned, |s| s.bg(palette.chip))
                .when(highlighted, |s| s.bg(palette.mention_bg.opacity(0.4)))
                .when(hovered, |s| {
                    s.child(self.render_toolbar(store, message, cx))
                })
        };
        let replying = !grouped
            && (message.referenced_message.is_some()
                || message.kind == MessageType::Reply
                || message
                    .interaction_metadata
                    .as_ref()
                    .is_some_and(|i| i.get("user").is_some()));
        if !message.kind.is_regular() {
            return decorate(self.render_system_message(store, message, guild, cx))
                .w_full()
                .when(!grouped, |s| s.mt(px(17.)));
        }
        let row = div()
            .w_full()
            .pl_4()
            .pr_6()
            .pt(if replying { px(0.) } else { px(2.) })
            .pb(px(2.))
            .flex()
            .gap_4()
            .text_size(rems(settings.chat_font_size / 16.0))
            .line_height(relative(1.375))
            .when(compact, |s| s.gap_2());

        if grouped {
            // Follow-ups show their time in the gutter on hover.
            let time = hovered.then(|| {
                message
                    .timestamp
                    .with_timezone(&Local)
                    .format(crate::settings::time_format(false))
                    .to_string()
            });
            return decorate(row)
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
                // Discord marks the name with "@" only when the reply pinged
                // its author.
                self.render_reply_preview(
                    store,
                    guild,
                    reply,
                    message.mentions.iter().any(|u| u.id == reply.author.id),
                    cx,
                )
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
            return decorate(div())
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
            .mt(px(2.))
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

        decorate(div())
            .w_full()
            .mt(px(17.))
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

    /// A system message (a join, a pin, a boost, a thread) as Discord draws
    /// one: an icon in the avatar's place, then a line naming who did it.
    fn render_system_message(
        &self,
        store: &Store,
        message: &Message,
        guild: Option<Snowflake>,
        cx: &Context<Self>,
    ) -> Div {
        let palette = palette();
        let (icon, color) = match message.kind {
            MessageType::UserJoin | MessageType::RecipientAdd => {
                (IconName::ArrowRight, palette.online)
            }
            MessageType::RecipientRemove => (IconName::ArrowLeft, palette.danger),
            MessageType::ChannelPinnedMessage => (IconName::Pin, palette.text_muted),
            MessageType::GuildBoost
            | MessageType::GuildBoostTier1
            | MessageType::GuildBoostTier2
            | MessageType::GuildBoostTier3 => (IconName::Rocket, crate::theme::hex(0xff73fa)),
            MessageType::Call if missed_call(store, message) => (IconName::Phone, palette.danger),
            MessageType::Call => (IconName::Phone, palette.online),
            MessageType::ChannelNameChange | MessageType::ChannelIconChange => {
                (IconName::Pencil, palette.text_muted)
            }
            MessageType::ThreadCreated => (IconName::MessageSquareText, palette.text_muted),
            _ => (IconName::Info, palette.text_muted),
        };
        let author = message.author.id;
        let name_color = guild
            .filter(|_| crate::settings::role_colors())
            .and_then(|g| store.member_color(g, author))
            .map_or(palette.strong, crate::theme::hex);
        let name = store.author_name(message);
        let full = system_text(store, message);
        // The text around the name, which is drawn apart.
        let (before, action) = match full.find(name.as_str()) {
            Some(at) => (full[..at].to_owned(), full[at + name.len()..].to_owned()),
            None => (String::new(), full.clone()),
        };
        let thread = message
            .thread
            .as_deref()
            .filter(|_| message.kind == MessageType::ThreadCreated)
            .map(|t| (t.id, t.name.clone().unwrap_or_default()));
        div()
            .relative()
            .pl(px(72.))
            .pr_6()
            .py(px(2.))
            .line_height(relative(1.375))
            .child(
                div()
                    .absolute()
                    .left(px(28.))
                    .top(px(5.))
                    .child(Icon::new(icon).size_4().text_color(color)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .text_color(palette.text_muted)
                    .when(!before.is_empty(), |s| s.child(before))
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!("system-name-{}", message.id).into(),
                            ))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(name_color)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(name)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(ChatEvent::OpenProfile(author));
                            })),
                    )
                    .child(action)
                    .child(
                        div()
                            .ml_1()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_faint)
                            .child(format_timestamp(message.timestamp)),
                    ),
            )
            .when_some(thread, |s, (id, name)| {
                s.child(
                    div()
                        .id(ElementId::Name(format!("thread-card-{id}").into()))
                        .mt_1()
                        .max_w(px(480.))
                        .px_2()
                        .py_1p5()
                        .rounded(px(4.))
                        .bg(palette.input)
                        .border_1()
                        .border_color(palette.chip)
                        .cursor_pointer()
                        .text_sm()
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.strong)
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.link)
                                        .child("See Thread ›"),
                                ),
                        )
                        .child(
                            div()
                                .text_color(palette.text_muted)
                                .child("There are no recent messages in this thread."),
                        )
                        .on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenChannel(id))),
                        ),
                )
            })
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
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(name_color)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(name)
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(ChatEvent::OpenProfile(author_id))),
                    )
                    .context_menu(self.author_menu(author_id, guild, cx)),
            )
            .children(crate::ui::guild_tag(&message.author))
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
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_faint)
                        .tooltip(move |_, cx| crate::ui::tip_view(full.clone(), cx))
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
                    move |_, cx| crate::ui::tip_view(name.clone(), cx)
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
                        menu.item(menu_item("View Reactions").on_click(move |_, window, cx| {
                            reactions::open_reactors(
                                session.clone(),
                                (channel, message_id),
                                emoji.clone(),
                                burst,
                                window,
                                cx,
                            );
                        }))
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
                            // "(edited)" follows the text, as in Discord,
                            // wrapping under it only when the line is full.
                            .flex()
                            .flex_wrap()
                            .items_baseline()
                            .gap_x_1()
                            .child(
                                // Shrinks to the row, so long text wraps.
                                div().min_w_0().max_w_full().child(render_markdown(
                                    &message.content,
                                    &markdown,
                                    cx,
                                )),
                            )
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
                let can_react = store
                    .permissions_in(channel)
                    .contains(Permissions::ADD_REACTIONS);
                let message_id = message.id;
                // Discord shows it only while the message is hovered, keeping
                // its place so the row doesn't move.
                let hovered = self.hovered == Some(message_id);
                s.child(
                    div()
                        .pt(px(2.))
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(reactions)
                        .when(can_react, |s| {
                            s.child(
                                div()
                                    .id(ElementId::Name(
                                        format!("add-reaction-{message_id}").into(),
                                    ))
                                    .h(px(30.))
                                    .px(px(7.))
                                    .rounded(px(8.))
                                    .when(!hovered, |s| s.invisible())
                                    .flex()
                                    .items_center()
                                    .bg(palette.chip)
                                    .border_1()
                                    .border_color(transparent_black())
                                    .hover(|s| s.border_color(palette.text_faint.opacity(0.4)))
                                    .cursor_pointer()
                                    .text_color(palette.text_subtle)
                                    .child(
                                        Icon::new(IconName::FaceSlightlySmilingPlus).size(px(18.)),
                                    )
                                    .tooltip(tip("Add Reaction"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_picker(
                                            PickerTarget::React(message_id),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        }),
                )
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
        let can_react = permissions.contains(Permissions::ADD_REACTIONS);
        let can_reply =
            permissions.contains(Permissions::SEND_MESSAGES) && message.kind.is_regular();
        let can_edit = own && message.kind.is_regular();

        let button = |name: &'static str, icon: IconName| {
            div()
                .id(ElementId::Name(format!("{name}-{id}").into()))
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(palette.text_subtle)
                .hover(|s| s.bg(palette.chip).text_color(palette.strong))
                .child(Icon::new(icon).size_5())
        };

        div()
            .absolute()
            .top(-px(16.))
            .right(px(14.))
            .flex()
            .p_0p5()
            .rounded(px(8.))
            .bg(palette.input)
            .border_1()
            .border_color(palette.chip)
            .shadow_md()
            .when(can_react, |s| {
                // Discord's quick reactions: the three emoji used most lately.
                let quick: Vec<_> = AppSettings::get(cx)
                    .frequent_emoji
                    .iter()
                    .take(3)
                    .cloned()
                    .collect();
                let any = !quick.is_empty();
                s.children(quick.into_iter().map(|emoji| {
                    let face: AnyElement = match emoji.url(48) {
                        Some(url) => crate::ui::media::media(url).size_5().into_any_element(),
                        None => div()
                            .font_family(EMOJI_FONT)
                            .text_size(px(18.))
                            .child(emoji.name.clone().unwrap_or_default())
                            .into_any_element(),
                    };
                    div()
                        .id(ElementId::Name(
                            format!("quick-{id}-{}", emoji.reaction_key()).into(),
                        ))
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.chip))
                        .child(face)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let (channel, emoji) = (this.channel, emoji.clone());
                            AppSettings::update(cx, |s| s.note_emoji(&emoji));
                            this.session.update(cx, |s, cx| {
                                s.toggle_reaction(channel, id, emoji, false, cx);
                            });
                        }))
                }))
                .when(any, |s| {
                    s.child(div().my_0p5().mx_1().w(px(1.)).h_6().bg(palette.chip))
                })
                .child(
                    button("react", IconName::FaceSlightlySmilingPlus)
                        .tooltip(tip("Add Reaction"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_picker(PickerTarget::React(id), window, cx);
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
            .when(can_reply, |s| {
                s.child(
                    button("reply", IconName::Reply)
                        .tooltip(tip("Reply"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_reply(id, window, cx);
                        })),
                )
            })
            .when(message.kind.is_regular(), |s| {
                s.child(
                    button("forward", IconName::Forward)
                        .tooltip(tip("Forward"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let (session, channel) = (this.session.clone(), this.channel);
                            forward::open_forward(session, channel, id, window, cx);
                        })),
                )
            })
            // Everything else from the right-click menu.
            .child(
                Button::new(SharedString::from(format!("more-{id}")))
                    .ghost()
                    .size(px(28.))
                    .rounded(px(6.))
                    .text_color(palette.text_subtle)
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
        pinged: bool,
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
        let text = crabcord_markdown::plain_text(&named_mentions(store, guild, &reply.content));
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
            .child(avatar(reply.author.avatar_url(80), px(16.), None))
            .child(
                div()
                    .flex_none()
                    .text_color(name_color.opacity(0.64))
                    .font_weight(FontWeight::MEDIUM)
                    .child(if pinged {
                        format!("@{}", store.author_name(reply))
                    } else {
                        store.author_name(reply)
                    }),
            )
            .children(crate::ui::guild_tag(&reply.author).map(|tag| tag.opacity(0.64)))
            .child(
                div()
                    .truncate()
                    .text_color(palette.text)
                    .hover(|s| s.text_color(palette.strong))
                    .child(snippet),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.jump_to(channel, target, cx)))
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
}

/// The line above a message that quotes what it replies to, with the spine
/// linking it to the avatar below.
/// `content` with user, role and channel mentions written out by name, so
/// a one-line preview reads as Discord's does.
fn named_mentions(store: &Store, guild: Option<Snowflake>, content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let Some(end) = tail.find('>') else {
            out.push_str(tail);
            return out;
        };
        let inner = &tail[1..end];
        let named = if let Some(id) = inner.strip_prefix("@&") {
            id.parse().ok().map(Snowflake).and_then(|role| {
                let guild = store.guilds.get(&guild?)?;
                Some(format!("@{}", guild.roles.get(&role)?.name))
            })
        } else if let Some(id) = inner.strip_prefix('@') {
            id.trim_start_matches('!')
                .parse()
                .ok()
                .map(|id| format!("@{}", store.display_name(guild, Snowflake(id))))
        } else if let Some(id) = inner.strip_prefix('#') {
            id.parse().ok().and_then(|id| {
                let name = store.channels.get(&Snowflake(id))?.name.clone()?;
                Some(format!("#{name}"))
            })
        } else {
            None
        };
        match named {
            Some(named) => out.push_str(&named),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

fn reply_line() -> Div {
    let palette = palette();
    div()
        .relative()
        .pt(px(2.))
        .mb_1()
        .pl(px(72.))
        .pr_6()
        .h(px(20.))
        .flex()
        .items_center()
        .gap_1()
        .text_sm()
        .line_height(px(18.))
        .text_color(palette.text_muted)
        .child(
            div()
                .absolute()
                .left(px(35.))
                .top(px(10.))
                .w(px(33.))
                .h(px(12.))
                .border_l_2()
                .border_t_2()
                .rounded_tl(px(6.))
                .border_color(palette.text_faint.opacity(0.4)),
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
            .size(px(20.))
            .into_any_element(),
        None => div()
            .h(px(20.))
            .flex()
            .items_center()
            .font_family(EMOJI_FONT)
            .text_size(px(18.))
            .line_height(px(20.))
            .child(reaction.emoji.name.clone().unwrap_or_default())
            .into_any_element(),
    };
    div()
        .h(px(30.))
        .px(px(7.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap(px(6.))
        .bg(if mine {
            palette.chip_selected
        } else {
            palette.chip
        })
        .border_1()
        .border_color(match (burst, mine) {
            (true, _) => glow,
            (false, true) => palette.accent,
            (false, false) => transparent_black(),
        })
        .hover(|s| {
            s.border_color(match (burst, mine) {
                (true, _) => glow,
                (false, true) => palette.accent,
                (false, false) => palette.text_faint.opacity(0.4),
            })
        })
        .child(emoji)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(16.))
                .text_color(if mine {
                    palette.mention_text
                } else {
                    palette.text_subtle
                })
                .child(count.to_string()),
        )
}

/// A call someone else started that ended without you in it.
fn missed_call(store: &Store, message: &Message) -> bool {
    let me = store.my_id();
    message.author.id != me
        && message
            .call
            .as_ref()
            .is_some_and(|c| c.ended_timestamp.is_some() && !c.participants.contains(&me))
}

/// How long a call lasted, in the words Discord uses (moment's
/// `humanize`).
fn call_duration(seconds: i64) -> String {
    let minutes = (seconds as f64 / 60.).round() as i64;
    let hours = (seconds as f64 / 3600.).round() as i64;
    let days = (seconds as f64 / 86400.).round() as i64;
    match seconds {
        ..45 => "a few seconds".to_owned(),
        45..90 => "a minute".to_owned(),
        90..2700 => format!("{minutes} minutes"),
        2700..5400 => "an hour".to_owned(),
        5400..79200 => format!("{hours} hours"),
        79200..129600 => "a day".to_owned(),
        _ => format!("{days} days"),
    }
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
        MessageType::Call => {
            let lasted = message.call.as_ref().and_then(|call| {
                call.ended_timestamp
                    .map(|end| call_duration((end - message.timestamp).num_seconds()))
            });
            match (missed_call(store, message), lasted) {
                (true, Some(lasted)) => {
                    format!("You missed a call from {author} that lasted {lasted}.")
                }
                (true, None) => format!("You missed a call from {author}."),
                (false, Some(lasted)) => format!("{author} started a call that lasted {lasted}."),
                (false, None) => format!("{author} started a call."),
            }
        }
        MessageType::ChannelNameChange => {
            format!("{author} changed the channel name: {}", message.content)
        }
        MessageType::ChannelIconChange => format!("{author} changed the channel icon."),
        MessageType::ThreadCreated => format!("{author} started a thread: {}.", message.content),
        _ => message.content.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::call_duration;

    #[test]
    fn call_durations_read_as_discord_writes_them() {
        assert_eq!(call_duration(10), "a few seconds");
        assert_eq!(call_duration(60), "a minute");
        assert_eq!(call_duration(150), "3 minutes");
        assert_eq!(call_duration(3600), "an hour");
        assert_eq!(call_duration(3 * 3600), "3 hours");
        assert_eq!(call_duration(86400), "a day");
        assert_eq!(call_duration(3 * 86400), "3 days");
    }
}

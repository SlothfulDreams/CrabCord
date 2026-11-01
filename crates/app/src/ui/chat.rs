//! A channel's message list and composer.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use crabcord_api::models::{
    Attachment, Message, MessageReference, MessageType, Reaction, StickerItem,
};
use crabcord_api::{CreateMessage, Permissions, Snowflake};
use crabcord_store::{Change, Store};
use gpui_kit::assets::IconName;
use gpui_kit::base::input::Position;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::autocomplete::{Completion, complete, render_suggestions};
use super::avatar::avatar;
use super::embeds::render_embed;
use super::emoji_picker::{EmojiPicker, PickerEvent};
use super::markdown::{LinkTarget, MarkdownContext, OnLink, render_markdown};
use super::sidebar::channel_icon;
use super::uploads::{FREE_UPLOAD_LIMIT, Upload, open_image_viewer, upload_chip};
use crate::session::{Session, SessionEvent};
use crate::settings::AppSettings;
use crate::theme::palette;

/// Consecutive messages from one author within this window are grouped.
const GROUP_WINDOW_SECS: i64 = 7 * 60;
/// Discord asks clients to send typing at most every ~10s.
const TYPING_INTERVAL: Duration = Duration::from_secs(8);
/// Load more history when this close to the top.
const LOAD_MORE_THRESHOLD: usize = 10;

#[derive(Debug, Clone, PartialEq)]
enum Row {
    Day(chrono::NaiveDate),
    Message {
        id: Snowflake,
        grouped: bool,
    },
    Pending {
        nonce: String,
    },
    /// Spacer shown while older history is loading or available.
    HistoryStart {
        more: bool,
    },
}

#[derive(Debug, Clone, Copy)]
enum PickerTarget {
    Composer,
    React(Snowflake),
}

pub enum ChatEvent {
    OpenChannel(Snowflake),
    OpenProfile(Snowflake),
    ToggleMembers,
    Notify(SharedString),
    ShowPins,
    ShowMentions,
    StartCall,
    Search(String),
}

impl EventEmitter<ChatEvent> for ChatView {}

pub struct ChatView {
    session: Entity<Session>,
    channel: Snowflake,
    list: ListState,
    rows: Vec<Row>,
    composer: Entity<TextareaState>,
    search: Entity<InputState>,
    last_typing: Option<Instant>,
    /// Messages only count as read while the window is focused.
    window_active: bool,
    reply_to: Option<Snowflake>,
    editing: Option<Snowflake>,
    revealed_spoilers: HashSet<Snowflake>,
    uploads: Vec<Upload>,
    picker: Option<(Entity<EmojiPicker>, PickerTarget, Subscription)>,
    completion: Option<Completion>,
    /// A message to reveal once a jump's history page arrives.
    pending_jump: Option<Snowflake>,
    _subscriptions: Vec<Subscription>,
    _typing_refresh: Option<Task<()>>,
}

impl ChatView {
    pub fn new(
        session: Entity<Session>,
        channel: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = {
            let store = &session.read(cx).store;
            match store.channels.get(&channel) {
                Some(c) if c.kind.is_private() => {
                    format!("Message @{}", store.private_channel_name(c))
                }
                Some(c) => format!("Message #{}", c.name.clone().unwrap_or_default()),
                None => "Message".to_owned(),
            }
        };
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 12)
                .submit_on_enter(true)
                .placeholder(placeholder)
        });

        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let list = ListState::new(0, ListAlignment::Bottom, px(800.));
        list.set_follow_mode(FollowMode::Tail);
        let weak = cx.weak_entity();
        list.set_scroll_handler(move |event, _, cx| {
            let near_top = event.visible_range.start < LOAD_MORE_THRESHOLD;
            let near_bottom = event.visible_range.end + LOAD_MORE_THRESHOLD > event.count;
            weak.update(cx, |this, cx| {
                this.session.update(cx, |session, cx| {
                    if near_top {
                        session.load_older(this.channel, cx);
                    }
                    if near_bottom {
                        session.load_newer(this.channel, cx);
                    }
                });
                if event.is_following_tail {
                    this.mark_read(cx);
                }
            })
            .ok();
        });

        let subscriptions = vec![
            cx.subscribe_in(&composer, window, Self::on_composer_event),
            cx.subscribe(&search, |_, search, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let query = search.read(cx).value().trim().to_owned();
                    if !query.is_empty() {
                        cx.emit(ChatEvent::Search(query));
                    }
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_active = window.is_window_active();
                if this.window_active && this.list.is_following_tail() {
                    this.mark_read(cx);
                }
            }),
            cx.subscribe(&session, move |this, _, event: &SessionEvent, cx| {
                if let SessionEvent::Changed(change) = event {
                    match change {
                        Change::Messages(id) if *id == this.channel => {
                            this.rebuild_rows(cx);
                            if this.list.is_following_tail() {
                                this.mark_read(cx);
                            }
                        }
                        Change::Typing(id) if *id == this.channel => this.watch_typing(cx),
                        Change::Ready => this.rebuild_rows(cx),
                        _ => {}
                    }
                }
            }),
        ];

        session.update(cx, |session, cx| session.ensure_messages(channel, cx));
        let mut this = Self {
            session,
            channel,
            list,
            rows: Vec::new(),
            composer,
            search,
            last_typing: None,
            window_active: window.is_window_active(),
            reply_to: None,
            editing: None,
            revealed_spoilers: HashSet::new(),
            uploads: Vec::new(),
            picker: None,
            completion: None,
            pending_jump: None,
            _subscriptions: subscriptions,
            _typing_refresh: None,
        };
        this.rebuild_rows(cx);
        this.mark_read(cx);
        window.focus(&this.composer.read(cx).focus_handle(cx), cx);
        this
    }

    pub fn channel(&self) -> Snowflake {
        self.channel
    }

    fn mark_read(&mut self, cx: &mut Context<Self>) {
        if !self.window_active {
            return;
        }
        let channel = self.channel;
        let loaded = self
            .session
            .read(cx)
            .store
            .messages(channel)
            .is_some_and(|c| c.loaded && !c.has_more_after);
        if loaded {
            self.session
                .update(cx, |session, cx| session.ack(channel, cx));
        }
    }

    /// Recomputes the row model and updates the list with the smallest splice
    /// so the scroll position survives history loads and new messages.
    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let rows = build_rows(&self.session.read(cx).store, self.channel);
        let old = &self.rows;
        if rows == *old {
            cx.notify();
            return;
        }
        let common_prefix = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
        let common_suffix = old
            .iter()
            .rev()
            .zip(rows.iter().rev())
            .take_while(|(a, b)| a == b)
            .count()
            .min(old.len() - common_prefix)
            .min(rows.len() - common_prefix);
        let old_range = common_prefix..old.len() - common_suffix;
        let new_count = rows.len() - common_suffix - common_prefix;
        self.list.splice(old_range, new_count);
        self.rows = rows;
        if let Some(target) = self.pending_jump
            && let Some(index) = self
                .rows
                .iter()
                .position(|row| matches!(row, Row::Message { id, .. } if *id == target))
        {
            self.pending_jump = None;
            self.list.scroll_to_reveal_item(index);
        }
        cx.notify();
    }

    fn watch_typing(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        // Re-render once a second while anyone is typing so the indicator expires.
        if self._typing_refresh.is_some() {
            return;
        }
        self._typing_refresh = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let still_typing = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        !this
                            .session
                            .read(cx)
                            .store
                            .typing_users(this.channel)
                            .is_empty()
                    })
                    .unwrap_or(false);
                if !still_typing {
                    break;
                }
            }
            this.update(cx, |this, _| this._typing_refresh = None).ok();
        }));
    }

    fn on_composer_event(
        &mut self,
        composer: &Entity<TextareaState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { shift: false, .. } => {
                if self.completion.is_some() {
                    self.accept_completion(None, window, cx);
                    return;
                }
                let content = composer.read(cx).value().trim().to_owned();
                if content.is_empty() && (self.uploads.is_empty() || self.editing.is_some()) {
                    return;
                }
                composer.update(cx, |state, cx| state.set_value("", window, cx));
                self.last_typing = None;
                let channel = self.channel;
                if let Some(message) = self.editing.take() {
                    self.session.update(cx, |session, cx| {
                        session.edit_message(channel, message, content, cx)
                    });
                    cx.notify();
                    return;
                }
                let mut request = CreateMessage::text(content);
                for upload in self.uploads.drain(..) {
                    request = request.attach(upload.name, upload.data, upload.spoiler);
                }
                if let Some(reply) = self.reply_to.take() {
                    request.message_reference = Some(MessageReference {
                        message_id: Some(reply),
                        channel_id: Some(channel),
                        fail_if_not_exists: Some(false),
                        ..Default::default()
                    });
                }
                self.session
                    .update(cx, |session, cx| session.send_message(channel, request, cx));
                self.list.scroll_to_end();
            }
            InputEvent::Change => {
                self.update_completion(cx);
                let empty = composer.read(cx).value().is_empty();
                let due = self
                    .last_typing
                    .is_none_or(|t| t.elapsed() > TYPING_INTERVAL);
                if !empty && due {
                    self.last_typing = Some(Instant::now());
                    let channel = self.channel;
                    self.session
                        .update(cx, |session, cx| session.trigger_typing(channel, cx));
                }
            }
            _ => {}
        }
    }

    fn render_row(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        let session = self.session.read(cx);
        let store = &session.store;
        let channel = self.channel;
        match row {
            Row::Day(date) => day_divider(date).into_any_element(),
            Row::HistoryStart { more } => history_start(store, channel, more).into_any_element(),
            Row::Message { id, grouped } => {
                let Some(message) = store.messages(channel).and_then(|c| c.find(id)) else {
                    return div().into_any_element();
                };
                let menu = self.message_menu(store, message, cx);
                div()
                    .id(ElementId::Name(format!("message-{id}").into()))
                    .child(self.render_message(store, message, grouped, false, false, cx))
                    .context_menu(menu)
                    .into_any_element()
            }
            Row::Pending { nonce } => {
                let Some(pending) = store
                    .messages(channel)
                    .and_then(|c| c.pending.iter().find(|p| p.nonce == nonce))
                else {
                    return div().into_any_element();
                };
                self.render_message(store, &pending.message, false, true, pending.failed, cx)
                    .into_any_element()
            }
        }
    }
}

fn build_rows(store: &Store, channel: Snowflake) -> Vec<Row> {
    let Some(cache) = store.messages(channel) else {
        return Vec::new();
    };
    let mut rows = Vec::with_capacity(cache.len() + 8);
    if cache.loaded {
        rows.push(Row::HistoryStart {
            more: cache.has_more_before,
        });
    }
    let mut previous: Option<&Message> = None;
    for message in cache.iter() {
        let date = message.timestamp.with_timezone(&Local).date_naive();
        let new_day =
            previous.is_none_or(|p| p.timestamp.with_timezone(&Local).date_naive() != date);
        if new_day && !(previous.is_none() && cache.has_more_before) {
            rows.push(Row::Day(date));
        }
        let grouped = !new_day
            && previous.is_some_and(|p| {
                p.author.id == message.author.id
                    && p.kind.is_regular()
                    && message.kind != MessageType::Reply
                    && message.kind.is_regular()
                    && (message.timestamp - p.timestamp).num_seconds() < GROUP_WINDOW_SECS
            });
        rows.push(Row::Message {
            id: message.id,
            grouped,
        });
        previous = Some(message);
    }
    if !cache.has_more_after {
        rows.extend(cache.pending.iter().map(|p| Row::Pending {
            nonce: p.nonce.clone(),
        }));
    }
    rows
}

fn header_button(id: &'static str, icon: IconName) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .p_1()
        .rounded_md()
        .cursor_pointer()
        .text_color(palette.text_muted)
        .hover(|s| s.text_color(palette.text))
        .child(gpui_kit::component::Icon::new(icon).size_5())
}

fn day_divider(date: chrono::NaiveDate) -> impl IntoElement {
    let palette = palette();
    div()
        .mx_4()
        .my_2()
        .flex()
        .items_center()
        .gap_2()
        .child(div().flex_1().h(px(1.)).bg(palette.divider))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_faint)
                .child(date.format("%B %-d, %Y").to_string()),
        )
        .child(div().flex_1().h(px(1.)).bg(palette.divider))
}

fn history_start(store: &Store, channel: Snowflake, more: bool) -> impl IntoElement {
    let palette = palette();
    if more {
        return div()
            .h(px(48.))
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(palette.text_faint)
            .child("Loading…");
    }
    let (title, subtitle) = match store.channels.get(&channel) {
        Some(c) if c.kind.is_private() => (
            store.private_channel_name(c),
            "This is the beginning of your direct message history.".to_owned(),
        ),
        Some(c) => {
            let name = c.name.clone().unwrap_or_default();
            (
                format!("Welcome to #{name}!"),
                format!("This is the start of the #{name} channel."),
            )
        }
        None => (String::new(), String::new()),
    };
    div()
        .px_4()
        .pt_16()
        .pb_4()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_3xl().font_weight(FontWeight::BOLD).child(title))
        .child(div().text_color(palette.text_muted).child(subtitle))
}

pub fn format_timestamp(timestamp: DateTime<Utc>) -> String {
    let local = timestamp.with_timezone(&Local);
    let today = Local::now().date_naive();
    let date = local.date_naive();
    if date == today {
        format!("Today at {}", local.format("%-I:%M %p"))
    } else if today.pred_opt() == Some(date) {
        format!("Yesterday at {}", local.format("%-I:%M %p"))
    } else {
        local.format("%m/%d/%Y %-I:%M %p").to_string()
    }
}

impl ChatView {
    fn render_message(
        &self,
        store: &Store,
        message: &Message,
        grouped: bool,
        pending: bool,
        failed: bool,
        cx: &Context<Self>,
    ) -> Div {
        let palette = palette();
        let channel = self.channel;
        let guild = message
            .guild_id
            .or_else(|| store.channels.get(&channel).and_then(|c| c.guild_id));
        let author_id = message.author.id;
        let me = store.my_id();
        let mentioned = author_id != me && (message.mentions_user(me) || message.mention_everyone);
        let highlighted = self.reply_to == Some(message.id) || self.editing == Some(message.id);
        let markdown = MarkdownContext {
            store,
            guild,
            id: format!("msg-{}", message.id).into(),
            spoilers_revealed: self.revealed_spoilers.contains(&message.id),
            on_link: self.link_handler(message.id, cx),
        };

        let reactions = message.reactions.iter().map(|reaction| {
            let emoji = reaction.emoji.clone();
            let message_id = message.id;
            render_reaction(reaction)
                .id(ElementId::Name(
                    format!("reaction-{message_id}-{}", emoji.reaction_key()).into(),
                ))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let emoji = emoji.clone();
                    this.session.update(cx, |session, cx| {
                        session.toggle_reaction(channel, message_id, emoji, cx)
                    });
                }))
        });

        let body = div()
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
                            .text_color(if failed {
                                palette.danger
                            } else if pending {
                                palette.text_faint
                            } else {
                                palette.text
                            })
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
            .children(message.attachments.iter().map(|attachment| {
                let element = render_attachment(attachment);
                if !(attachment.is_image() && !attachment.is_spoiler()) {
                    return element;
                }
                let url = attachment.proxy_url.clone();
                let original = attachment.url.clone();
                let (w, h) = (
                    attachment.width.unwrap_or(800),
                    attachment.height.unwrap_or(600),
                );
                div()
                    .id(ElementId::Name(
                        format!("attachment-{}", attachment.id).into(),
                    ))
                    .cursor_pointer()
                    .child(element)
                    .on_click(move |_, window, cx| {
                        open_image_viewer(url.clone(), original.clone(), w, h, window, cx)
                    })
                    .into_any_element()
            }))
            .children(message.sticker_items.iter().map(render_sticker))
            .when(message.flags & Message::FLAG_SUPPRESS_EMBEDS == 0, |s| {
                s.children(
                    message
                        .embeds
                        .iter()
                        .enumerate()
                        .map(|(index, embed)| render_embed(embed, index, &markdown, cx)),
                )
            })
            .when(!message.reactions.is_empty(), |s| {
                s.child(div().flex().flex_wrap().gap_1().children(reactions))
            });

        let row = div()
            .relative()
            .w_full()
            .px_4()
            .py(px(2.))
            .flex()
            .gap_4()
            .when(!grouped, |s| s.mt_4())
            .when(mentioned, |s| {
                s.bg(palette.highlight_bg)
                    .border_l_2()
                    .border_color(palette.idle)
            })
            .when(highlighted, |s| s.bg(palette.mention_bg.opacity(0.4)))
            .hover(|s| s.bg(palette.hover.opacity(0.5)))
            .group("message")
            .when(!pending, |s| {
                s.child(self.render_toolbar(store, message, cx))
            });

        if grouped {
            return row.child(div().w(px(40.)).flex_none()).child(body);
        }

        let name_color = guild
            .and_then(|g| store.member_color(g, author_id))
            .map(crate::theme::hex)
            .unwrap_or(palette.text);
        let name = match guild {
            Some(_) if message.webhook_id.is_some() => message.author.display_name().to_owned(),
            _ => store.display_name(guild, author_id),
        };
        let reply = message
            .referenced_message
            .as_deref()
            .map(|reply| self.render_reply_preview(store, guild, reply, cx));

        let header = div()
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
                    ),
            )
            .when(message.author.bot, |s| {
                s.child(
                    div()
                        .px_1()
                        .rounded_sm()
                        .bg(palette.accent)
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(gpui_kit::white())
                        .child("APP"),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_faint)
                    .child(format_timestamp(message.timestamp)),
            );

        div()
            .w_full()
            .flex()
            .flex_col()
            .when_some(reply, |s, reply| s.child(reply))
            .child(
                row.child(
                    div()
                        .id(ElementId::Name(format!("avatar-{}", message.id).into()))
                        .flex_none()
                        .cursor_pointer()
                        .child(avatar(message.author.avatar_url(80), px(40.), None))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(ChatEvent::OpenProfile(author_id))
                        })),
                )
                .child(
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

        let button = |name: &'static str, icon: IconName| {
            div()
                .id(ElementId::Name(format!("{name}-{id}").into()))
                .p_1()
                .rounded_sm()
                .cursor_pointer()
                .text_color(palette.text_muted)
                .hover(|s| s.bg(palette.hover).text_color(palette.text))
                .child(Icon::new(icon).size_4())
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
            .invisible()
            .group_hover("message", |s| s.visible())
            .when(can_react, |s| {
                s.child(
                    button("react", IconName::FaceSlightlySmilingPlus).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.open_picker(PickerTarget::React(id), window, cx);
                        },
                    )),
                )
            })
            .when(can_reply, |s| {
                s.child(button("reply", IconName::Reply).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.start_reply(id, window, cx);
                    },
                )))
            })
            .when(own && message.kind.is_regular(), |s| {
                s.child(button("edit", IconName::Pencil).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.start_edit(id, window, cx);
                    },
                )))
            })
            .when(can_delete, |s| {
                s.child(button("delete", IconName::Trash).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.confirm_delete(id, window, cx);
                    },
                )))
            })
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
        let name_color = guild
            .and_then(|g| store.member_color(g, reply.author.id))
            .map(crate::theme::hex)
            .unwrap_or(palette.text_muted);
        let snippet: String = reply
            .content
            .lines()
            .next()
            .unwrap_or("Click to see attachment")
            .chars()
            .take(120)
            .collect();
        div()
            .id(ElementId::Name(format!("reply-{target}").into()))
            .mt_4()
            .pl(px(72.))
            .pr_4()
            .flex()
            .items_center()
            .gap_1()
            .text_sm()
            .text_color(palette.text_muted)
            .cursor_pointer()
            .hover(|s| s.text_color(palette.text))
            .child(avatar(reply.author.avatar_url(32), px(16.), None))
            .child(
                div()
                    .text_color(name_color)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(store.display_name(guild, reply.author.id)),
            )
            .child(div().truncate().child(snippet))
            .on_click(cx.listener(move |this, _, _, cx| this.jump_to(channel, target, cx)))
    }

    fn open_picker(&mut self, target: PickerTarget, window: &mut Window, cx: &mut Context<Self>) {
        let guild = self
            .session
            .read(cx)
            .store
            .channels
            .get(&self.channel)
            .and_then(|c| c.guild_id);
        let session = self.session.clone();
        let picker = cx.new(|cx| EmojiPicker::new(session, guild, window, cx));
        let subscription = cx.subscribe_in(
            &picker,
            window,
            |this, _, event: &PickerEvent, window, cx| {
                let Some((_, target, _)) = this.picker.take() else {
                    return;
                };
                if let PickerEvent::Picked(item) = event {
                    match target {
                        PickerTarget::Composer => {
                            let text = item.as_text();
                            this.composer
                                .update(cx, |state, cx| state.insert(text, window, cx));
                        }
                        PickerTarget::React(message) => {
                            let channel = this.channel;
                            let emoji = item.emoji.clone();
                            this.session.update(cx, |session, cx| {
                                session.toggle_reaction(channel, message, emoji, cx)
                            });
                        }
                    }
                }
                window.focus(&this.composer.read(cx).focus_handle(cx), cx);
                cx.notify();
            },
        );
        self.picker = Some((picker, target, subscription));
        cx.notify();
    }

    fn update_completion(&mut self, cx: &mut Context<Self>) {
        let state = self.composer.read(cx);
        let text = state.value().to_string();
        let cursor = state.cursor();
        let previous = self.completion.take();
        self.completion =
            complete(&self.session.read(cx).store, self.channel, &text, cursor).map(|mut c| {
                // Keep the highlighted row while the list stays the same length.
                if let Some(previous) = previous
                    && previous.suggestions.len() == c.suggestions.len()
                {
                    c.selected = previous.selected;
                }
                c
            });
        cx.notify();
    }

    fn accept_completion(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(completion) = self.completion.take() else {
            return;
        };
        let index = index.unwrap_or(completion.selected);
        let Some(suggestion) = completion.suggestions.get(index) else {
            return;
        };
        let text = self.composer.read(cx).value().to_string();
        let (Some(before), Some(after)) = (
            text.get(..completion.range.start),
            text.get(completion.range.end..),
        ) else {
            return;
        };
        let inserted = format!("{} ", suggestion.replacement);
        let new_text = format!("{before}{inserted}{after}");
        let head = &new_text[..before.len() + inserted.len()];
        let line = head.matches('\n').count() as u32;
        let column = head.rsplit('\n').next().map_or(0, |l| l.chars().count()) as u32;
        self.composer.update(cx, |state, cx| {
            state.set_value(new_text, window, cx);
            state.set_cursor_position(Position::new(line, column), window, cx);
        });
        self.completion = None;
        cx.notify();
    }

    fn on_composer_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if let Some(completion) = self.completion.as_mut() {
            let count = completion.suggestions.len();
            match key {
                "up" => completion.selected = (completion.selected + count - 1) % count,
                "down" => completion.selected = (completion.selected + 1) % count,
                "tab" => {
                    self.accept_completion(None, window, cx);
                    cx.stop_propagation();
                    return;
                }
                "escape" => self.completion = None,
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match key {
            "escape" if self.reply_to.is_some() || self.editing.is_some() => {
                self.cancel_compose_mode(window, cx);
                cx.stop_propagation();
            }
            // Up in an empty composer edits your last message.
            "up" if self.composer.read(cx).value().is_empty() => {
                let store = &self.session.read(cx).store;
                let me = store.my_id();
                let last = store
                    .messages(self.channel)
                    .and_then(|c| {
                        c.iter()
                            .rev()
                            .find(|m| m.author.id == me && m.kind.is_regular())
                    })
                    .map(|m| m.id);
                if let Some(last) = last {
                    self.start_edit(last, window, cx);
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update(cx, |this, cx| this.add_paths(paths, cx)).ok();
            }
        })
        .detach();
    }

    fn add_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        let read = cx.background_executor().spawn(async move {
            paths
                .iter()
                .filter(|path| path.is_file())
                .map(|path| {
                    Upload::from_path(path).map_err(|err| format!("{}: {err}", path.display()))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = read.await;
            this.update(cx, |this, cx| {
                for result in results {
                    match result {
                        Ok(upload) => this.queue_upload(upload, cx),
                        Err(err) => tracing::warn!("could not read file {err}"),
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn queue_upload(&mut self, upload: Upload, cx: &mut Context<Self>) {
        let premium = self
            .session
            .read(cx)
            .store
            .me
            .as_ref()
            .is_some_and(|me| me.premium_type.unwrap_or(0) > 0);
        if !premium && upload.data.len() as u64 > FREE_UPLOAD_LIMIT {
            cx.emit(ChatEvent::Notify(
                format!("{} is larger than 10 MB.", upload.name).into(),
            ));
            return;
        }
        if self.uploads.len() >= 10 {
            cx.emit(ChatEvent::Notify("You can attach up to 10 files.".into()));
            return;
        }
        self.uploads.push(upload);
        cx.notify();
    }

    /// Images and files on the clipboard become uploads instead of text.
    fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let mut handled = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    self.queue_upload(Upload::from_clipboard_image(image), cx);
                    handled = true;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.add_paths(paths.paths().to_vec(), cx);
                    handled = true;
                }
                _ => {}
            }
        }
        handled
    }

    /// Builds the right-click menu for a message.
    fn message_menu(
        &self,
        store: &Store,
        message: &Message,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.weak_entity();
        let channel = self.channel;
        let id = message.id;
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

        move |menu, _, _| {
            let action = |label: &'static str, f: fn(&mut ChatView, &mut Window, &mut Context<ChatView>, Snowflake)| {
                let this = this.clone();
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    this.update(cx, |view, cx| f(view, window, cx, id)).ok();
                })
            };
            let copy = |label: &'static str, text: String| {
                PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                })
            };
            let mut menu = menu
                .item(action("Add Reaction", |view, window, cx, id| {
                    view.open_picker(PickerTarget::React(id), window, cx)
                }))
                .item(action("Reply", |view, window, cx, id| {
                    view.start_reply(id, window, cx)
                }));
            if editable {
                menu = menu.item(action("Edit Message", |view, window, cx, id| {
                    view.start_edit(id, window, cx)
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
                            .update(cx, |s, cx| s.set_pinned(channel, id, !pinned, cx))
                    })
                    .ok();
                }));
            }
            menu = menu
                .item(action("Mark Unread", |view, _, cx, id| {
                    let channel = view.channel;
                    view.session
                        .update(cx, |s, cx| s.mark_unread(channel, id, cx))
                }))
                .separator()
                .item(copy("Copy Text", content.clone()))
                .item(copy("Copy Message Link", link.clone()));
            if developer {
                menu = menu.item(copy("Copy Message ID", id.to_string()));
            }
            if can_delete {
                menu = menu
                    .separator()
                    .item(action("Delete Message", |view, window, cx, id| {
                        view.confirm_delete(id, window, cx)
                    }));
            }
            menu
        }
    }

    fn link_handler(&self, message: Snowflake, cx: &Context<Self>) -> OnLink {
        let this = cx.weak_entity();
        Rc::new(move |target, _, cx| match target {
            LinkTarget::Url(url) => cx.open_url(&url),
            LinkTarget::RevealSpoilers => {
                this.update(cx, |this, cx| {
                    this.revealed_spoilers.insert(message);
                    cx.notify();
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
        })
    }

    pub fn jump_to(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        let index = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Message { id, .. } if *id == message));
        match index {
            Some(index) => self.list.scroll_to_reveal_item(index),
            None => {
                self.pending_jump = Some(message);
                self.session
                    .update(cx, |session, cx| session.jump_to(channel, message, cx));
            }
        }
    }

    fn start_reply(&mut self, message: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = None;
        self.reply_to = Some(message);
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn start_edit(&mut self, message: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let content = self
            .session
            .read(cx)
            .store
            .messages(self.channel)
            .and_then(|c| c.find(message))
            .map(|m| m.content.clone());
        let Some(content) = content else {
            return;
        };
        self.reply_to = None;
        self.editing = Some(message);
        self.composer
            .update(cx, |state, cx| state.set_value(content, window, cx));
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn cancel_compose_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            self.composer
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.reply_to = None;
        cx.notify();
    }

    fn confirm_delete(&mut self, message: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let channel = self.channel;
        let session = self.session.clone();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let session = session.clone();
            dialog
                .title("Delete Message")
                .description("Are you sure you want to delete this message?")
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    session.update(cx, |session, cx| {
                        session.delete_message(channel, message, cx)
                    });
                    true
                })
        });
    }

    fn render_compose_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let label = if let Some(id) = self.editing {
            let _ = id;
            "Editing message".to_owned()
        } else {
            let id = self.reply_to?;
            let message = store.messages(self.channel).and_then(|c| c.find(id))?;
            let guild = store.channels.get(&self.channel).and_then(|c| c.guild_id);
            format!(
                "Replying to {}",
                store.display_name(guild, message.author.id)
            )
        };
        Some(
            div()
                .h(px(32.))
                .px_4()
                .flex()
                .items_center()
                .justify_between()
                .rounded_t_lg()
                .bg(palette.sidebar)
                .text_sm()
                .text_color(palette.text_muted)
                .child(label)
                .child(
                    div()
                        .id("cancel-compose-mode")
                        .cursor_pointer()
                        .hover(|s| s.text_color(palette.text))
                        .child(Icon::new(IconName::X).size_4())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.cancel_compose_mode(window, cx)),
                        ),
                ),
        )
    }
}

fn render_attachment(attachment: &Attachment) -> AnyElement {
    let palette = palette();
    if attachment.is_image() && !attachment.is_spoiler() {
        let (width, height) = fit(
            attachment.width.unwrap_or(400),
            attachment.height.unwrap_or(300),
            400,
            300,
        );
        let url = crabcord_api::cdn::resized(&attachment.proxy_url, width, height);
        return img(url)
            .w(px(width as f32))
            .h(px(height as f32))
            .rounded_md()
            .bg(palette.input)
            .into_any_element();
    }
    div()
        .max_w(px(420.))
        .p_3()
        .rounded_md()
        .bg(palette.sidebar)
        .border_1()
        .border_color(palette.divider)
        .flex()
        .flex_col()
        .child(
            div()
                .text_color(palette.link)
                .truncate()
                .child(attachment.filename.clone()),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.text_faint)
                .child(format_size(attachment.size)),
        )
        .into_any_element()
}

/// Stickers render as images; Lottie stickers (vector animations) show
/// their name instead.
fn render_sticker(sticker: &StickerItem) -> AnyElement {
    let palette = palette();
    if sticker.format_type == StickerItem::FORMAT_LOTTIE {
        return div()
            .p_2()
            .rounded_md()
            .bg(palette.sidebar)
            .text_sm()
            .text_color(palette.text_muted)
            .child(format!("Sticker: {}", sticker.name))
            .into_any_element();
    }
    img(sticker.url(320))
        .size(px(160.))
        .object_fit(ObjectFit::Contain)
        .into_any_element()
}

fn render_reaction(reaction: &Reaction) -> Div {
    let palette = palette();
    let emoji: AnyElement = match reaction.emoji.url(48) {
        Some(url) => img(url).size(px(16.)).into_any_element(),
        None => div()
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
        .bg(if reaction.me {
            palette.mention_bg
        } else {
            palette.input
        })
        .border_1()
        .border_color(if reaction.me {
            palette.mention_text.opacity(0.5)
        } else {
            palette.input
        })
        .text_sm()
        .child(emoji)
        .child(
            div()
                .text_color(palette.text_muted)
                .child(reaction.count.to_string()),
        )
}

fn system_text(store: &Store, message: &Message) -> String {
    let guild = message.guild_id;
    let author = store.display_name(guild, message.author.id);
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

/// Scales `(w, h)` down to fit within `(max_w, max_h)`.
pub fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let scale = (max_w as f32 / w.max(1) as f32)
        .min(max_h as f32 / h.max(1) as f32)
        .min(1.0);
    (
        ((w as f32) * scale).max(1.0) as u32,
        ((h as f32) * scale).max(1.0) as u32,
    )
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.2} {}", UNITS[unit])
    }
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let channel = store.channels.get(&self.channel);
        let show_members_button = channel.is_some_and(|c| {
            c.guild_id.is_some() || c.kind == crabcord_api::models::ChannelType::GroupDm
        });
        let can_send = store
            .permissions_in(self.channel)
            .contains(Permissions::SEND_MESSAGES);

        let (icon, title, topic) = match channel {
            Some(c) if c.kind.is_private() => (None, store.private_channel_name(c), None),
            Some(c) => (
                Some(channel_icon(c.kind)),
                c.name.clone().unwrap_or_default(),
                c.topic.clone(),
            ),
            None => (None, String::new(), None),
        };
        let header = div()
            .flex_none()
            .h(px(48.))
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(palette.rail)
            .when_some(icon, |s, icon| {
                s.child(
                    gpui_kit::component::Icon::new(icon)
                        .size_5()
                        .text_color(palette.text_faint),
                )
            })
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .when_some(topic, |s, topic| {
                s.child(div().h(px(24.)).w(px(1.)).mx_2().bg(palette.divider))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(topic.lines().next().unwrap_or_default().to_owned()),
                    )
            })
            .child(div().flex_1())
            .when(channel.is_some_and(|c| c.kind.is_private()), |s| {
                s.child(
                    header_button("call", IconName::Phone)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::StartCall))),
                )
            })
            .child(
                header_button("pins", IconName::Pin)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ShowPins))),
            )
            .child(
                header_button("inbox", IconName::AtSign)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ShowMentions))),
            )
            .child(div().w(px(180.)).child(Input::new(&self.search).small()))
            .when(show_members_button, |s| {
                s.child(
                    div()
                        .id("toggle-members")
                        .p_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(palette.text_muted)
                        .hover(|s| s.text_color(palette.text))
                        .child(gpui_kit::component::Icon::new(IconName::Users).size_5())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::ToggleMembers))),
                )
            });

        let typing = store.typing_users(self.channel);
        let guild = channel.and_then(|c| c.guild_id);
        let typing_text = match typing.as_slice() {
            [] => None,
            [a] => Some(format!("{} is typing…", store.display_name(guild, *a))),
            [a, b] => Some(format!(
                "{} and {} are typing…",
                store.display_name(guild, *a),
                store.display_name(guild, *b)
            )),
            [a, b, c] => Some(format!(
                "{}, {} and {} are typing…",
                store.display_name(guild, *a),
                store.display_name(guild, *b),
                store.display_name(guild, *c)
            )),
            _ => Some("Several people are typing…".to_owned()),
        };

        let compose_bar = self.render_compose_bar(cx);
        let composer = if can_send {
            div()
                .flex()
                .flex_col()
                .when_some(self.completion.as_ref(), |s, completion| {
                    let this = cx.weak_entity();
                    s.child(render_suggestions(completion, move |index, window, cx| {
                        this.update(cx, |this, cx| {
                            this.accept_completion(Some(index), window, cx)
                        })
                        .ok();
                    }))
                })
                .children(compose_bar)
                .when(!self.uploads.is_empty(), |s| {
                    s.child(
                        div()
                            .flex()
                            .gap_2()
                            .p_2()
                            .rounded_t_lg()
                            .bg(palette.input)
                            .children(self.uploads.iter().enumerate().map(|(index, upload)| {
                                upload_chip(
                                    index,
                                    upload,
                                    cx.listener(move |this, _, _, cx| {
                                        if index < this.uploads.len() {
                                            this.uploads.remove(index);
                                        }
                                        cx.notify();
                                    }),
                                    cx.listener(move |this, _, _, cx| {
                                        if let Some(upload) = this.uploads.get_mut(index) {
                                            upload.spoiler = !upload.spoiler;
                                        }
                                        cx.notify();
                                    }),
                                )
                            })),
                    )
                })
                .child(
                    div()
                        .rounded_lg()
                        .bg(palette.input)
                        .px_2()
                        .flex()
                        .items_start()
                        .gap_1()
                        .child(
                            div()
                                .id("attach")
                                .mt(px(6.))
                                .p_1()
                                .rounded_full()
                                .cursor_pointer()
                                .text_color(palette.text_muted)
                                .hover(|s| s.text_color(palette.text))
                                .child(
                                    gpui_kit::component::Icon::new(IconName::CirclePlus).size_5(),
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))),
                        )
                        .capture_key_down(cx.listener(Self::on_composer_key))
                        .child(div().flex_1().min_w_0().child(
                            Textarea::new(&self.composer).appearance(false).on_paste({
                                let this = cx.weak_entity();
                                move |item, _, cx| {
                                    this.update(cx, |this, cx| this.paste(item, cx))
                                        .unwrap_or(false)
                                }
                            }),
                        ))
                        .child(
                            div()
                                .id("emoji-button")
                                .mt(px(6.))
                                .p_1()
                                .rounded_full()
                                .cursor_pointer()
                                .text_color(palette.text_muted)
                                .hover(|s| s.text_color(palette.text))
                                .child(
                                    gpui_kit::component::Icon::new(
                                        IconName::FaceSlightlySmilingPlus,
                                    )
                                    .size_5(),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_picker(PickerTarget::Composer, window, cx)
                                })),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .h(px(44.))
                .rounded_lg()
                .bg(palette.input)
                .px_4()
                .flex()
                .items_center()
                .text_color(palette.text_faint)
                .child("You do not have permission to send messages in this channel.")
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.chat)
            .relative()
            .when_some(self.picker.as_ref(), |s, (picker, _, _)| {
                s.child(
                    deferred(
                        div()
                            .absolute()
                            .right_4()
                            .bottom(px(72.))
                            .child(picker.clone()),
                    )
                    .with_priority(1),
                )
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.add_paths(paths.paths().to_vec(), cx);
            }))
            .child(header)
            .children(super::call::render_call_stage(
                &self.session,
                self.channel,
                cx,
            ))
            .child(
                list(self.list.clone(), cx.processor(Self::render_row))
                    .flex_1()
                    .pb_2(),
            )
            .child(
                div().flex_none().px_4().child(composer).child(
                    div()
                        .h(px(24.))
                        .text_xs()
                        .text_color(palette.text_muted)
                        .flex()
                        .items_center()
                        .children(typing_text),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{fit, format_size};

    #[test]
    fn fits_media() {
        assert_eq!(fit(800, 600, 400, 300), (400, 300));
        assert_eq!(fit(100, 50, 400, 300), (100, 50));
        assert_eq!(fit(1000, 100, 400, 300), (400, 40));
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(12), "12 B");
        assert_eq!(format_size(2048), "2.00 KB");
    }
}

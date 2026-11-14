//! A channel's message list and composer.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use crabcord_api::models::invite_codes;
use crabcord_api::models::{
    Attachment, ChannelType, Message, MessageReference, MessageType, Reaction, SnapshotMessage,
    StickerItem,
};
use crabcord_api::{CreateMessage, Permissions, Snowflake};
use crabcord_store::{Change, Store};
use crabcord_voice::clip::ClipPlayer;
use gpui_kit::assets::IconName;
use gpui_kit::base::input::{self, Position};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::autocomplete::{Completion, complete, complete_command, render_suggestions};
use super::avatar::{avatar, avatar_on};
use super::components::{ComponentActions, render_components};
use super::embeds::render_embed;
use super::emoji_picker::{EmojiPicker, PickerEvent};
use super::image_cache::with_image_cache;
use super::invites::render_invite;
use super::markdown::{LinkTarget, MarkdownContext, OnLink, render_markdown};
use super::media_picker::{MediaPicker, MediaPickerEvent, Tab as MediaTab};
use super::menus::copy_item;
use super::poll::{PollActions, render_poll};
use super::sidebar::channel_icon;
use super::uploads::{FREE_UPLOAD_LIMIT, Upload, open_image_viewer, upload_chip};
use super::voice_message::{ClipView, render_audio_file, render_voice_message};
use super::{author_tag, tip};
use crate::actions;
use crate::session::{Session, SessionEvent, on_tokio};
use crate::settings::AppSettings;
use crate::theme::{EMOJI_FONT, palette};

/// Consecutive messages from one author within this window are grouped.
const GROUP_WINDOW_SECS: i64 = 7 * 60;
/// Discord asks clients to send typing at most every ~10s.
const TYPING_INTERVAL: Duration = Duration::from_secs(8);
/// Load more history when this close to the top.
const LOAD_MORE_THRESHOLD: usize = 10;

#[derive(Debug, Clone, PartialEq)]
enum Row {
    Day(chrono::NaiveDate),
    /// The red "NEW" line above the first message that arrived unread.
    NewMessages,
    Message {
        id: Snowflake,
        grouped: bool,
    },
    Pending {
        nonce: String,
    },
    /// Consecutive messages from blocked users, collapsed as in Discord.
    /// `first` names the run so it can be shown.
    Blocked {
        first: Snowflake,
        count: usize,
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
    SuperReact(Snowflake),
}

pub enum ChatEvent {
    OpenChannel(Snowflake),
    /// Open a channel at a message (from a message link).
    Jump {
        channel: Snowflake,
        message: Snowflake,
    },
    OpenProfile(Snowflake),
    ToggleMembers,
    Notify(SharedString),
    ShowPins,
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
    /// Whether the chat is on screen; kept-alive chats aren't, and must not
    /// mark what arrives in them as read.
    shown: bool,
    /// Drawn beside the messages, under the header: the member list.
    aside: Option<AnyView>,
    reply_to: Option<Snowflake>,
    editing: Option<Snowflake>,
    revealed_spoilers: HashSet<Snowflake>,
    /// Poll answers picked but not yet voted for, by message.
    poll_picks: HashMap<Snowflake, Vec<u64>>,
    /// Polls whose results you chose to see before voting.
    poll_results: HashSet<Snowflake>,
    /// The voice message playing, if any.
    clip: Option<PlayingClip>,
    /// Where paused voice messages stopped, and the decoded audio of the
    /// one last played (a long clip is hundreds of megabytes).
    clips: HashMap<Snowflake, ClipState>,
    /// The voice message last asked to play, so one that finishes
    /// downloading after you picked another stays quiet.
    wanted_clip: Option<Snowflake>,
    /// Redraws the playing voice message's progress.
    _clip_timer: Option<Task<()>>,
    /// Options ticked in multi-choice menus, by message and menu.
    menu_picks: HashMap<Snowflake, Rc<HashMap<String, Vec<String>>>>,
    uploads: Vec<Upload>,
    picker: Option<(Entity<EmojiPicker>, PickerTarget, Subscription)>,
    /// The GIF and sticker picker, when open.
    media_picker: Option<(Entity<MediaPicker>, Subscription)>,
    completion: Option<Completion>,
    /// Videos played in this channel, by attachment.
    videos: HashMap<Snowflake, Entity<super::inline_video::InlineVideo>>,
    /// Misspelled words in the composer, as byte ranges.
    misspelled: Vec<std::ops::Range<usize>>,
    /// The word a right-click menu offered corrections for, and those.
    spelling: Option<(std::ops::Range<usize>, Vec<String>)>,
    /// A message to reveal once a jump's history page arrives.
    pending_jump: Option<Snowflake>,
    /// The message under the pointer; only it gets the hover toolbar.
    hovered: Option<Snowflake>,
    /// Whether the call stage for this channel is up.
    showing_call: bool,
    /// Whether the composer shows a voice message recording.
    showing_recording: bool,
    /// Runs of blocked users' messages the user chose to see.
    shown_blocked: HashSet<Snowflake>,
    /// Messages (by id and edit) already scanned for invite links.
    invites_checked: HashSet<(Snowflake, Option<DateTime<Utc>>)>,
    /// The last message read before opening, if newer ones were unread.
    unread_after: Option<Snowflake>,
    /// Waiting for the newest page, to scroll to it once it lands.
    returning_to_present: bool,
    _subscriptions: Vec<Subscription>,
    /// The message rows, drawn as their own view.
    messages: Entity<MessageList>,
    typing: Entity<TypingIndicator>,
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
            // The rows are cached; display settings change how they look.
            cx.observe_global::<AppSettings>(|this, cx| this.invalidate_rows(cx)),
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
            // The call stage and a recording's timer follow session state
            // that isn't store data.
            cx.observe(&session, |this, session, cx| {
                let channel = this.channel;
                let session = session.read(cx);
                let in_call = session
                    .voice
                    .as_ref()
                    .is_some_and(|call| call.channel_id == channel);
                let recording = session
                    .recording
                    .as_ref()
                    .is_some_and(|(recording, _)| *recording == channel);
                if in_call || this.showing_call || recording || this.showing_recording {
                    this.showing_call = in_call;
                    this.showing_recording = recording;
                    cx.notify();
                }
            }),
            cx.subscribe(&session, move |this, _, event: &SessionEvent, cx| {
                match event {
                    SessionEvent::VideoFrame if this.showing_call => cx.notify(),
                    SessionEvent::RecordingTick if this.showing_recording => cx.notify(),
                    _ => {}
                }
                if let SessionEvent::Changed(change) = event {
                    match change {
                        Change::Messages(id) if *id == this.channel => {
                            this.rebuild_rows(cx);
                            if this.list.is_following_tail() {
                                this.mark_read(cx);
                            }
                        }
                        // Newly loaded members change author names and colours.
                        // Names, colours, roles, permissions and DM titles.
                        Change::Members(guild) | Change::Guild(guild)
                            if this.guild(cx) == Some(*guild) =>
                        {
                            this.invalidate_rows(cx);
                        }
                        // Blocking someone collapses their messages.
                        Change::Relationships => this.rebuild_rows(cx),
                        Change::Guilds | Change::Channels(_) | Change::User => {
                            this.invalidate_rows(cx);
                        }
                        // A fresh session empties the history; hidden chats
                        // reload theirs when they're reopened.
                        Change::Ready => {
                            if this.shown {
                                let channel = this.channel;
                                this.session
                                    .update(cx, |session, cx| session.ensure_messages(channel, cx));
                            }
                            this.rebuild_rows(cx);
                        }
                        _ => {}
                    }
                } else if matches!(event, SessionEvent::InvitesResolved) {
                    this.invalidate_rows(cx);
                }
            }),
        ];

        session.update(cx, |session, cx| session.ensure_messages(channel, cx));
        let store = &session.read(cx).store;
        let unread_after = store
            .is_unread(channel)
            .then(|| store.read_states.get(&channel)?.last_message_id)
            .flatten();
        let messages = {
            let chat = cx.weak_entity();
            let list = list.clone();
            cx.new(|_| MessageList { chat, list })
        };
        let typing = cx.new(|cx| TypingIndicator::new(session.clone(), channel, cx));
        let mut this = Self {
            session,
            channel,
            list,
            rows: Vec::new(),
            composer,
            search,
            last_typing: None,
            window_active: window.is_window_active(),
            shown: true,
            aside: None,
            reply_to: None,
            editing: None,
            revealed_spoilers: HashSet::new(),
            poll_picks: HashMap::new(),
            poll_results: HashSet::new(),
            menu_picks: HashMap::new(),
            clip: None,
            clips: HashMap::new(),
            wanted_clip: None,
            _clip_timer: None,
            uploads: Vec::new(),
            picker: None,
            media_picker: None,
            completion: None,
            misspelled: Vec::new(),
            videos: HashMap::new(),
            spelling: None,
            pending_jump: None,
            hovered: None,
            showing_call: false,
            showing_recording: false,
            invites_checked: HashSet::new(),
            shown_blocked: HashSet::new(),
            unread_after,
            returning_to_present: false,
            _subscriptions: subscriptions,
            messages,
            typing,
        };
        this.rebuild_rows(cx);
        this.mark_read(cx);
        this.focus_composer(window, cx);
        this
    }

    /// Brings a kept-alive view back on screen: its draft, reply and scroll
    /// position stay, but the unread line and read state are refreshed.
    pub fn reactivate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        self.completion = None;
        let channel = self.channel;
        self.session
            .update(cx, |session, cx| session.ensure_messages(channel, cx));
        let store = self.store(cx);
        self.unread_after = store
            .is_unread(channel)
            .then(|| store.read_states.get(&channel)?.last_message_id)
            .flatten();
        self.window_active = window.is_window_active();
        self.shown = true;
        self.rebuild_rows(cx);
        self.mark_read(cx);
        self.focus_composer(window, cx);
    }

    /// Mirrors whether the workspace shows this chat.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let appeared = shown && !self.shown;
        // Videos stop when the chat is left, rather than playing on unseen.
        if !shown && self.shown && !self.videos.is_empty() {
            self.videos.clear();
            self.invalidate_rows(cx);
        }
        self.shown = shown;
        if appeared && self.list.is_following_tail() {
            self.mark_read(cx);
        }
    }

    pub fn channel(&self) -> Snowflake {
        self.channel
    }

    pub fn set_aside(&mut self, aside: Option<AnyView>, cx: &mut Context<Self>) {
        let unchanged =
            self.aside.as_ref().map(AnyView::entity_id) == aside.as_ref().map(AnyView::entity_id);
        if !unchanged {
            self.aside = aside;
            cx.notify();
        }
    }

    /// Redraws the message rows (and with them the chat). Anything else
    /// the chat shows needs only `cx.notify()`.
    fn invalidate_rows(&self, cx: &mut Context<Self>) {
        self.messages.update(cx, |_, cx| cx.notify());
    }

    fn guild(&self, cx: &App) -> Option<Snowflake> {
        let store = &self.session.read(cx).store;
        store.channels.get(&self.channel).and_then(|c| c.guild_id)
    }

    fn store<'a>(&self, cx: &'a App) -> &'a Store {
        &self.session.read(cx).store
    }

    fn focus_composer(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
    }

    fn mark_read(&mut self, cx: &mut Context<Self>) {
        if !self.window_active || !self.shown {
            return;
        }
        let channel = self.channel;
        let loaded = self
            .store(cx)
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
        let rows = build_rows(
            self.store(cx),
            self.channel,
            self.unread_after,
            &self.shown_blocked,
        );
        let old = &self.rows;
        if rows == *old {
            self.invalidate_rows(cx);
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
        let detached = self
            .store(cx)
            .messages(self.channel)
            .is_some_and(|c| c.has_more_after);
        if self.returning_to_present && !detached {
            self.returning_to_present = false;
            self.list.set_follow_mode(FollowMode::Tail);
            self.list.scroll_to_end();
        }
        if let Some(target) = self.pending_jump
            && let Some(index) = self.message_row_index(target)
        {
            self.pending_jump = None;
            self.reveal_row(index);
        }
        self.invalidate_rows(cx);
    }

    /// Scrolls a jumped-to message near the top. Unlike
    /// `scroll_to_reveal_item`, this stops the list following its tail, which
    /// would otherwise snap straight back to the newest message.
    fn reveal_row(&self, index: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: index.saturating_sub(1),
            offset_in_item: px(0.),
        });
    }

    fn message_row_index(&self, message: Snowflake) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| matches!(row, Row::Message { id, .. } if *id == message))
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
                } else {
                    self.submit_composer(window, cx);
                }
            }
            InputEvent::Change => {
                self.update_completion(cx);
                self.check_spelling(cx);
                let text = composer.read(cx).value();
                // Like Discord, slash commands don't show you as typing.
                let empty = text.is_empty() || text.starts_with('/');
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

    /// Sends the composer text as a new message, or applies it as an edit.
    fn submit_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.composer.read(cx).value().trim().to_owned();
        if content.is_empty() && (self.uploads.is_empty() || self.editing.is_some()) {
            return;
        }
        self.composer
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.last_typing = None;
        // Replying means the new messages have been seen.
        self.unread_after = None;
        let channel = self.channel;
        if let Some(message) = self.editing.take() {
            self.session.update(cx, |session, cx| {
                session.edit_message(channel, message, content, cx);
            });
            self.invalidate_rows(cx);
            return;
        }
        // Discord's built-in /tts: send the rest to be read aloud.
        let can_tts = AppSettings::get(cx).tts
            && self
                .store(cx)
                .permissions_in(channel)
                .contains(Permissions::SEND_TTS_MESSAGES);
        let (content, tts) = match content.strip_prefix("/tts ") {
            Some(rest) if can_tts && !rest.trim().is_empty() => (rest.trim().to_owned(), true),
            _ => (content, false),
        };
        if !tts && content.starts_with('/') && self.uploads.is_empty() {
            let ran = self
                .session
                .update(cx, |session, cx| session.run_command(channel, &content, cx));
            match ran {
                Ok(true) => return,
                Ok(false) => {}
                Err(problem) => {
                    // Put the command back so it can be fixed.
                    self.composer
                        .update(cx, |state, cx| state.set_value(content, window, cx));
                    cx.emit(ChatEvent::Notify(problem.to_string().into()));
                    return;
                }
            }
        }
        let mut request = CreateMessage::text(content);
        request.tts = tts;
        for upload in self.uploads.drain(..) {
            request = request
                .attach(upload.name, upload.data, upload.spoiler)
                .described(&upload.description);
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

    fn render_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = self.render_row_contents(index, window, cx);
        with_image_cache(row, cx)
    }

    fn render_row_contents(
        &mut self,
        index: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        if let Row::Message { id, .. } = row {
            self.fetch_invites(id, cx);
        }
        let session = self.session.read(cx);
        let store = &session.store;
        let channel = self.channel;
        match row {
            Row::Day(date) => day_divider(date).into_any_element(),
            Row::Blocked { first, count } => blocked_row(first, count, cx),
            Row::NewMessages => new_messages_divider().into_any_element(),
            Row::HistoryStart { more } => history_start(store, channel, more).into_any_element(),
            Row::Message { id, grouped } => {
                let Some(message) = store.messages(channel).and_then(|c| c.find(id)) else {
                    return div().into_any_element();
                };
                div()
                    .id(ElementId::Name(format!("message-{id}").into()))
                    .child(self.render_message(store, message, grouped, false, false, cx))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.hovered = Some(id);
                        } else if this.hovered == Some(id) {
                            this.hovered = None;
                        } else {
                            return;
                        }
                        this.invalidate_rows(cx);
                    }))
                    .context_menu(self.message_menu(id, cx))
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

impl ChatView {
    /// Starts loading previews for the invites a message links to, once
    /// per version of the message.
    fn fetch_invites(&mut self, id: Snowflake, cx: &mut Context<Self>) {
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
}

/// `unread_after` is the last message read before the channel was opened;
/// the "NEW" line goes above the first message after it.
fn build_rows(
    store: &Store,
    channel: Snowflake,
    unread_after: Option<Snowflake>,
    shown_blocked: &HashSet<Snowflake>,
) -> Vec<Row> {
    // Until the first page arrives, show that it's loading rather than an
    // empty channel.
    let Some(cache) = store.messages(channel).filter(|c| c.loaded) else {
        return vec![Row::HistoryStart { more: true }];
    };
    let mut rows = Vec::with_capacity(cache.len() + 8);
    rows.push(Row::HistoryStart {
        more: cache.has_more_before,
    });
    let mut previous: Option<&Message> = None;
    // The first message of the current run from blocked users.
    let mut blocked_run: Option<Snowflake> = None;
    for message in cache.iter() {
        if store.is_blocked(message.author.id) {
            let first = *blocked_run.get_or_insert(message.id);
            if !shown_blocked.contains(&first) {
                match rows.last_mut() {
                    Some(Row::Blocked { first: last, count }) if *last == first => *count += 1,
                    _ => rows.push(Row::Blocked { first, count: 1 }),
                }
                previous = Some(message);
                continue;
            }
        } else {
            blocked_run = None;
        }
        let date = message.timestamp.with_timezone(&Local).date_naive();
        let new_day =
            previous.is_none_or(|p| p.timestamp.with_timezone(&Local).date_naive() != date);
        if new_day && !(previous.is_none() && cache.has_more_before) {
            rows.push(Row::Day(date));
        }
        // Only mark the boundary when the read message above it is loaded.
        let first_unread = unread_after
            .is_some_and(|read| message.id > read && previous.is_some_and(|p| p.id <= read));
        if first_unread {
            rows.push(Row::NewMessages);
        }
        let grouped = !new_day
            && !first_unread
            && previous.is_some_and(|p| {
                p.author.id == message.author.id
                    && p.kind.is_regular()
                    && message.kind != MessageType::Reply
                    && message.interaction_metadata.is_none()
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
                LinkTarget::MaskedUrl(url) => super::links::open_masked(url, window, cx),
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
    let user: crabcord_api::models::User =
        serde_json::from_value(interaction.get("user")?.clone()).ok()?;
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

/// The round icon buttons either side of the composer text area.
fn composer_button(id: &'static str, icon: IconName) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .mt(px(6.))
        .p_1()
        .rounded_full()
        .cursor_pointer()
        .text_color(palette.text_muted)
        .hover(|s| s.text_color(palette.text))
        .child(Icon::new(icon).size_6())
}

/// A voice message on the speakers.
struct PlayingClip {
    attachment: Snowflake,
    player: ClipPlayer,
}

/// A voice message that has been played: its samples once decoded, and
/// where it stopped.
#[derive(Default)]
struct ClipState {
    samples: Option<Arc<[f32]>>,
    position: usize,
    loading: bool,
}

/// How often a playing voice message's progress redraws.
const CLIP_TICK: Duration = Duration::from_millis(100);

/// Composer keys with chat-level meaning (completions, editing).
#[derive(Clone, Copy, PartialEq)]
enum ComposerKey {
    Up,
    Down,
    Tab,
    Escape,
    PageUp,
    PageDown,
}

fn day_divider(date: chrono::NaiveDate) -> impl IntoElement {
    let palette = palette();
    // List rows shrink to their content, so the rules need a full-width row.
    div()
        .w_full()
        .px_4()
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

fn blocked_row(first: Snowflake, count: usize, cx: &mut Context<ChatView>) -> AnyElement {
    let palette = palette();
    let (label, action) = if count == 1 {
        ("1 blocked message".to_owned(), "Show message")
    } else {
        (format!("{count} blocked messages"), "Show messages")
    };
    div()
        .mx_4()
        .my_1()
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .text_color(palette.text_muted)
        .child(Icon::new(IconName::CircleX).size_4())
        .child(label)
        .child("—")
        .child(
            div()
                .id(ElementId::Name(format!("show-blocked-{first}").into()))
                .text_color(palette.accent)
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(action)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.shown_blocked.insert(first);
                    this.rebuild_rows(cx);
                })),
        )
        .into_any_element()
}

fn new_messages_divider() -> impl IntoElement {
    let palette = palette();
    div()
        .w_full()
        .px_4()
        .my_2()
        .flex()
        .items_center()
        .child(div().flex_1().h(px(1.)).bg(palette.danger))
        .child(
            div()
                .px_1()
                .rounded_sm()
                .bg(palette.danger)
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .text_color(gpui_kit::white())
                .child("NEW"),
        )
}

fn history_start(store: &Store, channel: Snowflake, more: bool) -> impl IntoElement {
    let palette = palette();
    if more {
        return div()
            .w_full()
            .h(px(48.))
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(palette.text_faint)
            .child("Loading…");
    }
    let target = store.channels.get(&channel);
    let dm_avatar = target
        .filter(|c| c.kind.is_private())
        .map(|c| super::sidebar::private_channel_avatar(store, c).0);
    let (title, subtitle) = match target {
        Some(c) if c.kind.is_private() => {
            let name = store.private_channel_name(c);
            let subtitle = if c.kind == ChannelType::GroupDm {
                format!("Welcome to the beginning of the {name} group.")
            } else {
                format!("This is the beginning of your direct message history with {name}.")
            };
            (name, subtitle)
        }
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
        .when_some(dm_avatar, |s, url| {
            s.child(div().mb_3().child(avatar(url, px(80.), None)))
        })
        .child(div().text_3xl().font_weight(FontWeight::BOLD).child(title))
        .child(div().text_color(palette.text_muted).child(subtitle))
}

pub fn format_timestamp(timestamp: DateTime<Utc>) -> String {
    let local = timestamp.with_timezone(&Local);
    let today = Local::now().date_naive();
    let date = local.date_naive();
    if date == today {
        format!(
            "Today at {}",
            local.format(crate::settings::time_format(false))
        )
    } else if today.pred_opt() == Some(date) {
        format!(
            "Yesterday at {}",
            local.format(crate::settings::time_format(false))
        )
    } else {
        let date = local.format("%-m/%-d/%y");
        format!(
            "{date}, {}",
            local.format(crate::settings::time_format(false))
        )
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
            .child(super::avatar::decorated_avatar(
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
        let on_profile: super::members::OnUser = Rc::new({
            let this = this.clone();
            move |user, _, cx| {
                this.update(cx, |_, cx| cx.emit(ChatEvent::OpenProfile(user)))
                    .ok();
            }
        });
        let on_message: super::members::OnUser = Rc::new({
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
        let menu = super::menus::user_menu(self.session.clone(), guild, on_profile, on_message);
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
                            gpui_kit::component::tooltip::Tooltip::new(full.clone())
                                .build(window, cx)
                        })
                        .child(format_timestamp(message.timestamp))
                })
            })
    }

    /// How far a clip has played, and whether it's playing or loading.
    fn clip_view(&self, attachment: Snowflake) -> (ClipView, usize) {
        let state = self.clips.get(&attachment);
        let total = state
            .and_then(|s| s.samples.as_ref())
            .map_or(0, |s| s.len());
        let playing = self.clip.as_ref().filter(|c| c.attachment == attachment);
        let position = playing.map_or(state.map_or(0, |s| s.position), |c| c.player.position());
        let view = ClipView {
            progress: if total == 0 {
                0.0
            } else {
                position as f32 / total as f32
            },
            playing: playing.is_some(),
            loading: state.is_some_and(|s| s.loading),
        };
        (view, total)
    }

    /// A video attachment: playing in place once clicked.
    fn video_player(&self, attachment: &Attachment, cx: &Context<Self>) -> AnyElement {
        if let Some(video) = self.videos.get(&attachment.id) {
            let playing = video.read(cx);
            if !playing.is_expanded() {
                return video.clone().into_any_element();
            }
            // It's shown over the whole window; this keeps its place.
            let (width, height) = playing.size();
            return div()
                .w(px(width as f32))
                .h(px(height as f32))
                .rounded_md()
                .bg(gpui_kit::black())
                .into_any_element();
        }
        let Some(poster) = video_poster(attachment) else {
            return div().into_any_element();
        };
        let attachment = attachment.clone();
        poster
            .id(ElementId::Name(format!("video-{}", attachment.id).into()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.play_video(&attachment, window, cx);
            }))
            .into_any_element()
    }

    fn play_video(&mut self, attachment: &Attachment, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(w), Some(h)) = (attachment.width, attachment.height) else {
            return;
        };
        let size = fit(w, h, 400, 300);
        let poster = proxied_image(&attachment.proxy_url, size, (w, h));
        let url = attachment.url.clone();
        let length = attachment.size;
        let video = cx
            .new(|cx| super::inline_video::InlineVideo::new(url, poster, size, length, window, cx));
        // Going full screen moves it out of its row, and back.
        cx.subscribe(&video, |this, _, _: &super::inline_video::Resized, cx| {
            this.invalidate_rows(cx);
            cx.notify();
        })
        .detach();
        // Videos that have played out go back to their posters, rather
        // than each keeping its whole file in memory.
        self.videos.retain(|_, video| !video.read(cx).has_ended());
        self.videos.insert(attachment.id, video);
        self.invalidate_rows(cx);
    }

    /// The video that's playing full screen, laid over the whole window.
    fn expanded_video(&self, window: &Window, cx: &App) -> Option<Deferred> {
        let video = self
            .videos
            .values()
            .find(|video| video.read(cx).is_expanded())?;
        let viewport = window.viewport_size();
        Some(
            deferred(
                anchored().position(Point::default()).child(
                    div()
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .child(video.clone()),
                ),
            )
            .with_priority(3),
        )
    }

    /// A player for an audio file attached to a message.
    fn audio_player(&self, attachment: Attachment, cx: &Context<Self>) -> AnyElement {
        let (view, total) = self.clip_view(attachment.id);
        let length = (total > 0).then(|| total as f64 / 48_000.0);
        let this = cx.weak_entity();
        let (id, name, size) = (
            attachment.id,
            attachment.filename.clone(),
            format_size(attachment.size),
        );
        render_audio_file(id, &name, &size, length, view, move |_, cx| {
            this.update(cx, |this, cx| this.toggle_clip(&attachment, cx))
                .ok();
        })
        .into_any_element()
    }

    /// A voice message's player, for messages that are one.
    fn voice_message(&self, message: &Message, cx: &Context<Self>) -> Option<AnyElement> {
        if message.flags & Message::FLAG_IS_VOICE_MESSAGE == 0 {
            return None;
        }
        let attachment = message.attachments.first()?.clone();
        let id = attachment.id;
        let (view, _) = self.clip_view(id);
        let this = cx.weak_entity();
        Some(
            render_voice_message(
                id,
                &attachment.waveform_levels(),
                attachment.duration_secs.unwrap_or(0.0),
                view,
                move |_, cx| {
                    this.update(cx, |this, cx| this.toggle_clip(&attachment, cx))
                        .ok();
                },
            )
            .into_any_element(),
        )
    }

    /// Plays or pauses a voice message; playing one stops any other.
    fn toggle_clip(&mut self, attachment: &Attachment, cx: &mut Context<Self>) {
        let id = attachment.id;
        if let Some(playing) = self.clip.take() {
            let position = playing.player.position();
            self.clips.entry(playing.attachment).or_default().position = position;
            if playing.attachment == id {
                self.wanted_clip = None;
                self.invalidate_rows(cx);
                return;
            }
        }
        self.wanted_clip = Some(id);
        let state = self.clips.entry(id).or_default();
        if state.loading {
            return;
        }
        if let Some(samples) = state.samples.clone() {
            let from = state.position;
            self.start_clip(id, samples, from, cx);
            return;
        }
        state.loading = true;
        let url = attachment.url.clone();
        cx.spawn(async move |this, cx| {
            let decoded = on_tokio(async move {
                let bytes = crabcord_api::http::fetch_media(&url).await?;
                let decoding =
                    tokio::task::spawn_blocking(move || crabcord_voice::clip::decode_any(bytes));
                anyhow::Ok(decoding.await??)
            })
            .await;
            this.update(cx, |this, cx| {
                let state = this.clips.entry(id).or_default();
                state.loading = false;
                match decoded {
                    Ok(samples) if this.wanted_clip == Some(id) => {
                        this.start_clip(id, samples.into(), 0, cx);
                    }
                    // You moved on while it downloaded.
                    Ok(_) => this.invalidate_rows(cx),
                    Err(err) => {
                        cx.emit(ChatEvent::Notify(
                            format!("Couldn't play the voice message: {err}").into(),
                        ));
                        this.invalidate_rows(cx);
                    }
                }
            })
            .ok();
        })
        .detach();
        self.invalidate_rows(cx);
    }

    /// Starts playing decoded samples and keeps the progress bar moving.
    fn start_clip(
        &mut self,
        id: Snowflake,
        samples: Arc<[f32]>,
        from: usize,
        cx: &mut Context<Self>,
    ) {
        // Only the clip playing keeps its audio; others decode again.
        for (other, state) in &mut self.clips {
            if *other != id {
                state.samples = None;
            }
        }
        self.clips.entry(id).or_default().samples = Some(samples.clone());
        let settings = AppSettings::get(cx);
        let (output, volume) = (settings.output_device.clone(), settings.output_volume);
        // Restart from the top once a clip has played through.
        let from = if from >= samples.len() { 0 } else { from };
        self._clip_timer = Some(cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { ClipPlayer::start(samples, from, output, volume) })
                .await;
            let started = this.update(cx, |this, cx| match started {
                Ok(player) => {
                    this.clip = Some(PlayingClip {
                        attachment: id,
                        player,
                    });
                    this.invalidate_rows(cx);
                    true
                }
                Err(err) => {
                    cx.emit(ChatEvent::Notify(
                        format!("Couldn't play the voice message: {err}").into(),
                    ));
                    false
                }
            });
            if !started.unwrap_or(false) {
                return;
            }
            loop {
                cx.background_executor().timer(CLIP_TICK).await;
                let more = this.update(cx, |this, cx| {
                    let Some(clip) = this.clip.as_ref().filter(|c| c.attachment == id) else {
                        return false;
                    };
                    if clip.player.finished() {
                        this.clip = None;
                        this.clips.entry(id).or_default().position = 0;
                    }
                    this.invalidate_rows(cx);
                    this.clip.is_some()
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        }));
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
            }) as super::poll::OnPick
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
            }) as super::poll::OnVote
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
        }) as super::poll::OnShowResults;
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
                        gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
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
                                super::reactions::open_reactors(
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
                    let (audio, other): (Vec<Attachment>, Vec<Attachment>) = message
                        .attachments
                        .iter()
                        .cloned()
                        .partition(Attachment::is_audio);
                    let inline = crate::settings::inline_media();
                    let (videos, other): (Vec<Attachment>, Vec<Attachment>) =
                        other.into_iter().partition(|a| {
                            inline && a.is_playable_video() && video_poster(a).is_some()
                        });
                    s.children(render_attachments(&other))
                        .children(videos.iter().map(|a| self.video_player(a, cx)))
                        .children(audio.into_iter().map(|a| self.audio_player(a, cx)))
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

    /// Scrolls to the first unread message: the NEW divider when it's
    /// loaded, otherwise history around the last message read.
    pub fn jump_to_oldest_unread(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.rows.iter().position(|r| matches!(r, Row::NewMessages)) {
            self.list.scroll_to_reveal_item(ix);
            cx.notify();
        } else if let Some(last_read) = self.unread_after {
            let channel = self.channel;
            self.session
                .update(cx, |s, cx| s.jump_to(channel, last_read, cx));
        }
    }

    /// Opens the emoji picker for the composer.
    pub fn open_composer_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_picker(PickerTarget::Composer, window, cx);
    }

    /// Opens the GIF and sticker picker on `tab`; GIFs send as their link,
    /// stickers as stickers, replying if a reply is being written.
    fn open_media_picker(&mut self, tab: MediaTab, window: &mut Window, cx: &mut Context<Self>) {
        let (session, guild) = (self.session.clone(), self.guild(cx));
        let picker = cx.new(|cx| MediaPicker::new(session, guild, tab, window, cx));
        let subscription = cx.subscribe_in(
            &picker,
            window,
            |this, _, event: &MediaPickerEvent, window, cx| {
                let request = match event {
                    MediaPickerEvent::Gif { url } => Some(CreateMessage::text(url.clone())),
                    MediaPickerEvent::Sticker(id) => Some(CreateMessage {
                        nonce: Some(Snowflake::nonce().to_string()),
                        sticker_ids: vec![*id],
                        ..Default::default()
                    }),
                    MediaPickerEvent::Dismissed => None,
                };
                this.media_picker = None;
                if let Some(mut request) = request {
                    let channel = this.channel;
                    request.message_reference =
                        this.reply_to.take().map(|reply| MessageReference {
                            message_id: Some(reply),
                            channel_id: Some(channel),
                            fail_if_not_exists: Some(false),
                            ..Default::default()
                        });
                    this.session
                        .update(cx, |s, cx| s.send_message(channel, request, cx));
                    this.list.scroll_to_end();
                }
                this.focus_composer(window, cx);
                cx.notify();
            },
        );
        self.picker = None;
        self.media_picker = Some((picker, subscription));
        cx.notify();
    }

    fn open_picker(&mut self, target: PickerTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.media_picker = None;
        let guild = self
            .store(cx)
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
                        PickerTarget::React(message) | PickerTarget::SuperReact(message) => {
                            let channel = this.channel;
                            let emoji = item.emoji.clone();
                            let burst = matches!(target, PickerTarget::SuperReact(_));
                            this.session.update(cx, |session, cx| {
                                session.toggle_reaction(channel, message, emoji, burst, cx);
                            });
                        }
                    }
                }
                this.focus_composer(window, cx);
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
        let had_completion = previous.is_some();
        let channel = self.channel;
        let commands = text
            .starts_with('/')
            .then(|| self.session.update(cx, |s, cx| s.commands(channel, cx)));
        let found = match &commands {
            Some(commands) => complete_command(commands, &text, cursor),
            None => complete(self.store(cx), self.channel, &text, cursor),
        };
        self.completion = found.map(|mut c| {
            // Keep the highlighted row while the list stays the same length.
            if let Some(previous) = previous
                && previous.suggestions.len() == c.suggestions.len()
            {
                c.selected = previous.selected;
            }
            c
        });
        if had_completion || self.completion.is_some() {
            cx.notify();
        }
    }

    fn check_spelling(&mut self, cx: &mut Context<Self>) {
        let settings = AppSettings::get(cx);
        let misspelled = if settings.spellcheck {
            let text = self.composer.read(cx).value();
            crate::spell::misspellings(&text, &settings.dictionary)
        } else {
            Vec::new()
        };
        // The underlines are drawn by this view, so it redraws when they move.
        if misspelled != self.misspelled {
            self.misspelled = misspelled;
            cx.notify();
        }
    }

    /// The corrections to offer for a right-click in the composer, if the
    /// click (which moved the cursor) landed on a misspelled word.
    fn spelling_menu(&mut self, cx: &mut Context<Self>) -> Option<Vec<String>> {
        let cursor = self.composer.read(cx).cursor();
        let range = self
            .misspelled
            .iter()
            .find(|r| r.start <= cursor && cursor <= r.end)?
            .clone();
        let word = self
            .composer
            .read(cx)
            .value()
            .get(range.clone())?
            .to_owned();
        let suggestions = crate::spell::suggestions(&word);
        self.spelling = Some((range, suggestions.clone()));
        Some(suggestions)
    }

    /// Asks for an upload's alt text.
    fn describe_upload(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(upload) = self.uploads.get(index) else {
            return;
        };
        let current = upload.description.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Describe the picture for people who can't see it")
                .default_value(current)
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        let this = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (input, this) = (input.clone(), this.clone());
            dialog
                .w(px(420.))
                .title("Alt Text")
                .child(Input::new(&input))
                .footer(DialogFooter::new().child(
                    Button::new("alt-save").primary().label("Save").on_click(
                        move |_, window, cx| {
                            let text = input.read(cx).value().trim().to_owned();
                            this.update(cx, |this, cx| {
                                if let Some(upload) = this.uploads.get_mut(index) {
                                    upload.description = text;
                                }
                                cx.notify();
                            })
                            .ok();
                            window.close_dialog(cx);
                        },
                    ),
                ))
        });
    }

    /// Types `text` into the composer where the cursor is.
    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.composer
            .update(cx, |state, cx| state.replace(text, window, cx));
        self.focus_composer(window, cx);
    }

    fn use_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((range, suggestions)) = self.spelling.take() else {
            return;
        };
        let Some(word) = suggestions.into_iter().nth(index) else {
            return;
        };
        self.composer.update(cx, |state, cx| {
            state.set_selected_range(range, cx);
            state.replace(word, window, cx);
        });
        self.check_spelling(cx);
        cx.notify();
    }

    fn add_to_dictionary(&mut self, cx: &mut Context<Self>) {
        let Some((range, _)) = self.spelling.take() else {
            return;
        };
        let Some(word) = self
            .composer
            .read(cx)
            .value()
            .get(range)
            .map(str::to_lowercase)
        else {
            return;
        };
        AppSettings::update(cx, |s| {
            if !s.dictionary.contains(&word) {
                s.dictionary.push(word);
            }
        });
        self.check_spelling(cx);
        cx.notify();
    }

    /// Red wavy lines under the misspelled words, drawn over the composer
    /// where the textarea last laid them out.
    fn spelling_underlines(&self) -> impl IntoElement + use<> {
        let composer = self.composer.clone();
        let words = self.misspelled.clone();
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                let state = composer.read(cx);
                let style = UnderlineStyle {
                    color: Some(palette().danger),
                    thickness: px(1.),
                    wavy: true,
                };
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for range in &words {
                        let Some(word) = state.range_to_bounds(range) else {
                            continue;
                        };
                        // A word wrapped onto two lines comes back as one
                        // odd box; leave it unmarked.
                        if word.size.width <= px(0.) || word.size.height > px(30.) {
                            continue;
                        }
                        let baseline = point(word.origin.x, word.bottom() - px(3.));
                        window.paint_underline(baseline, word.size.width, &style);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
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

    /// Handles a navigation key in the composer; returns whether it was
    /// consumed. The textarea binds these keys to its own actions, which run
    /// before plain key listeners, so they're intercepted as actions.
    fn on_composer_key(
        &mut self,
        key: ComposerKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(completion) = self.completion.as_mut() {
            let count = completion.suggestions.len();
            match key {
                ComposerKey::Up => completion.selected = (completion.selected + count - 1) % count,
                ComposerKey::Down => completion.selected = (completion.selected + 1) % count,
                ComposerKey::Tab => {
                    self.accept_completion(None, window, cx);
                    return true;
                }
                ComposerKey::Escape => self.completion = None,
                ComposerKey::PageUp | ComposerKey::PageDown => return false,
            }
            cx.notify();
            return true;
        }
        match key {
            ComposerKey::Escape if self.reply_to.is_some() || self.editing.is_some() => {
                self.cancel_compose_mode(window, cx);
                true
            }
            // With nothing to cancel, Escape marks the channel read.
            ComposerKey::Escape => {
                self.mark_read(cx);
                false
            }
            // Page keys scroll the messages, a screen at a time.
            ComposerKey::PageUp | ComposerKey::PageDown => {
                let page = self.list.viewport_bounds().size.height * 0.9;
                let page = if key == ComposerKey::PageUp {
                    -page
                } else {
                    page
                };
                self.list.scroll_by(page);
                cx.notify();
                true
            }
            // Up in an empty composer edits your last message.
            ComposerKey::Up if self.composer.read(cx).value().is_empty() => {
                let store = self.store(cx);
                let me = store.my_id();
                let last = store
                    .messages(self.channel)
                    .and_then(|c| {
                        c.iter()
                            .rev()
                            .find(|m| m.author.id == me && m.kind.is_regular())
                    })
                    .map(|m| m.id);
                let Some(last) = last else {
                    return false;
                };
                self.start_edit(last, window, cx);
                true
            }
            _ => false,
        }
    }

    /// A capture-phase action listener that routes `key` to
    /// [`Self::on_composer_key`] and stops the textarea's own handling when
    /// it was consumed.
    fn composer_key_listener<A: Action>(
        key: ComposerKey,
        cx: &Context<Self>,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _: &A, window, cx| {
            if this.on_composer_key(key, window, cx) {
                cx.stop_propagation();
            }
        })
    }

    pub fn pick_files(&mut self, cx: &mut Context<Self>) {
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
            .store(cx)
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
    /// Built when the menu opens, so rows don't work it out every frame.
    fn message_menu(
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
                    super::forward::open_forward(session, channel, id, window, cx);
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
                    let reported = super::report::Reported::Message {
                        channel: view.channel,
                        message: id,
                    };
                    super::report::open(view.session.clone(), reported, window, cx);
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
            .map(|m| m.content.clone())
            .unwrap_or_default();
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
            LinkTarget::MaskedUrl(url) => super::links::open_masked(url, window, cx),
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

    pub fn jump_to(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        match self.message_row_index(message) {
            Some(index) => self.reveal_row(index),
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
        self.focus_composer(window, cx);
        self.invalidate_rows(cx);
    }

    fn start_edit(&mut self, message: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let content = self
            .store(cx)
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
        self.focus_composer(window, cx);
        self.invalidate_rows(cx);
    }

    fn cancel_compose_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            self.composer
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.reply_to = None;
        self.invalidate_rows(cx);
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
                        session.delete_message(channel, message, cx);
                    });
                    true
                })
        });
    }

    /// Above the composer of a message request: accept it or ignore it.
    fn render_message_request(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = palette();
        let store = self.store(cx);
        let channel = store
            .channels
            .get(&self.channel)
            .filter(|c| c.is_message_request)?;
        let name = store.private_channel_name(channel);
        let id = self.channel;
        let (accept, ignore) = (self.session.clone(), self.session.clone());
        Some(
            div()
                .mb_2()
                .p_3()
                .rounded_lg()
                .bg(palette.panel)
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .child(format!("{name} wants to message you. Accept to reply.")),
                )
                .child(
                    Button::new("ignore-request")
                        .small()
                        .secondary()
                        .label("Ignore")
                        .on_click(move |_, _, cx| {
                            ignore.update(cx, |s, cx| s.ignore_message_request(id, cx));
                        }),
                )
                .child(
                    Button::new("accept-request")
                        .small()
                        .primary()
                        .label("Accept")
                        .on_click(move |_, _, cx| {
                            accept.update(cx, |s, cx| s.accept_message_request(id, cx));
                        }),
                )
                .into_any_element(),
        )
    }

    fn render_compose_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let palette = palette();
        let store = self.store(cx);
        let label = if self.editing.is_some() {
            "Editing message".to_owned()
        } else {
            let id = self.reply_to?;
            let message = store.messages(self.channel).and_then(|c| c.find(id))?;
            format!("Replying to {}", store.author_name(message))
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

/// Images show inline and open the viewer on click; everything else is a
/// file card.
/// A forwarded message: a copy of another message's content under a
/// "Forwarded" label.
pub(super) fn render_forward(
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
                .children(render_attachments(&message.attachments))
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

/// Several pictures in one message share a grid, like Discord's mosaic;
/// everything else is listed on its own.
fn render_attachments(attachments: &[Attachment]) -> Vec<AnyElement> {
    let is_tile =
        |a: &&Attachment| a.is_image() && !a.is_spoiler() && crate::settings::inline_media();
    let tiles: Vec<&Attachment> = attachments.iter().filter(is_tile).collect();
    if tiles.len() < 2 {
        return attachments.iter().map(render_attachment).collect();
    }
    // Two pictures side by side, three or more in rows of three.
    let columns = if tiles.len() == 2 { 2 } else { 3 };
    let gap = 4;
    let cell = (400 - gap * (columns - 1)) / columns;
    let grid = div()
        .w(px(400.))
        .flex()
        .flex_wrap()
        .gap(px(gap as f32))
        .children(tiles.iter().map(|a| image_tile(a, (cell, cell), true)))
        .into_any_element();
    std::iter::once(grid)
        .chain(
            attachments
                .iter()
                .filter(|a| !is_tile(a))
                .map(render_attachment),
        )
        .collect()
}

/// A clickable picture that opens the image viewer. `cover` crops it to fill
/// `size` (grid cells); otherwise `size` already matches its shape.
pub(super) fn image_tile(
    attachment: &Attachment,
    (width, height): (u32, u32),
    cover: bool,
) -> AnyElement {
    let palette = palette();
    let original = (
        attachment.width.unwrap_or(width),
        attachment.height.unwrap_or(height),
    );
    let preview = super::media::media(proxied_image(
        &attachment.proxy_url,
        (width, height),
        original,
    ))
    .w(px(width as f32))
    .h(px(height as f32))
    .rounded_md()
    .bg(palette.input)
    .when(cover, |s| s.object_fit(ObjectFit::Cover));

    let url = attachment.proxy_url.clone();
    let full = attachment.url.clone();
    let full_width = attachment.width.unwrap_or(800);
    let full_height = attachment.height.unwrap_or(600);
    let (menu_url, filename) = (attachment.url.clone(), attachment.filename.clone());
    let alt = attachment.description.clone().filter(|d| !d.is_empty());
    div()
        .id(ElementId::Name(
            format!("attachment-{}", attachment.id).into(),
        ))
        .cursor_pointer()
        .child(preview)
        .on_click(move |_, window, cx| {
            // A search result around the picture would jump otherwise.
            cx.stop_propagation();
            open_image_viewer(
                url.clone(),
                full.clone(),
                full_width,
                full_height,
                window,
                cx,
            );
        })
        .when_some(alt, |s, alt| {
            s.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(alt.clone()).build(window, cx)
            })
        })
        .context_menu(move |menu, _, _| super::media::image_menu(menu, &menu_url, &filename))
        .into_any_element()
}

/// A video's poster frame (rendered by Discord's media proxy) with a play
/// button, sized for chat; None if its size isn't known.
fn video_poster(attachment: &Attachment) -> Option<Div> {
    if !attachment.is_video() || attachment.is_spoiler() {
        return None;
    }
    let (w, h) = (attachment.width?, attachment.height?);
    let (width, height) = fit(w, h, 400, 300);
    Some(
        div()
            .relative()
            .w(px(width as f32))
            .h(px(height as f32))
            .rounded_md()
            .overflow_hidden()
            .bg(palette().input)
            .cursor_pointer()
            .child(
                img(proxied_image(
                    &attachment.proxy_url,
                    (width, height),
                    (w, h),
                ))
                .size_full()
                .rounded_md(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(48.))
                            .rounded_full()
                            .bg(gpui_kit::black().opacity(0.6))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(gpui_kit::white())
                            .child(Icon::new(IconName::Play).size_6()),
                    ),
            ),
    )
}

fn render_attachment(attachment: &Attachment) -> AnyElement {
    let palette = palette();
    let inline = crate::settings::inline_media();
    if inline && attachment.is_image() && !attachment.is_spoiler() {
        let size = fit(
            attachment.width.unwrap_or(400),
            attachment.height.unwrap_or(300),
            400,
            300,
        );
        return image_tile(attachment, size, false);
    }
    let url = attachment.url.clone();
    let id = ElementId::Name(format!("attachment-{}", attachment.id).into());
    if let Some(poster) = video_poster(attachment).filter(|_| inline) {
        return poster
            .id(id)
            .tooltip(tip("Open video"))
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element();
    }
    div()
        .id(id)
        .max_w(px(420.))
        .p_3()
        .rounded_md()
        .bg(palette.sidebar)
        .border_1()
        .border_color(palette.divider)
        .flex()
        .items_center()
        .gap_3()
        .cursor_pointer()
        .child(
            Icon::new(IconName::File)
                .size_8()
                .text_color(palette.text_muted),
        )
        .child(
            div()
                .min_w_0()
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
                ),
        )
        .on_click(move |_, _, cx| cx.open_url(&url))
        .into_any_element()
}

/// Stickers render as images; Lottie stickers (vector animations) are
/// drawn on the CPU at the window's scale, then played like a GIF.
fn render_sticker(sticker: &StickerItem) -> AnyElement {
    if sticker.format_type == StickerItem::FORMAT_LOTTIE {
        let source = (
            sticker.url(STICKER_SIZE),
            (STICKER_SIZE * IMAGE_SCALE.load(Ordering::Relaxed)) as u16,
        );
        return super::media::lottie(source.0, source.1)
            .size(px(STICKER_SIZE as f32))
            .into_any_element();
    }
    super::media::media(sticker.url(320))
        .size(px(160.))
        .into_any_element()
}

/// Stickers are drawn this many points square.
const STICKER_SIZE: u32 = 160;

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
        Some(url) => super::media::media(url).size(px(16.)).into_any_element(),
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

/// The window's scale factor, rounded up, which proxied images are fetched
/// at so they're sharp without decoding more pixels than the screen shows.
static IMAGE_SCALE: AtomicU32 = AtomicU32::new(2);

pub fn set_image_scale(scale: f32) {
    IMAGE_SCALE.store(scale.ceil().clamp(1., 4.) as u32, Ordering::Relaxed);
}

/// The media proxy URL for an image shown at `(w, h)` logical pixels, in
/// device pixels but never more than the original.
pub fn proxied_image(
    proxy_url: &str,
    (w, h): (u32, u32),
    (original_w, original_h): (u32, u32),
) -> String {
    let scale = IMAGE_SCALE.load(Ordering::Relaxed);
    let (w, h) = fit(w * scale, h * scale, original_w, original_h);
    crabcord_api::cdn::resized(proxy_url, w, h)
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

impl ChatView {
    fn render_header(&self, cx: &Context<Self>) -> Div {
        let palette = palette();
        let store = self.store(cx);
        let channel = store.channels.get(&self.channel);
        let show_members_button =
            channel.is_some_and(|c| c.guild_id.is_some() || c.kind == ChannelType::GroupDm);
        let dm_avatar = channel
            .filter(|c| c.kind.is_private())
            .map(|c| super::sidebar::private_channel_avatar(store, c));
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
    fn render_present_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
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
    fn render_preview_bar(&self, guild: Snowflake, cx: &Context<Self>) -> AnyElement {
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

    /// The suggestion list, reply/edit bar, queued uploads and text area, or
    /// a notice when the user can't post here.
    fn render_composer(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        if let Some(guild) = self
            .guild(cx)
            .filter(|guild| self.store(cx).previewing.contains(guild))
        {
            return self.render_preview_bar(guild, cx);
        }
        let can_send = self
            .store(cx)
            .permissions_in(self.channel)
            .contains(Permissions::SEND_MESSAGES);
        if !can_send {
            return div()
                .h(px(56.))
                .rounded_lg()
                .border_1()
                .border_color(palette.divider)
                .bg(palette.input)
                .px_4()
                .flex()
                .items_center()
                .text_color(palette.text_faint)
                .child("You do not have permission to send messages in this channel.")
                .into_any_element();
        }

        let session = self.session.read(cx);
        if let Some((channel, recorder)) = &session.recording
            && *channel == self.channel
        {
            return self.render_recording(recorder.seconds(), cx);
        }
        let can_poll = self
            .store(cx)
            .permissions_in(self.channel)
            .contains(Permissions::SEND_POLLS)
            && self.editing.is_none();
        let can_record = self
            .store(cx)
            .permissions_in(self.channel)
            .contains(Permissions::SEND_VOICE_MESSAGES)
            && self.uploads.is_empty()
            && self.editing.is_none()
            && self.composer.read(cx).value().is_empty();

        let upload_chips = self.uploads.iter().enumerate().map(|(index, upload)| {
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
                cx.listener(move |this, _, window, cx| this.describe_upload(index, window, cx)),
            )
        });
        let textarea = Textarea::new(&self.composer)
            .appearance(false)
            .context_menu({
                let this = cx.weak_entity();
                move |mut menu, _, cx| {
                    let suggestions = this
                        .update(cx, |this, cx| this.spelling_menu(cx))
                        .ok()
                        .flatten();
                    if let Some(suggestions) = suggestions {
                        let actions: [Box<dyn Action>; crate::spell::MAX_SUGGESTIONS] = [
                            Box::new(actions::UseSuggestion1),
                            Box::new(actions::UseSuggestion2),
                            Box::new(actions::UseSuggestion3),
                            Box::new(actions::UseSuggestion4),
                            Box::new(actions::UseSuggestion5),
                        ];
                        for (word, action) in suggestions.into_iter().zip(actions) {
                            menu = menu.menu(word, action);
                        }
                        menu = menu
                            .menu("Add to Dictionary", Box::new(actions::AddToDictionary))
                            .separator();
                    }
                    menu.menu("Cut", Box::new(input::Cut))
                        .menu("Copy", Box::new(input::Copy))
                        .menu("Paste", Box::new(input::Paste))
                        .separator()
                        .menu("Select All", Box::new(input::SelectAll))
                }
            })
            .on_paste({
                let this = cx.weak_entity();
                move |item, _, cx| {
                    this.update(cx, |this, cx| this.paste(item, cx))
                        .unwrap_or(false)
                }
            });

        div()
            .flex()
            .flex_col()
            .when_some(self.completion.as_ref(), |s, completion| {
                let this = cx.weak_entity();
                s.child(render_suggestions(completion, move |index, window, cx| {
                    this.update(cx, |this, cx| {
                        this.accept_completion(Some(index), window, cx);
                    })
                    .ok();
                }))
            })
            .children(self.render_message_request(cx))
            .children(self.render_compose_bar(cx))
            .when(!self.uploads.is_empty(), |s| {
                s.child(
                    div()
                        .flex()
                        .gap_2()
                        .p_2()
                        .rounded_t_lg()
                        .bg(palette.input)
                        .children(upload_chips),
                )
            })
            .child(
                div()
                    .rounded_lg()
                    .border_1()
                    .border_color(palette.divider)
                    .bg(palette.input)
                    .px_2()
                    .py(px(6.))
                    .flex()
                    .items_start()
                    .gap_1()
                    .child(
                        composer_button("attach", IconName::CirclePlus)
                            .tooltip(tip("Upload a File"))
                            .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))),
                    )
                    .when(can_poll, |s| {
                        s.child(
                            composer_button("create-poll", IconName::ChartBar)
                                .tooltip(tip("Create Poll"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    super::poll::open_create_poll(
                                        this.session.clone(),
                                        this.channel,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    })
                    .capture_action(Self::composer_key_listener::<input::MoveUp>(
                        ComposerKey::Up,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::MoveDown>(
                        ComposerKey::Down,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::IndentInline>(
                        ComposerKey::Tab,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::Escape>(
                        ComposerKey::Escape,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::MovePageUp>(
                        ComposerKey::PageUp,
                        cx,
                    ))
                    .capture_action(Self::composer_key_listener::<input::MovePageDown>(
                        ComposerKey::PageDown,
                        cx,
                    ))
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion1, window, cx| {
                            this.use_suggestion(0, window, cx);
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion2, window, cx| {
                            this.use_suggestion(1, window, cx);
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion3, window, cx| {
                            this.use_suggestion(2, window, cx);
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion4, window, cx| {
                            this.use_suggestion(3, window, cx);
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &actions::UseSuggestion5, window, cx| {
                            this.use_suggestion(4, window, cx);
                        }),
                    )
                    .on_action(cx.listener(|this, _: &actions::AddToDictionary, _, cx| {
                        this.add_to_dictionary(cx);
                    }))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(textarea)
                            .when(!self.misspelled.is_empty(), |s| {
                                s.child(self.spelling_underlines())
                            }),
                    )
                    .when(can_record, |s| {
                        s.child(
                            composer_button("record-voice", IconName::Mic)
                                .tooltip(tip("Record a Voice Message"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let channel = this.channel;
                                    this.session
                                        .update(cx, |s, cx| s.start_recording(channel, cx));
                                })),
                        )
                    })
                    .child(
                        composer_button("gif-button", IconName::ImagePlay)
                            .tooltip(tip("Open GIF Picker"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_media_picker(MediaTab::Gifs, window, cx);
                            })),
                    )
                    .child(
                        composer_button("sticker-button", IconName::Sticker)
                            .tooltip(tip("Open Sticker Picker"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_media_picker(MediaTab::Stickers, window, cx);
                            })),
                    )
                    .child(
                        composer_button("emoji-button", IconName::FaceSlightlySmilingPlus)
                            .tooltip(tip("Select Emoji"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_picker(PickerTarget::Composer, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The composer while a voice message records: a timer, and buttons to
    /// throw it away or send it.
    fn render_recording(&self, seconds: f64, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let elapsed = seconds as u64;
        div()
            .h(px(52.))
            .rounded_lg()
            .border_1()
            .border_color(palette.divider)
            .bg(palette.input)
            .px_2()
            .flex()
            .items_center()
            .gap_3()
            .child(
                composer_button("discard-voice", IconName::Trash)
                    .tooltip(tip("Discard"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.session.update(cx, |s, cx| s.cancel_recording(cx));
                    })),
            )
            .child(div().size(px(10.)).rounded_full().bg(palette.danger))
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(palette.text)
                    .child(format!("Recording… {}:{:02}", elapsed / 60, elapsed % 60)),
            )
            .child(
                Button::new("send-voice")
                    .small()
                    .primary()
                    .label("Send")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let channel = this.channel;
                        let reply = this.reply_to.take().map(|reply| MessageReference {
                            message_id: Some(reply),
                            channel_id: Some(channel),
                            fail_if_not_exists: Some(false),
                            ..Default::default()
                        });
                        this.session.update(cx, |s, cx| s.send_recording(reply, cx));
                        this.list.scroll_to_end();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}

/// How often the typing indicator redraws.
const TYPING_REFRESH: Duration = Duration::from_millis(400);

/// Three dots lighting up in turn while someone types. They step with the
/// typing refresh rather than animating every frame, which would redraw the
/// whole chat continuously in busy channels.
fn typing_dots() -> impl IntoElement {
    let palette = palette();
    let step = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        / TYPING_REFRESH.as_millis()) as usize;
    div().flex().gap(px(3.)).children((0..3).map(move |index| {
        div()
            .size(px(5.))
            .rounded_full()
            .bg(palette.text_muted)
            .opacity(if step % 3 == index { 1.0 } else { 0.35 })
    }))
}

fn typing_text(store: &Store, guild: Option<Snowflake>, typing: &[Snowflake]) -> Option<String> {
    let name = |user: &Snowflake| store.display_name(guild, *user);
    match typing {
        [] => None,
        [a] => Some(format!("{} is typing…", name(a))),
        [a, b] => Some(format!("{} and {} are typing…", name(a), name(b))),
        [a, b, c] => Some(format!(
            "{}, {} and {} are typing…",
            name(a),
            name(b),
            name(c)
        )),
        _ => Some("Several people are typing…".to_owned()),
    }
}

/// The message rows as their own cached view, so redraws of the header,
/// composer or typing line don't rebuild every visible message. The chat
/// keeps the rows' state and notifies this view whenever it changes.
pub struct MessageList {
    chat: WeakEntity<ChatView>,
    list: ListState,
}

impl Render for MessageList {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let chat = self.chat.clone();
        list(self.list.clone(), move |index, window, cx| {
            chat.update(cx, |chat, cx| chat.render_row(index, window, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .size_full()
        .pb_2()
    }
}

/// "Someone is typing…" under the composer, as its own view so its stepping
/// dots don't redraw the chat.
pub struct TypingIndicator {
    session: Entity<Session>,
    channel: Snowflake,
    _refresh: Option<Task<()>>,
    _subscription: Subscription,
}

impl TypingIndicator {
    fn new(session: Entity<Session>, channel: Snowflake, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&session, |this, _, event: &SessionEvent, cx| {
            if let SessionEvent::Changed(Change::Typing(id)) = event
                && *id == this.channel
            {
                this.watch(cx);
            }
        });
        let mut this = Self {
            session,
            channel,
            _refresh: None,
            _subscription: subscription,
        };
        if !this.session.read(cx).store.typing_users(channel).is_empty() {
            this.watch(cx);
        }
        this
    }

    /// Redraws while anyone is typing so the dots step and the indicator
    /// expires.
    fn watch(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self._refresh.is_some() {
            return;
        }
        self._refresh = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TYPING_REFRESH).await;
                let still_typing = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        let store = &this.session.read(cx).store;
                        !store.typing_users(this.channel).is_empty()
                    })
                    .unwrap_or(false);
                if !still_typing {
                    break;
                }
            }
            this.update(cx, |this, _| this._refresh = None).ok();
        }));
    }
}

impl Render for TypingIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = store.channels.get(&self.channel).and_then(|c| c.guild_id);
        let text = typing_text(store, guild, &store.typing_users(self.channel));
        div()
            .h(px(24.))
            .text_xs()
            .text_color(palette.text_muted)
            .flex()
            .items_center()
            .gap_1p5()
            .when(text.is_some(), |s| s.child(typing_dots()))
            .children(text)
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.chat)
            .relative()
            .children(self.expanded_video(window, cx))
            .when_some(self.media_picker.as_ref(), |s, (picker, _)| {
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
            .child(self.render_header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .children(super::call::render_call_stage(
                                &self.session,
                                self.channel,
                                cx,
                            ))
                            .child(
                                self.messages
                                    .clone()
                                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
                            )
                            .children(self.render_present_bar(cx))
                            .child(
                                div()
                                    .flex_none()
                                    .px_4()
                                    .child(self.render_composer(cx))
                                    .child(self.typing.clone()),
                            ),
                    )
                    .children(self.aside.clone().map(|aside| {
                        div()
                            .flex_none()
                            .h_full()
                            .border_l_1()
                            .border_color(palette.divider)
                            .child(
                                aside.cached(
                                    StyleRefinement::default()
                                        .w(super::members::MEMBER_LIST_WIDTH)
                                        .h_full(),
                                ),
                            )
                    })),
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

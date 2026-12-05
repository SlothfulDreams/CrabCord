//! A channel's message list and composer.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use crabcord_api::Snowflake;
use crabcord_store::{Change, Store};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, SessionEvent};
use crate::settings::AppSettings;
use crate::theme::palette;

pub(crate) mod attachments;
mod composer;
mod header;
pub mod message;
mod rows;
mod typing;

pub(crate) use attachments::image_tile;
use attachments::{ClipState, PlayingClip};
pub use attachments::{fit, proxied_image, set_image_scale};
use composer::PickerTarget;
use composer::autocomplete::Completion;
use composer::emoji_picker::EmojiPicker;
use composer::media_picker::MediaPicker;
use composer::uploads::Upload;
pub use message::format_timestamp;
pub(crate) use message::render_forward;
use rows::{LOAD_MORE_THRESHOLD, MessageList, Row};
use typing::TypingIndicator;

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
    /// Drawn beside the messages, under the header, this wide: the member
    /// list or search results.
    aside: Option<(AnyView, Pixels)>,
    reply_to: Option<Snowflake>,
    /// Discord's "@ ON": whether a reply pings the person replied to.
    reply_mention: bool,
    /// When the message being written is to be sent, if it's scheduled.
    scheduled_for: Option<chrono::DateTime<chrono::Local>>,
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
    /// The search filters listed under the search box.
    search_filters: bool,
    /// The GIF and sticker picker, when open.
    media_picker: Option<(Entity<MediaPicker>, Subscription)>,
    completion: Option<Completion>,
    /// Videos played in this channel, by attachment.
    videos: HashMap<Snowflake, Entity<attachments::inline_video::InlineVideo>>,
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
                Some(c) => format!("Message #{}", c.name.as_deref().unwrap_or_default()),
                None => "Message".to_owned(),
            }
        };
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 12)
                .submit_on_enter(true)
                .placeholder(placeholder)
        });

        let search_placeholder = {
            let store = &session.read(cx).store;
            let found = store.channels.get(&channel);
            match found.and_then(|c| store.guilds.get(&c.guild_id?)) {
                Some(guild) => format!("Search {}", guild.properties.name),
                // A DM is searched by the other person's username.
                None => match found.filter(|c| c.kind == crabcord_api::models::ChannelType::Dm) {
                    Some(dm) => dm
                        .recipient_ids
                        .first()
                        .and_then(|u| store.user(*u))
                        .map_or_else(|| "Search".to_owned(), |u| format!("Search {}", u.username)),
                    None => found.filter(|c| c.kind.is_private()).map_or_else(
                        || "Search".to_owned(),
                        |c| format!("Search {}", store.private_channel_name(c)),
                    ),
                },
            }
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder));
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
            cx.subscribe(
                &search,
                |this, search, event: &InputEvent, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.search_filters = false;
                        let query = search.read(cx).value().trim().to_owned();
                        if !query.is_empty() {
                            cx.emit(ChatEvent::Search(query));
                        }
                        cx.notify();
                    }
                    // Discord offers its filters while the search box has focus.
                    InputEvent::Focus => {
                        this.search_filters = true;
                        cx.notify();
                    }
                    _ => {}
                },
            ),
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
            cx.subscribe(
                &session,
                move |this, _, event: &SessionEvent, cx| match event {
                    SessionEvent::VideoFrame if this.showing_call => cx.notify(),
                    SessionEvent::RecordingTick if this.showing_recording => cx.notify(),
                    SessionEvent::InvitesResolved => this.invalidate_rows(cx),
                    SessionEvent::Changed(change) => match change {
                        Change::Messages(id) if *id == this.channel => {
                            this.rebuild_rows(cx);
                            if this.list.is_following_tail() {
                                this.mark_read(cx);
                            }
                        }
                        // Members and guild updates change author names, colours,
                        // roles, permissions and DM titles.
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
                    },
                    _ => {}
                },
            ),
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
            cx.new(|_| MessageList {
                chat,
                list,
                autoscroll: None,
            })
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
            reply_mention: true,
            scheduled_for: None,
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
            search_filters: false,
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

    pub fn set_aside(&mut self, aside: Option<(AnyView, Pixels)>, cx: &mut Context<Self>) {
        let unchanged = self.aside.as_ref().map(|(view, _)| view.entity_id())
            == aside.as_ref().map(|(view, _)| view.entity_id());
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
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.chat_bg)
            .relative()
            .children(self.expanded_video(window, cx))
            .when_some(self.media_picker.as_ref(), |s, (picker, _)| {
                s.child(
                    deferred(
                        div()
                            .absolute()
                            .right_4()
                            .bottom(px(72.))
                            .child(crate::ui::pop_in("media-picker", picker.clone())),
                    )
                    .with_priority(1),
                )
            })
            .when(self.search_filters, |s| {
                s.child(deferred(self.render_search_filters(window, cx)).with_priority(1))
            })
            .when_some(self.picker.as_ref(), |s, (picker, _, _)| {
                s.child(
                    deferred(
                        div()
                            .absolute()
                            .right_4()
                            .bottom(px(72.))
                            .child(crate::ui::pop_in("emoji-picker", picker.clone())),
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
                                // The typing line floats over the bottom of the
                                // messages, so the composer sits 8px off the
                                // window's edge as Discord's does.
                                div()
                                    .flex_none()
                                    .relative()
                                    .px_2()
                                    .pb_2()
                                    .child(
                                        div()
                                            .absolute()
                                            .left_4()
                                            .right_4()
                                            .bottom_full()
                                            .child(self.typing.clone()),
                                    )
                                    .child(self.render_composer(cx)),
                            ),
                    )
                    .children(self.aside.clone().map(|aside| {
                        div()
                            .flex_none()
                            .h_full()
                            .border_l_1()
                            .border_color(palette.divider)
                            // The DM profile is cheap and its pictures arrive
                            // after it's drawn; only the member list is kept
                            // from frame to frame.
                            .map(|s| {
                                if aside.1 == px(crate::ui::profile::PANEL_WIDTH) {
                                    s.w(aside.1).h_full().child(aside.0)
                                } else {
                                    s.child(
                                        aside
                                            .0
                                            .cached(StyleRefinement::default().w(aside.1).h_full()),
                                    )
                                }
                            })
                    })),
            )
    }
}

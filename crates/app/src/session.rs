//! The logged-in session: REST client, gateway connection and the store,
//! wrapped in a GPUI entity that emits [`SessionEvent`]s as state changes.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Context as _;

use crate::go_live::{GoLive, stream_key};
use chrono::{DateTime, Utc};
use crabcord_api::commands::CommandEntry;
use crabcord_api::interactions::{ComponentUse, InteractionTarget};
use crabcord_api::models::{
    Activity, ActivityType, Invite, Message, MessageReference, PartialEmoji, SoundboardSound,
    Status, UserProfile,
};
use crabcord_api::{Anchor, Client, CreateMessage, MessagesQuery, Snowflake};
use crabcord_gateway::{Command, Event, Gateway, GatewayEvent, GuildSubscription};
use crabcord_store::{Change, PendingMessage, Store};
use crabcord_voice::audio::{AudioConfig, AudioSource};
use crabcord_voice::sounds::Sound;
use crabcord_voice::{VideoSource, VoiceConnection, VoiceEvent, VoiceInfo};

use crate::settings::{AppSettings, TtsNotifications};
use crate::voice::{VoiceCall, VoiceSettings};

mod activity;
use gpui_kit::*;

/// Messages per history request.
pub const PAGE_SIZE: u8 = 50;

/// How long read acks are collected before being sent.
const ACK_DELAY: Duration = Duration::from_secs(3);

/// After a history request fails, scrolling won't retry it for this long.
const FAILED_LOAD_COOLDOWN: Duration = Duration::from_secs(10);

/// Minimum time between presence updates caused by games.
const GAME_PRESENCE_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Ready,
    Reconnecting,
}

/// A history jump waiting for the page being loaded.
enum Jump {
    To(Snowflake),
    Present,
}

/// A nonce for an interaction: a snowflake for now, as the web client uses.
fn interaction_nonce() -> Snowflake {
    Snowflake::from_timestamp_ms(Utc::now().timestamp_millis().max(0) as u64)
}

/// Moves your poll votes on `message` from the `from` answers to `to`.
fn shift_poll_votes(
    cache: &mut crabcord_store::MessageCache,
    message: Snowflake,
    from: &[u64],
    to: &[u64],
) {
    for answer in from.iter().filter(|a| !to.contains(a)) {
        cache.poll_vote(message, *answer, -1, true);
    }
    for answer in to.iter().filter(|a| !from.contains(a)) {
        cache.poll_vote(message, *answer, 1, true);
    }
}

/// Tries at fetching a slash command index Discord is still building.
const COMMAND_INDEX_ATTEMPTS: usize = 4;
const COMMAND_INDEX_RETRY: Duration = Duration::from_secs(5);
/// How long a button or menu waits for its app before showing it failed.
/// Apps must answer within 3 seconds, after which Discord reports failure
/// itself, so a longer silence means the gateway's reply was lost.
const INTERACTION_TIMEOUT: Duration = Duration::from_secs(15);

/// Waits before each retry of a failed invite lookup.
const INVITE_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];

/// Media reconnects tried before a dropped call is left to the user.
const MAX_VOICE_RECONNECTS: u32 = 4;

#[derive(Debug, Clone)]
pub enum SessionEvent {
    Changed(Change),
    /// A call or Go Live video showed a new frame. Only the call stage
    /// redraws for it; notifying the session would redraw every view that
    /// watches it, 30 times a second per video.
    VideoFrame,
    /// A voice message recording's timer moved on; only the composer shows it.
    RecordingTick,
    /// The token stopped working; the user must log in again.
    LoggedOut,
    /// A message arrived that may be read aloud: if it's a /tts one in
    /// the open channel, or text-to-speech notifications are on for it.
    Speak {
        channel: Snowflake,
        text: String,
        /// Sent with /tts.
        tts: bool,
        /// It would show a notification.
        notifies: bool,
    },
    /// An activity asks to access your account; the window asks you, then
    /// answers with [`Session::answer_activity_authorize`].
    AuthorizeActivity {
        app: String,
        scopes: Vec<String>,
        nonce: String,
        args: serde_json::Value,
    },
    /// An activity wants a link opened (after asking, if it's unfamiliar).
    OpenActivityLink(SharedString),
    /// Switch to a saved account, or to the login screen to add one (None).
    SwitchAccount(Option<Snowflake>),
    /// A REST request failed in a way the user should know about.
    Error(SharedString),
    /// Something worth a brief note, like a link copied.
    Notice(SharedString),
    /// An invite preview finished loading.
    InvitesResolved,
    /// A message that should raise a desktop notification.
    Notify {
        channel: Snowflake,
        title: SharedString,
        body: SharedString,
    },
    /// Server Settings were asked for, from a menu.
    OpenServerSettings(Snowflake),
    /// An app answered an interaction with a form to fill in.
    OpenModal(Arc<crabcord_gateway::InteractionModal>),
    /// A server being previewed has arrived, to be shown.
    ShowPreview(Snowflake),
    /// Someone is to be @mentioned in the message being written.
    Mention(Snowflake),
    /// A channel is to be opened, wherever it is.
    OpenChannel(Snowflake),
}

/// Things to do on a stage.
#[derive(Debug, Clone, Copy)]
pub enum StageAction {
    /// Raise your hand.
    RequestToSpeak,
    LowerHand,
    /// Become a speaker: accepting an invitation, or as a moderator.
    Speak,
    /// Go back to the audience, or turn an invitation down.
    Listen,
    /// Invite someone to speak (moderators).
    Invite(Snowflake),
    /// Move a speaker to the audience, or dismiss a request (moderators).
    SendToAudience(Snowflake),
}

/// Your vote changes on a poll that Discord hasn't answered yet.
#[derive(Debug, Clone)]
struct PollVotes {
    /// The answers Discord last accepted, to fall back to.
    confirmed: Vec<u64>,
    /// Counts changes, so only the newest one settles the poll.
    latest: u64,
}

/// A component interaction sent from this session, until Discord answers.
struct PendingInteraction {
    channel: Snowflake,
    message: Snowflake,
    custom_id: String,
}

/// What a server's voice moderators may do to someone in its calls.
#[derive(Debug, Clone, Copy)]
pub enum VoiceModeration {
    Mute(bool),
    Deafen(bool),
    /// Into another voice channel, or out of voice with `None`.
    Move(Option<Snowflake>),
}

/// One change to your notification settings for a server.
#[derive(Debug, Clone, Copy)]
pub enum NotificationChange {
    Level(crabcord_api::models::NotificationLevel),
    SuppressEveryone(bool),
    SuppressRoles(bool),
    HideMutedChannels(bool),
    /// A channel's own level; `Inherit` follows its category or server.
    Channel(Snowflake, crabcord_api::models::NotificationLevel),
    /// Whether a channel is one you've picked in Browse Channels.
    OptIn(Snowflake, bool),
    /// Whether the channel list shows only the channels you've picked.
    PickedChannelsOnly(bool),
}

/// Your guild settings flag: the channel list shows only picked channels.
pub const OPT_IN_CHANNELS_ON: u64 = 1 << 14;
/// The flag a channel you've picked carries.
pub const OPT_IN_ENABLED: u64 = 1 << 12;

#[derive(Debug, Clone)]
pub enum ModerationAction {
    Kick {
        guild: Snowflake,
        user: Snowflake,
    },
    Ban {
        guild: Snowflake,
        user: Snowflake,
        delete_seconds: u32,
    },
    /// `seconds == 0` removes the timeout.
    Timeout {
        guild: Snowflake,
        user: Snowflake,
        seconds: u32,
    },
    /// Sets someone's nickname (yours with `user` None); `nick` None
    /// clears it.
    Nickname {
        guild: Snowflake,
        user: Option<Snowflake>,
        nick: Option<String>,
    },
    /// Sets your avatar in one server, as a data URI; None goes back to
    /// your own.
    ServerAvatar {
        guild: Snowflake,
        avatar: Option<String>,
    },
    /// Gives a member a role, or takes it away.
    Role {
        guild: Snowflake,
        user: Snowflake,
        role: Snowflake,
        on: bool,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum RelationshipAction {
    Accept(Snowflake),
    Remove(Snowflake),
    Block(Snowflake),
}

/// How long a fetched profile is reused.
const PROFILE_TTL: Duration = Duration::from_secs(5 * 60);

/// An invite linked in a message, as far as it's known.
pub enum InvitePreview {
    /// Not loaded (yet, or after a failed request).
    Loading,
    Valid(Box<Invite>),
    /// Expired, revoked or never existed.
    Invalid,
}

pub struct Session {
    pub store: Store,
    pub client: Client,
    pub gateway: Gateway,
    pub connection: ConnectionState,
    /// Channels with a history request in flight.
    loading: HashSet<Snowflake>,
    /// Jumps asked for while the channel's history was already loading.
    queued_jumps: HashMap<Snowflake, Jump>,
    /// Channels whose last history request failed, and when.
    failed_loads: HashMap<Snowflake, Instant>,
    pub voice: Option<VoiceCall>,
    pub voice_settings: VoiceSettings,
    _voice_events: Option<Task<()>>,
    /// The activity you're in, running in its own window.
    activity: Option<activity::RunningActivity>,
    /// The app whose sound a Go Live stream sends, instead of everything
    /// the computer plays.
    pub stream_app: Option<crabcord_voice::app_audio::PlayingApp>,
    /// An activity you started, by channel and app, waiting for Discord
    /// to say it's running so it can be opened.
    starting_activity: Option<(Snowflake, Snowflake)>,
    /// The activities that can be started, by server (None for calls),
    /// once loaded; an empty shelf while it loads.
    activity_shelves: HashMap<Option<Snowflake>, Arc<crabcord_api::models::ActivityShelf>>,
    _voice_retry: Option<Task<()>>,
    /// Channel → newest read message, waiting to be sent to Discord.
    pending_acks: HashMap<Snowflake, Snowflake>,
    /// Guild members already asked for, so each is requested only once.
    requested_members: HashSet<(Snowflake, Snowflake)>,
    /// Guild → subscription last sent with opcode 37.
    subscriptions: HashMap<Snowflake, GuildSubscription>,
    ack_flush: Option<Task<()>>,
    /// The activity a game reported over local RPC, by connection.
    game_activity: Option<(u64, serde_json::Value)>,
    /// Counts Rich Presence updates, so a slow asset lookup for one that has
    /// since been replaced or cleared is dropped.
    activity_updates: u64,
    /// Rich Presence image lookups, so repeated updates don't hit the API.
    assets: Arc<Mutex<AssetCache>>,
    last_game_presence: Option<Instant>,
    /// Invite previews by code, so each code is fetched once.
    invites: HashMap<String, InvitePreview>,
    /// Slash commands by index scope (see `Client::command_index`).
    command_indexes: HashMap<String, Rc<Vec<CommandEntry>>>,
    /// Index scopes being fetched.
    fetching_indexes: HashSet<String>,
    /// Indexes that couldn't be fetched; text naming no known command is
    /// then sent as a message rather than held back.
    failed_indexes: HashSet<String>,
    /// Push-to-talk outside CrabCord's window, while that mode is on.
    global_ptt: Option<crate::global_ptt::GlobalPtt>,
    _settings: Subscription,
    /// A voice message being recorded, and the channel it's for.
    pub recording: Option<(Snowflake, crabcord_voice::recorder::Recorder)>,
    _recording_tick: Option<Task<()>>,
    /// Counts recording starts, discards and sends, so a microphone that
    /// opens after the user moved on is closed instead of recorded.
    recording_turn: u64,
    /// Your Go Live stream, and the stream you're watching.
    pub streaming: Option<GoLive>,
    pub watching: Option<GoLive>,
    _stream_events: Option<Task<()>>,
    _watch_events: Option<Task<()>>,
    /// Apps whose names have been asked for, to label their activities.
    requested_app_names: HashSet<Snowflake>,
    /// Discord's built-in sounds, once fetched.
    default_sounds: Option<Arc<Vec<SoundboardSound>>>,
    /// Server soundboards, by guild, and whether they've been asked for.
    guild_sounds: HashMap<Snowflake, Vec<SoundboardSound>>,
    sounds_requested: bool,
    /// Sounds decoded for playing, by sound ID.
    decoded_sounds: HashMap<Snowflake, Arc<[f32]>>,
    /// Sounds playing on the speakers right now.
    playing_sounds: Vec<crabcord_voice::clip::ClipPlayer>,
    /// Interface sounds still playing.
    ui_sounds: Vec<crabcord_voice::clip::ClipPlayer>,
    /// A DM call ringing you, which you haven't joined or declined.
    pub incoming_call: Option<Snowflake>,
    _ringing: Option<Task<()>>,
    /// Polls with vote changes in flight.
    poll_votes: HashMap<Snowflake, PollVotes>,
    /// Component interactions waiting on Discord, by nonce.
    pending_interactions: HashMap<String, PendingInteraction>,
    /// Messages whose last component interaction failed.
    failed_interactions: HashSet<Snowflake>,
    /// Each channel's pinned messages, with the pin timestamp they were
    /// fetched at; a newer pin (or unpin) makes them stale.
    pins: HashMap<Snowflake, (Option<DateTime<Utc>>, Vec<Message>)>,
    /// Profiles fetched recently, by user and the server they were viewed in.
    profiles: HashMap<(Snowflake, Option<Snowflake>), (Instant, UserProfile)>,
    game_presence_flush: Option<Task<()>>,
    rpc_events: Option<Task<()>>,
    _pump: Task<()>,
}

impl EventEmitter<SessionEvent> for Session {}

/// The Tokio runtime networking and media run on, alongside GPUI's own
/// executor.
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("crabcord-net")
            .enable_all()
            .build()
            .expect("tokio runtime starts")
    })
}

/// Runs a future on the Tokio runtime (where HTTP and the gateway live)
/// and awaits it from GPUI's executor.
pub fn on_tokio<F>(future: F) -> impl Future<Output = F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let handle = runtime().spawn(future);
    async move {
        match handle.await.map_err(tokio::task::JoinError::try_into_panic) {
            Ok(output) => output,
            // Carry the task's own panic over rather than a new one.
            Err(Ok(panic)) => std::panic::resume_unwind(panic),
            // Only at shutdown, when the runtime cancels what's left.
            Err(Err(cancelled)) => panic!("{cancelled}"),
        }
    }
}

impl Session {
    pub fn new(client: Client, cx: &mut Context<Self>) -> Self {
        let (gateway, mut events) = Gateway::spawn(
            runtime().handle(),
            client.token(),
            client.properties().clone(),
        );
        let pump = cx.spawn(async move |this, cx| {
            while let Some(first) = events.recv().await {
                // Drain whatever else is queued so a burst becomes one update.
                let mut batch = vec![first];
                while let Ok(next) = events.try_recv() {
                    batch.push(next);
                }
                let alive = this.update(cx, |this, cx| {
                    for event in batch {
                        this.handle_gateway_event(event, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let mut session = Self {
            store: Store::new(),
            client,
            gateway,
            connection: ConnectionState::Connecting,
            loading: HashSet::new(),
            failed_loads: HashMap::new(),
            queued_jumps: HashMap::new(),
            pending_acks: HashMap::new(),
            requested_members: HashSet::new(),
            subscriptions: HashMap::new(),
            ack_flush: None,
            voice: None,
            voice_settings: VoiceSettings::new(),
            _voice_events: None,
            activity: None,
            stream_app: None,
            starting_activity: None,
            activity_shelves: HashMap::new(),
            _voice_retry: None,
            game_activity: None,
            activity_updates: 0,
            assets: Arc::default(),
            last_game_presence: None,
            invites: HashMap::new(),
            command_indexes: HashMap::new(),
            fetching_indexes: HashSet::new(),
            failed_indexes: HashSet::new(),
            global_ptt: None,
            _settings: cx.observe_global::<AppSettings>(Self::sync_global_ptt),
            recording: None,
            _recording_tick: None,
            recording_turn: 0,
            streaming: None,
            watching: None,
            _stream_events: None,
            _watch_events: None,
            requested_app_names: HashSet::new(),
            default_sounds: None,
            guild_sounds: HashMap::new(),
            sounds_requested: false,
            decoded_sounds: HashMap::new(),
            playing_sounds: Vec::new(),
            ui_sounds: Vec::new(),
            incoming_call: None,
            _ringing: None,
            poll_votes: HashMap::new(),
            pending_interactions: HashMap::new(),
            failed_interactions: HashSet::new(),
            profiles: HashMap::new(),
            pins: HashMap::new(),
            game_presence_flush: None,
            rpc_events: None,
            _pump: pump,
        };
        session.sync_global_ptt(cx);
        session
    }

    fn handle_gateway_event(&mut self, event: GatewayEvent, cx: &mut Context<Self>) {
        match event {
            GatewayEvent::Connecting => {}
            GatewayEvent::Disconnected => {
                self.connection = ConnectionState::Reconnecting;
                cx.notify();
            }
            GatewayEvent::AuthFailed => cx.emit(SessionEvent::LoggedOut),
            GatewayEvent::Fatal(reason) => {
                tracing::error!("gateway stopped: {reason}");
                cx.emit(SessionEvent::Error(reason.into()));
            }
            GatewayEvent::Dispatch(event) => self.handle_dispatch(event, cx),
        }
    }

    fn handle_dispatch(&mut self, event: Event, cx: &mut Context<Self>) {
        match &event {
            Event::StreamCreate(stream) | Event::StreamUpdate(stream) => {
                self.on_stream(stream, cx);
            }
            Event::StreamServerUpdate(server) => self.on_stream_server(server, cx),
            Event::StreamDelete(deleted) => self.end_stream(&deleted.stream_key, cx),
            Event::SoundboardSounds(update) => {
                self.guild_sounds
                    .insert(update.guild_id, update.soundboard_sounds.clone());
            }
            Event::SoundboardSoundCreate(sound) | Event::SoundboardSoundUpdate(sound) => {
                if let Some(guild) = sound.guild_id {
                    let sounds = self.guild_sounds.entry(guild).or_default();
                    sounds.retain(|s| s.sound_id != sound.sound_id);
                    sounds.push(sound.clone());
                }
                self.decoded_sounds.remove(&sound.sound_id);
            }
            Event::SoundboardSoundDelete(deleted) => {
                if let Some(sounds) = self.guild_sounds.get_mut(&deleted.guild_id) {
                    sounds.retain(|s| s.sound_id != deleted.sound_id);
                }
            }
            Event::VoiceChannelEffectSend(effect) => self.on_voice_effect(effect, cx),
            Event::InteractionSuccess(status) => self.settle_interaction(status, false, cx),
            Event::InteractionFailure(status) => self.settle_interaction(status, true, cx),
            Event::InteractionModalCreate(modal) => {
                if let Some(nonce) = &modal.nonce {
                    self.settle_interaction_nonce(nonce, false, cx);
                }
                cx.emit(SessionEvent::OpenModal(Arc::new((**modal).clone())));
            }
            Event::Ready(ready) => {
                self.connection = ConnectionState::Ready;
                if let Some(token) = &ready.auth_token {
                    self.client.set_token(token.clone());
                    crate::accounts::Accounts::load()
                        .update_token(ready.user.user.id, token)
                        .ok();
                }
            }
            Event::Resumed => {
                self.connection = ConnectionState::Ready;
                cx.notify();
            }
            Event::Unknown { name, .. } => tracing::trace!("unhandled event {name}"),
            Event::MessageCreate(message) if message.author.id != self.store.my_id() => {
                let notifies = self.store.should_notify(message);
                let reading = AppSettings::get(cx).tts_notifications != TtsNotifications::Never;
                if message.tts || reading {
                    let author = self.store.author_name(message);
                    let text = crabcord_markdown::plain_text(&message.content);
                    cx.emit(SessionEvent::Speak {
                        channel: message.channel_id,
                        text: crate::tts::utterance(&author, &text),
                        tts: message.tts,
                        notifies,
                    });
                }
                if notifies {
                    cx.emit(self.describe_notification(message));
                    self.play_ui_sound(Sound::Message, cx);
                }
            }
            Event::MessageCreate(message) if self.store.should_notify(message) => {
                let notification = self.describe_notification(message);
                cx.emit(notification);
                self.play_ui_sound(Sound::Message, cx);
            }
            Event::VoiceStateUpdate(state) if state.user_id != self.store.my_id() => {
                self.sound_for_call_change(state, cx);
            }
            _ => {}
        }
        self.observe_voice(&event, cx);
        let calls = matches!(
            event,
            Event::CallCreate(_) | Event::CallUpdate(_) | Event::CallDelete(_)
        );
        let is_ready = matches!(event, Event::Ready(_));
        let previewed = match &event {
            Event::GuildCreate(guild) if self.store.previewing.contains(&guild.id) => {
                Some(guild.id)
            }
            _ => None,
        };
        let activities = matches!(
            event,
            Event::Ready(_) | Event::GuildCreate(_) | Event::EmbeddedActivityUpdate(_)
        );
        let change = self.store.apply(event);
        if activities {
            self.activity_participants_changed();
        }
        if is_ready {
            // The new store starts without app names; fetch them again.
            self.requested_app_names.clear();
        }
        if calls {
            self.update_incoming_call(cx);
        }
        if activities {
            self.load_app_names(cx);
            self.open_started_activity(cx);
        }
        if is_ready {
            self.on_ready(cx);
        }
        if change != Change::None {
            cx.emit(SessionEvent::Changed(change));
            cx.notify();
        }
        if let Some(guild) = previewed {
            cx.emit(SessionEvent::ShowPreview(guild));
        }
    }

    /// Restores what a fresh gateway session forgets: guild subscriptions
    /// and the game presence. The store was replaced, so members asked for
    /// before have to be asked for again.
    fn on_ready(&mut self, cx: &mut Context<Self>) {
        self.requested_members.clear();
        self.apply_user_volumes(cx);
        // Replies to the old session's interactions won't reach this one.
        let stranded: Vec<String> = self.pending_interactions.keys().cloned().collect();
        for nonce in stranded {
            self.settle_interaction_nonce(&nonce, true, cx);
        }
        self.start_rpc(cx);
        if !self.subscriptions.is_empty() {
            self.gateway
                .send(Command::SubscribeGuilds(self.subscriptions.clone()));
        }
        if self.game_activity.is_some() {
            self.push_presence(cx);
        }
    }

    fn describe_notification(&self, message: &Message) -> SessionEvent {
        let store = &self.store;
        let channel = store.channels.get(&message.channel_id);
        let guild = channel.and_then(|c| c.guild_id);
        let author = store.author_name(message);
        let title = match (channel, guild.and_then(|g| store.guilds.get(&g))) {
            (Some(channel), Some(guild)) => format!(
                "{author} (#{}, {})",
                channel.name.as_deref().unwrap_or_default(),
                guild.properties.name
            ),
            (Some(channel), None) if channel.kind == crabcord_api::models::ChannelType::GroupDm => {
                format!("{author} ({})", store.private_channel_name(channel))
            }
            _ => author,
        };
        let mut body = crabcord_markdown::plain_text(&message.content);
        if body.is_empty() {
            body = match message.attachments.len() {
                0 if !message.sticker_items.is_empty() => "Sent a sticker".to_owned(),
                0 => "Sent a message".to_owned(),
                1 => "Sent an attachment".to_owned(),
                n => format!("Sent {n} attachments"),
            };
        }
        SessionEvent::Notify {
            channel: message.channel_id,
            title: title.into(),
            body: body.into(),
        }
    }

    fn report<T>(result: crabcord_api::Result<T>, cx: &mut Context<Self>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(crabcord_api::Error::Unauthorized) => {
                cx.emit(SessionEvent::LoggedOut);
                None
            }
            Err(err) => {
                tracing::warn!("request failed: {err}");
                cx.emit(SessionEvent::Error(err.to_string().into()));
                None
            }
        }
    }

    /// Loads the newest page of a channel if it has never been loaded.
    pub fn ensure_messages(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.store.touch_channel(channel);
        if self.store.messages(channel).is_some_and(|c| c.loaded) {
            return;
        }
        self.fetch_messages(channel, None, cx);
    }

    pub fn load_older(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let Some(cache) = self.store.messages(channel) else {
            return;
        };
        if !cache.has_more_before {
            return;
        }
        if let Some(first) = cache.first().map(|m| m.id) {
            self.fetch_messages(channel, Some(Anchor::Before(first)), cx);
        }
    }

    pub fn load_newer(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let Some(cache) = self.store.messages(channel) else {
            return;
        };
        if !cache.has_more_after {
            return;
        }
        if let Some(last) = cache.last().map(|m| m.id) {
            self.fetch_messages(channel, Some(Anchor::After(last)), cx);
        }
    }

    /// Replaces a jumped-to window of history with the newest messages.
    pub fn jump_to_present(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.fetch_messages(channel, None, cx);
    }

    pub fn jump_to(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        self.fetch_messages(channel, Some(Anchor::Around(message)), cx);
    }

    fn fetch_messages(
        &mut self,
        channel: Snowflake,
        anchor: Option<Anchor>,
        cx: &mut Context<Self>,
    ) {
        let cooling_down = self
            .failed_loads
            .get(&channel)
            .is_some_and(|failed| failed.elapsed() < FAILED_LOAD_COOLDOWN);
        if cooling_down {
            return;
        }
        if !self.loading.insert(channel) {
            // A jump asked for while another page loads (opening a channel
            // to jump into it, or Jump To Present while paging back) follows
            // once that page lands.
            match anchor {
                Some(Anchor::Around(message)) => {
                    self.queued_jumps.insert(channel, Jump::To(message));
                }
                None => {
                    self.queued_jumps.insert(channel, Jump::Present);
                }
                _ => {}
            }
            return;
        }
        let client = self.client.clone();
        let query = MessagesQuery {
            limit: PAGE_SIZE,
            anchor,
        };
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.messages(channel, query).await }).await;
            this.update(cx, |this, cx| {
                this.loading.remove(&channel);
                if result.is_err() {
                    this.failed_loads.insert(channel, Instant::now());
                }
                let Some(page) = Self::report(result, cx) else {
                    return;
                };
                this.failed_loads.remove(&channel);
                this.store.remember_users(&page);
                this.request_missing_members(channel, &page);
                let latest = this
                    .store
                    .channels
                    .get(&channel)
                    .and_then(|c| c.last_message_id);
                let cache = this.store.messages_mut(channel);
                let limit = PAGE_SIZE as usize;
                match anchor {
                    None => cache.set_latest(page, limit),
                    Some(Anchor::Before(_)) => cache.prepend(page, limit),
                    Some(Anchor::After(_)) => cache.append_page(page, limit),
                    Some(Anchor::Around(_)) => {
                        let reached_latest = latest.is_some_and(|l| page.iter().any(|m| m.id == l));
                        cache.set_around(page, reached_latest);
                    }
                }
                cx.emit(SessionEvent::Changed(Change::Messages(channel)));
                cx.notify();
                let cache = this.store.messages(channel);
                match this.queued_jumps.remove(&channel) {
                    Some(Jump::To(message)) if cache.and_then(|c| c.find(message)).is_none() => {
                        this.fetch_messages(channel, Some(Anchor::Around(message)), cx);
                    }
                    Some(Jump::Present) if cache.is_some_and(|c| c.has_more_after) => {
                        this.fetch_messages(channel, None, cx);
                    }
                    _ => {}
                }
            })
            .ok();
        })
        .detach();
    }

    /// Asks the gateway for the members behind messages we have no member
    /// data for, so their names get nicknames and role colours. Message
    /// history from the REST API doesn't include members; the web client
    /// fills them in the same way.
    fn request_missing_members(&mut self, channel: Snowflake, messages: &[Message]) {
        let Some(guild) = self.store.channels.get(&channel).and_then(|c| c.guild_id) else {
            return;
        };
        let mut missing: Vec<Snowflake> = Vec::new();
        for message in messages.iter().filter(|m| m.webhook_id.is_none()) {
            let user = message.author.id;
            if self.store.member(guild, user).is_none()
                && self.requested_members.insert((guild, user))
            {
                missing.push(user);
            }
        }
        // Discord accepts at most 100 user IDs per request.
        for user_ids in missing.chunks(100) {
            self.gateway.send(Command::RequestGuildMembers {
                guild_id: guild,
                user_ids: user_ids.to_vec(),
                query: None,
                limit: 0,
                presences: false,
            });
        }
    }

    pub fn send_message(
        &mut self,
        channel: Snowflake,
        request: CreateMessage,
        cx: &mut Context<Self>,
    ) {
        let Some(me) = self.store.me.as_ref().map(|me| me.user.clone()) else {
            return;
        };
        let nonce = request.nonce.clone().unwrap_or_default();
        let echo = Message {
            id: Snowflake::nonce(),
            channel_id: channel,
            author: me,
            content: request.content.clone(),
            timestamp: Utc::now(),
            ..Default::default()
        };
        self.store
            .messages_mut(channel)
            .pending
            .push(PendingMessage {
                nonce: nonce.clone(),
                message: echo,
                failed: false,
            });
        cx.emit(SessionEvent::Changed(Change::Messages(channel)));

        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result =
                on_tokio(async move { client.create_message(channel, request).await }).await;
            this.update(cx, |this, cx| {
                match Self::report(result, cx) {
                    // Settle the send from the reply rather than waiting for
                    // the gateway echo, which a reconnect can lose; the echo
                    // is then a duplicate and ignored.
                    Some(message) => {
                        this.store
                            .messages_mut(channel)
                            .pending
                            .retain(|p| p.nonce != nonce);
                        this.store.apply(Event::MessageCreate(Box::new(message)));
                    }
                    None => {
                        let cache = this.store.messages_mut(channel);
                        if let Some(pending) = cache.pending.iter_mut().find(|p| p.nonce == nonce) {
                            pending.failed = true;
                        }
                    }
                }
                cx.emit(SessionEvent::Changed(Change::Messages(channel)));
            })
            .ok();
        })
        .detach();
    }

    /// Forwards `message` from `channel` to `destination`, then sends
    /// `comment` there if there is one, in that order like the web client.
    pub fn forward_message(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        destination: Snowflake,
        comment: String,
        cx: &mut Context<Self>,
    ) {
        let guild = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let sent = on_tokio(async move {
                let forward = CreateMessage::forward(guild, channel, message);
                let mut sent = vec![client.create_message(destination, forward).await?];
                if !comment.trim().is_empty() {
                    let comment = CreateMessage::text(comment.trim());
                    sent.push(client.create_message(destination, comment).await?);
                }
                crabcord_api::Result::Ok(sent)
            })
            .await;
            this.update(cx, |this, cx| {
                for message in Self::report(sent, cx).into_iter().flatten() {
                    this.store.apply(Event::MessageCreate(Box::new(message)));
                }
                cx.emit(SessionEvent::Changed(Change::Messages(destination)));
            })
            .ok();
        })
        .detach();
    }

    /// The channel's pins, if nothing was pinned or unpinned since they were
    /// fetched.
    pub fn cached_pins(&self, channel: Snowflake) -> Option<Vec<Message>> {
        let current = self.store.channels.get(&channel)?.last_pin_timestamp;
        let (fetched_at, pins) = self.pins.get(&channel)?;
        (*fetched_at == current).then(|| pins.clone())
    }

    pub fn remember_pins(&mut self, channel: Snowflake, pins: Vec<Message>) {
        let stamp = self
            .store
            .channels
            .get(&channel)
            .and_then(|c| c.last_pin_timestamp);
        self.pins.insert(channel, (stamp, pins));
    }

    /// A profile fetched within the last few minutes, so reopening a card
    /// doesn't ask Discord again.
    pub fn cached_profile(&self, user: Snowflake, guild: Option<Snowflake>) -> Option<UserProfile> {
        let (fetched, profile) = self.profiles.get(&(user, guild))?;
        (fetched.elapsed() < PROFILE_TTL).then(|| profile.clone())
    }

    pub fn remember_profile(
        &mut self,
        user: Snowflake,
        guild: Option<Snowflake>,
        profile: UserProfile,
    ) {
        self.profiles
            .retain(|_, (fetched, _)| fetched.elapsed() < PROFILE_TTL);
        self.profiles
            .insert((user, guild), (Instant::now(), profile));
    }

    /// What [`Self::fetch_invite`] has found out about an invite so far.
    pub fn invite(&self, code: &str) -> Option<&InvitePreview> {
        self.invites.get(code)
    }

    /// Loads an invite's preview unless it was already asked for.
    pub fn fetch_invite(&mut self, code: &str, cx: &mut Context<Self>) {
        if self.invites.contains_key(code) {
            return;
        }
        self.invites.insert(code.to_owned(), InvitePreview::Loading);
        let client = self.client.clone();
        let code = code.to_owned();
        cx.spawn(async move |this, cx| {
            let mut preview = None;
            // A network or rate-limit error says nothing about the invite;
            // try again a little later.
            let mut delays = INVITE_RETRY_DELAYS.into_iter();
            loop {
                let (client, fetch) = (client.clone(), code.clone());
                match on_tokio(async move { client.invite(&fetch).await }).await {
                    Ok(invite) => preview = Some(InvitePreview::Valid(Box::new(invite))),
                    Err(crabcord_api::Error::Api { status: 404, .. }) => {
                        preview = Some(InvitePreview::Invalid);
                    }
                    Err(err) => {
                        tracing::debug!(%code, "invite preview failed: {err}");
                        if let Some(delay) = delays.next() {
                            cx.background_executor().timer(delay).await;
                            continue;
                        }
                    }
                }
                break;
            }
            this.update(cx, |this, cx| {
                match preview {
                    Some(preview) => {
                        this.invites.insert(code, preview);
                    }
                    // Forget it, so the chat can ask again when next opened.
                    None => {
                        this.invites.remove(&code);
                    }
                }
                cx.emit(SessionEvent::InvitesResolved);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Fires a request built from a clone of the client and only reports
    /// failures.
    fn fire<T, Fut>(&self, cx: &mut Context<Self>, request: impl FnOnce(Client) -> Fut)
    where
        T: Send + 'static,
        Fut: Future<Output = crabcord_api::Result<T>> + Send + 'static,
    {
        let request = request(self.client.clone());
        cx.spawn(async move |this, cx| {
            let result = on_tokio(request).await;
            this.update(cx, |_, cx| {
                Self::report(result, cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn edit_message(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        content: String,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, |client| async move {
            client.edit_message(channel, message, &content).await
        });
    }

    pub fn delete_message(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, |client| async move {
            client.delete_message(channel, message).await
        });
    }

    pub fn toggle_reaction(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        emoji: PartialEmoji,
        burst: bool,
        cx: &mut Context<Self>,
    ) {
        let reacted = self
            .store
            .messages(channel)
            .and_then(|c| c.find(message))
            .and_then(|m| m.reactions.iter().find(|r| r.emoji == emoji))
            .is_some_and(|r| if burst { r.me_burst } else { r.me });
        if reacted {
            self.fire(cx, move |client| async move {
                client
                    .remove_reaction(channel, message, &emoji, burst)
                    .await
            });
        } else {
            self.fire(cx, move |client| async move {
                client.add_reaction(channel, message, &emoji, burst).await
            });
        }
    }

    pub fn trigger_typing(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.fire(
            cx,
            |client| async move { client.trigger_typing(channel).await },
        );
    }

    /// The slash commands usable in `channel`: the server's (or the DM's)
    /// and your own apps'. Starts fetching any index not loaded yet.
    pub fn commands(&mut self, channel: Snowflake, cx: &mut Context<Self>) -> Vec<CommandEntry> {
        let mut commands = Vec::new();
        for scope in self.command_scopes(channel) {
            match self.command_indexes.get(&scope) {
                Some(entries) => commands.extend(entries.iter().cloned()),
                None => self.fetch_command_index(scope, cx),
            }
        }
        commands
    }

    /// Where `channel`'s commands come from: its server (or DM) and your
    /// own apps.
    fn command_scopes(&self, channel: Snowflake) -> [String; 2] {
        let guild = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let place = match guild {
            Some(guild) => format!("/guilds/{guild}"),
            None => format!("/channels/{channel}"),
        };
        [place, "/users/@me".to_owned()]
    }

    /// Whether every index for `channel` has loaded or given up.
    fn commands_settled(&self, channel: Snowflake) -> bool {
        self.command_scopes(channel).iter().all(|scope| {
            self.command_indexes.contains_key(scope) || self.failed_indexes.contains(scope)
        })
    }

    fn fetch_command_index(&mut self, scope: String, cx: &mut Context<Self>) {
        if !self.fetching_indexes.insert(scope.clone()) {
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            for _ in 0..COMMAND_INDEX_ATTEMPTS {
                let (client, path) = (client.clone(), scope.clone());
                match on_tokio(async move { client.command_index(&path).await }).await {
                    Ok(index) if !index.is_null() => {
                        let entries = Rc::new(crabcord_api::commands::entries(&index));
                        this.update(cx, |this, _| {
                            this.fetching_indexes.remove(&scope);
                            this.failed_indexes.remove(&scope);
                            this.command_indexes.insert(scope, entries);
                        })
                        .ok();
                        return;
                    }
                    // Still being built: Discord asks to try again shortly.
                    Ok(_) => {}
                    Err(err) => {
                        tracing::debug!(%scope, "command index failed: {err}");
                        break;
                    }
                }
                cx.background_executor().timer(COMMAND_INDEX_RETRY).await;
            }
            this.update(cx, |this, _| {
                this.fetching_indexes.remove(&scope);
                this.failed_indexes.insert(scope);
            })
            .ok();
        })
        .detach();
    }

    /// Runs `text` as a slash command if it names one. Ok(false) means it
    /// isn't a command and should be sent as a message.
    pub fn run_command(
        &mut self,
        channel: Snowflake,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        let commands = self.commands(channel, cx);
        let Some((entry, args)) = crabcord_api::commands::resolve(&commands, text) else {
            // It may name a command that hasn't loaded yet; don't post it.
            anyhow::ensure!(
                self.commands_settled(channel),
                "Commands are still loading. Try again in a moment."
            );
            return Ok(false);
        };
        let options = crabcord_api::commands::parse_options(entry, args)?;
        let session_id = self
            .store
            .session_id
            .clone()
            .context("Not connected to Discord")?;
        let guild_id = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let body = crabcord_api::commands::command_interaction(
            InteractionTarget {
                application_id: entry.application_id,
                channel_id: channel,
                guild_id,
                session_id: &session_id,
                nonce: interaction_nonce(),
            },
            entry,
            options,
        );
        self.fire(cx, |client| async move { client.interact(body).await });
        Ok(true)
    }

    /// Sends a button press or menu choice on `message` to its app. The
    /// component shows as working until the gateway says how it went.
    pub fn use_component(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        used: ComponentUse,
        cx: &mut Context<Self>,
    ) {
        let in_flight = self.component_pending(message, &used.custom_id);
        let Some(session_id) = self.store.session_id.clone() else {
            return;
        };
        let Some(found) = self.store.messages(channel).and_then(|c| c.find(message)) else {
            return;
        };
        if in_flight {
            return;
        }
        let Some(application_id) = found
            .application_id
            .or_else(|| found.author.bot.then_some(found.author.id))
        else {
            return;
        };
        let flags = found.flags;
        let guild_id = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let nonce = interaction_nonce();
        let body = crabcord_api::interactions::component_interaction(
            InteractionTarget {
                application_id,
                channel_id: channel,
                guild_id,
                session_id: &session_id,
                nonce,
            },
            message,
            flags,
            &used,
        );
        let nonce = nonce.to_string();
        self.pending_interactions.insert(
            nonce.clone(),
            PendingInteraction {
                channel,
                message,
                custom_id: used.custom_id,
            },
        );
        self.failed_interactions.remove(&message);
        cx.emit(SessionEvent::Changed(Change::Messages(channel)));
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.interact(body).await }).await;
            if result.is_ok() {
                cx.background_executor().timer(INTERACTION_TIMEOUT).await;
            }
            // Settling twice does nothing, so this only catches replies that
            // never came.
            this.update(cx, |this, cx| {
                this.settle_interaction_nonce(&nonce, true, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Whether a component on `message` is waiting on its app.
    pub fn component_pending(&self, message: Snowflake, custom_id: &str) -> bool {
        self.pending_interactions
            .values()
            .any(|p| p.message == message && p.custom_id == custom_id)
    }

    /// Whether the last component used on `message` failed.
    pub fn interaction_failed(&self, message: Snowflake) -> bool {
        self.failed_interactions.contains(&message)
    }

    fn settle_interaction(
        &mut self,
        status: &crabcord_gateway::InteractionStatus,
        failed: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(nonce) = &status.nonce {
            self.settle_interaction_nonce(nonce, failed, cx);
        }
    }

    fn settle_interaction_nonce(&mut self, nonce: &str, failed: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_interactions.remove(nonce) else {
            return;
        };
        if failed {
            self.failed_interactions.insert(pending.message);
        }
        cx.emit(SessionEvent::Changed(Change::Messages(pending.channel)));
    }

    /// Submits an app's form with `values` by input `custom_id`.
    pub fn submit_modal(
        &mut self,
        modal: &crabcord_gateway::InteractionModal,
        values: &HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.store.session_id.clone() else {
            return;
        };
        let guild_id = self
            .store
            .channels
            .get(&modal.channel_id)
            .and_then(|c| c.guild_id);
        let components: Vec<_> = modal
            .components
            .iter()
            .map(|c| crabcord_api::interactions::modal_answer(c, values))
            .collect();
        let body = crabcord_api::interactions::modal_submit(
            InteractionTarget {
                application_id: modal.application.id,
                channel_id: modal.channel_id,
                guild_id,
                session_id: &session_id,
                nonce: interaction_nonce(),
            },
            modal.id,
            &modal.custom_id,
            &components,
        );
        self.fire(cx, |client| async move { client.interact(body).await });
    }

    /// Starts or stops system-wide push-to-talk to match the input mode.
    fn sync_global_ptt(&mut self, cx: &mut Context<Self>) {
        let wanted = AppSettings::get(cx).input_mode == crate::settings::InputMode::PushToTalk;
        if wanted == self.global_ptt.is_some() {
            return;
        }
        self.global_ptt = wanted
            .then(|| crate::global_ptt::GlobalPtt::start(self.voice_settings.control.clone()))
            .flatten();
    }

    /// Starts recording a voice message for `channel`.
    pub fn start_recording(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let settings = AppSettings::get(cx);
        let (input, gain) = (settings.input_device.clone(), settings.input_volume);
        self.recording = None;
        self.recording_turn += 1;
        let turn = self.recording_turn;
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_spawn(
                    async move { crabcord_voice::recorder::Recorder::start(input, gain) },
                )
                .await;
            this.update(cx, |this, cx| match started {
                // Discarded, sent or restarted while the microphone opened.
                Ok(_) if this.recording_turn != turn => {}
                Ok(recorder) => {
                    this.recording = Some((channel, recorder));
                    this.tick_recording(cx);
                    cx.notify();
                }
                Err(err) => cx.emit(SessionEvent::Error(
                    format!("Couldn't record a voice message: {err}").into(),
                )),
            })
            .ok();
        })
        .detach();
    }

    /// Redraws the recording's timer, and sends it at Discord's limit.
    fn tick_recording(&mut self, cx: &mut Context<Self>) {
        self._recording_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let going = this
                    .update(cx, |this, cx| {
                        let Some((_, recorder)) = &this.recording else {
                            return false;
                        };
                        if recorder.seconds() >= crabcord_voice::recorder::MAX_SECONDS {
                            this.send_recording(None, cx);
                            return false;
                        }
                        cx.emit(SessionEvent::RecordingTick);
                        true
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        }));
    }

    pub fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        self.recording_turn += 1;
        self.recording = None;
        self._recording_tick = None;
        cx.notify();
    }

    /// Stops recording and sends the voice message, replying if asked.
    pub fn send_recording(&mut self, reply: Option<MessageReference>, cx: &mut Context<Self>) {
        self.recording_turn += 1;
        let Some((channel, recorder)) = self.recording.take() else {
            return;
        };
        self._recording_tick = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let clip = cx.background_spawn(async move { recorder.finish() }).await;
            this.update(cx, |this, cx| match clip {
                Ok(clip) if clip.duration_secs >= 0.5 => {
                    let mut request =
                        CreateMessage::voice_message(clip.ogg, clip.duration_secs, &clip.waveform);
                    request.message_reference = reply;
                    this.send_message(channel, request, cx);
                }
                // Too short to be anything but a misclick.
                Ok(_) => {}
                Err(err) => cx.emit(SessionEvent::Error(
                    format!("Couldn't record a voice message: {err}").into(),
                )),
            })
            .ok();
        })
        .detach();
    }

    /// Starts streaming `source` (a screen) to your call.
    pub fn go_live(&mut self, source: VideoSource, cx: &mut Context<Self>) {
        let Some(call) = self.voice.as_ref() else {
            return;
        };
        let (guild, channel, me) = (call.guild_id, call.channel_id, self.store.my_id());
        self.stop_streaming(cx);
        self.streaming = Some(GoLive::new(
            stream_key(guild, channel, me),
            me,
            Some(source),
        ));
        self.gateway.send(Command::CreateStream {
            guild_id: guild,
            channel_id: channel,
        });
        cx.notify();
    }

    pub fn stop_streaming(&mut self, cx: &mut Context<Self>) {
        if let Some(mut stream) = self.streaming.take() {
            self.gateway.send(Command::DeleteStream(stream.key.clone()));
            release_stream(&mut stream, cx);
            self._stream_events = None;
            cx.notify();
        }
    }

    /// Starts watching `owner`'s stream in your call.
    pub fn watch_stream(&mut self, owner: Snowflake, cx: &mut Context<Self>) {
        let Some(call) = self.voice.as_ref() else {
            return;
        };
        let key = stream_key(call.guild_id, call.channel_id, owner);
        self.stop_watching(cx);
        self.gateway.send(Command::WatchStream(key.clone()));
        self.watching = Some(GoLive::new(key, owner, None));
        cx.notify();
    }

    pub fn stop_watching(&mut self, cx: &mut Context<Self>) {
        if let Some(mut stream) = self.watching.take() {
            self.gateway.send(Command::DeleteStream(stream.key.clone()));
            release_stream(&mut stream, cx);
            self._watch_events = None;
            cx.notify();
        }
    }

    /// The stream (yours or the one you watch) with this key.
    fn stream_mut(&mut self, key: &str) -> Option<(&mut GoLive, bool)> {
        if let Some(stream) = self.streaming.as_mut().filter(|s| s.key == key) {
            return Some((stream, true));
        }
        self.watching
            .as_mut()
            .filter(|s| s.key == key)
            .map(|s| (s, false))
    }

    fn on_stream(&mut self, stream: &crabcord_gateway::Stream, cx: &mut Context<Self>) {
        let rtc = stream.rtc_server_id.zip(stream.rtc_channel_id);
        if let Some((ours, _)) = self.stream_mut(&stream.stream_key)
            && rtc.is_some()
            && ours.rtc != rtc
        {
            ours.rtc = rtc;
            self.connect_stream(&stream.stream_key, cx);
        }
    }

    fn on_stream_server(
        &mut self,
        server: &crabcord_gateway::StreamServer,
        cx: &mut Context<Self>,
    ) {
        let Some((stream, _)) = self.stream_mut(&server.stream_key) else {
            return;
        };
        stream.server = server
            .endpoint
            .clone()
            .map(|endpoint| (endpoint, server.token.clone()));
        self.connect_stream(&server.stream_key, cx);
    }

    /// Connects (or reconnects) a stream once Discord has given both its
    /// RTC IDs (STREAM_CREATE) and its server (STREAM_SERVER_UPDATE), in
    /// whichever order they come.
    fn connect_stream(&mut self, key: &str, cx: &mut Context<Self>) {
        let me = self.store.my_id();
        let quality = AppSettings::get(cx).stream_quality.video(self.has_nitro());
        let session_id = self
            .voice
            .as_ref()
            .and_then(|call| call.session_id())
            .map(str::to_owned);
        let Some((_, sending)) = self.stream_mut(key) else {
            return;
        };
        let settings = AppSettings::get(cx);
        let audio = AudioConfig {
            input_device: None,
            output_device: settings.output_device.clone(),
            capture: match &self.stream_app {
                _ if !sending || !settings.stream_audio => AudioSource::None,
                Some(app) => AudioSource::App(app.id),
                None => AudioSource::System,
            },
        };
        let control = self.voice_settings.control.clone();
        // Stop reading the old connection first, so its closing isn't taken
        // for the stream ending.
        if sending {
            self._stream_events = None;
        } else {
            self._watch_events = None;
        }
        let Some((stream, _)) = self.stream_mut(key) else {
            return;
        };
        stream.connection = None;
        let (Some((endpoint, token)), Some((server_id, channel_id)), Some(session_id)) =
            (stream.server.clone(), stream.rtc, session_id)
        else {
            return;
        };
        let info = VoiceInfo {
            endpoint,
            token,
            session_id,
            server_id: server_id.0,
            channel_id: channel_id.0,
            user_id: me.0,
            go_live: true,
            quality,
        };
        let (connection, mut events) =
            VoiceConnection::connect(runtime().handle(), info, audio, control);
        if let Some(source) = stream.source.clone() {
            connection.set_video(Some(source));
        }
        stream.connection = Some(connection);
        let key = key.to_owned();
        let task = cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                let open = this
                    .update(cx, |this, cx| this.on_stream_media(&key, event, cx))
                    .unwrap_or(false);
                if !open {
                    break;
                }
            }
        });
        if sending {
            self._stream_events = Some(task);
        } else {
            self._watch_events = Some(task);
        }
        cx.notify();
    }

    /// A frame or status from a stream's connection; false once it's over.
    fn on_stream_media(&mut self, key: &str, event: VoiceEvent, cx: &mut Context<Self>) -> bool {
        let Some((stream, sending)) = self.stream_mut(key) else {
            return false;
        };
        match event {
            VoiceEvent::VideoFrame { user_id, frame } if user_id == stream.owner.0 => {
                // Each frame replaces the last; free the old one.
                if let Some(old) = crate::voice::to_render_image(frame)
                    .and_then(|image| stream.frame.replace(image))
                {
                    cx.drop_image(old, None);
                }
                cx.emit(SessionEvent::VideoFrame);
                true
            }
            VoiceEvent::VideoError(err) => {
                cx.emit(SessionEvent::Error(
                    format!("Couldn't go live: {err}").into(),
                ));
                self.stop_streaming(cx);
                false
            }
            VoiceEvent::Disconnected(reason) => {
                tracing::warn!(key, reason, "stream connection ended");
                if sending {
                    self.stop_streaming(cx);
                } else {
                    self.stop_watching(cx);
                }
                false
            }
            _ => true,
        }
    }

    /// A stream ended: Discord's word, or its connection dropped.
    fn end_stream(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(mut stream) = self.streaming.take_if(|s| s.key == key) {
            release_stream(&mut stream, cx);
            self._stream_events = None;
        }
        if let Some(mut stream) = self.watching.take_if(|s| s.key == key) {
            release_stream(&mut stream, cx);
            self._watch_events = None;
        }
        cx.notify();
    }

    /// Fetches the names of apps with activities running, once each.
    fn load_app_names(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<(Snowflake, Option<Snowflake>)> = self
            .store
            .activities
            .values()
            .flatten()
            .filter(|a| self.requested_app_names.insert(a.application_id))
            .map(|a| (a.application_id, a.location.guild_id))
            .collect();
        for (app, guild) in missing {
            let client = self.client.clone();
            cx.spawn(async move |this, cx| {
                let name = on_tokio(async move { client.application_name(app).await }).await;
                let Ok(name) =
                    name.inspect_err(|err| tracing::debug!(%app, "app name lookup failed: {err}"))
                else {
                    return;
                };
                this.update(cx, |this, cx| {
                    this.store.app_names.insert(app, name);
                    cx.emit(SessionEvent::Changed(Change::Channels(guild)));
                })
                .ok();
            })
            .detach();
        }
    }

    /// The sounds you can play, grouped and titled: the call's server
    /// first, then your other servers' (with Nitro), then Discord's own.
    /// Starts loading whatever isn't here yet.
    pub fn soundboard(&mut self, cx: &mut Context<Self>) -> Vec<(String, Vec<SoundboardSound>)> {
        if self.default_sounds.is_none() {
            self.default_sounds = Some(Arc::default());
            let client = self.client.clone();
            cx.spawn(async move |this, cx| {
                let sounds = on_tokio(async move { client.default_sounds().await }).await;
                this.update(cx, |this, cx| match sounds {
                    Ok(sounds) => {
                        this.default_sounds = Some(Arc::new(sounds));
                        cx.notify();
                    }
                    // Try again next time the soundboard opens.
                    Err(err) => {
                        tracing::debug!("default sounds failed: {err}");
                        this.default_sounds = None;
                    }
                })
                .ok();
            })
            .detach();
        }
        if !self.sounds_requested {
            self.sounds_requested = true;
            let guilds = self.store.guilds.keys().copied().collect();
            self.gateway.send(Command::RequestSoundboardSounds(guilds));
        }
        let call_guild = self.voice.as_ref().and_then(|c| c.guild_id);
        let nitro = self
            .store
            .me
            .as_ref()
            .is_some_and(|me| me.premium_type.unwrap_or(0) > 0);
        let mut groups = Vec::new();
        let mut guilds: Vec<Snowflake> = self.guild_sounds.keys().copied().collect();
        guilds.sort_by_key(|g| Some(*g) != call_guild);
        for guild in guilds {
            if Some(guild) != call_guild && !nitro {
                continue;
            }
            let sounds: Vec<SoundboardSound> = self.guild_sounds[&guild]
                .iter()
                .filter(|s| s.available)
                .cloned()
                .collect();
            let name = self
                .store
                .guilds
                .get(&guild)
                .map_or_default(|g| g.properties.name.clone());
            if !sounds.is_empty() {
                groups.push((name, sounds));
            }
        }
        if let Some(defaults) = self.default_sounds.as_ref().filter(|d| !d.is_empty()) {
            groups.push(("Default".to_owned(), defaults.to_vec()));
        }
        groups
    }

    /// Plays `sound` to your call, and to you.
    pub fn send_sound(&mut self, sound: SoundboardSound, cx: &mut Context<Self>) {
        let Some(channel) = self.voice.as_ref().map(|c| c.channel_id) else {
            return;
        };
        self.play_sound(sound.sound_id, sound.volume, cx);
        self.fire(cx, move |client| async move {
            client.send_sound(channel, &sound).await
        });
    }

    /// Someone else in your call played a sound.
    fn on_voice_effect(
        &mut self,
        effect: &crabcord_gateway::VoiceChannelEffect,
        cx: &mut Context<Self>,
    ) {
        let in_call = self
            .voice
            .as_ref()
            .is_some_and(|c| c.channel_id == effect.channel_id);
        let Some(sound) = effect.sound_id else {
            return;
        };
        if !in_call || effect.user_id == self.store.my_id() || self.voice_settings.deafened() {
            return;
        }
        self.play_sound(sound, effect.sound_volume.unwrap_or(1.0), cx);
    }

    /// Plays a sound on your speakers, downloading it the first time.
    fn play_sound(&mut self, sound: Snowflake, volume: f32, cx: &mut Context<Self>) {
        self.playing_sounds.retain(|p| !p.finished());
        let settings = AppSettings::get(cx);
        let (output, volume) = (
            settings.output_device.clone(),
            volume * settings.output_volume,
        );
        let cached = self.decoded_sounds.get(&sound).cloned();
        cx.spawn(async move |this, cx| {
            let samples = match cached {
                Some(samples) => samples,
                None => {
                    let url = crabcord_api::cdn::soundboard_sound(sound);
                    let decoded = on_tokio(async move {
                        let bytes = crabcord_api::http::fetch_media(&url).await?;
                        let decoding = tokio::task::spawn_blocking(move || {
                            crabcord_voice::clip::decode_sound(bytes)
                        });
                        anyhow::Ok(decoding.await??)
                    })
                    .await;
                    let Ok(samples) = decoded.inspect_err(
                        |err| tracing::debug!(%sound, "soundboard sound failed: {err}"),
                    ) else {
                        return;
                    };
                    let samples: Arc<[f32]> = samples.into();
                    this.update(cx, |this, _| {
                        this.decoded_sounds.insert(sound, samples.clone());
                    })
                    .ok();
                    samples
                }
            };
            let length = Duration::from_secs_f64(
                samples.len() as f64 / f64::from(crabcord_voice::audio::SAMPLE_RATE),
            );
            // Deafening while it downloaded silences it.
            let deafened = this
                .update(cx, |this, _| this.voice_settings.deafened())
                .unwrap_or(true);
            if deafened {
                return;
            }
            let player = cx
                .background_executor()
                .spawn(async move {
                    crabcord_voice::clip::ClipPlayer::start(samples, 0, output, volume)
                })
                .await;
            let Ok(player) = player.inspect_err(
                |err| tracing::debug!(%sound, "couldn't play soundboard sound: {err}"),
            ) else {
                return;
            };
            this.update(cx, |this, _| this.playing_sounds.push(player))
                .ok();
            // Close the speakers once it's done, rather than at the next sound.
            cx.background_executor()
                .timer(length + Duration::from_millis(500))
                .await;
            this.update(cx, |this, _| this.playing_sounds.retain(|p| !p.finished()))
                .ok();
        })
        .detach();
    }

    /// Asks to speak on a stage, answers an invitation, or (as a stage
    /// moderator) brings someone up or sends them back to the audience.
    pub fn stage(&mut self, channel: Snowflake, action: StageAction, cx: &mut Context<Self>) {
        let Some(guild) = self.store.channels.get(&channel).and_then(|c| c.guild_id) else {
            return;
        };
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let channel_id = channel.to_string();
        let (user, body) = match action {
            StageAction::RequestToSpeak => (
                None,
                serde_json::json!({ "request_to_speak_timestamp": now, "channel_id": channel_id }),
            ),
            StageAction::LowerHand => (
                None,
                serde_json::json!({ "request_to_speak_timestamp": null, "channel_id": channel_id }),
            ),
            StageAction::Speak => (
                None,
                serde_json::json!({
                    "suppress": false,
                    "request_to_speak_timestamp": null,
                    "channel_id": channel_id,
                }),
            ),
            StageAction::Listen => (
                None,
                serde_json::json!({
                    "suppress": true,
                    "request_to_speak_timestamp": null,
                    "channel_id": channel_id,
                }),
            ),
            StageAction::Invite(user) => (
                Some(user),
                serde_json::json!({
                    "suppress": false,
                    "request_to_speak_timestamp": now,
                    "channel_id": channel_id,
                }),
            ),
            StageAction::SendToAudience(user) => (
                Some(user),
                serde_json::json!({ "suppress": true, "channel_id": channel_id }),
            ),
        };
        self.fire(cx, move |client| async move {
            client.update_stage_voice_state(guild, user, body).await
        });
    }

    /// Starts a stage in `channel`, or ends it with `topic` None.
    pub fn set_stage(&mut self, channel: Snowflake, topic: Option<String>, cx: &mut Context<Self>) {
        match topic {
            Some(topic) => self.fire(cx, move |client| async move {
                client.start_stage(channel, &topic).await
            }),
            None => self.fire(
                cx,
                move |client| async move { client.end_stage(channel).await },
            ),
        }
    }

    /// Votes for `answers` on a poll (none takes the vote back). The counts
    /// change straight away, as in Discord, and change back if the vote
    /// is refused.
    pub fn vote_poll(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        answers: Vec<u64>,
        cx: &mut Context<Self>,
    ) {
        let cache = self.store.messages_mut(channel);
        let shown = cache.my_poll_votes(message);
        shift_poll_votes(cache, message, &shown, &answers);
        cx.emit(SessionEvent::Changed(Change::Messages(channel)));
        let votes = self.poll_votes.entry(message).or_insert(PollVotes {
            confirmed: shown,
            latest: 0,
        });
        votes.latest += 1;
        let turn = votes.latest;
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let wanted = answers.clone();
            let result =
                on_tokio(async move { client.vote_poll(channel, message, &wanted).await }).await;
            this.update(cx, |this, cx| {
                let saved = Self::report(result, cx).is_some();
                let Some(votes) = this.poll_votes.get_mut(&message) else {
                    return;
                };
                if saved {
                    votes.confirmed = answers;
                }
                // A newer change is still on its way and will settle it.
                if votes.latest != turn {
                    return;
                }
                let confirmed = this
                    .poll_votes
                    .remove(&message)
                    .map_or_default(|votes| votes.confirmed);
                if !saved {
                    let cache = this.store.messages_mut(channel);
                    let shown = cache.my_poll_votes(message);
                    shift_poll_votes(cache, message, &shown, &confirmed);
                    cx.emit(SessionEvent::Changed(Change::Messages(channel)));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Marks a channel read locally right away and tells Discord shortly
    /// after, so a busy channel produces one ack per few seconds instead of
    /// one per message.
    pub fn ack(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let Some(message) = self.store.mark_read(channel) else {
            return;
        };
        cx.emit(SessionEvent::Changed(Change::ReadState(channel)));
        self.pending_acks.insert(channel, message);
        if self.ack_flush.is_some() {
            return;
        }
        self.ack_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ACK_DELAY).await;
            this.update(cx, |this, cx| {
                this.ack_flush = None;
                for (channel, message) in std::mem::take(&mut this.pending_acks) {
                    this.fire(cx, |client| async move {
                        client.ack_message(channel, message).await
                    });
                }
            })
            .ok();
        }));
    }

    pub fn set_pinned(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        if pinned {
            self.fire(cx, |client| async move {
                client.pin_message(channel, message).await
            });
        } else {
            self.fire(cx, |client| async move {
                client.unpin_message(channel, message).await
            });
        }
    }

    /// Marks everything from `message` onward as unread.
    pub fn mark_unread(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        let before = Snowflake(message.0.saturating_sub(1));
        // A read acknowledgment still waiting to go out would undo this.
        self.pending_acks.remove(&channel);
        let state = self.store.read_states.entry(channel).or_default();
        state.id = channel;
        state.last_message_id = Some(before);
        cx.emit(SessionEvent::Changed(Change::ReadState(channel)));
        cx.notify();
        self.fire(cx, |client| async move {
            client.mark_unread(channel, before, 0).await
        });
    }

    pub fn mark_guild_read(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        let channels: Vec<Snowflake> = self
            .store
            .guilds
            .get(&guild)
            .map_or_default(|g| g.channels.iter().chain(&g.threads).copied().collect());
        let store = &mut self.store;
        let acks: Vec<(Snowflake, Snowflake)> = channels
            .into_iter()
            .filter_map(|c| {
                let unread = store.is_unread(c) || store.mention_count(c) > 0;
                unread.then(|| store.mark_read(c)).flatten().map(|m| (c, m))
            })
            .collect();
        if acks.is_empty() {
            return;
        }
        cx.emit(SessionEvent::Changed(Change::Guild(guild)));
        cx.notify();
        // The bulk endpoint takes at most 100 entries per request.
        for chunk in acks.chunks(100).map(<[_]>::to_vec) {
            self.fire(cx, |client| async move { client.ack_bulk(&chunk).await });
        }
    }

    pub fn set_guild_muted(&mut self, guild: Snowflake, muted: bool, cx: &mut Context<Self>) {
        self.fire(cx, |client| async move {
            client
                .update_guild_settings(Some(guild), serde_json::json!({ "muted": muted }))
                .await
        });
    }

    /// Mutes, deafens or moves someone in `guild`'s voice channels for
    /// everyone.
    pub fn moderate_voice(
        &mut self,
        guild: Snowflake,
        user: Snowflake,
        action: VoiceModeration,
        cx: &mut Context<Self>,
    ) {
        let change = match action {
            VoiceModeration::Mute(on) => serde_json::json!({ "mute": on }),
            VoiceModeration::Deafen(on) => serde_json::json!({ "deaf": on }),
            VoiceModeration::Move(channel) => serde_json::json!({ "channel_id": channel }),
        };
        self.fire(cx, |client| async move {
            client.moderate_voice(guild, user, change).await
        });
    }

    /// Sets how loud `user` plays in calls for you, and whether they're
    /// muted for you, remembering both.
    pub fn set_user_volume(
        &mut self,
        user: Snowflake,
        volume: Option<f32>,
        muted: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        AppSettings::update(cx, |s| {
            if let Some(volume) = volume {
                if (volume - 1.0).abs() < 0.01 {
                    s.user_volumes.remove(&user.to_string());
                } else {
                    s.user_volumes.insert(user.to_string(), volume);
                }
            }
            if let Some(muted) = muted {
                s.muted_users.retain(|u| *u != user);
                if muted {
                    s.muted_users.push(user);
                }
            }
        });
        let volume = AppSettings::get(cx).user_volume(user);
        self.voice_settings.control.set_user_volume(user.0, volume);
        cx.notify();
    }

    /// Hands the call audio every remembered per-person volume.
    pub fn apply_user_volumes(&self, cx: &App) {
        let settings = AppSettings::get(cx);
        let people = settings
            .user_volumes
            .keys()
            .filter_map(|id| id.parse().ok().map(Snowflake))
            .chain(settings.muted_users.iter().copied());
        for user in people {
            self.voice_settings
                .control
                .set_user_volume(user.0, settings.user_volume(user));
        }
    }

    /// Changes your notification settings in `guild` (None for DMs): here
    /// at once, then on Discord.
    pub fn change_notifications(
        &mut self,
        guild: Option<Snowflake>,
        change: NotificationChange,
        cx: &mut Context<Self>,
    ) {
        use crabcord_api::models::{ChannelOverride, UserGuildSettings};
        let settings =
            self.store
                .guild_settings
                .entry(guild)
                .or_insert_with(|| UserGuildSettings {
                    guild_id: guild,
                    ..Default::default()
                });
        let body = match change {
            NotificationChange::Level(level) => {
                settings.message_notifications = level;
                serde_json::json!({ "message_notifications": u8::from(level) })
            }
            NotificationChange::SuppressEveryone(on) => {
                settings.suppress_everyone = on;
                serde_json::json!({ "suppress_everyone": on })
            }
            NotificationChange::SuppressRoles(on) => {
                settings.suppress_roles = on;
                serde_json::json!({ "suppress_roles": on })
            }
            NotificationChange::HideMutedChannels(on) => {
                settings.hide_muted_channels = on;
                serde_json::json!({ "hide_muted_channels": on })
            }
            NotificationChange::OptIn(channel, on) => {
                let flags = match settings
                    .channel_overrides
                    .iter_mut()
                    .find(|o| o.channel_id == channel)
                {
                    Some(found) => {
                        found.flags = if on {
                            found.flags | OPT_IN_ENABLED
                        } else {
                            found.flags & !OPT_IN_ENABLED
                        };
                        found.flags
                    }
                    None => {
                        let flags = if on { OPT_IN_ENABLED } else { 0 };
                        settings.channel_overrides.push(ChannelOverride {
                            channel_id: channel,
                            flags,
                            message_notifications: crabcord_api::models::NotificationLevel::Inherit,
                            ..Default::default()
                        });
                        flags
                    }
                };
                serde_json::json!({ "channel_overrides": { channel.to_string(): { "flags": flags } } })
            }
            NotificationChange::PickedChannelsOnly(on) => {
                // Exactly one of the pair is set once you've chosen.
                const OPT_IN_CHANNELS_OFF: u64 = 1 << 13;
                settings.flags &= !(OPT_IN_CHANNELS_ON | OPT_IN_CHANNELS_OFF);
                settings.flags |= if on {
                    OPT_IN_CHANNELS_ON
                } else {
                    OPT_IN_CHANNELS_OFF
                };
                serde_json::json!({ "flags": settings.flags })
            }
            NotificationChange::Channel(channel, level) => {
                match settings
                    .channel_overrides
                    .iter_mut()
                    .find(|o| o.channel_id == channel)
                {
                    Some(found) => found.message_notifications = level,
                    None => settings.channel_overrides.push(ChannelOverride {
                        channel_id: channel,
                        message_notifications: level,
                        ..Default::default()
                    }),
                }
                serde_json::json!({ "channel_overrides": {
                    channel.to_string(): { "message_notifications": u8::from(level) }
                } })
            }
        };
        cx.emit(SessionEvent::Changed(Change::Channels(guild)));
        cx.notify();
        self.fire(cx, |client| async move {
            client.update_guild_settings(guild, body).await
        });
    }

    pub fn set_channel_muted(&mut self, channel: Snowflake, muted: bool, cx: &mut Context<Self>) {
        let guild = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        self.fire(cx, |client| async move {
            client
                .update_guild_settings(
                    guild,
                    serde_json::json!({ "channel_overrides": { channel.to_string(): { "muted": muted } } }),
                )
                .await
        });
    }

    pub fn moderate(&mut self, action: ModerationAction, cx: &mut Context<Self>) {
        match action {
            ModerationAction::Kick { guild, user } => {
                self.fire(
                    cx,
                    |client| async move { client.kick_member(guild, user).await },
                );
            }
            ModerationAction::Ban {
                guild,
                user,
                delete_seconds,
            } => self.fire(cx, |client| async move {
                client.ban_member(guild, user, delete_seconds).await
            }),
            ModerationAction::Timeout {
                guild,
                user,
                seconds,
            } => {
                let until = (seconds > 0)
                    .then(|| Utc::now() + chrono::Duration::seconds(i64::from(seconds)));
                self.fire(cx, |client| async move {
                    client.timeout_member(guild, user, until).await
                });
            }
            ModerationAction::Nickname { guild, user, nick } => self
                .fire(cx, |client| async move {
                    client.set_nickname(guild, user, nick.as_deref()).await
                }),
            ModerationAction::ServerAvatar { guild, avatar } => self
                .fire(cx, |client| async move {
                    client.set_server_avatar(guild, avatar.as_deref()).await
                }),
            ModerationAction::Role {
                guild,
                user,
                role,
                on,
            } => {
                // Shown at once; the member update that follows confirms it.
                if let Some(member) = self
                    .store
                    .guilds
                    .get_mut(&guild)
                    .and_then(|g| g.members.get_mut(&user))
                {
                    member.roles.retain(|r| *r != role);
                    if on {
                        member.roles.push(role);
                    }
                }
                cx.notify();
                self.fire(cx, |client| async move {
                    client.set_member_role(guild, user, role, on).await
                });
            }
        }
    }

    /// Removes a DM from the list. Anything but a one-to-one DM is refused:
    /// the request would delete a server channel.
    pub fn close_dm(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let is_dm = self
            .store
            .channels
            .get(&channel)
            .is_some_and(|c| c.kind == crabcord_api::models::ChannelType::Dm);
        if !is_dm {
            return;
        }
        self.fire(cx, |client| async move { client.close_dm(channel).await });
    }

    pub fn open_server_settings(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::OpenServerSettings(guild));
    }

    /// Publishes an announcement to the servers following its channel.
    pub fn publish(&mut self, channel: Snowflake, message: Snowflake, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let published = on_tokio(async move { client.crosspost(channel, message).await }).await;
            this.update(cx, |_, cx| {
                if Self::report(published, cx).is_some() {
                    cx.emit(SessionEvent::Notice("Published".into()));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Has an announcement channel's posts appear in `target` too.
    pub fn follow_channel(
        &mut self,
        channel: Snowflake,
        target: Snowflake,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let followed =
                on_tokio(async move { client.follow_channel(channel, target).await }).await;
            this.update(cx, |_, cx| {
                if Self::report(followed, cx).is_some() {
                    cx.emit(SessionEvent::Notice(
                        "Following; new posts will show up there".into(),
                    ));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Moves a server before `before` in the rail, and has Discord keep it.
    pub fn move_guild(&mut self, guild: Snowflake, before: Snowflake, cx: &mut Context<Self>) {
        if let Some(folders) = self.store.move_guild(guild, before) {
            self.save_rail(&folders, cx);
        }
    }

    /// Moves a server out to just before `folder` in the rail.
    pub fn move_guild_before_folder(
        &mut self,
        guild: Snowflake,
        folder: i64,
        cx: &mut Context<Self>,
    ) {
        if let Some(folders) = self.store.move_guild_before_folder(guild, folder) {
            self.save_rail(&folders, cx);
        }
    }

    /// Moves a folder before the server `before` in the rail.
    pub fn move_folder(&mut self, folder: i64, before: Snowflake, cx: &mut Context<Self>) {
        if let Some(folders) = self.store.move_folder(folder, before) {
            self.save_rail(&folders, cx);
        }
    }

    fn save_rail(&mut self, folders: &[crabcord_api::proto::GuildFolder], cx: &mut Context<Self>) {
        cx.emit(SessionEvent::Changed(Change::Guilds));
        cx.notify();
        let body = crabcord_api::proto::encode_folders_update(folders);
        self.fire(cx, |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// Moves a channel (or category) before another in the channel list.
    pub fn move_channel(&mut self, channel: Snowflake, before: Snowflake, cx: &mut Context<Self>) {
        let Some(guild) = self.store.channels.get(&channel).and_then(|c| c.guild_id) else {
            return;
        };
        let Some(arrangement) = self.store.move_channel(channel, before) else {
            return;
        };
        cx.emit(SessionEvent::Changed(Change::Channels(Some(guild))));
        cx.notify();
        self.fire(cx, |client| async move {
            client.arrange_channels(guild, &arrangement).await
        });
    }

    /// Sends `user` an invite to `guild` in a DM.
    pub fn invite_user(&mut self, guild: Snowflake, user: Snowflake, cx: &mut Context<Self>) {
        let channel = self
            .store
            .channel_groups(guild)
            .iter()
            .flat_map(|group| group.channels.iter())
            .find(|c| {
                self.store
                    .permissions_in(c.id)
                    .contains(crabcord_api::Permissions::CREATE_INSTANT_INVITE)
            })
            .map(|c| c.id);
        let Some(channel) = channel else {
            return;
        };
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let invite = on_tokio(async move { client.create_invite(channel).await }).await;
            this.update(cx, |this, cx| {
                let Some(invite) = Self::report(invite, cx) else {
                    return;
                };
                let link = format!("https://discord.gg/{}", invite.code);
                let session = cx.entity();
                this.open_dm(user, cx, move |dm, cx| {
                    session.update(cx, |this, cx| {
                        let request = CreateMessage {
                            content: link,
                            nonce: Some(Snowflake::nonce().to_string()),
                            ..Default::default()
                        };
                        this.send_message(dm, request, cx);
                        cx.emit(SessionEvent::Notice("Invite sent".into()));
                    });
                });
            })
            .ok();
        })
        .detach();
    }

    /// Opens a DM with `user` and rings them.
    pub fn call_user(&mut self, user: Snowflake, cx: &mut Context<Self>) {
        let session = cx.entity();
        self.open_dm(user, cx, move |dm, cx| {
            session.update(cx, |this, cx| this.start_call(dm, cx));
        });
    }

    /// Creates a week-long invite to `channel` and copies its link.
    pub fn invite_people(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let invite = on_tokio(async move { client.create_invite(channel).await }).await;
            this.update(cx, |_, cx| match invite {
                Ok(invite) => {
                    let link = format!("https://discord.gg/{}", invite.code);
                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                    let notice = if AppSettings::get(cx).hide_invite_links() {
                        "Invite link copied".to_owned()
                    } else {
                        format!("Invite link copied: {link}")
                    };
                    cx.emit(SessionEvent::Notice(notice.into()));
                }
                Err(err) => cx.emit(SessionEvent::Error(err.to_string().into())),
            })
            .ok();
        })
        .detach();
    }

    /// Changes a channel's `name`, `topic` or `rate_limit_per_user`.
    pub fn update_channel(
        &mut self,
        channel: Snowflake,
        fields: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, move |client| async move {
            client.update_channel(channel, fields).await
        });
    }

    /// Sets a permission override on a channel, showing it straight away.
    pub fn set_overwrite(
        &mut self,
        channel: Snowflake,
        overwrite: crabcord_api::models::PermissionOverwrite,
        cx: &mut Context<Self>,
    ) {
        if let Some(c) = self.store.channels.get_mut(&channel) {
            c.permission_overwrites.retain(|o| o.id != overwrite.id);
            c.permission_overwrites.push(overwrite.clone());
        }
        cx.emit(SessionEvent::Changed(Change::Channels(None)));
        self.fire(cx, move |client| async move {
            client.set_overwrite(channel, &overwrite).await
        });
    }

    pub fn delete_overwrite(
        &mut self,
        channel: Snowflake,
        target: Snowflake,
        cx: &mut Context<Self>,
    ) {
        if let Some(c) = self.store.channels.get_mut(&channel) {
            c.permission_overwrites.retain(|o| o.id != target);
        }
        cx.emit(SessionEvent::Changed(Change::Channels(None)));
        self.fire(cx, move |client| async move {
            client.delete_overwrite(channel, target).await
        });
    }

    /// Accepts a message request; it becomes an ordinary DM.
    pub fn accept_message_request(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        if let Some(c) = self.store.channels.get_mut(&channel) {
            c.is_message_request = false;
        }
        cx.emit(SessionEvent::Changed(Change::Channels(None)));
        self.fire(cx, move |client| async move {
            client.accept_message_request(channel).await
        });
    }

    /// Ignores a message request, which closes it.
    pub fn ignore_message_request(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.store.private_channels.retain(|c| *c != channel);
        cx.emit(SessionEvent::Changed(Change::Channels(None)));
        self.fire(cx, move |client| async move {
            client.ignore_message_request(channel).await
        });
    }

    /// Changes a Privacy & Safety setting, showing it straight away.
    pub fn set_privacy(&mut self, change: crabcord_api::proto::Privacy, cx: &mut Context<Self>) {
        self.store.settings.privacy.merge(change);
        cx.notify();
        let body = crabcord_api::proto::encode_privacy_update(&change);
        self.fire(cx, move |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// Keeps the client's current token for next time; changing your
    /// password, email or two-factor replaces it.
    pub fn save_token(&self) {
        let token = self.client.token();
        if let Err(err) = crate::accounts::Accounts::load().update_token(self.store.my_id(), &token)
        {
            tracing::warn!("couldn't store the new token: {err}");
        }
    }

    /// Creates a server; it shows up in the rail when the gateway sends it.
    pub fn create_guild(&mut self, name: String, cx: &mut Context<Self>) {
        self.fire(cx, move |client| async move {
            client.create_guild(&name, None).await.map(drop)
        });
    }

    /// Starts a thread on `message` named `name`, and passes its ID to
    /// `opened` once it exists.
    pub fn start_thread(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        name: String,
        opened: impl FnOnce(Snowflake, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let parent = self.store.channels.get(&channel);
        let announcement =
            parent.is_some_and(|c| c.kind == crabcord_api::models::ChannelType::GuildAnnouncement);
        let archive = parent
            .and_then(|c| c.default_auto_archive_duration)
            .unwrap_or(crabcord_api::threads::DEFAULT_AUTO_ARCHIVE);
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let thread = on_tokio(async move {
                client
                    .start_thread(channel, message, &name, announcement, archive)
                    .await
            })
            .await;
            this.update(cx, |this, cx| {
                if let Some(thread) = Self::report(thread, cx) {
                    let id = thread.id;
                    this.store.apply(Event::ThreadCreate(Box::new(thread)));
                    cx.emit(SessionEvent::Changed(Change::Channels(None)));
                    opened(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Saves a message for later, or takes it out of the saved list.
    pub fn set_saved(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        saved: bool,
        cx: &mut Context<Self>,
    ) {
        if saved {
            self.store.saved_messages.insert(message);
        } else {
            self.store.saved_messages.remove(&message);
        }
        cx.emit(SessionEvent::Changed(Change::User));
        self.fire(cx, move |client| async move {
            if saved {
                client.save_message(channel, message).await
            } else {
                client.unsave_message(channel, message).await
            }
        });
    }

    /// Plays an interface sound, unless sounds are turned off.
    fn play_ui_sound(&mut self, sound: Sound, cx: &mut Context<Self>) {
        let settings = AppSettings::get(cx);
        if !settings.sounds_enabled() {
            return;
        }
        self.ui_sounds.retain(|p| !p.finished());
        let (output, volume) = (settings.output_device.clone(), settings.output_volume);
        let samples: Arc<[f32]> = crabcord_voice::sounds::samples(sound).into();
        cx.spawn(async move |this, cx| {
            let player = cx
                .background_executor()
                .spawn(async move {
                    crabcord_voice::clip::ClipPlayer::start(samples, 0, output, volume)
                })
                .await;
            match player {
                Ok(player) => {
                    this.update(cx, |this, _| this.ui_sounds.push(player)).ok();
                }
                Err(err) => tracing::debug!(?sound, "couldn't play interface sound: {err}"),
            }
        })
        .detach();
    }

    /// The join or leave sound when someone else enters or leaves your call.
    fn sound_for_call_change(
        &mut self,
        state: &crabcord_api::models::VoiceState,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self.voice.as_ref().map(|c| c.channel_id) else {
            return;
        };
        let was_here = self
            .store
            .voice_members(call)
            .iter()
            .any(|s| s.user_id == state.user_id);
        let is_here = state.channel_id == Some(call);
        match (was_here, is_here) {
            (false, true) => self.play_ui_sound(Sound::Join, cx),
            (true, false) => self.play_ui_sound(Sound::Leave, cx),
            _ => {}
        }
    }

    /// Notices a DM call starting or stopping ringing you, and rings until
    /// it's answered, declined or given up.
    fn update_incoming_call(&mut self, cx: &mut Context<Self>) {
        let me = self.store.my_id();
        let in_call = self.voice.as_ref().map(|c| c.channel_id);
        let ringing = self
            .store
            .ringing
            .iter()
            .find(|(channel, users)| users.contains(&me) && in_call != Some(**channel))
            .map(|(channel, _)| *channel);
        if ringing == self.incoming_call {
            return;
        }
        self.incoming_call = ringing;
        self._ringing = ringing.map(|_| {
            cx.spawn(async move |this, cx| {
                let ring = crabcord_voice::sounds::samples(Sound::Ring).len();
                let ring = Duration::from_secs_f64(
                    ring as f64 / f64::from(crabcord_voice::audio::SAMPLE_RATE),
                );
                loop {
                    let ringing = this
                        .update(cx, |this, cx| this.play_ui_sound(Sound::Ring, cx))
                        .is_ok();
                    if !ringing {
                        break;
                    }
                    cx.background_executor().timer(ring).await;
                }
            })
        });
        cx.notify();
    }

    /// Joins the call ringing you.
    pub fn accept_call(&mut self, cx: &mut Context<Self>) {
        if let Some(channel) = self.incoming_call {
            self.join_voice(channel, cx);
            self.update_incoming_call(cx);
        }
    }

    /// Stops the call ringing you, as Discord's Decline does.
    pub fn decline_call(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.incoming_call.take() else {
            return;
        };
        self._ringing = None;
        let me = self.store.my_id();
        if let Some(users) = self.store.ringing.get_mut(&channel) {
            users.retain(|u| *u != me);
        }
        self.fire(cx, move |client| async move {
            client.stop_ringing(channel, &[me]).await
        });
        cx.notify();
    }

    /// Fetches your note on `user` unless it's known.
    pub fn load_note(&mut self, user: Snowflake, cx: &mut Context<Self>) {
        if self.store.user_notes.contains_key(&user) {
            return;
        }
        self.store.user_notes.insert(user, String::new());
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let note = on_tokio(async move { client.user_note(user).await }).await;
            this.update(cx, |this, cx| match note {
                Ok(note) => {
                    this.store.user_notes.insert(user, note.unwrap_or_default());
                    cx.emit(SessionEvent::Changed(Change::User));
                }
                // Try again next time the profile opens.
                Err(_) => {
                    this.store.user_notes.remove(&user);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Names a friend for you alone; empty goes back to their own name.
    pub fn set_friend_nickname(
        &mut self,
        user: Snowflake,
        nickname: String,
        cx: &mut Context<Self>,
    ) {
        let nickname = (!nickname.is_empty()).then_some(nickname);
        if let Some(relationship) = self.store.relationships.get_mut(&user) {
            relationship.nickname.clone_from(&nickname);
        }
        cx.notify();
        self.fire(cx, move |client| async move {
            client.set_friend_nickname(user, nickname.as_deref()).await
        });
    }

    pub fn set_note(&mut self, user: Snowflake, note: String, cx: &mut Context<Self>) {
        if self.store.user_notes.get(&user) == Some(&note) {
            return;
        }
        self.store.user_notes.insert(user, note.clone());
        self.fire(cx, move |client| async move {
            client.set_user_note(user, &note).await
        });
    }

    /// Archives, unarchives, locks or unlocks a thread.
    pub fn set_thread_state(
        &mut self,
        thread: Snowflake,
        action: crabcord_api::threads::ThreadAction,
        cx: &mut Context<Self>,
    ) {
        let archived = self
            .store
            .channels
            .get(&thread)
            .and_then(|c| c.thread_metadata.as_ref())
            .is_some_and(|m| m.archived);
        let steps = crabcord_api::threads::patches(action, archived);
        self.fire(cx, move |client| async move {
            for step in steps {
                client.update_channel(thread, step).await?;
            }
            Ok(())
        });
    }

    /// Creates a channel of `kind` (0 text, 2 voice, 4 category), in the
    /// category `parent` if given.
    pub fn create_channel(
        &mut self,
        guild: Snowflake,
        name: String,
        kind: u8,
        parent: Option<Snowflake>,
        cx: &mut Context<Self>,
    ) {
        self.fire(cx, move |client| async move {
            client
                .create_channel(guild, &name, kind, parent)
                .await
                .map(drop)
        });
    }

    pub fn delete_channel(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.fire(cx, move |client| async move {
            client.delete_channel(channel).await
        });
    }

    pub fn leave_guild(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        self.fire(cx, |client| async move { client.leave_guild(guild).await });
    }

    /// The server's own soundboard sounds, as far as they've arrived.
    pub fn guild_sounds(&self, guild: Snowflake) -> &[SoundboardSound] {
        self.guild_sounds.get(&guild).map_or(&[], Vec::as_slice)
    }

    /// Previews a server from Discovery: it's shown once it arrives.
    pub fn preview_guild(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        let Some(session_id) = self.store.session_id.clone() else {
            return;
        };
        self.store.previewing.insert(guild);
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let previewed =
                on_tokio(async move { client.preview_guild(guild, &session_id).await }).await;
            this.update(cx, |this, cx| match previewed {
                // Unless it came before the answer did, it's shown when
                // it arrives.
                Ok(()) if this.store.guilds.contains_key(&guild) => {
                    cx.emit(SessionEvent::ShowPreview(guild));
                }
                Ok(()) => {}
                Err(err) => {
                    this.store.previewing.remove(&guild);
                    cx.emit(SessionEvent::Error(
                        format!("Couldn't preview the server: {err}").into(),
                    ));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Stops previewing `guild`, which then goes away.
    pub fn stop_previewing(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        if self.store.previewing.contains(&guild) {
            self.fire(
                cx,
                |client| async move { client.stop_previewing(guild).await },
            );
        }
    }

    /// Joins the server being previewed. A server that asks for a captcha
    /// is opened in the browser to join there.
    pub fn join_previewed(&mut self, guild: Snowflake, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let name = self
            .store
            .guilds
            .get(&guild)
            .map_or_default(|g| g.properties.name.clone());
        cx.spawn(async move |this, cx| {
            let joined = on_tokio(async move { client.join_guild(guild).await }).await;
            this.update(cx, |this, cx| match joined {
                Ok(()) => {
                    this.store.previewing.remove(&guild);
                    cx.emit(SessionEvent::Notice(format!("Joined {name}").into()));
                    cx.notify();
                }
                Err(err) => {
                    tracing::warn!("couldn't join {name}: {err}");
                    cx.open_url(&format!("https://discord.com/channels/{guild}"));
                    cx.emit(SessionEvent::Notice(
                        format!("Opened {name} in your browser to join").into(),
                    ));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Joins a voice channel or DM call, leaving any current one.
    pub fn join_voice(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        let guild = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        if let Some(call) = self.voice.as_mut().filter(|v| v.channel_id == channel) {
            // Picking the channel again retries a call that gave up.
            if call.error.is_some() {
                call.reconnect_attempts = 0;
                self.connect_voice(cx);
            }
            return;
        }
        // Streams belong to the call being left.
        self.stop_streaming(cx);
        self.stop_watching(cx);
        if let Some(mut previous) = self.voice.take() {
            release_video(&mut previous, cx);
        }
        self.voice = Some(VoiceCall::new(guild, channel));
        self._voice_events = None;
        self.send_voice_state(cx);
        // Ready for when an activity is to be started.
        self.activity_shelf(cx);
    }

    /// Starts a DM call: join it and ring the other side.
    pub fn start_call(&mut self, channel: Snowflake, cx: &mut Context<Self>) {
        self.join_voice(channel, cx);
        self.fire(cx, |client| async move { client.ring(channel).await });
    }

    pub fn set_video(&mut self, source: Option<VideoSource>, cx: &mut Context<Self>) {
        let Some(call) = self.voice.as_mut() else {
            return;
        };
        call.set_video(source);
        self.send_voice_state(cx);
    }

    pub fn leave_voice(&mut self, cx: &mut Context<Self>) {
        self.leave_activity(cx);
        self.stop_streaming(cx);
        self.stop_watching(cx);
        let Some(mut call) = self.voice.take() else {
            return;
        };
        self.play_ui_sound(Sound::Disconnect, cx);
        self.voice_settings.control.release_ptt();
        release_video(&mut call, cx);
        self._voice_events = None;
        self.gateway.send(Command::UpdateVoiceState {
            guild_id: call.guild_id,
            channel_id: None,
            self_mute: self.voice_settings.muted(),
            self_deaf: self.voice_settings.deafened(),
            self_video: false,
        });
        cx.emit(SessionEvent::Changed(Change::VoiceStates(call.guild_id)));
        cx.notify();
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let muted = !self.voice_settings.muted();
        let control = &self.voice_settings.control;
        control.muted.store(muted, Ordering::Relaxed);
        // Unmuting while deafened also undeafens, as users expect.
        if !muted {
            control.deafened.store(false, Ordering::Relaxed);
        }
        self.play_ui_sound(if muted { Sound::Mute } else { Sound::Unmute }, cx);
        self.send_voice_state(cx);
    }

    pub fn toggle_deafen(&mut self, cx: &mut Context<Self>) {
        let control = &self.voice_settings.control;
        let deafened = !control.deafened.load(Ordering::Relaxed);
        control.deafened.store(deafened, Ordering::Relaxed);
        if deafened {
            self.playing_sounds.clear();
        }
        self.play_ui_sound(
            if deafened {
                Sound::Deafen
            } else {
                Sound::Undeafen
            },
            cx,
        );
        self.send_voice_state(cx);
    }

    fn send_voice_state(&mut self, cx: &mut Context<Self>) {
        if let Some(call) = &self.voice {
            self.gateway.send(Command::UpdateVoiceState {
                guild_id: call.guild_id,
                channel_id: Some(call.channel_id),
                self_mute: self.voice_settings.muted(),
                self_deaf: self.voice_settings.deafened(),
                self_video: call.video_source.is_some(),
            });
        }
        cx.notify();
    }

    /// Picks up our own voice state and voice server assignments.
    fn observe_voice(&mut self, event: &Event, cx: &mut Context<Self>) {
        let me = self.store.my_id();
        let Some(call) = &mut self.voice else {
            return;
        };
        if let Event::VoiceStateUpdate(state) = event
            && state.user_id == me
        {
            // In a stage's audience the microphone stays silent.
            self.voice_settings
                .control
                .suppressed
                .store(state.suppress, Ordering::Relaxed);
        }
        match event {
            Event::VoiceStateUpdate(state) if state.user_id == me => match state.channel_id {
                Some(channel) if channel == call.channel_id => {
                    call.set_session_id(state.session_id.clone());
                }
                Some(channel) => {
                    // Moved elsewhere (by another client or a moderator).
                    call.channel_id = channel;
                    call.set_session_id(state.session_id.clone());
                    self.stop_streaming(cx);
                    self.stop_watching(cx);
                    return;
                }
                None => {
                    // Disconnected elsewhere.
                    self.stop_streaming(cx);
                    self.stop_watching(cx);
                    if let Some(mut call) = self.voice.take() {
                        release_video(&mut call, cx);
                    }
                    self.voice_settings.control.release_ptt();
                    self._voice_events = None;
                    cx.notify();
                    return;
                }
            },
            Event::VoiceServerUpdate(server) => {
                // A late assignment for a call that was since left or swapped
                // must not reconnect this one. DM calls name their channel.
                let ours = match call.guild_id {
                    Some(guild) => server.guild_id == Some(guild),
                    None => server.channel_id == Some(call.channel_id),
                };
                let Some(endpoint) = server.endpoint.clone().filter(|_| ours) else {
                    return;
                };
                call.set_server(endpoint, server.token.clone());
            }
            _ => return,
        }
        self.connect_voice(cx);
        cx.notify();
    }

    /// Applies the audio settings and starts the media connection once the
    /// call has both its session ID and server.
    fn connect_voice(&mut self, cx: &mut Context<Self>) {
        let settings = AppSettings::get(cx);
        let audio = AudioConfig {
            input_device: settings.input_device.clone(),
            output_device: settings.output_device.clone(),
            capture: AudioSource::Microphone,
        };
        let control = self.voice_settings.control.clone();
        control.set_input_volume(settings.input_volume);
        control.set_output_volume(settings.output_volume);
        control.set_vad_threshold(settings.vad_threshold_db);
        control.set_processing(settings.voice_processing());
        control.set_background_blur(settings.background_blur);
        control.set_push_to_talk(settings.input_mode == crate::settings::InputMode::PushToTalk);
        let me = self.store.my_id();
        let Some(call) = &mut self.voice else {
            return;
        };
        let Some(mut events) = call.try_connect(me, audio, control) else {
            return;
        };
        self._voice_events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                let alive = this.update(cx, |this, cx| {
                    let me = this.store.my_id();
                    if this.voice.is_none() {
                        return false;
                    }
                    match event {
                        VoiceEvent::Speaking { user_id, speaking } => {
                            this.activity_speaking(Snowflake(user_id), speaking);
                        }
                        VoiceEvent::SelfSpeaking(speaking) => this.activity_speaking(me, speaking),
                        _ => {}
                    }
                    let Some(call) = this.voice.as_mut() else {
                        return false;
                    };
                    let frame = matches!(event, VoiceEvent::VideoFrame { .. });
                    let connected = matches!(event, VoiceEvent::Connected);
                    let keep = call.apply(event, me);
                    // Each video frame replaces the last; free the old ones.
                    for image in call.retired.drain(..) {
                        cx.drop_image(image, None);
                    }
                    if !keep {
                        this.retry_voice(cx);
                    }
                    if connected {
                        this.play_ui_sound(Sound::Join, cx);
                    }
                    if frame {
                        cx.emit(SessionEvent::VideoFrame);
                    } else {
                        cx.notify();
                    }
                    keep
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Reconnects a call whose media connection dropped, with the server
    /// and session it already has, backing off a little more each time.
    /// Leaving the call or a new server from the gateway supersedes it.
    fn retry_voice(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.voice.as_mut() else {
            return;
        };
        if call.reconnect_attempts >= MAX_VOICE_RECONNECTS {
            return;
        }
        call.reconnect_attempts += 1;
        let delay = Duration::from_secs(1 << call.reconnect_attempts);
        let channel = call.channel_id;
        self._voice_retry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| {
                if this.voice.as_ref().is_some_and(|c| c.channel_id == channel) {
                    this.connect_voice(cx);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Tells the gateway which guild the user is looking at, so it sends
    /// typing events and member updates for it.
    pub fn subscribe_guild(&mut self, guild: Snowflake, channel: Option<Snowflake>) {
        let mut subscription = GuildSubscription {
            typing: true,
            activities: true,
            threads: true,
            member_updates: false,
            ..Default::default()
        };
        if let Some(channel) = channel {
            subscription.channels.insert(channel, vec![[0, 99]]);
        }
        if self.subscriptions.get(&guild) == Some(&subscription) {
            return;
        }
        self.subscriptions.insert(guild, subscription.clone());
        self.gateway
            .send(Command::SubscribeGuilds([(guild, subscription)].into()));
    }

    /// Sets the online status and custom status for every session.
    pub fn set_status(
        &mut self,
        status: Status,
        custom: Option<crabcord_api::proto::CustomStatus>,
        cx: &mut Context<Self>,
    ) {
        let status_name = match status {
            Status::Online => "online",
            Status::Idle => "idle",
            Status::Dnd => "dnd",
            Status::Invisible => "invisible",
            _ => "online",
        };
        let custom = custom.or_else(|| self.store.settings.custom_status.clone());
        self.store.settings.status = Some(status_name.to_owned());
        self.store.settings.custom_status.clone_from(&custom);

        self.push_presence(cx);

        let body = crabcord_api::proto::encode_status_update(status_name, custom.as_ref());
        self.fire(cx, |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// The status picked in settings; presence may report a different one
    /// (offline until a session connects, for instance).
    pub fn chosen_status(&self) -> Status {
        match self.store.settings.status.as_deref() {
            Some("idle") => Status::Idle,
            Some("dnd") => Status::Dnd,
            Some("invisible") => Status::Invisible,
            _ => Status::Online,
        }
    }

    /// Shows or hides the game you're playing on your profile.
    pub fn set_show_current_game(&mut self, show: bool, cx: &mut Context<Self>) {
        self.store.settings.show_current_game = Some(show);
        self.push_presence(cx);
        cx.notify();
        let body = crabcord_api::proto::encode_activity_update(show);
        self.fire(cx, |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// The language Discord speaks to you in.
    pub fn set_locale(&mut self, locale: String, cx: &mut Context<Self>) {
        let body = crabcord_api::proto::encode_locale_update(&locale);
        self.store.settings.locale = Some(locale);
        cx.notify();
        self.fire(cx, |client| async move {
            client.patch_settings_proto(body).await
        });
    }

    /// Sends the current status, custom status and game activity to the
    /// gateway and mirrors it locally.
    fn push_presence(&mut self, cx: &mut Context<Self>) {
        let status = self.chosen_status();
        let mut activities: Vec<Activity> = self
            .store
            .settings
            .custom_status
            .as_ref()
            .filter(|c| !c.text.is_empty() || c.emoji_name.is_some())
            .map(|c| Activity {
                name: "Custom Status".to_owned(),
                kind: ActivityType::Custom,
                state: (!c.text.is_empty()).then(|| c.text.clone()),
                emoji: c.emoji_name.clone().map(|name| PartialEmoji {
                    id: c.emoji_id,
                    name: Some(name),
                    animated: false,
                }),
                ..Default::default()
            })
            .into_iter()
            .collect();
        let mut raw: Vec<serde_json::Value> = activities
            .iter()
            .filter_map(|a| serde_json::to_value(a).ok())
            .collect();
        // Unless you've chosen not to show what you're playing.
        let sharing = self.store.settings.show_current_game != Some(false);
        if let Some((_, game)) = self.game_activity.as_ref().filter(|_| sharing) {
            raw.push(game.clone());
            if let Ok(typed) = serde_json::from_value::<Activity>(game.clone()) {
                activities.push(typed);
            }
        }
        self.gateway.send(Command::UpdatePresence {
            status,
            activities: raw,
            afk: false,
        });
        let me = self.store.my_id();
        self.store.presences.insert(
            me,
            crabcord_api::models::Presence {
                user_id: Some(me),
                status,
                activities,
                ..Default::default()
            },
        );
        cx.emit(SessionEvent::Changed(Change::Presences));
        cx.notify();
    }

    /// Pushes a game's activity change, at most once per
    /// `GAME_PRESENCE_INTERVAL`. Games may update every second; the latest
    /// state is sent when the interval allows.
    fn push_game_presence(&mut self, cx: &mut Context<Self>) {
        if self.game_presence_flush.is_some() {
            return;
        }
        let wait = self
            .last_game_presence
            .map_or_default(|last| GAME_PRESENCE_INTERVAL.saturating_sub(last.elapsed()));
        if wait.is_zero() {
            self.last_game_presence = Some(Instant::now());
            self.push_presence(cx);
            return;
        }
        self.game_presence_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.game_presence_flush = None;
                this.last_game_presence = Some(Instant::now());
                this.push_presence(cx);
            })
            .ok();
        }));
    }

    /// Starts the local Rich Presence server once we know who we are.
    fn start_rpc(&mut self, cx: &mut Context<Self>) {
        if self.rpc_events.is_some() {
            return;
        }
        let Some(me) = self.store.me.as_ref() else {
            return;
        };
        let user = serde_json::json!({
            "id": me.user.id,
            "username": me.user.username,
            "discriminator": me.user.discriminator,
            "global_name": me.user.global_name,
            "avatar": me.user.avatar,
            "bot": false,
        });
        let mut events = crabcord_rpc::spawn(runtime().handle(), user);
        self.rpc_events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| this.on_rpc_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn on_rpc_event(&mut self, event: crabcord_rpc::RpcEvent, cx: &mut Context<Self>) {
        self.activity_updates += 1;
        let update = self.activity_updates;
        match event {
            crabcord_rpc::RpcEvent::SetActivity {
                connection,
                application_id,
                activity: Some(activity),
            } => {
                let client = self.client.clone();
                let assets = self.assets.clone();
                cx.spawn(async move |this, cx| {
                    let activity = on_tokio(async move {
                        let mut activity =
                            crabcord_rpc::to_gateway_activity(&application_id, &activity);
                        resolve_assets(&client, &assets, &application_id, &mut activity).await;
                        activity
                    })
                    .await;
                    this.update(cx, |this, cx| {
                        if this.activity_updates != update {
                            return;
                        }
                        let unchanged = this
                            .game_activity
                            .as_ref()
                            .is_some_and(|(c, a)| *c == connection && *a == activity);
                        if !unchanged {
                            this.game_activity = Some((connection, activity));
                            this.push_game_presence(cx);
                        }
                    })
                    .ok();
                })
                .detach();
            }
            crabcord_rpc::RpcEvent::SetActivity {
                connection,
                activity: None,
                ..
            }
            | crabcord_rpc::RpcEvent::Disconnected { connection } => {
                if self
                    .game_activity
                    .as_ref()
                    .is_some_and(|(c, _)| *c == connection)
                {
                    self.game_activity = None;
                    self.push_game_presence(cx);
                }
            }
        }
    }

    pub fn relationship_action(&mut self, action: RelationshipAction, cx: &mut Context<Self>) {
        match action {
            RelationshipAction::Accept(user) => {
                self.fire(cx, |client| async move { client.add_friend(user).await });
            }
            RelationshipAction::Remove(user) => self.fire(cx, |client| async move {
                client.remove_relationship(user).await
            }),
            RelationshipAction::Block(user) => {
                self.fire(cx, |client| async move { client.block_user(user).await });
            }
        }
    }

    /// Sends a friend request; the callback receives an error message on failure.
    pub fn send_friend_request(
        &mut self,
        username: String,
        cx: &mut Context<Self>,
        done: impl FnOnce(Result<(), String>, &mut App) + 'static,
    ) {
        let client = self.client.clone();
        cx.spawn(async move |_, cx| {
            let result = on_tokio(async move { client.send_friend_request(&username).await }).await;
            let result = result.map_err(|err| match err {
                crabcord_api::Error::Api { body, .. } if !body.message.is_empty() => body.message,
                other => other.to_string(),
            });
            cx.update(|cx| done(result, cx));
        })
        .detach();
    }

    /// Opens (creating if needed) a DM with `user`, then calls `then` with it.
    pub fn open_dm(
        &mut self,
        user: Snowflake,
        cx: &mut Context<Self>,
        then: impl FnOnce(Snowflake, &mut App) + 'static,
    ) {
        let existing = self.store.private_channels.iter().copied().find(|id| {
            self.store.channels.get(id).is_some_and(|c| {
                c.kind == crabcord_api::models::ChannelType::Dm && c.recipient_ids == [user]
            })
        });
        if let Some(channel) = existing {
            cx.defer(move |cx| then(channel, cx));
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.create_dm(user).await }).await;
            let channel = this
                .update(cx, |this, cx| {
                    let channel = Self::report(result, cx)?;
                    let id = channel.id;
                    this.store.apply(Event::ChannelCreate(Box::new(channel)));
                    cx.emit(SessionEvent::Changed(Change::Channels(None)));
                    cx.notify();
                    Some(id)
                })
                .ok()
                .flatten();
            if let Some(channel) = channel {
                cx.update(|cx| then(channel, cx));
            }
        })
        .detach();
    }

    /// Whether the account has full Nitro, which streams above 720p30.
    pub fn has_nitro(&self) -> bool {
        self.store.me.as_ref().and_then(|me| me.premium_type) == Some(2)
    }

    /// Leaves any call and disconnects, then asks for `account` (or the
    /// login screen, to add one). This session stays logged in.
    pub fn switch_account(&mut self, account: Option<Snowflake>, cx: &mut Context<Self>) {
        self.leave_voice(cx);
        self.gateway.shutdown();
        cx.emit(SessionEvent::SwitchAccount(account));
    }

    pub fn logout(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        self.gateway.shutdown();
        cx.spawn(async move |this, cx| {
            let _ = on_tokio(async move { client.logout().await }).await;
            this.update(cx, |_, cx| cx.emit(SessionEvent::LoggedOut))
                .ok();
        })
        .detach();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.gateway.shutdown();
    }
}

/// Rich Presence image lookups, per application. Failed lookups are
/// cached too, so a game updating its activity doesn't repeat them.
#[derive(Default)]
struct AssetCache {
    apps: HashMap<String, AppAssets>,
}

#[derive(Default)]
struct AppAssets {
    /// The application's uploaded art, once fetched.
    named: Option<Vec<crabcord_api::ApplicationAsset>>,
    /// Image URL → media proxy path (empty when the proxy rejected it).
    external: HashMap<String, String>,
}

impl AssetCache {
    fn app(&self, application: &str) -> Option<&AppAssets> {
        self.apps.get(application)
    }

    fn app_mut(&mut self, application: &str) -> &mut AppAssets {
        self.apps.entry(application.to_owned()).or_default()
    }

    fn has_url(&self, application: &str, url: &str) -> bool {
        self.app(application)
            .is_some_and(|app| app.external.contains_key(url))
    }

    fn has_named(&self, application: &str) -> bool {
        self.app(application).is_some_and(|app| app.named.is_some())
    }

    /// The gateway form of `value`: an asset ID for a named asset, or an
    /// `mp:` path for a proxied URL.
    fn resolve(&self, application: &str, value: &str) -> Option<String> {
        let app = self.app(application)?;
        if is_url(value) {
            return app.external.get(value).filter(|p| !p.is_empty()).cloned();
        }
        let named = app.named.as_deref()?;
        named.iter().find(|a| a.name == value).map(|a| a.id.clone())
    }
}

fn is_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

/// Rich Presence images arrive as asset names or URLs; the gateway wants
/// asset IDs or `mp:` media proxy paths.
async fn resolve_assets(
    client: &Client,
    cache: &Mutex<AssetCache>,
    application: &str,
    activity: &mut serde_json::Value,
) {
    let Some(assets) = activity.get_mut("assets").and_then(|a| a.as_object_mut()) else {
        return;
    };
    let keys = ["large_image", "small_image"];
    let values: Vec<(&str, String)> = keys
        .iter()
        .filter_map(|key| Some((*key, assets.get(*key)?.as_str()?.to_owned())))
        .collect();

    let uncached_urls: Vec<String> = {
        let cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        values
            .iter()
            .map(|(_, v)| v)
            .filter(|v| is_url(v) && !cache.has_url(application, v))
            .cloned()
            .collect()
    };
    // A failed lookup isn't cached, so the art comes back on the next update.
    if !uncached_urls.is_empty()
        && let Some(proxied) = client
            .external_assets(application, &uncached_urls)
            .await
            .inspect_err(|err| tracing::debug!("couldn't proxy Rich Presence images: {err}"))
            .ok()
    {
        let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        let app = cache.app_mut(application);
        for url in uncached_urls {
            let path = proxied
                .iter()
                .find(|a| a.url == url)
                .map_or_default(|a| format!("mp:{}", a.external_asset_path));
            app.external.insert(url, path);
        }
    }

    let needs_named = values
        .iter()
        .any(|(_, v)| !is_url(v) && !v.starts_with("mp:"))
        && !cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .has_named(application);
    if needs_named
        && let Some(named) = client
            .application_assets(application)
            .await
            .inspect_err(|err| tracing::debug!("couldn't look up Rich Presence images: {err}"))
            .ok()
    {
        cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .app_mut(application)
            .named = Some(named);
    }

    let cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    for (key, value) in values {
        if let Some(resolved) = cache.resolve(application, &value) {
            assets.insert(key.to_owned(), serde_json::Value::String(resolved));
        }
    }
}

fn release_stream(stream: &mut GoLive, cx: &mut App) {
    if let Some(image) = stream.frame.take() {
        cx.drop_image(image, None);
    }
}

/// Frees the textures of a call's video frames, shown and replaced.
fn release_video(call: &mut VoiceCall, cx: &mut App) {
    let retired = call.retired.drain(..);
    for image in call.videos.drain().map(|(_, image)| image).chain(retired) {
        cx.drop_image(image, None);
    }
}

//! The logged-in session: REST client, gateway connection and the store,
//! wrapped in a GPUI entity that emits [`SessionEvent`]s as state changes.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{DateTime, Utc};
use crabcord_api::commands::CommandEntry;
use crabcord_api::models::{Invite, Message, SoundboardSound, UserProfile};
use crabcord_api::{Client, Snowflake};
use crabcord_gateway::{Command, Event, Gateway, GatewayEvent, GuildSubscription};
use crabcord_store::{Change, Store};
use crabcord_voice::sounds::Sound;
use gpui_kit::*;

use crate::settings::{AppSettings, ThemeChoice, TtsNotifications};

mod activity;
mod calls;
mod guilds;
mod interactions;
mod messages;
mod people;
mod presence;
mod sounds;
mod spotify;
mod streams;

pub use spotify::{SpotifyLink, spotify_activity};

use calls::{VoiceCall, VoiceSettings};
pub use calls::{VoiceStatus, to_render_image};
pub use guilds::MuteFor;
use interactions::PendingInteraction;
use messages::{Jump, PollVotes};
use presence::AssetCache;
pub use streams::GoLive;

/// Messages per history request.
pub const PAGE_SIZE: u8 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Ready,
    Reconnecting,
}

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
    /// Server Settings opened at Events, to make one.
    CreateEvent(Snowflake),
    /// Show the server's Server Boosts page.
    ShowBoosts(Snowflake),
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
    spotify: SpotifyLink,
    /// Whose Spotify you listen along to, and the track last started.
    listening_along: Option<Snowflake>,
    synced_track: Option<String>,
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
    /// The streams you're watching; Discord lets you watch several.
    pub watching: Vec<GoLive>,
    _stream_events: Option<Task<()>>,
    /// Each watched stream's media, by stream key.
    _watch_events: HashMap<String, Task<()>>,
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
            spotify: SpotifyLink::Unknown,
            listening_along: None,
            synced_track: None,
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
            watching: Vec::new(),
            _stream_events: None,
            _watch_events: HashMap::new(),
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
        let settings = matches!(event, Event::Ready(_) | Event::UserSettingsProtoUpdate(_));
        let host_update = matches!(
            &event,
            Event::PresenceUpdate(update)
                if update.user.as_ref().map(|u| u.id) == self.listening_along && self.listening_along.is_some()
        );
        let change = self.store.apply(event);
        if settings {
            self.follow_account_theme(cx);
        }
        if host_update {
            self.sync_listen_along(cx);
        }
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

    /// Takes up the theme chosen for the account in another client.
    fn follow_account_theme(&self, cx: &mut Context<Self>) {
        use crabcord_api::proto::{THEME_DARKER, THEME_LIGHT, THEME_MIDNIGHT};
        let Some(appearance) = self.store.settings.appearance else {
            return;
        };
        let seen = (appearance.theme, appearance.gradient_preset);
        if AppSettings::get(cx).account_theme == Some(seen) {
            return;
        }
        let theme = match appearance.theme {
            THEME_LIGHT => ThemeChoice::Light,
            THEME_DARKER => ThemeChoice::Darker,
            THEME_MIDNIGHT => ThemeChoice::Midnight,
            _ => ThemeChoice::Dark,
        };
        AppSettings::update(cx, |s| {
            s.account_theme = Some(seen);
            s.theme = theme;
            s.client_theme = appearance.gradient_preset;
        });
    }

    /// Restores what a fresh gateway session forgets: guild subscriptions
    /// and the game presence. The store was replaced, so members asked for
    /// before have to be asked for again.
    fn on_ready(&mut self, cx: &mut Context<Self>) {
        self.requested_members.clear();
        self.load_frequent_emoji(cx);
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

    /// Keeps the client's current token for next time; changing your
    /// password, email or two-factor replaces it.
    pub fn save_token(&self) {
        let token = self.client.token();
        if let Err(err) = crate::accounts::Accounts::load().update_token(self.store.my_id(), &token)
        {
            tracing::warn!("couldn't store the new token: {err}");
        }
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

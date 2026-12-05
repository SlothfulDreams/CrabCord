//! Voice and video calls: the call you're in and its media connection,
//! joining, your mute and video state, ringing, stages and what you do to
//! others in a call.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::Utc;
use crabcord_api::Snowflake;
use crabcord_gateway::{Command, Event};
use crabcord_store::Change;
use crabcord_voice::audio::{AudioConfig, AudioControl, AudioSource};
use crabcord_voice::sounds::Sound;
use crabcord_voice::{BgraFrame, VideoSource, VoiceConnection, VoiceEvent, VoiceInfo};
use gpui_kit::*;

use super::{Session, SessionEvent, StageAction, VoiceModeration};
use crate::settings::AppSettings;

/// Wraps a BGRA frame as the image GPUI renders, without copying it. The
/// voice threads already put it in GPUI's byte order.
pub fn to_render_image(frame: BgraFrame) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceStatus {
    /// Waiting for the gateway to hand out a voice server.
    Requesting,
    Connecting,
    Connected,
}

pub struct VoiceCall {
    pub guild_id: Option<Snowflake>,
    pub channel_id: Snowflake,
    pub status: VoiceStatus,
    pub speaking: HashSet<Snowflake>,
    pub privacy_code: Option<String>,
    pub error: Option<String>,
    /// Reconnects tried since the media connection last dropped.
    pub reconnect_attempts: u32,
    /// Latest video frame from each user (including our own preview).
    pub videos: HashMap<Snowflake, Arc<RenderImage>>,
    /// What we're currently sending, if anything.
    pub video_source: Option<VideoSource>,
    pub video_error: Option<String>,
    /// Replaced frames whose GPU textures must be released.
    pub retired: Vec<Arc<RenderImage>>,
    session_id: Option<String>,
    server: Option<(String, String)>,
    connection: Option<VoiceConnection>,
}

impl VoiceCall {
    pub fn new(guild_id: Option<Snowflake>, channel_id: Snowflake) -> Self {
        Self {
            guild_id,
            channel_id,
            status: VoiceStatus::Requesting,
            speaking: HashSet::new(),
            privacy_code: None,
            error: None,
            videos: HashMap::new(),
            video_source: None,
            video_error: None,
            retired: Vec::new(),
            reconnect_attempts: 0,
            session_id: None,
            server: None,
            connection: None,
        }
    }

    /// The call's voice session, which its Go Live streams identify with.
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn set_session_id(&mut self, session_id: String) {
        self.session_id = Some(session_id);
    }

    pub fn set_server(&mut self, endpoint: String, token: String) {
        self.server = Some((endpoint, token));
        // A server change means reconnecting to the new one.
        self.connection = None;
    }

    /// Starts the media connection once both halves of the handshake have
    /// arrived. Returns the event stream when a connection was started.
    pub fn try_connect(
        &mut self,
        user_id: Snowflake,
        audio: AudioConfig,
        control: Arc<AudioControl>,
    ) -> Option<tokio::sync::mpsc::UnboundedReceiver<VoiceEvent>> {
        if self.connection.is_some() {
            return None;
        }
        let session_id = self.session_id.clone()?;
        let (endpoint, token) = self.server.clone()?;
        let info = VoiceInfo {
            endpoint,
            token,
            session_id,
            server_id: self.guild_id.unwrap_or(self.channel_id).0,
            channel_id: self.channel_id.0,
            user_id: user_id.0,
            go_live: false,
            quality: crabcord_voice::VideoQuality::default(),
        };
        let (connection, events) =
            VoiceConnection::connect(crate::session::runtime().handle(), info, audio, control);
        // Video picked while the call was still finding its server; the
        // connection runs queued commands once its handshake is done.
        if self.video_source.is_some() {
            connection.set_video(self.video_source.clone());
        }
        self.connection = Some(connection);
        self.status = VoiceStatus::Connecting;
        Some(events)
    }

    /// Starts or stops sending video.
    pub fn set_video(&mut self, source: Option<VideoSource>) {
        self.video_error = None;
        self.video_source.clone_from(&source);
        if let Some(connection) = &self.connection {
            connection.set_video(source);
        }
    }

    /// Applies an event from the media connection. Returns false when the
    /// connection ended.
    pub fn apply(&mut self, event: VoiceEvent, me: Snowflake) -> bool {
        match event {
            VoiceEvent::Connected => {
                self.status = VoiceStatus::Connected;
                self.error = None;
                self.reconnect_attempts = 0;
            }
            VoiceEvent::Speaking { user_id, speaking } => {
                let user = Snowflake(user_id);
                if speaking {
                    self.speaking.insert(user);
                } else {
                    self.speaking.remove(&user);
                }
            }
            VoiceEvent::SelfSpeaking(speaking) => {
                if speaking {
                    self.speaking.insert(me);
                } else {
                    self.speaking.remove(&me);
                }
            }
            VoiceEvent::UserDisconnected(user) => {
                self.speaking.remove(&Snowflake(user));
            }
            VoiceEvent::UserConnected(_) => {}
            VoiceEvent::PrivacyCode(code) => self.privacy_code = code,
            VoiceEvent::VideoFrame { user_id, frame } => {
                if let Some(image) = to_render_image(frame)
                    && let Some(old) = self.videos.insert(Snowflake(user_id), image)
                {
                    self.retired.push(old);
                }
            }
            VoiceEvent::VideoEnded(user) => {
                self.retired.extend(self.videos.remove(&Snowflake(user)));
                if Snowflake(user) == me {
                    self.video_source = None;
                }
            }
            VoiceEvent::VideoError(err) => {
                self.video_source = None;
                self.video_error = Some(err);
            }
            VoiceEvent::Disconnected(reason) => {
                tracing::info!("voice disconnected: {reason}");
                self.connection = None;
                self.speaking.clear();
                self.retired
                    .extend(self.videos.drain().map(|(_, image)| image));
                self.video_source = None;
                self.status = VoiceStatus::Requesting;
                self.error = Some(reason);
                return false;
            }
        }
        true
    }
}

/// Audio state shared by every call in this session.
pub struct VoiceSettings {
    pub control: Arc<AudioControl>,
}

impl VoiceSettings {
    pub fn new() -> Self {
        Self {
            control: Arc::new(AudioControl::default()),
        }
    }

    /// Whether the mic is off, which deafening implies.
    pub fn muted(&self) -> bool {
        self.control.muted.load(Ordering::Relaxed) || self.deafened()
    }

    pub fn deafened(&self) -> bool {
        self.control.deafened.load(Ordering::Relaxed)
    }
}

impl Session {
    /// Starts or stops system-wide push-to-talk to match the input mode.
    pub(super) fn sync_global_ptt(&mut self, cx: &mut Context<Self>) {
        let wanted = AppSettings::get(cx).input_mode == crate::settings::InputMode::PushToTalk;
        if wanted == self.global_ptt.is_some() {
            return;
        }
        self.global_ptt = wanted
            .then(|| crate::global_ptt::GlobalPtt::start(self.voice_settings.control.clone()))
            .flatten();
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

    /// Opens a DM with `user` and rings them.
    pub fn call_user(&mut self, user: Snowflake, cx: &mut Context<Self>) {
        let session = cx.entity();
        self.open_dm(user, cx, move |dm, cx| {
            session.update(cx, |this, cx| this.start_call(dm, cx));
        });
    }

    /// The join or leave sound when someone else enters or leaves your call.
    pub(super) fn sound_for_call_change(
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
    pub(super) fn update_incoming_call(&mut self, cx: &mut Context<Self>) {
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
        self.stop_watching_all(cx);
        if let Some(mut previous) = self.voice.take() {
            release_video(&mut previous, cx);
        }
        self.voice = Some(VoiceCall::new(guild, channel));
        self._voice_events = None;
        if AppSettings::get(cx).last_voice_channel != Some(channel) {
            AppSettings::update(cx, |s| s.last_voice_channel = Some(channel));
        }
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
        if AppSettings::get(cx).last_voice_channel.is_some() {
            AppSettings::update(cx, |s| s.last_voice_channel = None);
        }
        self.leave_activity(cx);
        self.stop_streaming(cx);
        self.stop_watching_all(cx);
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
    pub(super) fn observe_voice(&mut self, event: &Event, cx: &mut Context<Self>) {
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
                    self.stop_watching_all(cx);
                    return;
                }
                None => {
                    // Disconnected elsewhere.
                    self.stop_streaming(cx);
                    self.stop_watching_all(cx);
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
}

/// Media reconnects tried before a dropped call is left to the user.
const MAX_VOICE_RECONNECTS: u32 = 4;

/// Frees the textures of a call's video frames, shown and replaced.
fn release_video(call: &mut VoiceCall, cx: &mut App) {
    let retired = call.retired.drain(..);
    for image in call.videos.drain().map(|(_, image)| image).chain(retired) {
        cx.drop_image(image, None);
    }
}

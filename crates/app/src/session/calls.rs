//! Voice and video calls: joining, your mute and video state, the voice
//! connection, ringing, stages and what you do to others in a call.

use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::Utc;
use crabcord_api::Snowflake;
use crabcord_gateway::{Command, Event};
use crabcord_store::Change;
use crabcord_voice::audio::{AudioConfig, AudioSource};
use crabcord_voice::sounds::Sound;
use crabcord_voice::{VideoSource, VoiceEvent};
use gpui_kit::*;

use super::{Session, SessionEvent, StageAction, VoiceModeration};
use crate::settings::AppSettings;
use crate::voice::VoiceCall;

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

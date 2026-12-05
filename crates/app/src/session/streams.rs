//! Go Live: streaming your screen to the call, and watching others'
//! streams. Each stream has its own media connection, separate from the
//! call's, on a server the gateway assigns it.

use std::sync::Arc;

use crabcord_api::Snowflake;
use crabcord_gateway::Command;
use crabcord_voice::audio::{AudioConfig, AudioSource};
use crabcord_voice::{VideoSource, VoiceConnection, VoiceEvent, VoiceInfo};
use gpui_kit::*;

use super::{Session, SessionEvent, runtime};
use crate::settings::AppSettings;

/// A stream you're sending or watching.
pub struct GoLive {
    /// `guild:{guild}:{channel}:{owner}` or `call:{channel}:{owner}`.
    pub key: String,
    pub owner: Snowflake,
    /// The screen being sent; None when watching.
    pub source: Option<VideoSource>,
    /// The stream's own voice server and channel, once Discord creates it.
    pub rtc: Option<(Snowflake, Snowflake)>,
    /// The stream's media server and token, once assigned; None while
    /// Discord finds a new one.
    pub server: Option<(String, String)>,
    pub connection: Option<VoiceConnection>,
    /// The newest frame: the stream when watching, a preview when sending.
    pub frame: Option<Arc<RenderImage>>,
}

impl GoLive {
    pub fn new(key: String, owner: Snowflake, source: Option<VideoSource>) -> Self {
        Self {
            key,
            owner,
            source,
            rtc: None,
            server: None,
            connection: None,
            frame: None,
        }
    }
}

/// The key of `owner`'s stream in a call.
pub fn stream_key(guild: Option<Snowflake>, channel: Snowflake, owner: Snowflake) -> String {
    match guild {
        Some(guild) => format!("guild:{guild}:{channel}:{owner}"),
        None => format!("call:{channel}:{owner}"),
    }
}

impl Session {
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

    /// Starts watching `owner`'s stream in your call, beside any others
    /// you watch.
    pub fn watch_stream(&mut self, owner: Snowflake, cx: &mut Context<Self>) {
        let Some(call) = self.voice.as_ref() else {
            return;
        };
        let key = stream_key(call.guild_id, call.channel_id, owner);
        if self.watching.iter().any(|s| s.key == key) {
            return;
        }
        self.gateway.send(Command::WatchStream(key.clone()));
        self.watching.push(GoLive::new(key, owner, None));
        cx.notify();
    }

    /// Stops watching `owner`'s stream.
    pub fn stop_watching(&mut self, owner: Snowflake, cx: &mut Context<Self>) {
        let Some(index) = self.watching.iter().position(|s| s.owner == owner) else {
            return;
        };
        let mut stream = self.watching.remove(index);
        self.gateway.send(Command::DeleteStream(stream.key.clone()));
        release_stream(&mut stream, cx);
        self._watch_events.remove(&stream.key);
        cx.notify();
    }

    /// Stops watching every stream, as leaving the call does.
    pub fn stop_watching_all(&mut self, cx: &mut Context<Self>) {
        let owners: Vec<Snowflake> = self.watching.iter().map(|s| s.owner).collect();
        for owner in owners {
            self.stop_watching(owner, cx);
        }
    }

    /// The stream (yours or one you watch) with this key.
    fn stream_mut(&mut self, key: &str) -> Option<(&mut GoLive, bool)> {
        if let Some(stream) = self.streaming.as_mut().filter(|s| s.key == key) {
            return Some((stream, true));
        }
        self.watching
            .iter_mut()
            .find(|s| s.key == key)
            .map(|s| (s, false))
    }

    pub(super) fn on_stream(&mut self, stream: &crabcord_gateway::Stream, cx: &mut Context<Self>) {
        let rtc = stream.rtc_server_id.zip(stream.rtc_channel_id);
        if let Some((ours, _)) = self.stream_mut(&stream.stream_key)
            && rtc.is_some()
            && ours.rtc != rtc
        {
            ours.rtc = rtc;
            self.connect_stream(&stream.stream_key, cx);
        }
    }

    pub(super) fn on_stream_server(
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
            self._watch_events.remove(key);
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
        let key_for_task = key.to_owned();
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
            self._watch_events.insert(key_for_task, task);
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
                if let Some(old) =
                    super::to_render_image(frame).and_then(|image| stream.frame.replace(image))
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
                    let owner = stream.owner;
                    self.stop_watching(owner, cx);
                }
                false
            }
            _ => true,
        }
    }

    /// A stream ended: Discord's word, or its connection dropped.
    pub(super) fn end_stream(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(mut stream) = self.streaming.take_if(|s| s.key == key) {
            release_stream(&mut stream, cx);
            self._stream_events = None;
        }
        if let Some(index) = self.watching.iter().position(|s| s.key == key) {
            let mut stream = self.watching.remove(index);
            release_stream(&mut stream, cx);
            self._watch_events.remove(key);
        }
        cx.notify();
    }
}

fn release_stream(stream: &mut GoLive, cx: &mut App) {
    if let Some(image) = stream.frame.take() {
        cx.drop_image(image, None);
    }
}

#[cfg(test)]
mod tests {
    use super::stream_key;
    use crabcord_api::Snowflake;

    #[test]
    fn stream_keys_name_the_place_and_owner() {
        assert_eq!(
            (
                stream_key(Some(Snowflake(1)), Snowflake(2), Snowflake(3)),
                stream_key(None, Snowflake(2), Snowflake(3)),
            ),
            ("guild:1:2:3".to_owned(), "call:2:3".to_owned())
        );
    }
}

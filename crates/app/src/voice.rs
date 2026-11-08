//! Voice call state for the session: joining, the media connection and
//! speaking indicators.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crabcord_api::Snowflake;
use crabcord_voice::audio::{AudioConfig, AudioControl};
use crabcord_voice::{BgraFrame, VideoSource, VoiceConnection, VoiceEvent, VoiceInfo};
use gpui_kit::RenderImage;

/// Wraps a BGRA frame as the image GPUI renders, without copying it. The
/// voice threads already put it in GPUI's byte order.
pub(crate) fn to_render_image(frame: BgraFrame) -> Option<Arc<RenderImage>> {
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

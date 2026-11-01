//! Voice call state for the session: joining, the media connection and
//! speaking indicators.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crabcord_api::Snowflake;
use crabcord_voice::audio::{AudioConfig, AudioControl};
use crabcord_voice::{VoiceConnection, VoiceEvent, VoiceInfo};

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
            session_id: None,
            server: None,
            connection: None,
        }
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
        };
        let (connection, events) =
            VoiceConnection::connect(reqwest_client::runtime().handle(), info, audio, control);
        self.connection = Some(connection);
        self.status = VoiceStatus::Connecting;
        Some(events)
    }

    /// Applies an event from the media connection. Returns false when the
    /// connection ended.
    pub fn apply(&mut self, event: VoiceEvent, me: Snowflake) -> bool {
        match event {
            VoiceEvent::Connected => {
                self.status = VoiceStatus::Connected;
                self.error = None;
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
            VoiceEvent::Disconnected(reason) => {
                tracing::info!("voice disconnected: {reason}");
                self.connection = None;
                self.speaking.clear();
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

    pub fn muted(&self) -> bool {
        self.control.muted.load(Ordering::Relaxed)
    }

    pub fn deafened(&self) -> bool {
        self.control.deafened.load(Ordering::Relaxed)
    }
}

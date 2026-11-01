use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Member, User};
use crate::Snowflake;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum RelationshipType {
    #[default]
    None,
    Friend,
    Blocked,
    IncomingRequest,
    OutgoingRequest,
    Implicit,
    Unknown(u8),
}

impl From<u8> for RelationshipType {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::None,
            1 => Self::Friend,
            2 => Self::Blocked,
            3 => Self::IncomingRequest,
            4 => Self::OutgoingRequest,
            5 => Self::Implicit,
            other => Self::Unknown(other),
        }
    }
}

impl From<RelationshipType> for u8 {
    fn from(value: RelationshipType) -> Self {
        match value {
            RelationshipType::None => 0,
            RelationshipType::Friend => 1,
            RelationshipType::Blocked => 2,
            RelationshipType::IncomingRequest => 3,
            RelationshipType::OutgoingRequest => 4,
            RelationshipType::Implicit => 5,
            RelationshipType::Unknown(other) => other,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Relationship {
    pub id: Snowflake,
    #[serde(rename = "type")]
    pub kind: RelationshipType,
    pub user: Option<User>,
    pub user_id: Option<Snowflake>,
    pub nickname: Option<String>,
    pub since: Option<DateTime<Utc>>,
    pub is_spam_request: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceState {
    pub guild_id: Option<Snowflake>,
    pub channel_id: Option<Snowflake>,
    pub user_id: Snowflake,
    pub member: Option<Member>,
    pub session_id: String,
    pub deaf: bool,
    pub mute: bool,
    pub self_deaf: bool,
    pub self_mute: bool,
    pub self_stream: bool,
    pub self_video: bool,
    pub suppress: bool,
    pub request_to_speak_timestamp: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadState {
    /// The channel (or other resource) ID.
    pub id: Snowflake,
    pub read_state_type: u8,
    pub last_message_id: Option<Snowflake>,
    pub last_acked_id: Option<Snowflake>,
    pub mention_count: u32,
    pub badge_count: u32,
    pub last_pin_timestamp: Option<DateTime<Utc>>,
    pub flags: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum NotificationLevel {
    #[default]
    AllMessages,
    OnlyMentions,
    NoMessages,
    /// Inherit from the parent (category or guild).
    Inherit,
}

impl From<u8> for NotificationLevel {
    fn from(value: u8) -> Self {
        match value {
            0 => Self::AllMessages,
            1 => Self::OnlyMentions,
            2 => Self::NoMessages,
            _ => Self::Inherit,
        }
    }
}

impl From<NotificationLevel> for u8 {
    fn from(value: NotificationLevel) -> Self {
        match value {
            NotificationLevel::AllMessages => 0,
            NotificationLevel::OnlyMentions => 1,
            NotificationLevel::NoMessages => 2,
            NotificationLevel::Inherit => 3,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MuteConfig {
    pub end_time: Option<DateTime<Utc>>,
    pub selected_time_window: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserGuildSettings {
    /// `None` for the settings that apply to DMs.
    pub guild_id: Option<Snowflake>,
    pub muted: bool,
    pub mute_config: Option<MuteConfig>,
    pub message_notifications: NotificationLevel,
    pub suppress_everyone: bool,
    pub suppress_roles: bool,
    pub mobile_push: bool,
    pub hide_muted_channels: bool,
    pub notify_highlights: u8,
    pub flags: u64,
    pub channel_overrides: Vec<ChannelOverride>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelOverride {
    pub channel_id: Snowflake,
    pub muted: bool,
    pub mute_config: Option<MuteConfig>,
    pub message_notifications: NotificationLevel,
    pub collapsed: bool,
    pub flags: u64,
}

/// Wrapper used by READY fields enabled through versioned capabilities.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Versioned<T> {
    pub entries: Vec<T>,
    pub partial: bool,
    pub version: u64,
}

impl<T> Default for Versioned<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            partial: false,
            version: 0,
        }
    }
}

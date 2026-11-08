use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Channel, Member, PartialEmoji, StickerItem, User};
use crate::Snowflake;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u16", into = "u16")]
pub enum MessageType {
    #[default]
    Default,
    RecipientAdd,
    RecipientRemove,
    Call,
    ChannelNameChange,
    ChannelIconChange,
    ChannelPinnedMessage,
    UserJoin,
    GuildBoost,
    GuildBoostTier1,
    GuildBoostTier2,
    GuildBoostTier3,
    ChannelFollowAdd,
    ThreadCreated,
    Reply,
    ChatInputCommand,
    ThreadStarterMessage,
    ContextMenuCommand,
    AutoModerationAction,
    PollResult,
    Other(u16),
}

impl From<u16> for MessageType {
    fn from(value: u16) -> Self {
        match value {
            0 => Self::Default,
            1 => Self::RecipientAdd,
            2 => Self::RecipientRemove,
            3 => Self::Call,
            4 => Self::ChannelNameChange,
            5 => Self::ChannelIconChange,
            6 => Self::ChannelPinnedMessage,
            7 => Self::UserJoin,
            8 => Self::GuildBoost,
            9 => Self::GuildBoostTier1,
            10 => Self::GuildBoostTier2,
            11 => Self::GuildBoostTier3,
            12 => Self::ChannelFollowAdd,
            18 => Self::ThreadCreated,
            19 => Self::Reply,
            20 => Self::ChatInputCommand,
            21 => Self::ThreadStarterMessage,
            23 => Self::ContextMenuCommand,
            24 => Self::AutoModerationAction,
            46 => Self::PollResult,
            other => Self::Other(other),
        }
    }
}

impl From<MessageType> for u16 {
    fn from(value: MessageType) -> Self {
        match value {
            MessageType::Default => 0,
            MessageType::RecipientAdd => 1,
            MessageType::RecipientRemove => 2,
            MessageType::Call => 3,
            MessageType::ChannelNameChange => 4,
            MessageType::ChannelIconChange => 5,
            MessageType::ChannelPinnedMessage => 6,
            MessageType::UserJoin => 7,
            MessageType::GuildBoost => 8,
            MessageType::GuildBoostTier1 => 9,
            MessageType::GuildBoostTier2 => 10,
            MessageType::GuildBoostTier3 => 11,
            MessageType::ChannelFollowAdd => 12,
            MessageType::ThreadCreated => 18,
            MessageType::Reply => 19,
            MessageType::ChatInputCommand => 20,
            MessageType::ThreadStarterMessage => 21,
            MessageType::ContextMenuCommand => 23,
            MessageType::AutoModerationAction => 24,
            MessageType::PollResult => 46,
            MessageType::Other(other) => other,
        }
    }
}

impl MessageType {
    /// Regular user content, as opposed to system notices.
    pub fn is_regular(self) -> bool {
        matches!(
            self,
            Self::Default | Self::Reply | Self::ChatInputCommand | Self::ContextMenuCommand
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    pub id: Snowflake,
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub author: User,
    pub member: Option<Member>,
    pub content: String,
    pub timestamp: DateTime<Utc>,
    pub edited_timestamp: Option<DateTime<Utc>>,
    pub tts: bool,
    pub mention_everyone: bool,
    pub mentions: Vec<User>,
    pub mention_roles: Vec<Snowflake>,
    pub mention_channels: Vec<ChannelMention>,
    pub attachments: Vec<Attachment>,
    pub embeds: Vec<Embed>,
    pub reactions: Vec<Reaction>,
    pub nonce: Option<Nonce>,
    pub pinned: bool,
    pub webhook_id: Option<Snowflake>,
    #[serde(rename = "type")]
    pub kind: MessageType,
    pub application_id: Option<Snowflake>,
    pub message_reference: Option<MessageReference>,
    pub flags: u64,
    pub referenced_message: Option<Box<Message>>,
    pub message_snapshots: Vec<MessageSnapshot>,
    pub interaction_metadata: Option<serde_json::Value>,
    pub thread: Option<Box<Channel>>,
    pub components: Vec<serde_json::Value>,
    pub sticker_items: Vec<StickerItem>,
    pub poll: Option<serde_json::Value>,
    pub call: Option<MessageCall>,
}

impl Message {
    pub const FLAG_CROSSPOSTED: u64 = 1 << 0;
    pub const FLAG_SUPPRESS_EMBEDS: u64 = 1 << 2;
    pub const FLAG_EPHEMERAL: u64 = 1 << 6;
    pub const FLAG_LOADING: u64 = 1 << 7;
    pub const FLAG_SUPPRESS_NOTIFICATIONS: u64 = 1 << 12;
    pub const FLAG_IS_VOICE_MESSAGE: u64 = 1 << 13;
    pub const FLAG_IS_COMPONENTS_V2: u64 = 1 << 15;

    pub fn mentions_user(&self, user: Snowflake) -> bool {
        self.mentions.iter().any(|mentioned| mentioned.id == user)
    }
}

/// A MESSAGE_UPDATE, which may carry only the fields that changed (an embed
/// unfurled after sending, say) besides the id and channel.
#[derive(Debug, Clone, Deserialize)]
pub struct MessageUpdate {
    pub id: Snowflake,
    pub channel_id: Snowflake,
    #[serde(flatten)]
    pub fields: serde_json::Map<String, serde_json::Value>,
}

impl MessageUpdate {
    /// `message` with the supplied fields replaced and the rest kept, or
    /// `None` if the result doesn't make a message.
    pub fn apply(&self, message: &Message) -> Option<Message> {
        let serde_json::Value::Object(mut merged) = serde_json::to_value(message).ok()? else {
            return None;
        };
        merged.extend(self.fields.clone());
        serde_json::from_value(serde_json::Value::Object(merged)).ok()
    }
}

/// Discord sends nonces as either strings or integers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Nonce {
    String(String),
    Number(u64),
}

impl Nonce {
    pub fn matches(&self, other: &str) -> bool {
        match self {
            Self::String(s) => s == other,
            Self::Number(n) => n.to_string() == other,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelMention {
    pub id: Snowflake,
    pub guild_id: Snowflake,
    #[serde(rename = "type")]
    pub kind: u8,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Attachment {
    pub id: Snowflake,
    pub filename: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub content_type: Option<String>,
    pub size: u64,
    pub url: String,
    pub proxy_url: String,
    pub height: Option<u32>,
    pub width: Option<u32>,
    pub placeholder: Option<String>,
    pub ephemeral: bool,
    pub duration_secs: Option<f64>,
    pub waveform: Option<String>,
    pub flags: u64,
}

impl Attachment {
    pub const FLAG_SPOILER: u64 = 1 << 3;

    /// A voice message's loudness over time, one 0–255 level per point.
    pub fn waveform_levels(&self) -> Vec<u8> {
        use base64::Engine as _;
        self.waveform
            .as_deref()
            .and_then(|w| base64::engine::general_purpose::STANDARD.decode(w).ok())
            .unwrap_or_default()
    }

    pub fn is_image(&self) -> bool {
        self.content_type
            .as_deref()
            .is_some_and(|ty| ty.starts_with("image/"))
    }

    pub fn is_video(&self) -> bool {
        self.content_type
            .as_deref()
            .is_some_and(|ty| ty.starts_with("video/"))
    }

    /// The largest video played inline; bigger ones open in the browser.
    pub const MAX_INLINE_VIDEO: u64 = 100 * 1024 * 1024;

    /// A video CrabCord can play in chat: MP4 or QuickTime (with H.264, which
    /// is only known once it's opened), not too big to load.
    pub fn is_playable_video(&self) -> bool {
        let container = matches!(
            self.content_type.as_deref(),
            Some("video/mp4" | "video/quicktime" | "video/x-m4v")
        );
        container && self.size <= Self::MAX_INLINE_VIDEO && !self.is_spoiler()
    }

    pub fn is_audio(&self) -> bool {
        self.content_type
            .as_deref()
            .is_some_and(|ty| ty.starts_with("audio/"))
    }

    pub fn is_spoiler(&self) -> bool {
        self.flags & Self::FLAG_SPOILER != 0 || self.filename.starts_with("SPOILER_")
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Embed {
    pub title: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub timestamp: Option<DateTime<Utc>>,
    pub color: Option<u32>,
    pub footer: Option<EmbedFooter>,
    pub image: Option<EmbedMedia>,
    pub thumbnail: Option<EmbedMedia>,
    pub video: Option<EmbedMedia>,
    pub provider: Option<EmbedProvider>,
    pub author: Option<EmbedAuthor>,
    pub fields: Vec<EmbedField>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedFooter {
    pub text: String,
    pub icon_url: Option<String>,
    pub proxy_icon_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedMedia {
    pub url: String,
    pub proxy_url: Option<String>,
    pub height: Option<u32>,
    pub width: Option<u32>,
    pub placeholder: Option<String>,
    pub content_type: Option<String>,
    pub flags: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedProvider {
    pub name: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedAuthor {
    pub name: String,
    pub url: Option<String>,
    pub icon_url: Option<String>,
    pub proxy_icon_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedField {
    pub name: String,
    pub value: String,
    pub inline: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Reaction {
    pub count: u32,
    pub count_details: ReactionCountDetails,
    pub me: bool,
    pub me_burst: bool,
    pub emoji: PartialEmoji,
    pub burst_colors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReactionCountDetails {
    pub burst: u32,
    pub normal: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageReference {
    #[serde(rename = "type")]
    pub kind: u8,
    pub message_id: Option<Snowflake>,
    pub channel_id: Option<Snowflake>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<Snowflake>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail_if_not_exists: Option<bool>,
}

impl MessageReference {
    pub const KIND_DEFAULT: u8 = 0;
    pub const KIND_FORWARD: u8 = 1;
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageSnapshot {
    pub message: SnapshotMessage,
}

/// The subset of a message that is copied when forwarding.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapshotMessage {
    pub content: String,
    pub timestamp: Option<DateTime<Utc>>,
    pub edited_timestamp: Option<DateTime<Utc>>,
    #[serde(rename = "type")]
    pub kind: MessageType,
    pub attachments: Vec<Attachment>,
    pub embeds: Vec<Embed>,
    pub sticker_items: Vec<StickerItem>,
    pub flags: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MessageCall {
    pub participants: Vec<Snowflake>,
    pub ended_timestamp: Option<DateTime<Utc>>,
}

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn only_small_mp4_and_quicktime_videos_play_inline() {
        let video = |kind: &str, size: u64| Attachment {
            content_type: Some(kind.to_owned()),
            size,
            filename: "clip".into(),
            ..Default::default()
        };
        assert!(video("video/mp4", 1_000).is_playable_video());
        assert!(video("video/quicktime", 1_000).is_playable_video());
        assert!(!video("video/webm", 1_000).is_playable_video());
        assert!(!video("video/mp4", Attachment::MAX_INLINE_VIDEO + 1).is_playable_video());
    }

    #[test]
    fn partial_update_keeps_other_fields() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "id": "1", "channel_id": "2", "content": "hello",
            "author": {"id": "3", "username": "a"},
        }))
        .unwrap();
        let update: MessageUpdate = serde_json::from_value(serde_json::json!({
            "id": "1", "channel_id": "2",
            "embeds": [{"title": "unfurled"}],
        }))
        .unwrap();
        let merged = update.apply(&message).unwrap();
        assert_eq!(merged.content, "hello");
        assert_eq!(merged.author.id, Snowflake(3));
        assert_eq!(merged.embeds.len(), 1);
    }
}

//! Typed dispatch events. Anything we do not model yet is passed through as
//! [`Event::Unknown`] so the store can still log or ignore it.

use chrono::{DateTime, Utc};
use crabcord_api::Snowflake;
use crabcord_api::models::*;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Ready {
    pub v: u8,
    pub user: CurrentUser,
    /// Deduplicated users referenced by ID elsewhere in the payload.
    pub users: Vec<User>,
    pub guilds: Vec<GatewayGuild>,
    /// Members for each guild, parallel to `guilds`.
    pub merged_members: Vec<Vec<Member>>,
    pub private_channels: Vec<Channel>,
    pub relationships: Vec<Relationship>,
    pub read_state: Versioned<ReadState>,
    pub user_guild_settings: Versioned<UserGuildSettings>,
    pub user_settings_proto: Option<String>,
    pub session_id: String,
    pub resume_gateway_url: String,
    pub auth_token: Option<String>,
    pub static_client_session_id: Option<String>,
    pub country_code: Option<String>,
    pub geo_ordered_rtc_regions: Vec<String>,
    pub sessions: Vec<Session>,
    pub api_code_version: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ReadySupplemental {
    pub guilds: Vec<SupplementalGuild>,
    pub merged_members: Vec<Vec<Member>>,
    pub merged_presences: MergedPresences,
    pub lazy_private_channels: Vec<Channel>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SupplementalGuild {
    pub id: Snowflake,
    pub voice_states: Vec<VoiceState>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MergedPresences {
    pub friends: Vec<Presence>,
    /// Presences for each guild, parallel to READY's `guilds`.
    pub guilds: Vec<Vec<Presence>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Session {
    pub session_id: String,
    pub status: Status,
    pub activities: Vec<Activity>,
    pub client_info: serde_json::Value,
    pub active: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GuildDelete {
    pub id: Snowflake,
    /// `true` for outages; absent when the user left or was removed.
    pub unavailable: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GuildRoleEvent {
    pub guild_id: Snowflake,
    pub role: Role,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GuildRoleDelete {
    pub guild_id: Snowflake,
    pub role_id: Snowflake,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GuildMemberRemove {
    pub guild_id: Snowflake,
    pub user: User,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GuildMembersChunk {
    pub guild_id: Snowflake,
    pub members: Vec<Member>,
    pub presences: Vec<Presence>,
    pub not_found: Vec<Snowflake>,
    pub chunk_index: u32,
    pub chunk_count: u32,
    pub nonce: Option<String>,
}

/// The lazily-loaded, role-grouped member sidebar (sent after subscribing
/// to channel ranges with opcode 37).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MemberListUpdate {
    pub guild_id: Snowflake,
    /// Identifies the list; channels with the same visibility share one.
    pub id: String,
    pub member_count: u32,
    pub online_count: u32,
    pub groups: Vec<MemberListGroup>,
    pub ops: Vec<MemberListOp>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct MemberListGroup {
    /// A hoisted role ID, `"online"` or `"offline"`.
    pub id: String,
    pub count: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "UPPERCASE")]
pub enum MemberListOp {
    Sync {
        range: [usize; 2],
        items: Vec<MemberListItem>,
    },
    Insert {
        index: usize,
        item: MemberListItem,
    },
    Update {
        index: usize,
        item: MemberListItem,
    },
    Delete {
        index: usize,
    },
    Invalidate {
        range: [usize; 2],
    },
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MemberListItem {
    pub group: Option<MemberListGroup>,
    pub member: Option<MemberListMember>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MemberListMember {
    #[serde(flatten)]
    pub member: Member,
    pub presence: Option<Presence>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GuildEmojisUpdate {
    pub guild_id: Snowflake,
    pub emojis: Vec<Emoji>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ThreadListSync {
    pub guild_id: Snowflake,
    pub channel_ids: Vec<Snowflake>,
    pub threads: Vec<Channel>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MessageDelete {
    pub id: Snowflake,
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MessageDeleteBulk {
    pub ids: Vec<Snowflake>,
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ReactionEvent {
    pub user_id: Snowflake,
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub emoji: PartialEmoji,
    pub burst: bool,
    #[serde(rename = "type")]
    pub kind: u8,
}

/// INTERACTION_CREATE, _SUCCESS and _FAILURE: how an interaction this
/// session sent is going.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct InteractionStatus {
    pub id: Snowflake,
    pub nonce: Option<String>,
    /// Why it failed, for _FAILURE (2 is a timeout).
    pub reason_code: Option<u32>,
}

/// INTERACTION_MODAL_CREATE: an app answered with a form to fill in.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct InteractionModal {
    pub id: Snowflake,
    pub channel_id: Snowflake,
    pub custom_id: String,
    pub application: ModalApplication,
    pub title: String,
    pub components: Vec<serde_json::Value>,
    pub nonce: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ModalApplication {
    pub id: Snowflake,
    pub name: String,
    pub icon: Option<String>,
}

/// USER_NOTE_UPDATE: your note on a user changed.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UserNote {
    pub id: Snowflake,
    pub note: String,
}

/// CALL_CREATE and CALL_UPDATE: a DM call, and who it's ringing.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Call {
    pub channel_id: Snowflake,
    pub ringing: Vec<Snowflake>,
    /// Who is in the call already; sent with CALL_CREATE, including for
    /// calls under way when the session starts.
    pub voice_states: Vec<VoiceState>,
}

/// CALL_DELETE: a DM call ended.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CallDelete {
    pub channel_id: Snowflake,
}

/// STREAM_CREATE and STREAM_UPDATE: a Go Live stream.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Stream {
    /// `guild:{guild}:{channel}:{owner}` or `call:{channel}:{owner}`.
    pub stream_key: String,
    /// The stream's own voice server and channel, which its connection
    /// uses in place of the call's (STREAM_CREATE only).
    pub rtc_server_id: Option<Snowflake>,
    pub rtc_channel_id: Option<Snowflake>,
    pub viewer_ids: Vec<Snowflake>,
    pub paused: bool,
}

/// STREAM_SERVER_UPDATE: where a stream's media connection goes. A null
/// endpoint means the server went away and another is being found.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StreamServer {
    pub stream_key: String,
    pub token: String,
    pub endpoint: Option<String>,
}

/// STREAM_DELETE: a stream ended, or can't be watched.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StreamDelete {
    pub stream_key: String,
    pub reason: String,
}

/// SOUNDBOARD_SOUNDS: a guild's sounds, after Request Soundboard Sounds.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GuildSoundboardSounds {
    pub guild_id: Snowflake,
    pub soundboard_sounds: Vec<SoundboardSound>,
}

/// GUILD_SOUNDBOARD_SOUND_DELETE.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SoundboardSoundDelete {
    pub guild_id: Snowflake,
    pub sound_id: Snowflake,
}

/// VOICE_CHANNEL_EFFECT_SEND: someone in your call played a sound or sent
/// an emoji effect.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct VoiceChannelEffect {
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub user_id: Snowflake,
    pub sound_id: Option<Snowflake>,
    /// 0 to 1.
    pub sound_volume: Option<f32>,
}

/// MESSAGE_POLL_VOTE_ADD and MESSAGE_POLL_VOTE_REMOVE: one per answer.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PollVoteEvent {
    pub user_id: Snowflake,
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub answer_id: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ReactionAddMany {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub reactions: Vec<DebouncedReaction>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DebouncedReaction {
    pub users: Vec<Snowflake>,
    pub emoji: PartialEmoji,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ReactionRemoveAll {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    /// Present for MESSAGE_REACTION_REMOVE_EMOJI.
    pub emoji: Option<PartialEmoji>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MessageAck {
    pub channel_id: Snowflake,
    pub message_id: Snowflake,
    pub mention_count: Option<u32>,
    pub version: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChannelUnreadUpdate {
    pub guild_id: Snowflake,
    pub channel_unread_updates: Vec<ChannelUnread>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChannelUnread {
    pub id: Snowflake,
    pub last_message_id: Option<Snowflake>,
    pub last_pin_timestamp: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TypingStart {
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub user_id: Snowflake,
    pub timestamp: u64,
    pub member: Option<Member>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RelationshipRemove {
    pub id: Snowflake,
    #[serde(rename = "type")]
    pub kind: RelationshipType,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UserSettingsProtoUpdate {
    pub settings: ProtoSettings,
    /// A partial update only carries the changed fields.
    pub partial: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ProtoSettings {
    /// 1 is the preloaded settings this client reads.
    #[serde(rename = "type")]
    pub kind: u8,
    /// Base64-encoded protobuf.
    pub proto: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct VoiceServerUpdate {
    pub token: String,
    pub guild_id: Option<Snowflake>,
    pub channel_id: Option<Snowflake>,
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChannelPinsUpdate {
    pub guild_id: Option<Snowflake>,
    pub channel_id: Snowflake,
    pub last_pin_timestamp: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PassiveUpdateV2 {
    pub guild_id: Snowflake,
    pub removed_voice_states: Vec<Snowflake>,
    pub updated_channels: Vec<ChannelUnread>,
    pub updated_voice_states: Vec<VoiceState>,
    pub updated_members: Vec<Member>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "events are moved once through a channel, so boxing every variant buys nothing"
)]
#[derive(Debug, Clone)]
pub enum Event {
    Ready(Box<Ready>),
    ReadySupplemental(Box<ReadySupplemental>),
    Resumed,
    GuildCreate(Box<GatewayGuild>),
    GuildUpdate(Box<GuildProperties>),
    GuildDelete(GuildDelete),
    GuildRoleCreate(GuildRoleEvent),
    GuildRoleUpdate(GuildRoleEvent),
    GuildRoleDelete(GuildRoleDelete),
    GuildMemberAdd(Box<Member>),
    GuildMemberUpdate(Box<Member>),
    GuildMemberRemove(GuildMemberRemove),
    GuildMembersChunk(GuildMembersChunk),
    GuildMemberListUpdate(Box<MemberListUpdate>),
    GuildEmojisUpdate(GuildEmojisUpdate),
    ChannelCreate(Box<Channel>),
    ChannelUpdate(Box<Channel>),
    ChannelDelete(Box<Channel>),
    ChannelPinsUpdate(ChannelPinsUpdate),
    ChannelUnreadUpdate(ChannelUnreadUpdate),
    ThreadCreate(Box<Channel>),
    ThreadUpdate(Box<Channel>),
    ThreadDelete(Box<Channel>),
    ThreadListSync(ThreadListSync),
    MessageCreate(Box<Message>),
    MessageUpdate(Box<MessageUpdate>),
    MessageDelete(MessageDelete),
    MessageDeleteBulk(MessageDeleteBulk),
    MessageAck(MessageAck),
    ReactionAdd(ReactionEvent),
    PollVoteAdd(PollVoteEvent),
    CallCreate(Call),
    CallUpdate(Call),
    CallDelete(CallDelete),
    StreamCreate(Stream),
    StreamUpdate(Stream),
    StreamServerUpdate(StreamServer),
    StreamDelete(StreamDelete),
    EmbeddedActivityUpdate(EmbeddedActivity),
    SoundboardSounds(GuildSoundboardSounds),
    SoundboardSoundCreate(SoundboardSound),
    SoundboardSoundUpdate(SoundboardSound),
    SoundboardSoundDelete(SoundboardSoundDelete),
    VoiceChannelEffectSend(VoiceChannelEffect),
    StageInstanceCreate(StageInstance),
    StageInstanceUpdate(StageInstance),
    StageInstanceDelete(StageInstance),
    InteractionCreate(InteractionStatus),
    InteractionSuccess(InteractionStatus),
    InteractionFailure(InteractionStatus),
    InteractionModalCreate(Box<InteractionModal>),
    PollVoteRemove(PollVoteEvent),
    ReactionAddMany(ReactionAddMany),
    ReactionRemove(ReactionEvent),
    ReactionRemoveAll(ReactionRemoveAll),
    ReactionRemoveEmoji(ReactionRemoveAll),
    TypingStart(TypingStart),
    PresenceUpdate(Box<Presence>),
    RelationshipAdd(Box<Relationship>),
    RelationshipUpdate(Box<Relationship>),
    RelationshipRemove(RelationshipRemove),
    UserUpdate(Box<CurrentUser>),
    UserNoteUpdate(UserNote),
    /// A message was saved for later; the payload names it.
    SavedMessageCreate(serde_json::Value),
    SavedMessageDelete(serde_json::Value),
    UserGuildSettingsUpdate(Box<UserGuildSettings>),
    UserSettingsProtoUpdate(UserSettingsProtoUpdate),
    VoiceStateUpdate(Box<VoiceState>),
    VoiceServerUpdate(VoiceServerUpdate),
    SessionsReplace(Vec<Session>),
    PassiveUpdateV2(Box<PassiveUpdateV2>),
    Unknown {
        name: String,
        data: Box<RawValue>,
    },
}

impl Event {
    pub fn parse(name: &str, data: Box<RawValue>) -> serde_json::Result<Self> {
        fn de<T: DeserializeOwned>(raw: &RawValue) -> serde_json::Result<T> {
            serde_json::from_str(raw.get())
        }
        Ok(match name {
            "READY" => Self::Ready(de(&data)?),
            "READY_SUPPLEMENTAL" => Self::ReadySupplemental(de(&data)?),
            "RESUMED" => Self::Resumed,
            "GUILD_CREATE" => Self::GuildCreate(de(&data)?),
            "GUILD_UPDATE" => Self::GuildUpdate(de(&data)?),
            "GUILD_DELETE" => Self::GuildDelete(de(&data)?),
            "GUILD_ROLE_CREATE" => Self::GuildRoleCreate(de(&data)?),
            "GUILD_ROLE_UPDATE" => Self::GuildRoleUpdate(de(&data)?),
            "GUILD_ROLE_DELETE" => Self::GuildRoleDelete(de(&data)?),
            "GUILD_MEMBER_ADD" => Self::GuildMemberAdd(de(&data)?),
            "GUILD_MEMBER_UPDATE" => Self::GuildMemberUpdate(de(&data)?),
            "GUILD_MEMBER_REMOVE" => Self::GuildMemberRemove(de(&data)?),
            "GUILD_MEMBERS_CHUNK" => Self::GuildMembersChunk(de(&data)?),
            "GUILD_MEMBER_LIST_UPDATE" => Self::GuildMemberListUpdate(de(&data)?),
            "GUILD_EMOJIS_UPDATE" => Self::GuildEmojisUpdate(de(&data)?),
            "CHANNEL_CREATE" => Self::ChannelCreate(de(&data)?),
            "CHANNEL_UPDATE" => Self::ChannelUpdate(de(&data)?),
            "CHANNEL_DELETE" => Self::ChannelDelete(de(&data)?),
            "CHANNEL_PINS_UPDATE" => Self::ChannelPinsUpdate(de(&data)?),
            "CHANNEL_UNREAD_UPDATE" => Self::ChannelUnreadUpdate(de(&data)?),
            "THREAD_CREATE" => Self::ThreadCreate(de(&data)?),
            "THREAD_UPDATE" => Self::ThreadUpdate(de(&data)?),
            "THREAD_DELETE" => Self::ThreadDelete(de(&data)?),
            "THREAD_LIST_SYNC" => Self::ThreadListSync(de(&data)?),
            "MESSAGE_CREATE" => Self::MessageCreate(de(&data)?),
            "MESSAGE_UPDATE" => Self::MessageUpdate(de(&data)?),
            "MESSAGE_DELETE" => Self::MessageDelete(de(&data)?),
            "MESSAGE_DELETE_BULK" => Self::MessageDeleteBulk(de(&data)?),
            "MESSAGE_ACK" => Self::MessageAck(de(&data)?),
            "MESSAGE_REACTION_ADD" => Self::ReactionAdd(de(&data)?),
            "MESSAGE_POLL_VOTE_ADD" => Self::PollVoteAdd(de(&data)?),
            "CALL_CREATE" => Self::CallCreate(de(&data)?),
            "CALL_UPDATE" => Self::CallUpdate(de(&data)?),
            "CALL_DELETE" => Self::CallDelete(de(&data)?),
            "STREAM_CREATE" => Self::StreamCreate(de(&data)?),
            "STREAM_UPDATE" => Self::StreamUpdate(de(&data)?),
            "STREAM_SERVER_UPDATE" => Self::StreamServerUpdate(de(&data)?),
            "STREAM_DELETE" => Self::StreamDelete(de(&data)?),
            "EMBEDDED_ACTIVITY_UPDATE_V2" => Self::EmbeddedActivityUpdate(de(&data)?),
            "SOUNDBOARD_SOUNDS" => Self::SoundboardSounds(de(&data)?),
            "GUILD_SOUNDBOARD_SOUND_CREATE" => Self::SoundboardSoundCreate(de(&data)?),
            "GUILD_SOUNDBOARD_SOUND_UPDATE" => Self::SoundboardSoundUpdate(de(&data)?),
            "GUILD_SOUNDBOARD_SOUND_DELETE" => Self::SoundboardSoundDelete(de(&data)?),
            "VOICE_CHANNEL_EFFECT_SEND" => Self::VoiceChannelEffectSend(de(&data)?),
            "STAGE_INSTANCE_CREATE" => Self::StageInstanceCreate(de(&data)?),
            "STAGE_INSTANCE_UPDATE" => Self::StageInstanceUpdate(de(&data)?),
            "STAGE_INSTANCE_DELETE" => Self::StageInstanceDelete(de(&data)?),
            "INTERACTION_CREATE" => Self::InteractionCreate(de(&data)?),
            "INTERACTION_SUCCESS" => Self::InteractionSuccess(de(&data)?),
            "INTERACTION_FAILURE" => Self::InteractionFailure(de(&data)?),
            "INTERACTION_MODAL_CREATE" => Self::InteractionModalCreate(de(&data)?),
            "MESSAGE_POLL_VOTE_REMOVE" => Self::PollVoteRemove(de(&data)?),
            "MESSAGE_REACTION_ADD_MANY" => Self::ReactionAddMany(de(&data)?),
            "MESSAGE_REACTION_REMOVE" => Self::ReactionRemove(de(&data)?),
            "MESSAGE_REACTION_REMOVE_ALL" => Self::ReactionRemoveAll(de(&data)?),
            "MESSAGE_REACTION_REMOVE_EMOJI" => Self::ReactionRemoveEmoji(de(&data)?),
            "TYPING_START" => Self::TypingStart(de(&data)?),
            "PRESENCE_UPDATE" => Self::PresenceUpdate(de(&data)?),
            "RELATIONSHIP_ADD" => Self::RelationshipAdd(de(&data)?),
            "RELATIONSHIP_UPDATE" => Self::RelationshipUpdate(de(&data)?),
            "RELATIONSHIP_REMOVE" => Self::RelationshipRemove(de(&data)?),
            "USER_UPDATE" => Self::UserUpdate(de(&data)?),
            "USER_NOTE_UPDATE" => Self::UserNoteUpdate(de(&data)?),
            "SAVED_MESSAGE_CREATE" => Self::SavedMessageCreate(de(&data)?),
            "SAVED_MESSAGE_DELETE" => Self::SavedMessageDelete(de(&data)?),
            "USER_GUILD_SETTINGS_UPDATE" => Self::UserGuildSettingsUpdate(de(&data)?),
            "USER_SETTINGS_PROTO_UPDATE" => Self::UserSettingsProtoUpdate(de(&data)?),
            "VOICE_STATE_UPDATE" => Self::VoiceStateUpdate(de(&data)?),
            "VOICE_SERVER_UPDATE" => Self::VoiceServerUpdate(de(&data)?),
            "SESSIONS_REPLACE" => Self::SessionsReplace(de(&data)?),
            "PASSIVE_UPDATE_V2" => Self::PassiveUpdateV2(de(&data)?),
            _ => Self::Unknown {
                name: name.to_owned(),
                data,
            },
        })
    }
}

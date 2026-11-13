use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Channel, Emoji, Sticker, User, VoiceState};
use crate::{Permissions, Snowflake, cdn};

/// The guild fields shared by REST guild objects and the gateway guild's
/// `properties` (CLIENT_STATE_V2).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GuildProperties {
    pub id: Snowflake,
    pub name: String,
    pub icon: Option<String>,
    pub banner: Option<String>,
    pub splash: Option<String>,
    pub discovery_splash: Option<String>,
    pub description: Option<String>,
    pub owner_id: Snowflake,
    pub features: Vec<String>,
    pub afk_channel_id: Option<Snowflake>,
    pub afk_timeout: u32,
    pub system_channel_id: Option<Snowflake>,
    pub system_channel_flags: u64,
    pub rules_channel_id: Option<Snowflake>,
    pub public_updates_channel_id: Option<Snowflake>,
    pub safety_alerts_channel_id: Option<Snowflake>,
    pub verification_level: u8,
    pub default_message_notifications: u8,
    pub explicit_content_filter: u8,
    pub mfa_level: u8,
    pub nsfw_level: u8,
    pub premium_tier: u8,
    pub premium_progress_bar_enabled: bool,
    pub preferred_locale: String,
    pub vanity_url_code: Option<String>,
    pub max_members: Option<u32>,
    pub max_video_channel_users: Option<u32>,
}

impl GuildProperties {
    /// A still icon; animated icons move on hover.
    pub fn icon_url(&self, size: u32) -> Option<String> {
        self.icon
            .as_deref()
            .map(|hash| cdn::guild_icon(self.id, hash, size, false))
    }

    /// The moving icon, for servers that have one.
    pub fn animated_icon_url(&self, size: u32) -> Option<String> {
        self.icon
            .as_deref()
            .filter(|hash| hash.starts_with("a_"))
            .map(|hash| cdn::guild_icon(self.id, hash, size, true))
    }

    pub fn banner_url(&self, size: u32) -> Option<String> {
        self.banner
            .as_deref()
            .map(|hash| cdn::guild_banner(self.id, hash, size, false))
    }

    /// The letters shown in place of a missing guild icon.
    pub fn acronym(&self) -> String {
        self.name
            .split_whitespace()
            .filter_map(|word| word.chars().next())
            .collect()
    }
}

/// A guild as delivered by READY and GUILD_CREATE.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GatewayGuild {
    pub id: Snowflake,
    pub unavailable: bool,
    pub joined_at: Option<DateTime<Utc>>,
    pub large: bool,
    pub member_count: u32,
    pub premium_subscription_count: u32,
    pub properties: GuildProperties,
    pub channels: Vec<Channel>,
    pub threads: Vec<Channel>,
    pub roles: Vec<Role>,
    pub emojis: Vec<Emoji>,
    pub stickers: Vec<Sticker>,
    pub members: Vec<Member>,
    pub voice_states: Vec<VoiceState>,
    pub stage_instances: Vec<StageInstance>,
    pub activity_instances: Vec<EmbeddedActivity>,
    pub guild_scheduled_events: Vec<serde_json::Value>,
    pub data_mode: Option<String>,
    pub partial_updates: Option<PartialGuildUpdates>,
}

/// A sound on the soundboard: one of Discord's defaults, or a server's.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundboardSound {
    pub sound_id: Snowflake,
    pub name: String,
    /// 0 to 1.
    pub volume: f32,
    pub emoji_id: Option<Snowflake>,
    pub emoji_name: Option<String>,
    /// None for Discord's default sounds.
    pub guild_id: Option<Snowflake>,
    pub available: bool,
}

/// An activity (an app running inside Discord) going on in a channel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddedActivity {
    pub application_id: Snowflake,
    pub instance_id: String,
    /// `i-<instance>-<location kind>-<guild>-<channel>`; what the activity
    /// page is told as its instance ID.
    pub composite_instance_id: String,
    pub launch_id: String,
    pub location: ActivityLocation,
    pub participants: Vec<ActivityParticipant>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivityLocation {
    /// `<kind>-<guild>-<channel>`.
    pub id: String,
    /// "gc" for a server channel, "pc" for a DM or group.
    pub kind: String,
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivityParticipant {
    pub user_id: Snowflake,
}

/// The activities that can be started: Discord's activity shelf.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivityShelf {
    pub activities: Vec<ShelfActivity>,
    pub applications: Vec<ShelfApplication>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShelfActivity {
    pub application_id: Snowflake,
    /// Where it's listed: lower first.
    pub shelf_rank: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShelfApplication {
    pub id: Snowflake,
    pub name: String,
}

impl ActivityShelf {
    /// The activities' apps, in the shelf's order.
    pub fn in_order(&self) -> Vec<&ShelfApplication> {
        let rank = |id: Snowflake| {
            self.activities
                .iter()
                .find(|activity| activity.application_id == id)
                .map_or(i64::MAX, |activity| activity.shelf_rank)
        };
        let mut apps: Vec<&ShelfApplication> = self.applications.iter().collect();
        apps.sort_by_key(|app| rank(app.id));
        apps
    }
}

/// A live stage: a stage channel with a topic, hosted by its speakers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StageInstance {
    pub id: Snowflake,
    pub guild_id: Snowflake,
    pub channel_id: Snowflake,
    pub topic: String,
    pub privacy_level: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PartialGuildUpdates {
    pub channels: Vec<Channel>,
    pub deleted_channel_ids: Vec<Snowflake>,
    pub emojis: Vec<Emoji>,
    pub deleted_emoji_ids: Vec<Snowflake>,
    pub roles: Vec<Role>,
    pub deleted_role_ids: Vec<Snowflake>,
    pub stickers: Vec<Sticker>,
    pub deleted_sticker_ids: Vec<Snowflake>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Role {
    pub id: Snowflake,
    pub name: String,
    /// Deprecated in favour of `colors`, but still sent.
    pub color: u32,
    pub colors: Option<RoleColors>,
    pub hoist: bool,
    pub icon: Option<String>,
    pub unicode_emoji: Option<String>,
    pub position: i32,
    pub permissions: Permissions,
    pub managed: bool,
    pub mentionable: bool,
    pub flags: u64,
}

impl Role {
    pub fn primary_color(&self) -> Option<u32> {
        let color = self
            .colors
            .as_ref()
            .map_or(self.color, |colors| colors.primary_color);
        (color != 0).then_some(color)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RoleColors {
    pub primary_color: u32,
    pub secondary_color: Option<u32>,
    pub tertiary_color: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Member {
    /// Absent when DEDUPE_USER_OBJECTS moved it into READY's `users`.
    pub user: Option<User>,
    pub user_id: Option<Snowflake>,
    pub guild_id: Option<Snowflake>,
    pub nick: Option<String>,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub roles: Vec<Snowflake>,
    pub joined_at: Option<DateTime<Utc>>,
    pub premium_since: Option<DateTime<Utc>>,
    pub deaf: bool,
    pub mute: bool,
    pub pending: bool,
    pub communication_disabled_until: Option<DateTime<Utc>>,
    pub flags: u64,
}

impl Member {
    pub fn id(&self) -> Option<Snowflake> {
        self.user.as_ref().map(|user| user.id).or(self.user_id)
    }
}

/// `GET /users/@me/guilds`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PartialGuild {
    pub id: Snowflake,
    pub name: String,
    pub icon: Option<String>,
    pub banner: Option<String>,
    pub owner: bool,
    pub permissions: Permissions,
    pub features: Vec<String>,
    pub approximate_member_count: Option<u32>,
    pub approximate_presence_count: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::ActivityShelf;
    use crate::Snowflake;

    #[test]
    fn the_shelf_lists_activities_by_rank() {
        let shelf: ActivityShelf = serde_json::from_str(
            r#"{
                "activities": [
                    {"application_id": "1", "shelf_rank": 5},
                    {"application_id": "2", "shelf_rank": 1}
                ],
                "applications": [
                    {"id": "1", "name": "Chess", "icon": "a"},
                    {"id": "3", "name": "Unranked"},
                    {"id": "2", "name": "Poker", "icon": null}
                ]
            }"#,
        )
        .unwrap();
        let names: Vec<&str> = shelf
            .in_order()
            .iter()
            .map(|app| app.name.as_str())
            .collect();
        assert_eq!(names, ["Poker", "Chess", "Unranked"]);
        assert_eq!(shelf.applications[1].id, Snowflake(3));
    }
}

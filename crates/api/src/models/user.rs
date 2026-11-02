use serde::{Deserialize, Serialize};

use crate::Snowflake;
use crate::cdn;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: Snowflake,
    pub username: String,
    pub discriminator: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub avatar_decoration_data: Option<AvatarDecorationData>,
    pub banner: Option<String>,
    pub accent_color: Option<u32>,
    pub bot: bool,
    pub system: bool,
    pub public_flags: u64,
    pub primary_guild: Option<PrimaryGuild>,
}

impl User {
    /// The name shown in the UI when no guild nickname applies.
    pub fn display_name(&self) -> &str {
        self.global_name.as_deref().unwrap_or(&self.username)
    }

    /// `username` for migrated users, `username#1234` for legacy ones and bots.
    pub fn tag(&self) -> String {
        if self.has_legacy_discriminator() {
            format!("{}#{}", self.username, self.discriminator)
        } else {
            self.username.clone()
        }
    }

    pub fn has_legacy_discriminator(&self) -> bool {
        !self.discriminator.is_empty() && self.discriminator != "0"
    }

    /// A still avatar; see [`Self::animated_avatar_url`] for where it moves.
    pub fn avatar_url(&self, size: u32) -> String {
        self.avatar_url_with(size, false)
    }

    pub fn animated_avatar_url(&self, size: u32) -> String {
        self.avatar_url_with(size, true)
    }

    fn avatar_url_with(&self, size: u32, animate: bool) -> String {
        match &self.avatar {
            Some(hash) => cdn::user_avatar(self.id, hash, size, animate),
            None => cdn::default_avatar(self.default_avatar_index()),
        }
    }

    pub fn default_avatar_index(&self) -> u64 {
        if self.has_legacy_discriminator() {
            self.discriminator.parse::<u64>().unwrap_or(0) % 5
        } else {
            (self.id.0 >> 22) % 6
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AvatarDecorationData {
    pub asset: String,
    pub sku_id: Option<Snowflake>,
}

/// The guild tag a user chose to display next to their name.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PrimaryGuild {
    pub identity_guild_id: Option<Snowflake>,
    pub identity_enabled: Option<bool>,
    pub tag: Option<String>,
    pub badge: Option<String>,
}

/// The user returned by `GET /users/@me` and in READY.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrentUser {
    #[serde(flatten)]
    pub user: User,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub verified: bool,
    pub mfa_enabled: bool,
    pub premium_type: Option<u8>,
    pub flags: u64,
    pub bio: Option<String>,
    pub locale: Option<String>,
    pub nsfw_allowed: Option<bool>,
}

/// `GET /users/{id}/profile`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserProfile {
    pub user: User,
    pub user_profile: Option<ProfileMetadata>,
    pub guild_member_profile: Option<ProfileMetadata>,
    pub connected_accounts: Vec<ConnectedAccount>,
    pub premium_since: Option<chrono::DateTime<chrono::Utc>>,
    pub premium_type: Option<u8>,
    pub mutual_guilds: Option<Vec<MutualGuild>>,
    pub mutual_friends_count: Option<u32>,
    pub badges: Vec<ProfileBadge>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileMetadata {
    pub bio: Option<String>,
    pub accent_color: Option<u32>,
    pub banner: Option<String>,
    pub pronouns: Option<String>,
    pub theme_colors: Option<Vec<u32>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectedAccount {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MutualGuild {
    pub id: Snowflake,
    pub nick: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileBadge {
    pub id: String,
    pub description: String,
    pub icon: String,
    pub link: Option<String>,
}

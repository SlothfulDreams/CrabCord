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
    pub collectibles: Option<UserCollectibles>,
}

/// Collectibles shown wherever the user is listed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UserCollectibles {
    pub nameplate: Option<Nameplate>,
}

/// The picture behind the user's name in DM and member lists.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Nameplate {
    /// A folder of the CDN's assets, such as
    /// `nameplates/nameplates_v2/starfall_tides/`.
    pub asset: String,
    pub sku_id: Option<Snowflake>,
    pub label: Option<String>,
    pub palette: Option<String>,
}

impl Nameplate {
    /// Its still picture; Discord plays the video only on hover.
    pub fn static_url(&self) -> String {
        format!(
            "https://cdn.discordapp.com/assets/collectibles/{}static.png",
            self.asset
        )
    }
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

impl PrimaryGuild {
    /// The tag shown beside the name, and its badge's picture, when the
    /// user shows one.
    pub fn shown(&self) -> Option<(&str, Option<String>)> {
        if self.identity_enabled != Some(true) {
            return None;
        }
        let tag = self.tag.as_deref().filter(|t| !t.is_empty())?;
        let badge = self
            .identity_guild_id
            .zip(self.badge.as_deref())
            .map(|(guild, hash)| cdn::clan_badge(guild, hash, 32));
        Some((tag, badge))
    }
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
    /// The two-factor methods on: 1 security keys, 2 an authenticator
    /// app, 3 texted codes.
    pub authenticator_types: Vec<u8>,
    pub premium_type: Option<u8>,
    pub flags: u64,
    pub bio: Option<String>,
    pub locale: Option<String>,
    pub nsfw_allowed: Option<bool>,
}

impl CurrentUser {
    /// Whether texted codes can confirm it's you.
    pub fn sms_mfa(&self) -> bool {
        self.authenticator_types.contains(&3)
    }
}

/// A security key on your account.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityKey {
    pub id: String,
    pub name: String,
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
    /// Asked for with `with_mutual_friends`.
    pub mutual_friends: Option<Vec<User>>,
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
    /// Profile effects, frames and the like the user has on.
    pub collectibles: Vec<Collectible>,
    /// The older way a profile effect was given.
    pub profile_effect: Option<ProfileEffectRef>,
}

impl ProfileMetadata {
    /// The SKU of the profile frame the user has on, if any.
    pub fn profile_frame_sku(&self) -> Option<Snowflake> {
        self.collectibles
            .iter()
            .find(|c| c.kind == 3 || c.kind == "profile_frame")
            .map(|c| c.sku_id)
    }

    /// The SKU of the profile effect the user has on, if any.
    pub fn profile_effect_sku(&self) -> Option<Snowflake> {
        self.collectibles
            .iter()
            .find(|c| c.is_profile_effect())
            .map(|c| c.sku_id)
            .or_else(|| self.profile_effect.as_ref().map(|e| e.id))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Collectible {
    pub sku_id: Snowflake,
    /// 1 or "profile_effect" for profile effects.
    #[serde(rename = "type")]
    pub kind: serde_json::Value,
}

impl Collectible {
    fn is_profile_effect(&self) -> bool {
        self.kind == 1 || self.kind == "profile_effect"
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileEffectRef {
    #[serde(alias = "sku_id")]
    pub id: Snowflake,
}

/// How a profile effect is drawn: animated pictures layered over the
/// profile. Discord sends these fields in camelCase.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProfileEffect {
    pub accessibility_label: String,
    pub static_frame_src: Option<String>,
    pub effects: Vec<EffectLayer>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EffectLayer {
    /// An animated PNG.
    pub src: String,
    pub width: u32,
    pub height: u32,
    pub position: EffectPosition,
    pub z_index: i32,
    /// How long it rests between plays, in milliseconds.
    pub loop_delay: u32,
    /// Whether it plays again; an opening layer plays once. Missing means
    /// it loops.
    #[serde(rename = "loop")]
    pub looping: Option<bool>,
    /// Pictures to pick from instead of `src`, for variety.
    pub randomized_sources: Vec<EffectSource>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectSource {
    pub src: String,
}

/// A profile frame: pictures around the profile card, measured against a
/// card `inner_width` wide that they overhang by the `overflow_*` amounts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileFrame {
    pub sku_id: Snowflake,
    pub label: Option<String>,
    pub layers: Vec<FrameLayer>,
    pub inner_width: f32,
    pub overflow_top: f32,
    pub overflow_bottom: f32,
    pub overflow_horizontal: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FrameLayer {
    pub id: Snowflake,
    /// "front" over the card or "back" behind it.
    pub order: String,
    /// "top" or "bottom": the card edge it's fixed to.
    pub anchor: String,
}

impl ProfileFrame {
    /// The layer's still picture.
    pub fn layer_url(&self, layer: &FrameLayer) -> String {
        format!(
            "https://cdn.discordapp.com/media/v1/collectibles-shop/{}/{}/static",
            self.sku_id, layer.id
        )
    }
}

/// The profile frame among a collectibles product's items.
pub fn profile_frame_in(product: &serde_json::Value) -> Option<ProfileFrame> {
    product["items"]
        .as_array()?
        .iter()
        .find(|item| item["layers"].is_array() && item["inner_width"].is_number())
        .and_then(|item| ProfileFrame::deserialize(item).ok())
        .filter(|frame| frame.inner_width > 0.)
}

/// The profile effect among a collectibles product's items.
pub fn profile_effect_in(product: &serde_json::Value) -> Option<ProfileEffect> {
    product["items"]
        .as_array()?
        .iter()
        .find(|item| item["effects"].is_array())
        .and_then(|item| ProfileEffect::deserialize(item).ok())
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

#[cfg(test)]
mod effect_tests {
    use super::{ProfileMetadata, profile_effect_in};
    use crate::Snowflake;

    #[test]
    fn finds_the_profile_effect_a_user_has_on() {
        let meta: ProfileMetadata = serde_json::from_value(serde_json::json!({
            "collectibles": [
                { "sku_id": "11", "type": 2 },
                { "sku_id": "22", "type": 1, "expires_at": null }
            ]
        }))
        .unwrap();
        assert_eq!(meta.profile_effect_sku(), Some(Snowflake(22)));
        let old: ProfileMetadata =
            serde_json::from_value(serde_json::json!({ "profile_effect": { "sku_id": "33" } }))
                .unwrap();
        assert_eq!(old.profile_effect_sku(), Some(Snowflake(33)));
    }

    #[test]
    fn reads_an_effect_from_its_product() {
        let product = serde_json::json!({
            "sku_id": "22",
            "items": [{
                "type": 1,
                "accessibilityLabel": "Falling leaves",
                "effects": [{
                    "src": "https://cdn/leaves.png", "loop": true, "width": 450, "height": 880,
                    "position": { "x": 0, "y": 0 }, "zIndex": 100,
                    "randomizedSources": []
                }]
            }]
        });
        let effect = profile_effect_in(&product).unwrap();
        assert_eq!(effect.accessibility_label, "Falling leaves");
        assert_eq!(
            (effect.effects[0].width, effect.effects[0].z_index),
            (450, 100)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{CurrentUser, profile_frame_in};

    #[test]
    fn texted_codes_are_one_of_the_two_factor_methods() {
        let parse = |json: &str| serde_json::from_str::<CurrentUser>(json).unwrap();
        assert!(parse(r#"{"id": "1", "username": "a", "authenticator_types": [2, 3]}"#).sms_mfa());
        assert!(!parse(r#"{"id": "1", "username": "a"}"#).sms_mfa());
    }

    #[test]
    fn reads_a_profile_frames_layers_and_overhang() {
        let product = serde_json::json!({ "items": [{
            "type": 3,
            "sku_id": "7",
            "layers": [
                { "id": "8", "type": "staple", "order": "front", "anchor": "top" },
                { "id": "9", "type": "staple", "order": "back", "anchor": "bottom" }
            ],
            "inner_width": 1200,
            "overflow_top": 301,
            "overflow_bottom": 147,
            "overflow_horizontal": 54
        }]});
        let frame = profile_frame_in(&product).unwrap();
        assert_eq!(frame.layers.len(), 2);
        assert_eq!(frame.overflow_top, 301.);
        assert_eq!(
            frame.layer_url(&frame.layers[0]),
            "https://cdn.discordapp.com/media/v1/collectibles-shop/7/8/static"
        );
        assert!(profile_frame_in(&serde_json::json!({ "items": [{ "effects": [] }] })).is_none());
    }
}

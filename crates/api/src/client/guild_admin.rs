//! Running a server: what the Server Settings pages and moderation menus
//! change.

use wreq::Method;

use super::{Body, Client, encode_path};
use crate::Snowflake;
use crate::error::Result;
use crate::models::*;

impl Client {
    /// The latest 50 audit log entries, with the users they mention.
    pub async fn audit_log(&self, guild: Snowflake) -> Result<serde_json::Value> {
        self.get(&format!("/guilds/{guild}/audit-logs?limit=50"))
            .await
    }

    pub async fn guild_webhooks(&self, guild: Snowflake) -> Result<Vec<serde_json::Value>> {
        self.get(&format!("/guilds/{guild}/webhooks")).await
    }

    /// A webhook in `channel` with one of Discord's default names.
    pub async fn create_webhook(&self, channel: Snowflake) -> Result<()> {
        let name = if Snowflake::nonce().0.is_multiple_of(2) {
            "Spidey Bot"
        } else {
            "Captain Hook"
        };
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/webhooks"),
            serde_json::json!({ "name": name }),
        )
        .await
    }

    pub async fn delete_webhook(&self, webhook: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/webhooks/{webhook}"))
            .await
    }

    pub async fn guild_integrations(&self, guild: Snowflake) -> Result<Vec<serde_json::Value>> {
        self.get(&format!(
            "/guilds/{guild}/integrations?include_applications=true&include_role_connections_metadata=true"
        ))
        .await
    }

    pub async fn delete_integration(&self, guild: Snowflake, integration: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/guilds/{guild}/integrations/{integration}"),
        )
        .await
    }

    pub async fn automod_rules(&self, guild: Snowflake) -> Result<Vec<serde_json::Value>> {
        self.get(&format!("/guilds/{guild}/auto-moderation/rules"))
            .await
    }

    pub async fn set_automod_rule_enabled(
        &self,
        guild: Snowflake,
        rule: Snowflake,
        enabled: bool,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/auto-moderation/rules/{rule}"),
            serde_json::json!({ "enabled": enabled }),
        )
        .await
    }

    pub async fn delete_automod_rule(&self, guild: Snowflake, rule: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/guilds/{guild}/auto-moderation/rules/{rule}"),
        )
        .await
    }

    pub async fn welcome_screen(&self, guild: Snowflake) -> Result<serde_json::Value> {
        self.get(&format!("/guilds/{guild}/welcome-screen")).await
    }

    /// Saves the welcome screen; the web client sends every field together.
    pub async fn update_welcome_screen(
        &self,
        guild: Snowflake,
        screen: serde_json::Value,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/welcome-screen"),
            screen,
        )
        .await
    }

    /// Uploads a sticker: a PNG, APNG, GIF or Lottie file of at most
    /// 512 KB, with the emoji that describes it as `tags`.
    pub async fn create_sticker(
        &self,
        guild: Snowflake,
        name: &str,
        tags: &str,
        file: Vec<u8>,
        filename: &str,
    ) -> Result<()> {
        let (name, tags, filename) = (name.to_owned(), tags.to_owned(), filename.to_owned());
        let file = bytes::Bytes::from(file);
        let form = move || {
            wreq::multipart::Form::new()
                .text("name", name.clone())
                .text("tags", tags.clone())
                .text("description", String::new())
                .part(
                    "file",
                    wreq::multipart::Part::stream(file.clone()).file_name(filename.clone()),
                )
        };
        self.request_raw(
            Method::POST,
            &format!("/guilds/{guild}/stickers"),
            Body::Multipart(Box::new(form)),
        )
        .await
        .map(drop)
    }

    pub async fn delete_sticker(&self, guild: Snowflake, sticker: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/guilds/{guild}/stickers/{sticker}"),
        )
        .await
    }

    /// Adds a sound to the server's soundboard: an MP3 or Ogg file as a
    /// data URI, at most 5 seconds and 512 KB.
    pub async fn create_guild_sound(
        &self,
        guild: Snowflake,
        name: &str,
        sound: &str,
    ) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/guilds/{guild}/soundboard-sounds"),
            serde_json::json!({ "name": name, "sound": sound, "volume": 1.0 }),
        )
        .await
    }

    pub async fn delete_guild_sound(&self, guild: Snowflake, sound: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/guilds/{guild}/soundboard-sounds/{sound}"),
        )
        .await
    }

    /// Turns a server's onboarding on or off.
    pub async fn set_onboarding_enabled(&self, guild: Snowflake, on: bool) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/guilds/{guild}/onboarding"),
            serde_json::json!({ "enabled": on }),
        )
        .await
    }

    /// The server's custom invite link, and how often it's been used.
    pub async fn vanity_url(&self, guild: Snowflake) -> Result<serde_json::Value> {
        self.get(&format!("/guilds/{guild}/vanity-url")).await
    }

    pub async fn set_vanity_url(&self, guild: Snowflake, code: &str) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/vanity-url"),
            serde_json::json!({ "code": code }),
        )
        .await
    }

    /// Changes server fields: `name`, `icon` (a data URI) and the like.
    pub async fn update_guild(&self, guild: Snowflake, fields: serde_json::Value) -> Result<()> {
        self.send_json_discard(Method::PATCH, &format!("/guilds/{guild}"), fields)
            .await
    }

    /// The server's template, as a list of zero or one.
    pub async fn guild_templates(&self, guild: Snowflake) -> Result<serde_json::Value> {
        self.get(&format!("/guilds/{guild}/templates")).await
    }

    /// Makes a template of the server as it is now.
    pub async fn create_guild_template(
        &self,
        guild: Snowflake,
        name: &str,
        description: &str,
    ) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/guilds/{guild}/templates"),
            serde_json::json!({ "name": name, "description": description }),
        )
        .await
    }

    /// Brings the template up to date with the server.
    pub async fn sync_guild_template(&self, guild: Snowflake, code: &str) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/guilds/{guild}/templates/{}", encode_path(code)),
            serde_json::json!({}),
        )
        .await
    }

    pub async fn delete_guild_template(&self, guild: Snowflake, code: &str) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/guilds/{guild}/templates/{}", encode_path(code)),
        )
        .await
    }

    /// Creates a role named "new role" with no colour and no permissions,
    /// as Discord's "Create Role" does.
    pub async fn create_role(&self, guild: Snowflake) -> Result<Role> {
        self.send_json(
            Method::POST,
            &format!("/guilds/{guild}/roles"),
            serde_json::json!({
                "name": "new role",
                "color": 0,
                "colors": { "primary_color": 0, "secondary_color": null, "tertiary_color": null },
                "permissions": "0",
            }),
        )
        .await
    }

    /// Changes role fields: `name`, `color`, `hoist`, `mentionable`,
    /// `permissions` (a decimal string).
    pub async fn update_role(
        &self,
        guild: Snowflake,
        role: Snowflake,
        fields: serde_json::Value,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/roles/{role}"),
            fields,
        )
        .await
    }

    pub async fn delete_role(&self, guild: Snowflake, role: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/guilds/{guild}/roles/{role}"))
            .await
    }

    /// Uploads a custom emoji; `image` is a data URI.
    pub async fn create_emoji(&self, guild: Snowflake, name: &str, image: &str) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/guilds/{guild}/emojis"),
            serde_json::json!({ "name": name, "image": image }),
        )
        .await
    }

    pub async fn delete_emoji(&self, guild: Snowflake, emoji: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/guilds/{guild}/emojis/{emoji}"))
            .await
    }

    pub async fn guild_invites(&self, guild: Snowflake) -> Result<Vec<Invite>> {
        self.get(&format!("/guilds/{guild}/invites")).await
    }

    pub async fn guild_bans(&self, guild: Snowflake) -> Result<Vec<GuildBan>> {
        self.get(&format!("/guilds/{guild}/bans?limit=1000")).await
    }

    pub async fn unban(&self, guild: Snowflake, user: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/guilds/{guild}/bans/{user}"))
            .await
    }

    pub async fn kick_member(&self, guild: Snowflake, user: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/guilds/{guild}/members/{user}"))
            .await
    }

    /// Bans a user, deleting up to `delete_message_seconds` of their history.
    pub async fn ban_member(
        &self,
        guild: Snowflake,
        user: Snowflake,
        delete_message_seconds: u32,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/guilds/{guild}/bans/{user}"),
            serde_json::json!({ "delete_message_seconds": delete_message_seconds }),
        )
        .await
    }

    /// Sets a member's nickname in `guild`, or clears it with `None`. `user`
    /// None is you.
    pub async fn set_nickname(
        &self,
        guild: Snowflake,
        user: Option<Snowflake>,
        nick: Option<&str>,
    ) -> Result<()> {
        let who = user.map_or_else(|| "@me".to_owned(), |user| user.to_string());
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/members/{who}"),
            serde_json::json!({ "nick": nick }),
        )
        .await
    }

    /// Sets your avatar in `guild` alone, as a data URI, or goes back to
    /// your own with `None`. It needs Nitro.
    pub async fn set_server_avatar(&self, guild: Snowflake, avatar: Option<&str>) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/members/@me"),
            serde_json::json!({ "avatar": avatar }),
        )
        .await
    }

    /// Mutes or deafens a member for everyone in the server's voice
    /// channels, or moves them to `channel` (out of voice with `None`).
    pub async fn moderate_voice(
        &self,
        guild: Snowflake,
        user: Snowflake,
        change: serde_json::Value,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/members/{user}"),
            change,
        )
        .await
    }

    /// Gives a member a role, or takes it away.
    pub async fn set_member_role(
        &self,
        guild: Snowflake,
        user: Snowflake,
        role: Snowflake,
        on: bool,
    ) -> Result<()> {
        let path = format!("/guilds/{guild}/members/{user}/roles/{role}");
        if on {
            self.send_empty(Method::PUT, &path).await
        } else {
            self.send_empty(Method::DELETE, &path).await
        }
    }

    /// Times a member out until `until`, or removes the timeout with `None`.
    pub async fn timeout_member(
        &self,
        guild: Snowflake,
        user: Snowflake,
        until: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/members/{user}"),
            serde_json::json!({ "communication_disabled_until": until }),
        )
        .await
    }
}

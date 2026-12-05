//! Servers as a member: joining and leaving, discovery, events, onboarding
//! and your own settings for a server.

use wreq::Method;

use super::{Body, Client, encode_path};
use crate::Snowflake;
use crate::error::Result;
use crate::models::*;

impl Client {
    /// Creates a server from Discord's "Create My Own" template, as the
    /// web client does; returns its ID.
    pub async fn create_guild(&self, name: &str, icon: Option<String>) -> Result<Snowflake> {
        let guild: serde_json::Value = self
            .send_json(
                Method::POST,
                "/guilds",
                serde_json::json!({
                    "name": name,
                    "icon": icon,
                    "channels": [],
                    "system_channel_id": null,
                    "guild_template_code": "2TffvPucqHkN",
                }),
            )
            .await?;
        Ok(serde_json::from_value(guild["id"].clone())?)
    }

    pub async fn scheduled_events(&self, guild: Snowflake) -> Result<Vec<serde_json::Value>> {
        self.get(&format!(
            "/guilds/{guild}/scheduled-events?with_user_count=true"
        ))
        .await
    }

    pub async fn create_scheduled_event(
        &self,
        guild: Snowflake,
        event: serde_json::Value,
    ) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/guilds/{guild}/scheduled-events"),
            event,
        )
        .await
    }

    /// A server's onboarding questions, with the answers you've given.
    pub async fn onboarding(&self, guild: Snowflake) -> Result<serde_json::Value> {
        self.get(&format!("/guilds/{guild}/onboarding")).await
    }

    /// Your answers to a server's onboarding questions, which give you
    /// their roles and channels.
    pub async fn set_onboarding_responses(
        &self,
        guild: Snowflake,
        options: &[Snowflake],
    ) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/guilds/{guild}/onboarding-responses"),
            serde_json::json!({ "onboarding_responses": options }),
        )
        .await
    }

    /// A server's guide for new members, if it has one.
    pub async fn server_guide(&self, guild: Snowflake) -> Result<Option<serde_json::Value>> {
        let bytes = self
            .request_raw(
                Method::GET,
                &format!("/guilds/{guild}/new-member-welcome"),
                Body::None,
            )
            .await?;
        if bytes.is_empty() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    /// The events in `guild` you've said you're interested in.
    pub async fn interesting_events(&self, guild: Snowflake) -> Result<Vec<Snowflake>> {
        let rsvps: Vec<serde_json::Value> = self
            .get(&format!("/users/@me/scheduled-events?guild_ids={guild}"))
            .await?;
        Ok(rsvps
            .iter()
            .filter_map(|r| Snowflake::from_json(&r["guild_scheduled_event_id"]))
            .collect())
    }

    /// Says you're interested in an event, or no longer.
    pub async fn set_event_interest(
        &self,
        guild: Snowflake,
        event: Snowflake,
        on: bool,
    ) -> Result<()> {
        let path = format!("/guilds/{guild}/scheduled-events/{event}/users/@me");
        if on {
            self.send_empty(Method::PUT, &path).await
        } else {
            self.send_empty(Method::DELETE, &path).await
        }
    }

    pub async fn delete_scheduled_event(&self, guild: Snowflake, event: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/guilds/{guild}/scheduled-events/{event}"),
        )
        .await
    }

    /// Featured discoverable servers, or those in `category`.
    pub async fn discoverable_guilds(
        &self,
        category: Option<u32>,
        offset: u32,
        limit: u32,
    ) -> Result<DiscoveryPage> {
        let filter = category.map_or_else(String::new, |c| format!("&categories={c}"));
        self.get(&format!(
            "/discoverable-guilds?offset={offset}&limit={limit}{filter}"
        ))
        .await
    }

    pub async fn search_discoverable_guilds(
        &self,
        query: &str,
        category: Option<u32>,
        offset: u32,
        limit: u32,
    ) -> Result<DiscoveryPage> {
        let filter = category.map_or_else(String::new, |c| format!("&category_id={c}"));
        self.get(&format!(
            "/discoverable-guilds/search?query={}&offset={offset}&limit={limit}{filter}",
            encode_path(query)
        ))
        .await
    }

    /// Discovery's categories, named in `locale` (such as "en-US").
    pub async fn discovery_categories(&self, locale: &str) -> Result<Vec<DiscoveryCategory>> {
        self.get(&format!(
            "/discovery/categories?locale={}&primary_only=false",
            encode_path(locale)
        ))
        .await
    }

    /// What a server shows to people outside it: name, icon, banner,
    /// member counts and its tag.
    pub async fn guild_profile(&self, guild: Snowflake) -> Result<serde_json::Value> {
        self.get(&format!("/guilds/{guild}/profile")).await
    }

    /// Changes the server's tag: its letters and its badge's colours
    /// (`#rrggbb`).
    pub async fn set_guild_tag(
        &self,
        guild: Snowflake,
        tag: &str,
        primary: &str,
        secondary: &str,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/profile"),
            serde_json::json!({
                "tag": tag,
                "badge_color_primary": primary,
                "badge_color_secondary": secondary,
            }),
        )
        .await
    }

    /// Wears `guild`'s tag beside your name, or stops wearing one.
    pub async fn set_guild_identity(&self, guild: Option<Snowflake>, enabled: bool) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            "/users/@me/clan",
            serde_json::json!({ "identity_guild_id": guild, "identity_enabled": enabled }),
        )
        .await
    }

    /// Joins a server from Discovery.
    pub async fn join_guild(&self, guild: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/guilds/{guild}/members/@me?lurker=false"),
            serde_json::json!({}),
        )
        .await
    }

    /// Previews a server from Discovery without joining it: it arrives
    /// over the gateway session `session_id` as if joined, readable but
    /// not writable, until that session ends or [`Self::stop_previewing`].
    pub async fn preview_guild(&self, guild: Snowflake, session_id: &str) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/guilds/{guild}/members/@me?lurker=true&session_id={session_id}"),
            serde_json::json!({}),
        )
        .await
    }

    pub async fn stop_previewing(&self, guild: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::DELETE,
            &format!("/users/@me/guilds/{guild}"),
            serde_json::json!({ "lurking": true }),
        )
        .await
    }

    /// Patches the user's notification settings for a guild (`None` for DMs).
    /// Your account settings in Discord's older JSON form, which still
    /// holds the per-server privacy lists (`restricted_guilds` and others).
    pub async fn legacy_settings(&self) -> Result<serde_json::Value> {
        self.get("/users/@me/settings").await
    }

    /// Replaces the account settings in `patch` (older JSON form).
    pub async fn update_legacy_settings(&self, patch: serde_json::Value) -> Result<()> {
        self.send_json_discard(Method::PATCH, "/users/@me/settings", patch)
            .await
    }

    /// The server's raid measures in force: `invites_disabled_until` and
    /// `dms_disabled_until`, from the guild object moderators get.
    pub async fn guild_incidents(&self, guild: Snowflake) -> Result<serde_json::Value> {
        let guild: serde_json::Value = self.get(&format!("/guilds/{guild}")).await?;
        Ok(guild["incidents_data"].clone())
    }

    /// Discord's Security Actions: pauses invites and DMs in `guild` until
    /// the times given (None lifts a pause).
    pub async fn set_guild_incident_actions(
        &self,
        guild: Snowflake,
        invites_until: Option<chrono::DateTime<chrono::Utc>>,
        dms_until: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/guilds/{guild}/incident-actions"),
            serde_json::json!({
                "invites_disabled_until": invites_until.map(|t| t.to_rfc3339()),
                "dms_disabled_until": dms_until.map(|t| t.to_rfc3339()),
            }),
        )
        .await
    }

    /// Tells Discord's safety team the server is being raided.
    pub async fn report_raid(&self, guild: Snowflake) -> Result<()> {
        self.send_empty(
            Method::POST,
            &format!("/guilds/{guild}/auto-moderation/report-raid"),
        )
        .await
    }

    pub async fn update_guild_settings(
        &self,
        guild: Option<Snowflake>,
        patch: serde_json::Value,
    ) -> Result<()> {
        let target = guild.map_or_else(|| "%40me".to_owned(), |g| g.to_string());
        self.send_json_discard(
            Method::PATCH,
            &format!("/users/@me/guilds/{target}/settings"),
            patch,
        )
        .await
    }

    pub async fn leave_guild(&self, guild: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::DELETE,
            &format!("/users/@me/guilds/{guild}"),
            serde_json::json!({ "lurking": false }),
        )
        .await
    }

    pub async fn guilds(&self) -> Result<Vec<PartialGuild>> {
        self.get("/users/@me/guilds?with_counts=true").await
    }
}

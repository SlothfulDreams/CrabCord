//! Other people: profiles, notes, friends and blocks, DMs, message requests
//! and reports.

use wreq::Method;

use super::{Client, encode_path};
use crate::Snowflake;
use crate::error::{Error, Result};
use crate::models::*;

impl Client {
    /// The quests on offer to you, with how far you are in each.
    pub async fn quests(&self) -> Result<serde_json::Value> {
        self.get("/quests/@me").await
    }

    /// Accepts a quest, as its Accept Quest button does.
    pub async fn enroll_quest(&self, quest: Snowflake) -> Result<serde_json::Value> {
        self.send_json(
            Method::POST,
            &format!("/quests/{quest}/enroll"),
            serde_json::json!({ "location": 11, "is_targeted": false }),
        )
        .await
    }

    /// Tells Discord how far into a video quest's clip you've watched, as
    /// its player does while it plays; the quest completes once enough is.
    pub async fn quest_video_progress(
        &self,
        quest: Snowflake,
        seconds: f64,
    ) -> Result<serde_json::Value> {
        self.send_json(
            Method::POST,
            &format!("/quests/{quest}/video-progress"),
            serde_json::json!({ "timestamp": seconds }),
        )
        .await
    }

    /// The Shop's categories and what each sells.
    pub async fn shop_categories(&self) -> Result<serde_json::Value> {
        self.get("/collectibles-categories?include_bundles=true&include_unpublished=false")
            .await
    }

    /// How the profile effect sold as `sku` is drawn.
    pub async fn profile_effect(&self, sku: Snowflake) -> Result<Option<ProfileEffect>> {
        let product: serde_json::Value = self.get(&format!("/collectibles-products/{sku}")).await?;
        Ok(profile_effect_in(&product))
    }

    /// How the profile frame sold as `sku` is drawn.
    pub async fn profile_frame(&self, sku: Snowflake) -> Result<Option<ProfileFrame>> {
        let product: serde_json::Value = self.get(&format!("/collectibles-products/{sku}")).await?;
        Ok(profile_frame_in(&product))
    }

    pub async fn user_profile(
        &self,
        user: Snowflake,
        guild: Option<Snowflake>,
    ) -> Result<UserProfile> {
        let mut path =
            format!("/users/{user}/profile?with_mutual_guilds=true&with_mutual_friends=true");
        if let Some(guild) = guild {
            path.push_str(&format!("&guild_id={guild}"));
        }
        self.get(&path).await
    }

    /// A user's badges in detail: each one's tiers, rarity, progress and
    /// pictures, in the order their profile shows them.
    pub async fn user_badges(&self, user: Snowflake) -> Result<Vec<serde_json::Value>> {
        let body: serde_json::Value = self.get(&format!("/users/{user}/badges")).await?;
        Ok(body["badges"].as_array().cloned().unwrap_or_default())
    }

    /// The questions Discord asks to report a `kind` of thing: "message",
    /// "user", "guild" and so on.
    pub async fn report_menu(&self, kind: &str) -> Result<serde_json::Value> {
        self.get(&format!("/reporting/menu/{}", encode_path(kind)))
            .await
    }

    /// Sends a report made through [`Self::report_menu`]'s questions.
    pub async fn submit_report(&self, kind: &str, report: serde_json::Value) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/reporting/{}", encode_path(kind)),
            report,
        )
        .await
    }

    /// Accepts a message request, making it an ordinary DM.
    pub async fn accept_message_request(&self, channel: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/channels/{channel}/recipients/@me"),
            serde_json::json!({ "consent_status": 2 }),
        )
        .await
    }

    /// Ignores a message request.
    pub async fn ignore_message_request(&self, channel: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/channels/{channel}/recipients/@me"),
        )
        .await
    }

    /// The note you've written on `user`, if any.
    pub async fn user_note(&self, user: Snowflake) -> Result<Option<String>> {
        match self
            .get::<serde_json::Value>(&format!("/users/@me/notes/{user}"))
            .await
        {
            Ok(body) => Ok(body["note"]
                .as_str()
                .filter(|note| !note.is_empty())
                .map(str::to_owned)),
            // No note yet.
            Err(Error::Api { status: 404, .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Sets the note on `user`; an empty note removes it.
    pub async fn set_user_note(&self, user: Snowflake, note: &str) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/users/@me/notes/{user}"),
            serde_json::json!({ "note": note }),
        )
        .await
    }

    /// Opens (or returns the existing) DM with a user.
    pub async fn create_dm(&self, recipient: Snowflake) -> Result<Channel> {
        self.send_json(
            Method::POST,
            "/users/@me/channels",
            serde_json::json!({ "recipients": [recipient] }),
        )
        .await
    }

    /// Starts a group DM with `recipients`.
    pub async fn create_group_dm(&self, recipients: &[Snowflake]) -> Result<Channel> {
        self.send_json(
            Method::POST,
            "/users/@me/channels",
            serde_json::json!({ "recipients": recipients }),
        )
        .await
    }

    /// Adds `user` to the group DM `channel`.
    pub async fn add_to_group_dm(&self, channel: Snowflake, user: Snowflake) -> Result<()> {
        self.send_empty(
            Method::PUT,
            &format!("/channels/{channel}/recipients/{user}"),
        )
        .await
    }

    /// Sends a friend request by username.
    pub async fn send_friend_request(&self, username: &str) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            "/users/@me/relationships",
            serde_json::json!({ "username": username, "discriminator": null }),
        )
        .await
    }

    /// Accepts an incoming request (or sends one) to a user.
    pub async fn add_friend(&self, user: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/users/@me/relationships/{user}"),
            serde_json::json!({}),
        )
        .await
    }

    pub async fn block_user(&self, user: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/users/@me/relationships/{user}"),
            serde_json::json!({ "type": 2 }),
        )
        .await
    }

    /// The name you know a friend by, which only you see; None clears it.
    pub async fn set_friend_nickname(&self, user: Snowflake, nickname: Option<&str>) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/users/@me/relationships/{user}"),
            serde_json::json!({ "nickname": nickname }),
        )
        .await
    }

    /// Removes a friend, cancels or declines a request, or unblocks.
    pub async fn remove_relationship(&self, user: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/users/@me/relationships/{user}"))
            .await
    }

    /// Closes a one-to-one DM; reopening it later keeps its history. On a
    /// server channel the same request deletes it, so callers must only
    /// pass DMs.
    pub async fn close_dm(&self, channel: Snowflake) -> Result<()> {
        self.leave_group_dm(channel, false).await
    }

    /// Leaves a group DM; `silent` posts no "left the group" message.
    pub async fn leave_group_dm(&self, channel: Snowflake, silent: bool) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/channels/{channel}?silent={silent}"),
        )
        .await
    }
}

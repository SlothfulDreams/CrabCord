//! Channels, threads, forum posts and invites.

use serde::Deserialize;
use wreq::Method;

use super::{Client, encode_path};
use crate::Snowflake;
use crate::error::Result;
use crate::models::*;

impl Client {
    /// Starts a thread on `message`: public, or an announcement thread in
    /// an announcement channel.
    pub async fn start_thread(
        &self,
        channel: Snowflake,
        message: Snowflake,
        name: &str,
        announcement: bool,
        auto_archive_duration: u32,
    ) -> Result<Channel> {
        let kind = if announcement { 10 } else { 11 };
        self.send_json(
            Method::POST,
            &format!("/channels/{channel}/messages/{message}/threads"),
            serde_json::json!({
                "name": name,
                "type": kind,
                "auto_archive_duration": auto_archive_duration,
            }),
        )
        .await
    }

    /// Starts a thread in `channel` that isn't on a message.
    pub async fn create_thread(&self, channel: Snowflake, name: &str) -> Result<Channel> {
        self.send_json(
            Method::POST,
            &format!("/channels/{channel}/threads"),
            serde_json::json!({ "name": name, "type": 11, "auto_archive_duration": 4320 }),
        )
        .await
    }

    /// Has Discord send `content` to `channel` at `at`.
    pub async fn schedule_message(
        &self,
        channel: Snowflake,
        content: &str,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            "/users/@me/scheduled-messages",
            serde_json::json!({
                "channel_id": channel,
                "content": content,
                "scheduled_timestamp": at.to_rfc3339(),
                "attachments": [],
            }),
        )
        .await
    }

    /// Sets a role's or member's permission override on a channel.
    pub async fn set_overwrite(
        &self,
        channel: Snowflake,
        overwrite: &PermissionOverwrite,
    ) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/channels/{channel}/permissions/{}", overwrite.id),
            serde_json::to_value(overwrite)?,
        )
        .await
    }

    pub async fn delete_overwrite(&self, channel: Snowflake, target: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/channels/{channel}/permissions/{target}"),
        )
        .await
    }

    /// Previews an invite: its server or group, and member counts.
    pub async fn invite(&self, code: &str) -> Result<Invite> {
        self.get(&format!(
            "/invites/{code}?with_counts=true&with_expiration=true"
        ))
        .await
    }

    /// Has an announcement channel's published messages posted in `target`.
    pub async fn follow_channel(&self, channel: Snowflake, target: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/followers"),
            serde_json::json!({ "webhook_channel_id": target }),
        )
        .await
    }

    /// Lists a forum's posts (or a channel's threads), newest activity first.
    pub async fn search_threads(
        &self,
        channel: Snowflake,
        archived: bool,
        offset: u32,
    ) -> Result<ThreadSearch> {
        self.get(&format!(
            "/channels/{channel}/threads/search?archived={archived}&sort_by=last_message_time&sort_order=desc&limit=25&offset={offset}"
        ))
        .await
    }

    /// Creates a forum post with its first message.
    pub async fn create_forum_post(
        &self,
        forum: Snowflake,
        name: &str,
        content: &str,
        tags: &[Snowflake],
    ) -> Result<Channel> {
        self.send_json(
            Method::POST,
            &format!("/channels/{forum}/threads"),
            serde_json::json!({
                "name": name,
                "applied_tags": tags,
                "message": { "content": content },
            }),
        )
        .await
    }

    /// An invite to `channel` lasting a week with unlimited uses, the
    /// "Invite People" default.
    pub async fn create_invite(&self, channel: Snowflake) -> Result<Invite> {
        const WEEK: u32 = 7 * 24 * 60 * 60;
        self.send_json(
            Method::POST,
            &format!("/channels/{channel}/invites"),
            serde_json::json!({ "max_age": WEEK, "max_uses": 0, "temporary": false }),
        )
        .await
    }

    pub async fn revoke_invite(&self, code: &str) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/invites/{}", encode_path(code)))
            .await
    }

    /// Changes channel fields: `name`, `topic`, `rate_limit_per_user`, `nsfw`.
    pub async fn update_channel(
        &self,
        channel: Snowflake,
        fields: serde_json::Value,
    ) -> Result<()> {
        self.send_json_discard(Method::PATCH, &format!("/channels/{channel}"), fields)
            .await
    }

    /// Creates a text (0) or voice (2) channel, under `parent` if given.
    pub async fn create_channel(
        &self,
        guild: Snowflake,
        name: &str,
        kind: u8,
        parent: Option<Snowflake>,
    ) -> Result<Channel> {
        self.send_json(
            Method::POST,
            &format!("/guilds/{guild}/channels"),
            serde_json::json!({
                "type": kind,
                "name": name,
                "parent_id": parent.map(|p| p.to_string()),
                "permission_overwrites": [],
            }),
        )
        .await
    }

    pub async fn delete_channel(&self, channel: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/channels/{channel}"))
            .await
    }

    /// Moves channels: each gets its new position and category.
    pub async fn arrange_channels(
        &self,
        guild: Snowflake,
        arrangement: &[(Snowflake, i32, Option<Snowflake>)],
    ) -> Result<()> {
        let body: Vec<serde_json::Value> = arrangement
            .iter()
            .map(|(id, position, parent)| {
                serde_json::json!({ "id": id, "position": position, "parent_id": parent })
            })
            .collect();
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/channels"),
            serde_json::Value::Array(body),
        )
        .await
    }

    pub async fn channel(&self, channel: Snowflake) -> Result<Channel> {
        self.get(&format!("/channels/{channel}")).await
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ThreadSearch {
    pub threads: Vec<Channel>,
    pub has_more: bool,
    pub total_results: u32,
    pub first_messages: Vec<Message>,
}

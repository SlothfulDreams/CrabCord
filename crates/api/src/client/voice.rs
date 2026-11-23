//! Calls, stages and the soundboard, over REST.

use wreq::Method;

use super::Client;
use crate::Snowflake;
use crate::error::Result;
use crate::models::*;

impl Client {
    /// Stops a DM call ringing `recipients`; declining rings yourself off.
    pub async fn stop_ringing(&self, channel: Snowflake, recipients: &[Snowflake]) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/call/stop-ringing"),
            serde_json::json!({ "recipients": recipients }),
        )
        .await
    }

    /// Changes your own voice state in a stage (`user` None) or someone
    /// else's, as a moderator: `suppress` and `request_to_speak_timestamp`.
    pub async fn update_stage_voice_state(
        &self,
        guild: Snowflake,
        user: Option<Snowflake>,
        body: serde_json::Value,
    ) -> Result<()> {
        let who = user.map_or_else(|| "@me".to_owned(), |u| u.to_string());
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/voice-states/{who}"),
            body,
        )
        .await
    }

    /// Discord's built-in soundboard sounds.
    pub async fn default_sounds(&self) -> Result<Vec<SoundboardSound>> {
        self.get("/soundboard-default-sounds").await
    }

    /// Plays `sound` to everyone in the call in `channel`.
    pub async fn send_sound(&self, channel: Snowflake, sound: &SoundboardSound) -> Result<()> {
        let mut body = serde_json::json!({
            "sound_id": sound.sound_id.to_string(),
            "emoji_id": sound.emoji_id.map(|e| e.to_string()),
            "emoji_name": sound.emoji_name,
        });
        if let Some(guild) = sound.guild_id {
            body["source_guild_id"] = guild.to_string().into();
        }
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/send-soundboard-sound"),
            body,
        )
        .await
    }

    /// Starts a stage in `channel` about `topic`, for the server only.
    pub async fn start_stage(&self, channel: Snowflake, topic: &str) -> Result<()> {
        const GUILD_ONLY: u8 = 2;
        self.send_json_discard(
            Method::POST,
            "/stage-instances",
            serde_json::json!({
                "channel_id": channel.to_string(),
                "topic": topic,
                "privacy_level": GUILD_ONLY,
                "guild_scheduled_event_id": null,
                "send_start_notification": false,
            }),
        )
        .await
    }

    pub async fn end_stage(&self, channel: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/stage-instances/{channel}"))
            .await
    }

    /// Rings the other members of a DM or group DM.
    pub async fn ring(&self, channel: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/call/ring"),
            serde_json::json!({ "recipients": null }),
        )
        .await
    }
}

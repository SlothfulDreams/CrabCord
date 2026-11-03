//! Discord gateway (WebSocket) connection.
//!
//! [`Gateway::spawn`] starts a task on a Tokio runtime that keeps a session
//! alive (heartbeats, resumes, reconnects) and forwards typed events over a
//! channel. The receiving side is runtime-agnostic, so the UI can await it on
//! its own executor.

mod compression;
mod connection;
mod events;

use std::collections::HashMap;

use crabcord_api::models::Status;
use crabcord_api::{ClientProperties, Snowflake};
use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc;

pub use connection::{CAPABILITIES, GATEWAY_URL};
pub use events::*;

/// Lifecycle notifications plus dispatched events.
#[expect(
    clippy::large_enum_variant,
    reason = "moved once through a channel; boxing the dispatch would only add an allocation"
)]
#[derive(Debug)]
pub enum GatewayEvent {
    /// A socket was opened and the handshake is in progress.
    Connecting,
    Dispatch(Event),
    /// The connection dropped; a reconnect is scheduled.
    Disconnected,
    /// The token was rejected (close code 4004). The gateway has stopped.
    AuthFailed,
    /// An unrecoverable close code. The gateway has stopped.
    Fatal(String),
}

/// Requests sent from the client to the gateway.
#[derive(Debug, Clone)]
pub enum Command {
    UpdatePresence {
        status: Status,
        /// Raw activities, since game-provided ones carry fields the typed
        /// model doesn't (metadata, secrets...).
        activities: Vec<serde_json::Value>,
        afk: bool,
    },
    UpdateVoiceState {
        guild_id: Option<Snowflake>,
        channel_id: Option<Snowflake>,
        self_mute: bool,
        self_deaf: bool,
        self_video: bool,
    },
    RequestGuildMembers {
        guild_id: Snowflake,
        user_ids: Vec<Snowflake>,
        query: Option<String>,
        limit: u32,
        presences: bool,
    },
    /// Opcode 18: go live in a voice channel (`guild_id` None for a DM call).
    CreateStream {
        guild_id: Option<Snowflake>,
        channel_id: Snowflake,
    },
    /// Opcode 19: stop streaming, or stop watching someone's stream.
    DeleteStream(String),
    /// Opcode 20: start watching the stream with this key.
    WatchStream(String),
    /// Opcode 31: answered with a SOUNDBOARD_SOUNDS event per guild.
    RequestSoundboardSounds(Vec<Snowflake>),
    /// Opcode 37: subscribe to typing, activities, threads and member list
    /// ranges for guilds the user is looking at.
    SubscribeGuilds(HashMap<Snowflake, GuildSubscription>),
    Shutdown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GuildSubscription {
    pub typing: bool,
    pub activities: bool,
    pub threads: bool,
    pub member_updates: bool,
    /// Channel ID → member list index ranges, e.g. `[[0, 99]]`.
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub channels: HashMap<Snowflake, Vec<[u32; 2]>>,
}

impl Command {
    fn to_payload(&self) -> serde_json::Value {
        match self {
            Self::UpdatePresence {
                status,
                activities,
                afk,
            } => json!({
                "op": 3,
                "d": { "status": status, "since": 0, "activities": activities, "afk": afk },
            }),
            Self::UpdateVoiceState {
                guild_id,
                channel_id,
                self_mute,
                self_deaf,
                self_video,
            } => json!({
                "op": 4,
                "d": {
                    "guild_id": guild_id,
                    "channel_id": channel_id,
                    "self_mute": self_mute,
                    "self_deaf": self_deaf,
                    "self_video": self_video,
                    "flags": 2,
                },
            }),
            Self::RequestGuildMembers {
                guild_id,
                user_ids,
                query,
                limit,
                presences,
            } => {
                let mut d = json!({
                    "guild_id": [guild_id],
                    "presences": presences,
                });
                // `limit` only applies to a query.
                if user_ids.is_empty() {
                    d["query"] = json!(query.as_deref().unwrap_or(""));
                    d["limit"] = json!(limit);
                } else {
                    d["user_ids"] = json!(user_ids);
                }
                json!({ "op": 8, "d": d })
            }
            Self::CreateStream {
                guild_id,
                channel_id,
            } => json!({
                "op": 18,
                "d": {
                    "type": if guild_id.is_some() { "guild" } else { "call" },
                    "guild_id": guild_id,
                    "channel_id": channel_id,
                    "preferred_region": null,
                },
            }),
            Self::DeleteStream(stream_key) => json!({
                "op": 19,
                "d": { "stream_key": stream_key },
            }),
            Self::WatchStream(stream_key) => json!({
                "op": 20,
                "d": { "stream_key": stream_key },
            }),
            Self::RequestSoundboardSounds(guild_ids) => json!({
                "op": 31,
                "d": { "guild_ids": guild_ids },
            }),
            Self::SubscribeGuilds(subscriptions) => json!({
                "op": 37,
                "d": { "subscriptions": subscriptions },
            }),
            Self::Shutdown => serde_json::Value::Null,
        }
    }
}

/// Handle used to send commands to a running gateway.
#[derive(Clone)]
pub struct Gateway {
    commands: mpsc::UnboundedSender<Command>,
}

impl Gateway {
    /// Starts the gateway on `runtime` and returns the command handle and the
    /// event stream.
    pub fn spawn(
        runtime: &tokio::runtime::Handle,
        token: String,
        properties: ClientProperties,
    ) -> (Self, mpsc::UnboundedReceiver<GatewayEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let runner = connection::Runner::new(token, properties, event_tx, command_rx);
        runtime.spawn(runner.run());
        (
            Self {
                commands: command_tx,
            },
            event_rx,
        )
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn shutdown(&self) {
        self.send(Command::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_payload() {
        let mut channels = HashMap::new();
        channels.insert(Snowflake(2), vec![[0, 99]]);
        let mut subs = HashMap::new();
        subs.insert(
            Snowflake(1),
            GuildSubscription {
                typing: true,
                channels,
                ..Default::default()
            },
        );
        let payload = Command::SubscribeGuilds(subs).to_payload();
        assert_eq!(payload["op"], 37);
        assert_eq!(payload["d"]["subscriptions"]["1"]["typing"], true);
        assert_eq!(
            payload["d"]["subscriptions"]["1"]["channels"]["2"][0][1],
            99
        );
    }

    #[test]
    fn parses_ready_with_deduped_users() {
        let raw = serde_json::value::RawValue::from_string(
            r#"{
                "v": 9,
                "user": {"id": "1", "username": "me", "discriminator": "0", "email": "a@b.c", "verified": true},
                "users": [{"id": "2", "username": "friend", "discriminator": "0"}],
                "guilds": [{"id": "10", "member_count": 3, "properties": {"id": "10", "name": "Crab Club", "owner_id": "1"},
                            "channels": [{"id": "11", "type": 0, "name": "general"}],
                            "roles": [{"id": "10", "name": "@everyone", "permissions": "1024"}]}],
                "merged_members": [[{"user_id": "1", "roles": []}]],
                "private_channels": [{"id": "20", "type": 1, "recipient_ids": ["2"]}],
                "relationships": [{"id": "2", "type": 1, "user_id": "2"}],
                "read_state": {"entries": [{"id": "11", "last_message_id": 0, "mention_count": 1}], "partial": false, "version": 5},
                "user_guild_settings": {"entries": [], "partial": false, "version": 1},
                "session_id": "abc",
                "resume_gateway_url": "wss://resume"
            }"#
            .to_owned(),
        )
        .unwrap();
        let Event::Ready(ready) = Event::parse("READY", raw).unwrap() else {
            panic!("expected READY");
        };
        assert_eq!(ready.user.user.username, "me");
        assert_eq!(ready.guilds[0].properties.name, "Crab Club");
        assert_eq!(ready.merged_members[0][0].id(), Some(Snowflake(1)));
        assert_eq!(ready.private_channels[0].recipient_ids, vec![Snowflake(2)]);
        assert_eq!(ready.read_state.entries[0].mention_count, 1);
    }
}

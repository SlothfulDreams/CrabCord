use std::sync::{Arc, RwLock};
use std::time::Duration;

use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::Snowflake;
use crate::error::{ApiErrorBody, Error, Result};
use crate::models::*;
use crate::properties::{self, ClientProperties};
use crate::ratelimit::{RateLimiter, route_key};

pub const API_BASE: &str = "https://discord.com/api/v9";

const MAX_ATTEMPTS: u32 = 3;

/// A cheaply cloneable handle to the REST API for one account.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    http: reqwest::Client,
    token: RwLock<String>,
    properties: ClientProperties,
    super_properties: String,
    limiter: RateLimiter,
}

enum Body {
    None,
    Json(serde_json::Value),
    Multipart(Box<dyn Fn() -> reqwest::multipart::Form + Send + Sync>),
}

impl Client {
    pub fn new(token: String, properties: ClientProperties) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(&properties.browser_user_agent)
            .default_headers(default_headers(&properties))
            .build()
            .expect("reqwest client builds");
        Self {
            inner: Arc::new(Inner {
                http,
                token: RwLock::new(token),
                super_properties: properties.encode(),
                properties,
                limiter: RateLimiter::default(),
            }),
        }
    }

    /// Fetches the current build number before creating the client.
    pub async fn connect(token: String) -> Self {
        let build = properties::fetch_build_number(&reqwest::Client::new())
            .await
            .unwrap_or_else(|| {
                tracing::warn!("could not fetch build number, using fallback");
                properties::FALLBACK_BUILD_NUMBER
            });
        Self::new(token, ClientProperties::new(build))
    }

    pub fn properties(&self) -> &ClientProperties {
        &self.inner.properties
    }

    pub fn token(&self) -> String {
        self.inner.token.read().unwrap().clone()
    }

    /// The gateway can hand out a refreshed token in READY.
    pub fn set_token(&self, token: String) {
        *self.inner.token.write().unwrap() = token;
    }

    async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<T> {
        let bytes = self.request_raw(method, path, body).await?;
        let bytes = if bytes.is_empty() {
            &b"null"[..]
        } else {
            &bytes
        };
        Ok(serde_json::from_slice(bytes)?)
    }

    async fn request_raw(&self, method: Method, path: &str, body: Body) -> Result<Vec<u8>> {
        let route = route_key(&method, path);
        let mut attempt = 0;
        loop {
            attempt += 1;
            self.inner.limiter.acquire(&route).await;

            let mut builder = self
                .inner
                .http
                .request(method.clone(), format!("{API_BASE}{path}"))
                .header(header::AUTHORIZATION, self.token())
                .header("X-Super-Properties", &self.inner.super_properties);
            builder = match &body {
                Body::None => builder,
                Body::Json(json) => builder.json(json),
                Body::Multipart(form) => builder.multipart(form()),
            };

            let response = match builder.send().await {
                Ok(response) => response,
                Err(err) if attempt < MAX_ATTEMPTS && (err.is_connect() || err.is_timeout()) => {
                    tokio::time::sleep(backoff(attempt)).await;
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            self.inner.limiter.update(&route, response.headers());
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED {
                return Err(Error::Unauthorized);
            }
            let retry_after_header = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()?.parse::<f64>().ok());
            let bytes = response.bytes().await?;

            if status == StatusCode::TOO_MANY_REQUESTS {
                // Cloudflare's own 429s have no JSON body, only the header.
                let limit: Option<RateLimitBody> = serde_json::from_slice(&bytes).ok();
                let seconds = limit
                    .as_ref()
                    .map(|l| l.retry_after)
                    .or(retry_after_header)
                    .unwrap_or(UNKNOWN_RETRY_AFTER_SECS);
                let retry_after = Duration::from_secs_f64(seconds.max(0.5));
                let global = limit.is_none_or(|l| l.global);
                tracing::warn!(%route, ?retry_after, global, "rate limited");
                if global {
                    self.inner.limiter.set_global(retry_after);
                }
                if attempt < MAX_ATTEMPTS {
                    tokio::time::sleep(retry_after).await;
                    continue;
                }
            }
            if status.is_server_error() && attempt < MAX_ATTEMPTS {
                tokio::time::sleep(backoff(attempt)).await;
                continue;
            }
            if !status.is_success() {
                let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| ApiErrorBody {
                    message: String::from_utf8_lossy(&bytes).into_owned(),
                    ..Default::default()
                });
                return Err(Error::Api {
                    status: status.as_u16(),
                    body,
                });
            }
            return Ok(bytes.to_vec());
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request(Method::GET, path, Body::None).await
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: impl Serialize,
    ) -> Result<T> {
        self.request(method, path, Body::Json(serde_json::to_value(body)?))
            .await
    }

    async fn send_empty(&self, method: Method, path: &str) -> Result<()> {
        self.request_raw(method, path, Body::None).await.map(drop)
    }

    // --- Users -------------------------------------------------------------

    pub async fn current_user(&self) -> Result<CurrentUser> {
        self.get("/users/@me").await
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

    /// Opens (or returns the existing) DM with a user.
    pub async fn create_dm(&self, recipient: Snowflake) -> Result<Channel> {
        self.send_json(
            Method::POST,
            "/users/@me/channels",
            serde_json::json!({ "recipients": [recipient] }),
        )
        .await
    }

    /// Updates the preloaded settings proto with a partial, base64 message.
    pub async fn patch_settings_proto(&self, settings: String) -> Result<()> {
        self.request_raw(
            Method::PATCH,
            "/users/@me/settings-proto/1",
            Body::Json(serde_json::json!({ "settings": settings })),
        )
        .await
        .map(drop)
    }

    /// The named art assets uploaded for an application (used by games'
    /// Rich Presence).
    pub async fn application_assets(&self, application: &str) -> Result<Vec<ApplicationAsset>> {
        self.get(&format!("/oauth2/applications/{application}/assets"))
            .await
    }

    /// Proxies external image URLs so they can be used in a presence.
    pub async fn external_assets(
        &self,
        application: &str,
        urls: &[String],
    ) -> Result<Vec<ExternalAsset>> {
        self.send_json(
            Method::POST,
            &format!("/applications/{application}/external-assets"),
            serde_json::json!({ "urls": urls }),
        )
        .await
    }

    /// Sends a friend request by username.
    pub async fn send_friend_request(&self, username: &str) -> Result<()> {
        self.request_raw(
            Method::POST,
            "/users/@me/relationships",
            Body::Json(serde_json::json!({ "username": username, "discriminator": null })),
        )
        .await
        .map(drop)
    }

    /// Accepts an incoming request (or sends one) to a user.
    pub async fn add_friend(&self, user: Snowflake) -> Result<()> {
        self.request_raw(
            Method::PUT,
            &format!("/users/@me/relationships/{user}"),
            Body::Json(serde_json::json!({})),
        )
        .await
        .map(drop)
    }

    pub async fn block_user(&self, user: Snowflake) -> Result<()> {
        self.request_raw(
            Method::PUT,
            &format!("/users/@me/relationships/{user}"),
            Body::Json(serde_json::json!({ "type": 2 })),
        )
        .await
        .map(drop)
    }

    /// Removes a friend, cancels or declines a request, or unblocks.
    pub async fn remove_relationship(&self, user: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/users/@me/relationships/{user}"))
            .await
    }

    pub async fn logout(&self) -> Result<()> {
        self.request_raw(
            Method::POST,
            "/auth/logout",
            Body::Json(serde_json::json!({ "provider": null, "voip_provider": null })),
        )
        .await
        .map(drop)
    }

    // --- Messages ----------------------------------------------------------

    pub async fn messages(&self, channel: Snowflake, query: MessagesQuery) -> Result<Vec<Message>> {
        let mut path = format!(
            "/channels/{channel}/messages?limit={}",
            query.limit.clamp(1, 100)
        );
        match query.anchor {
            Some(Anchor::Before(id)) => path.push_str(&format!("&before={id}")),
            Some(Anchor::After(id)) => path.push_str(&format!("&after={id}")),
            Some(Anchor::Around(id)) => path.push_str(&format!("&around={id}")),
            None => {}
        }
        self.get(&path).await
    }

    pub async fn create_message(
        &self,
        channel: Snowflake,
        message: CreateMessage,
    ) -> Result<Message> {
        let path = format!("/channels/{channel}/messages");
        if message.files.is_empty() {
            return self.send_json(Method::POST, &path, &message).await;
        }
        let message = Arc::new(message);
        let form = move || {
            let mut form = reqwest::multipart::Form::new().text(
                "payload_json",
                serde_json::to_string(&*message).expect("message serializes"),
            );
            for (index, file) in message.files.iter().enumerate() {
                let part = reqwest::multipart::Part::bytes(file.data.clone())
                    .file_name(file.filename.clone());
                form = form.part(format!("files[{index}]"), part);
            }
            form
        };
        self.request(Method::POST, &path, Body::Multipart(Box::new(form)))
            .await
    }

    pub async fn edit_message(
        &self,
        channel: Snowflake,
        message: Snowflake,
        content: &str,
    ) -> Result<Message> {
        self.send_json(
            Method::PATCH,
            &format!("/channels/{channel}/messages/{message}"),
            serde_json::json!({ "content": content }),
        )
        .await
    }

    pub async fn delete_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/channels/{channel}/messages/{message}"),
        )
        .await
    }

    pub async fn pinned_messages(&self, channel: Snowflake) -> Result<Vec<Message>> {
        self.get(&format!("/channels/{channel}/pins")).await
    }

    pub async fn pin_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_empty(Method::PUT, &format!("/channels/{channel}/pins/{message}"))
            .await
    }

    pub async fn unpin_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/channels/{channel}/pins/{message}"),
        )
        .await
    }

    pub async fn add_reaction(
        &self,
        channel: Snowflake,
        message: Snowflake,
        emoji: &PartialEmoji,
    ) -> Result<()> {
        let path = format!(
            "/channels/{channel}/messages/{message}/reactions/{}/@me?location=Message&type=0",
            encode_path(&emoji.reaction_key())
        );
        self.send_empty(Method::PUT, &path).await
    }

    pub async fn remove_reaction(
        &self,
        channel: Snowflake,
        message: Snowflake,
        emoji: &PartialEmoji,
    ) -> Result<()> {
        let path = format!(
            "/channels/{channel}/messages/{message}/reactions/{}/0/@me?location=Message",
            encode_path(&emoji.reaction_key())
        );
        self.send_empty(Method::DELETE, &path).await
    }

    pub async fn trigger_typing(&self, channel: Snowflake) -> Result<()> {
        self.send_empty(Method::POST, &format!("/channels/{channel}/typing"))
            .await
    }

    /// Marks a channel as read up to `message`.
    pub async fn ack_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.request_raw(
            Method::POST,
            &format!("/channels/{channel}/messages/{message}/ack"),
            Body::Json(serde_json::json!({ "token": null })),
        )
        .await
        .map(drop)
    }

    /// Searches a guild (or, with `scope` set to a DM, a private channel).
    pub async fn search_messages(
        &self,
        scope: SearchScope,
        query: &SearchQuery,
    ) -> Result<SearchResults> {
        let mut path = match scope {
            SearchScope::Guild(guild) => format!("/guilds/{guild}/messages/search?"),
            SearchScope::Channel(channel) => format!("/channels/{channel}/messages/search?"),
        };
        let mut params: Vec<(String, String)> = Vec::new();
        if !query.content.is_empty() {
            params.push(("content".into(), query.content.clone()));
        }
        for has in &query.has {
            params.push(("has".into(), has.clone()));
        }
        for author in &query.author_ids {
            params.push(("author_id".into(), author.to_string()));
        }
        for channel in &query.channel_ids {
            params.push(("channel_id".into(), channel.to_string()));
        }
        if query.offset > 0 {
            params.push(("offset".into(), query.offset.to_string()));
        }
        params.push(("include_nsfw".into(), "true".into()));
        path.push_str(
            &params
                .iter()
                .map(|(k, v)| format!("{k}={}", encode_path(v)))
                .collect::<Vec<_>>()
                .join("&"),
        );
        self.get(&path).await
    }

    /// Recent messages that mention the current user.
    pub async fn recent_mentions(&self, before: Option<Snowflake>) -> Result<Vec<Message>> {
        let mut path = "/users/@me/mentions?limit=25&roles=true&everyone=true".to_owned();
        if let Some(before) = before {
            path.push_str(&format!("&before={before}"));
        }
        self.get(&path).await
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

    pub async fn join_thread(&self, thread: Snowflake) -> Result<()> {
        self.send_empty(
            Method::PUT,
            &format!("/channels/{thread}/thread-members/@me"),
        )
        .await
    }

    /// Marks many channels read at once (e.g. a whole server).
    pub async fn ack_bulk(&self, acks: &[(Snowflake, Snowflake)]) -> Result<()> {
        let read_states: Vec<_> = acks
            .iter()
            .map(|(channel, message)| {
                serde_json::json!({ "channel_id": channel, "message_id": message, "read_state_type": 0 })
            })
            .collect();
        self.request_raw(
            Method::POST,
            "/read-states/ack-bulk",
            Body::Json(serde_json::json!({ "read_states": read_states })),
        )
        .await
        .map(drop)
    }

    /// Moves the read marker back so `message` and later are unread.
    pub async fn mark_unread(
        &self,
        channel: Snowflake,
        before: Snowflake,
        mention_count: u32,
    ) -> Result<()> {
        self.request_raw(
            Method::POST,
            &format!("/channels/{channel}/messages/{before}/ack"),
            Body::Json(serde_json::json!({ "manual": true, "mention_count": mention_count })),
        )
        .await
        .map(drop)
    }

    /// Patches the user's notification settings for a guild (`None` for DMs).
    pub async fn update_guild_settings(
        &self,
        guild: Option<Snowflake>,
        patch: serde_json::Value,
    ) -> Result<()> {
        let target = guild.map_or_else(|| "%40me".to_owned(), |g| g.to_string());
        self.request_raw(
            Method::PATCH,
            &format!("/users/@me/guilds/{target}/settings"),
            Body::Json(patch),
        )
        .await
        .map(drop)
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
        self.request_raw(
            Method::PUT,
            &format!("/guilds/{guild}/bans/{user}"),
            Body::Json(serde_json::json!({ "delete_message_seconds": delete_message_seconds })),
        )
        .await
        .map(drop)
    }

    /// Times a member out until `until`, or removes the timeout with `None`.
    pub async fn timeout_member(
        &self,
        guild: Snowflake,
        user: Snowflake,
        until: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<()> {
        self.request_raw(
            Method::PATCH,
            &format!("/guilds/{guild}/members/{user}"),
            Body::Json(serde_json::json!({ "communication_disabled_until": until })),
        )
        .await
        .map(drop)
    }

    pub async fn leave_guild(&self, guild: Snowflake) -> Result<()> {
        self.request_raw(
            Method::DELETE,
            &format!("/users/@me/guilds/{guild}"),
            Body::Json(serde_json::json!({ "lurking": false })),
        )
        .await
        .map(drop)
    }

    /// Rings the other members of a DM or group DM.
    pub async fn ring(&self, channel: Snowflake) -> Result<()> {
        self.request_raw(
            Method::POST,
            &format!("/channels/{channel}/call/ring"),
            Body::Json(serde_json::json!({ "recipients": null })),
        )
        .await
        .map(drop)
    }

    // --- Channels ----------------------------------------------------------

    pub async fn channel(&self, channel: Snowflake) -> Result<Channel> {
        self.get(&format!("/channels/{channel}")).await
    }

    pub async fn guilds(&self) -> Result<Vec<PartialGuild>> {
        self.get("/users/@me/guilds?with_counts=true").await
    }
}

fn default_headers(properties: &ClientProperties) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let mut insert = |name: &'static str, value: &str| {
        if let Ok(value) = HeaderValue::from_str(value) {
            headers.insert(name, value);
        }
    };
    insert(
        "accept-language",
        &properties::accept_language(&properties.system_locale),
    );
    insert("origin", "https://discord.com");
    insert("referer", "https://discord.com/channels/@me");
    insert("x-discord-locale", &properties.system_locale);
    insert("x-discord-timezone", &timezone());
    insert("x-debug-options", "bugReporterEnabled");
    headers
}

fn timezone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_owned())
}

/// How long to wait after a 429 that doesn't say.
const UNKNOWN_RETRY_AFTER_SECS: f64 = 10.0;

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(500 * 2u64.pow(attempt - 1))
}

/// Percent-encodes a path segment (needed for unicode reaction emoji).
fn encode_path(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len() * 3);
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RateLimitBody {
    retry_after: f64,
    global: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ApplicationAsset {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ExternalAsset {
    pub url: String,
    pub external_asset_path: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ThreadSearch {
    pub threads: Vec<Channel>,
    pub has_more: bool,
    pub total_results: u32,
    pub first_messages: Vec<Message>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchScope {
    Guild(Snowflake),
    Channel(Snowflake),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub content: String,
    /// `link`, `embed`, `file`, `video`, `image`, `sound`, `sticker`, `poll`...
    pub has: Vec<String>,
    pub author_ids: Vec<Snowflake>,
    pub channel_ids: Vec<Snowflake>,
    pub offset: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchResults {
    pub total_results: u32,
    /// Each hit is wrapped in a one-element array.
    pub messages: Vec<Vec<Message>>,
    /// Set while Discord is still indexing (HTTP 202).
    pub doing_deep_historical_index: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Anchor {
    Before(Snowflake),
    After(Snowflake),
    Around(Snowflake),
}

#[derive(Debug, Clone, Copy)]
pub struct MessagesQuery {
    pub limit: u8,
    pub anchor: Option<Anchor>,
}

impl Default for MessagesQuery {
    fn default() -> Self {
        Self {
            limit: 50,
            anchor: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CreateMessage {
    pub content: String,
    pub nonce: Option<String>,
    pub tts: bool,
    pub flags: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_reference: Option<MessageReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_mentions: Option<AllowedMentions>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sticker_ids: Vec<Snowflake>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentMeta>,
    #[serde(skip)]
    pub files: Vec<UploadFile>,
}

impl CreateMessage {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            nonce: Some(Snowflake::nonce().to_string()),
            ..Default::default()
        }
    }

    pub fn attach(mut self, filename: String, data: Vec<u8>, spoiler: bool) -> Self {
        let filename = if spoiler && !filename.starts_with("SPOILER_") {
            format!("SPOILER_{filename}")
        } else {
            filename
        };
        self.attachments.push(AttachmentMeta {
            id: self.files.len() as u32,
            filename: filename.clone(),
        });
        self.files.push(UploadFile { filename, data });
        self
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AllowedMentions {
    pub parse: Vec<String>,
    pub replied_user: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttachmentMeta {
    pub id: u32,
    pub filename: String,
}

#[derive(Debug, Clone)]
pub struct UploadFile {
    pub filename: String,
    pub data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_unicode_emoji() {
        assert_eq!(encode_path("👍"), "%F0%9F%91%8D");
        assert_eq!(encode_path("blob:123"), "blob:123");
    }

    #[test]
    fn create_message_payload() {
        let msg = CreateMessage::text("hi").attach("a.png".into(), vec![1], true);
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["content"], "hi");
        assert_eq!(json["attachments"][0]["filename"], "SPOILER_a.png");
        assert!(json.get("files").is_none());
    }
}

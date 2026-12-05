//! The REST client: its request machinery here, and the endpoints by what
//! they are about in the modules below.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wreq::header;
use wreq::{Method, StatusCode};

use crate::error::{ApiErrorBody, Error, MfaChallenge, Result};
use crate::http;
use crate::properties::{self, ClientProperties};
use crate::ratelimit::{self, RateLimiter, route_key};

mod account;
mod apps;
mod channels;
mod gifs;
mod guild_admin;
mod guilds;
mod messages;
mod users;
mod voice;

pub use apps::{ApplicationAsset, ExternalAsset};
pub use channels::ThreadSearch;
pub use gifs::{Gif, GifCategory};
pub use messages::{
    AllowedMentions, Anchor, AttachmentMeta, CreateMessage, MessagesQuery, SavedPage, SearchQuery,
    SearchResults, SearchScope, UploadFile, saved_ids,
};

pub const API_BASE: &str = "https://discord.com/api/v9";

const MAX_ATTEMPTS: u32 = 3;

/// How long to wait after a 429 that doesn't say.
const UNKNOWN_RETRY_AFTER: Duration = Duration::from_secs(10);

/// The shortest wait after a 429, however soon it says to retry.
const MIN_RETRY_AFTER: Duration = Duration::from_millis(500);

/// A cheaply cloneable handle to the REST API for one account.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    http: wreq::Client,
    token: RwLock<String>,
    properties: ClientProperties,
    super_properties: String,
    limiter: RateLimiter,
}

enum Body {
    None,
    Json(serde_json::Value),
    Multipart(Box<dyn Fn() -> wreq::multipart::Form + Send + Sync>),
}

impl Client {
    pub fn new(token: String, properties: ClientProperties) -> Self {
        Self::with_http(http::api_client(), token, properties)
    }

    fn with_http(http: wreq::Client, token: String, properties: ClientProperties) -> Self {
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
    /// Loading the page first also picks up the cookies Discord sets, as
    /// opening the web app would.
    pub async fn connect(token: String) -> Self {
        let http = http::api_client();
        let build = properties::fetch_build_number(&http)
            .await
            .unwrap_or_else(|| {
                tracing::warn!("could not fetch build number, using fallback");
                properties::FALLBACK_BUILD_NUMBER
            });
        Self::with_http(http, token, ClientProperties::new(build))
    }

    /// Loads the web app's page, as opening it would (picking up its
    /// cookies), and returns the build number it currently serves.
    pub async fn fetch_build_number(&self) -> Option<u32> {
        properties::fetch_build_number(&self.inner.http).await
    }

    pub fn properties(&self) -> &ClientProperties {
        &self.inner.properties
    }

    pub fn token(&self) -> String {
        self.inner
            .token
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The gateway can hand out a refreshed token in READY.
    pub fn set_token(&self, token: String) {
        *self
            .inner
            .token
            .write()
            .unwrap_or_else(PoisonError::into_inner) = token;
    }

    async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<T> {
        let bytes = self.request_raw(method, path, body).await?;
        parse_reply(&bytes)
    }

    async fn request_raw(&self, method: Method, path: &str, body: Body) -> Result<Vec<u8>> {
        self.request_raw_with_mfa(method, path, body, Proof::None)
            .await
    }

    /// Sends a request, with proof Discord asked for: an MFA verification
    /// token from [`Self::finish_mfa`] or a solved captcha.
    async fn request_raw_with_mfa(
        &self,
        method: Method,
        path: &str,
        body: Body,
        proof: Proof<'_>,
    ) -> Result<Vec<u8>> {
        let route = route_key(&method, path);
        // A POST that failed after reaching Discord may still have been
        // applied (a message or forum post created), so only requests that
        // are safe to repeat are retried then. Connection failures and rate
        // limits mean nothing was done and are always retried.
        let repeatable = method != Method::POST;
        let mut attempt = 0;
        loop {
            attempt += 1;
            self.inner.limiter.acquire(&route).await;

            let builder = self.build_request(&method, path, &body, proof);
            let response = match builder.send().await {
                Ok(response) => response,
                Err(err)
                    if attempt < MAX_ATTEMPTS
                        && (err.is_connect() || repeatable && err.is_timeout()) =>
                {
                    tokio::time::sleep(backoff(attempt)).await;
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            self.inner.limiter.update(&route, response.headers());
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED {
                // A request needing MFA is refused with 401 too, but that
                // doesn't mean the token is bad.
                let bytes = response.bytes().await?;
                return Err(match MfaChallenge::parse(&bytes) {
                    Some(challenge) => Error::MfaRequired(challenge),
                    None => Error::Unauthorized,
                });
            }
            let retry_after_header = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()?.parse::<f64>().ok());
            let bytes = response.bytes().await?;

            if status == StatusCode::TOO_MANY_REQUESTS {
                let RateLimit {
                    retry_after,
                    global,
                } = RateLimit::parse(&bytes, retry_after_header);
                tracing::warn!(%route, ?retry_after, global, "rate limited");
                if global {
                    self.inner.limiter.set_global(retry_after);
                }
                if attempt < MAX_ATTEMPTS {
                    tokio::time::sleep(retry_after).await;
                    continue;
                }
            }
            if status.is_server_error() && repeatable && attempt < MAX_ATTEMPTS {
                tokio::time::sleep(backoff(attempt)).await;
                continue;
            }
            if status == StatusCode::BAD_REQUEST
                && let Some(challenge) = crate::error::CaptchaChallenge::parse(&bytes)
            {
                return Err(Error::CaptchaRequired(challenge));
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
            return Ok(bytes.into());
        }
    }

    /// One attempt at a request, with the headers the web client sends.
    fn build_request(
        &self,
        method: &Method,
        path: &str,
        body: &Body,
        proof: Proof<'_>,
    ) -> wreq::RequestBuilder {
        let mut builder = self
            .inner
            .http
            .request(method.clone(), format!("{API_BASE}{path}"))
            .header(header::AUTHORIZATION, self.token())
            .header("x-super-properties", &self.inner.super_properties);
        // Browsers only send Origin on same-origin requests that can
        // change state.
        if !matches!(*method, Method::GET | Method::HEAD) {
            builder = builder.header(header::ORIGIN, "https://discord.com");
        }
        match proof {
            Proof::None => {}
            Proof::Mfa(token) => builder = builder.header("x-discord-mfa-authorization", token),
            Proof::Captcha(answer) => {
                builder = builder.header("x-captcha-key", &answer.key);
                if let Some(token) = &answer.rqtoken {
                    builder = builder.header("x-captcha-rqtoken", token);
                }
                if let Some(session) = &answer.session_id {
                    builder = builder.header("x-captcha-session-id", session);
                }
            }
        }
        match body {
            Body::None => builder,
            Body::Json(json) => builder.json(json),
            Body::Multipart(form) => builder.multipart(form()),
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

    /// Sends a JSON body and ignores whatever the response contains.
    async fn send_json_discard(
        &self,
        method: Method,
        path: &str,
        body: serde_json::Value,
    ) -> Result<()> {
        self.request_raw(method, path, Body::Json(body))
            .await
            .map(drop)
    }

    /// Sends a JSON request that may need MFA, returning the reply.
    async fn send_with_mfa(
        &self,
        method: Method,
        path: &str,
        body: serde_json::Value,
        mfa: Option<&str>,
    ) -> Result<serde_json::Value> {
        let proof = mfa.map_or(Proof::None, Proof::Mfa);
        let bytes = self
            .request_raw_with_mfa(method, path, Body::Json(body), proof)
            .await?;
        parse_reply(&bytes)
    }

    /// Switches to the new token in a reply (account changes replace it),
    /// returning it, or "" if there isn't one.
    fn adopt_token(&self, reply: &serde_json::Value) -> String {
        let token = reply["token"].as_str().unwrap_or_default().to_owned();
        if !token.is_empty() {
            self.set_token(token.clone());
        }
        token
    }

    // Server settings, as the web client's Server Settings pages send them.
}

/// Parses a reply body; an empty one reads as JSON null.
fn parse_reply<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let bytes = if bytes.is_empty() {
        &b"null"[..]
    } else {
        bytes
    };
    Ok(serde_json::from_slice(bytes)?)
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(500 * 2u64.pow(attempt - 1))
}

/// Percent-encodes a path segment (needed for unicode reaction emoji).
fn encode_path(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len() * 3);
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RateLimitBody {
    retry_after: Option<f64>,
    global: bool,
}

/// What a 429 response asks of us.
struct RateLimit {
    retry_after: Duration,
    global: bool,
}

impl RateLimit {
    /// Discord's 429s carry a JSON body; Cloudflare's have only the
    /// `Retry-After` header and are treated as global.
    fn parse(bytes: &[u8], retry_after_header: Option<f64>) -> Self {
        let body: Option<RateLimitBody> = serde_json::from_slice(bytes).ok();
        let retry_after = body
            .as_ref()
            .and_then(|body| body.retry_after)
            .and_then(ratelimit::wait)
            .or_else(|| retry_after_header.and_then(ratelimit::wait))
            .unwrap_or(UNKNOWN_RETRY_AFTER);
        Self {
            retry_after: retry_after.max(MIN_RETRY_AFTER),
            global: body.is_none_or(|body| body.global),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_waits_stay_within_bounds() {
        let wait = |header: f64| RateLimit::parse(b"", Some(header)).retry_after;
        assert_eq!(wait(2.0), Duration::from_secs(2));
        assert_eq!(wait(0.0), MIN_RETRY_AFTER);
        assert_eq!(wait(1e300), ratelimit::MAX_WAIT);
        // What isn't a length of time counts as not being told.
        for nonsense in [f64::NAN, -3.0, f64::INFINITY] {
            assert_eq!(wait(nonsense), UNKNOWN_RETRY_AFTER, "{nonsense}");
        }
    }

    #[test]
    fn a_rate_limit_body_without_a_wait_falls_back_to_the_header() {
        let limit = RateLimit::parse(br#"{"global":false}"#, Some(3.0));
        assert_eq!(limit.retry_after, Duration::from_secs(3));
        assert!(!limit.global);
    }

    #[test]
    fn an_empty_reply_reads_as_null() {
        let reply: serde_json::Value = parse_reply(b"").unwrap();
        assert_eq!(reply, serde_json::Value::Null);
    }
}

/// What a request carries to prove it may go ahead.
#[derive(Clone, Copy)]
enum Proof<'a> {
    None,
    /// A token from [`Client::finish_mfa`].
    Mfa(&'a str),
    Captcha(&'a crate::error::CaptchaAnswer),
}

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wreq::header;
use wreq::{Method, StatusCode};

use crate::Snowflake;
use crate::error::{ApiErrorBody, Error, Result};
use crate::http;
use crate::models::*;
use crate::properties::{self, ClientProperties};
use crate::ratelimit::{self, RateLimiter, route_key};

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
        let bytes = if bytes.is_empty() {
            &b"null"[..]
        } else {
            &bytes
        };
        Ok(serde_json::from_slice(bytes)?)
    }

    async fn request_raw(&self, method: Method, path: &str, body: Body) -> Result<Vec<u8>> {
        self.request_raw_with_mfa(method, path, body, None).await
    }

    /// Sends a request, with an MFA verification token from
    /// [`Self::finish_mfa`] if one is given.
    async fn request_raw_with_mfa(
        &self,
        method: Method,
        path: &str,
        body: Body,
        mfa: Option<&str>,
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

            let mut builder = self
                .inner
                .http
                .request(method.clone(), format!("{API_BASE}{path}"))
                .header(header::AUTHORIZATION, self.token())
                .header("x-super-properties", &self.inner.super_properties);
            // Browsers only send Origin on same-origin requests that can
            // change state.
            if !matches!(method, Method::GET | Method::HEAD) {
                builder = builder.header(header::ORIGIN, "https://discord.com");
            }
            if let Some(mfa) = mfa {
                builder = builder.header("x-discord-mfa-authorization", mfa);
            }
            builder = match &body {
                Body::None => builder,
                Body::Json(json) => builder.json(json),
                Body::Multipart(form) => builder.multipart(form()),
            };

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
                return Err(match crate::error::MfaChallenge::parse(&bytes) {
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

    // --- Users -------------------------------------------------------------

    pub async fn current_user(&self) -> Result<CurrentUser> {
        self.get("/users/@me").await
    }

    /// How the profile effect sold as `sku` is drawn.
    pub async fn profile_effect(&self, sku: Snowflake) -> Result<Option<ProfileEffect>> {
        let product: serde_json::Value = self.get(&format!("/collectibles-products/{sku}")).await?;
        Ok(crate::models::profile_effect_in(&product))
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

    /// A page of your saved messages, most recently saved first, starting
    /// after the `before` cursor of the page before.
    pub async fn saved_messages(&self, before: Option<&str>) -> Result<SavedPage> {
        let mut path = "/users/@me/saved-messages/bookmarks?limit=25".to_owned();
        if let Some(before) = before {
            path.push_str(&format!("&before={}", encode_path(before)));
        }
        match self.get::<serde_json::Value>(&path).await {
            Ok(body) => Ok(SavedPage::from_json(&body)),
            // Discord's answer while nothing has been saved yet.
            Err(Error::Api { status: 404, .. }) => Ok(SavedPage::default()),
            Err(err) => Err(err),
        }
    }

    /// Saves a message for later, as the message menu does.
    pub async fn save_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::PUT,
            &format!("/users/@me/saved-messages/{channel}/{message}"),
            serde_json::json!({ "source": "context_menu" }),
        )
        .await
    }

    pub async fn unsave_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/users/@me/saved-messages/{channel}/{message}"),
        )
        .await
    }

    /// Stops a DM call ringing `recipients`; declining rings yourself off.
    pub async fn stop_ringing(&self, channel: Snowflake, recipients: &[Snowflake]) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/call/stop-ringing"),
            serde_json::json!({ "recipients": recipients }),
        )
        .await
    }

    /// Trending GIF categories, each with a preview, as the GIF picker
    /// opens on.
    pub async fn gif_categories(&self) -> Result<Vec<GifCategory>> {
        let body: serde_json::Value = self
            .get(&format!(
                "/gifs/trending?locale={}&media_format={GIF_FORMAT}",
                encode_path(&crate::properties::system_locale())
            ))
            .await?;
        Ok(serde_json::from_value(body["categories"].clone()).unwrap_or_default())
    }

    /// GIFs matching `query`.
    pub async fn search_gifs(&self, query: &str) -> Result<Vec<Gif>> {
        self.get(&format!(
            "/gifs/search?q={}&media_format={GIF_FORMAT}&locale={}&limit=50",
            encode_path(query),
            encode_path(&crate::properties::system_locale())
        ))
        .await
    }

    /// What's trending, for the picker's Trending category.
    pub async fn trending_gifs(&self) -> Result<Vec<Gif>> {
        self.get(&format!(
            "/gifs/trending-gifs?media_format={GIF_FORMAT}&locale={}&limit=50",
            encode_path(&crate::properties::system_locale())
        ))
        .await
    }

    /// Tells Discord which result was picked, as the web client does.
    pub async fn gif_selected(&self, id: &str, query: &str) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            "/gifs/select",
            serde_json::json!({ "id": id, "q": query }),
        )
        .await
    }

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
            .filter_map(|r| r["guild_scheduled_event_id"].as_str()?.parse().ok())
            .map(Snowflake)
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

    /// Sets a role's or member's permission override on a channel.
    pub async fn set_overwrite(
        &self,
        channel: Snowflake,
        overwrite: &crate::models::PermissionOverwrite,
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

    /// Changes your account: `global_name`, `avatar` (a data URI) and the
    /// like. Returns your account as it now is.
    pub async fn update_me(&self, fields: serde_json::Value) -> Result<CurrentUser> {
        self.send_json(Method::PATCH, "/users/@me", fields).await
    }

    /// Changes your profile: `bio`, `pronouns` and the like.
    pub async fn update_my_profile(&self, fields: serde_json::Value) -> Result<()> {
        self.send_json_discard(Method::PATCH, "/users/@me/profile", fields)
            .await
    }

    /// Changes your password; returns the new token, which replaces the old.
    pub async fn change_password(
        &self,
        current: &str,
        new: &str,
        mfa: Option<&str>,
    ) -> Result<String> {
        let body = serde_json::json!({ "password": current, "new_password": new });
        let reply = self
            .send_with_mfa(Method::PATCH, "/users/@me", body, mfa)
            .await?;
        Ok(self.adopt_token(&reply))
    }

    /// Sends a JSON request that may need MFA, returning the reply.
    async fn send_with_mfa(
        &self,
        method: Method,
        path: &str,
        body: serde_json::Value,
        mfa: Option<&str>,
    ) -> Result<serde_json::Value> {
        let bytes = self
            .request_raw_with_mfa(method, path, Body::Json(body), mfa)
            .await?;
        if bytes.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        Ok(serde_json::from_slice(&bytes)?)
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

    /// Answers an MFA challenge with a password or code; the token it
    /// returns lets the refused request through for five minutes.
    pub async fn finish_mfa(&self, ticket: &str, method: &str, data: &str) -> Result<String> {
        let reply: serde_json::Value = self
            .send_json(
                Method::POST,
                "/mfa/finish",
                serde_json::json!({ "ticket": ticket, "mfa_type": method, "data": data }),
            )
            .await?;
        Ok(reply["token"].as_str().unwrap_or_default().to_owned())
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

    /// A page of apps from the App Directory: those matching `query`, or
    /// the most used.
    pub async fn app_directory(
        &self,
        query: &str,
        category: Option<u32>,
        page: u32,
    ) -> Result<serde_json::Value> {
        let mut path = format!(
            "/application-directory-static/search?page={page}&page_size=30&query={}",
            encode_path(query)
        );
        if let Some(category) = category {
            path.push_str(&format!("&category_id={category}"));
        }
        self.get(&path).await
    }

    /// The App Directory's categories.
    pub async fn app_directory_categories(&self) -> Result<serde_json::Value> {
        self.get("/application-directory-static/categories").await
    }

    /// The devices signed in to your account.
    pub async fn auth_sessions(&self) -> Result<Vec<serde_json::Value>> {
        let reply: serde_json::Value = self.get("/auth/sessions").await?;
        Ok(reply["user_sessions"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    /// Signs devices out, by their session ID hashes.
    pub async fn logout_sessions(&self, hashes: &[String], mfa: Option<&str>) -> Result<()> {
        self.send_with_mfa(
            Method::POST,
            "/auth/sessions/logout",
            serde_json::json!({ "session_id_hashes": hashes }),
            mfa,
        )
        .await?;
        Ok(())
    }

    /// The apps you've let into your account.
    pub async fn authorized_apps(&self) -> Result<Vec<serde_json::Value>> {
        self.get("/oauth2/tokens").await
    }

    /// Takes an app's access away.
    pub async fn deauthorize_app(&self, token: &str) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!("/oauth2/tokens/{}", encode_path(token)),
        )
        .await
    }

    /// Texts a two-factor code to your phone for an MFA challenge's
    /// `ticket`; returns the number it went to, mostly hidden.
    pub async fn send_mfa_sms(&self, ticket: &str) -> Result<String> {
        let reply: serde_json::Value = self
            .send_json(
                Method::POST,
                "/auth/mfa/sms/send",
                serde_json::json!({ "ticket": ticket }),
            )
            .await?;
        Ok(reply["phone"].as_str().unwrap_or_default().to_owned())
    }

    /// Turns texted codes on or off as a backup to the authenticator app.
    /// They need two-factor on and a verified phone number.
    pub async fn set_sms_mfa(
        &self,
        enabled: bool,
        password: &str,
        mfa: Option<&str>,
    ) -> Result<()> {
        let path = if enabled {
            "/users/@me/mfa/sms/enable"
        } else {
            "/users/@me/mfa/sms/disable"
        };
        self.send_with_mfa(
            Method::POST,
            path,
            serde_json::json!({ "password": password }),
            mfa,
        )
        .await?;
        Ok(())
    }

    /// The security keys that can confirm it's you.
    pub async fn security_keys(&self) -> Result<Vec<SecurityKey>> {
        self.get("/users/@me/mfa/webauthn/credentials").await
    }

    pub async fn remove_security_key(&self, id: &str, mfa: Option<&str>) -> Result<()> {
        self.send_with_mfa(
            Method::DELETE,
            &format!("/users/@me/mfa/webauthn/credentials/{}", encode_path(id)),
            serde_json::json!({}),
            mfa,
        )
        .await?;
        Ok(())
    }

    /// Emails a code to your current address, the first step of changing it.
    pub async fn send_email_code(&self) -> Result<()> {
        self.send_empty(Method::PUT, "/users/@me/email").await
    }

    /// Checks the emailed code; returns the token that allows the change.
    pub async fn verify_email_code(&self, code: &str) -> Result<String> {
        let reply: serde_json::Value = self
            .send_json(
                Method::POST,
                "/users/@me/email/verify-code",
                serde_json::json!({ "code": code }),
            )
            .await?;
        Ok(reply["token"].as_str().unwrap_or_default().to_owned())
    }

    /// Changes your email; returns the new auth token, if any.
    pub async fn change_email(
        &self,
        email: &str,
        email_token: &str,
        password: &str,
        mfa: Option<&str>,
    ) -> Result<String> {
        let body = serde_json::json!({
            "email": email,
            "email_token": email_token,
            "password": password,
        });
        let reply = self
            .send_with_mfa(Method::PATCH, "/users/@me", body, mfa)
            .await?;
        Ok(self.adopt_token(&reply))
    }

    /// Turns on two-factor with an authenticator app's `secret`, checked
    /// with a `code` from it. Returns the backup codes.
    pub async fn enable_totp(
        &self,
        secret: &str,
        code: &str,
        mfa: Option<&str>,
    ) -> Result<Vec<String>> {
        let body = serde_json::json!({ "secret": secret, "code": code });
        let reply = self
            .send_with_mfa(Method::POST, "/users/@me/mfa/totp/enable", body, mfa)
            .await?;
        self.adopt_token(&reply);
        Ok(reply["backup_codes"]
            .as_array()
            .map(|codes| {
                codes
                    .iter()
                    .filter_map(|c| Some(c["code"].as_str()?.to_owned()))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Turns two-factor off.
    pub async fn disable_totp(&self, mfa: Option<&str>) -> Result<()> {
        let reply = self
            .send_with_mfa(
                Method::POST,
                "/users/@me/mfa/totp/disable",
                serde_json::json!({}),
                mfa,
            )
            .await?;
        self.adopt_token(&reply);
        Ok(())
    }

    /// Your linked accounts: Steam, Spotify, GitHub and the like.
    pub async fn connections(&self) -> Result<Vec<serde_json::Value>> {
        self.get("/users/@me/connections").await
    }

    pub async fn remove_connection(&self, kind: &str, id: &str) -> Result<()> {
        self.send_empty(
            Method::DELETE,
            &format!(
                "/users/@me/connections/{}/{}",
                encode_path(kind),
                encode_path(id)
            ),
        )
        .await
    }

    /// The page to link a `kind` account on, which happens in a browser.
    pub async fn connection_authorize_url(&self, kind: &str) -> Result<String> {
        let body: serde_json::Value = self
            .get(&format!("/connections/{}/authorize", encode_path(kind)))
            .await?;
        Ok(body["url"].as_str().unwrap_or_default().to_owned())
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

    /// Updates the preloaded settings proto with a partial, base64 message.
    pub async fn patch_settings_proto(&self, settings: String) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            "/users/@me/settings-proto/1",
            serde_json::json!({ "settings": settings }),
        )
        .await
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

    pub async fn logout(&self) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            "/auth/logout",
            serde_json::json!({ "provider": null, "voip_provider": null }),
        )
        .await
    }

    /// Previews an invite: its server or group, and member counts.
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

    /// The activities that can be started in `guild`'s voice channels, or
    /// in calls.
    pub async fn activity_shelf(&self, guild: Option<Snowflake>) -> Result<ActivityShelf> {
        match guild {
            Some(guild) => {
                self.get(&format!("/activities/shelf?guild_id={guild}"))
                    .await
            }
            None => self.get("/activities/shelf").await,
        }
    }

    /// Starts an activity in a voice channel, or joins the one running.
    pub async fn launch_activity(
        &self,
        channel: Snowflake,
        application: Snowflake,
        session_id: &str,
        guild: Option<Snowflake>,
    ) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/activities/{channel}/{application}"),
            serde_json::json!({ "session_id": session_id, "guild_id": guild }),
        )
        .await
    }

    /// Leaves an activity you joined.
    pub async fn leave_activity(
        &self,
        application: Snowflake,
        location: &str,
        instance: &str,
        session_id: &str,
    ) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!(
                "/applications/{application}/activities/{}/instances/{}/leave",
                encode_path(location),
                encode_path(instance)
            ),
            serde_json::json!({ "session_id": session_id }),
        )
        .await
    }

    /// What adding an app with `scopes` would do, and for a server
    /// install (`integration_type` 0), the servers you could add it to.
    pub async fn preview_install(
        &self,
        application: Snowflake,
        scopes: &[String],
        integration_type: u8,
    ) -> Result<serde_json::Value> {
        self.get(&format!(
            "/oauth2/authorize?client_id={application}&scope={}&integration_type={integration_type}",
            encode_path(&scopes.join(" "))
        ))
        .await
    }

    /// Adds an app: to `guild` with `permissions` for its bot, or to your
    /// account when `guild` is None.
    pub async fn install_app(
        &self,
        application: Snowflake,
        scopes: &[String],
        guild: Option<Snowflake>,
        permissions: &str,
        mfa: Option<&str>,
    ) -> Result<()> {
        let integration_type = u8::from(guild.is_none());
        let mut body = serde_json::json!({
            "authorize": true,
            "integration_type": integration_type,
            "permissions": permissions,
        });
        if let Some(guild) = guild {
            body["guild_id"] = guild.to_string().into();
        }
        self.send_with_mfa(
            Method::POST,
            &format!(
                "/oauth2/authorize?client_id={application}&scope={}",
                encode_path(&scopes.join(" "))
            ),
            body,
            mfa,
        )
        .await
        .map(drop)
    }

    /// Grants an application the `scopes` you agreed to; returns the URL
    /// Discord redirects to, which carries the authorization code.
    pub async fn oauth2_authorize(
        &self,
        application: Snowflake,
        args: &serde_json::Value,
        scopes: &[String],
        location: serde_json::Value,
    ) -> Result<String> {
        let mut query = format!(
            "client_id={application}&response_type={}&scope={}",
            encode_path(args["response_type"].as_str().unwrap_or("code")),
            encode_path(&scopes.join(" "))
        );
        for key in ["state", "code_challenge", "code_challenge_method", "nonce"] {
            if let Some(value) = args[key].as_str() {
                query.push_str(&format!("&{key}={}", encode_path(value)));
            }
        }
        let reply: serde_json::Value = self
            .send_json(
                Method::POST,
                &format!("/oauth2/authorize?{query}"),
                serde_json::json!({
                    "authorize": true,
                    "permissions": "0",
                    "location_context": location,
                }),
            )
            .await?;
        Ok(reply["location"].as_str().unwrap_or_default().to_owned())
    }

    /// What an OAuth2 access token is for: its application, user, scopes
    /// and expiry.
    pub async fn oauth2_me(&self, access_token: &str) -> Result<serde_json::Value> {
        let response = self
            .inner
            .http
            .get(format!("{API_BASE}/oauth2/@me"))
            .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
            .send()
            .await?;
        // A refused token is the activity's, not ours, so it's an ordinary
        // error rather than `Unauthorized` (which logs you out).
        let status = response.status();
        let bytes = response.bytes().await?;
        if !status.is_success() {
            return Err(Error::Api {
                status: status.as_u16(),
                body: serde_json::from_slice(&bytes).unwrap_or_default(),
            });
        }
        Ok(serde_json::from_slice(&bytes)?)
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

    pub async fn invite(&self, code: &str) -> Result<Invite> {
        self.get(&format!(
            "/invites/{code}?with_counts=true&with_expiration=true"
        ))
        .await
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
            let mut form = wreq::multipart::Form::new().text(
                "payload_json",
                serde_json::to_string(&*message).expect("message serializes"),
            );
            for (index, file) in message.files.iter().enumerate() {
                let mut part = wreq::multipart::Part::stream(file.data.clone())
                    .file_name(file.filename.clone());
                if let Some(mime) = file.content_type {
                    part = part.mime_str(mime).expect("content types are valid");
                }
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

    /// A slash command index: `/guilds/{id}`, `/channels/{id}` (DMs) or
    /// `/users/@me` followed by `/application-command-index`. Null while
    /// Discord is still building it (a 202); ask again shortly.
    pub async fn command_index(&self, scope: &str) -> Result<serde_json::Value> {
        self.get(&format!("{scope}/application-command-index"))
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

    /// An app's public name, as its activities are labelled.
    pub async fn application_name(&self, application: Snowflake) -> Result<String> {
        let info: serde_json::Value = self
            .get(&format!("/applications/{application}/rpc"))
            .await?;
        Ok(info["name"].as_str().unwrap_or_default().to_owned())
    }

    /// Discord's built-in soundboard sounds.
    pub async fn default_sounds(&self) -> Result<Vec<crate::models::SoundboardSound>> {
        self.get("/soundboard-default-sounds").await
    }

    /// Plays `sound` to everyone in the call in `channel`.
    pub async fn send_sound(
        &self,
        channel: Snowflake,
        sound: &crate::models::SoundboardSound,
    ) -> Result<()> {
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

    /// Sends an interaction built by [`crate::interactions`]. Discord
    /// answers on the gateway with INTERACTION_SUCCESS or _FAILURE.
    pub async fn interact(&self, body: serde_json::Value) -> Result<()> {
        self.send_json_discard(Method::POST, "/interactions", body)
            .await
    }

    /// Votes for `answers` on a message's poll; an empty list takes the
    /// vote back. The web client sends answer IDs as strings.
    pub async fn vote_poll(
        &self,
        channel: Snowflake,
        message: Snowflake,
        answers: &[u64],
    ) -> Result<()> {
        let answer_ids: Vec<String> = answers.iter().map(u64::to_string).collect();
        self.send_json_discard(
            Method::PUT,
            &format!("/channels/{channel}/polls/{message}/answers/@me"),
            serde_json::json!({ "answer_ids": answer_ids }),
        )
        .await
    }

    pub async fn add_reaction(
        &self,
        channel: Snowflake,
        message: Snowflake,
        emoji: &PartialEmoji,
        burst: bool,
    ) -> Result<()> {
        let path = format!(
            "/channels/{channel}/messages/{message}/reactions/{}/@me?location=Message&type={}",
            encode_path(&emoji.reaction_key()),
            u8::from(burst)
        );
        self.send_empty(Method::PUT, &path).await
    }

    pub async fn remove_reaction(
        &self,
        channel: Snowflake,
        message: Snowflake,
        emoji: &PartialEmoji,
        burst: bool,
    ) -> Result<()> {
        let path = format!(
            "/channels/{channel}/messages/{message}/reactions/{}/{}/@me?location=Message",
            encode_path(&emoji.reaction_key()),
            u8::from(burst)
        );
        self.send_empty(Method::DELETE, &path).await
    }

    /// Who reacted to a message with `emoji` (the first 100), as a super
    /// reaction if `burst`.
    pub async fn reactors(
        &self,
        channel: Snowflake,
        message: Snowflake,
        emoji: &PartialEmoji,
        burst: bool,
    ) -> Result<Vec<User>> {
        self.get(&format!(
            "/channels/{channel}/messages/{message}/reactions/{}?limit=100&type={}",
            encode_path(&emoji.reaction_key()),
            u8::from(burst)
        ))
        .await
    }

    /// Publishes a message in an announcement channel to the servers
    /// following it.
    pub async fn crosspost(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/messages/{message}/crosspost"),
            serde_json::json!({}),
        )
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

    pub async fn trigger_typing(&self, channel: Snowflake) -> Result<()> {
        self.send_empty(Method::POST, &format!("/channels/{channel}/typing"))
            .await
    }

    /// Marks a channel as read up to `message`.
    pub async fn ack_message(&self, channel: Snowflake, message: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/messages/{message}/ack"),
            serde_json::json!({ "token": null }),
        )
        .await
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
        self.send_json_discard(
            Method::POST,
            "/read-states/ack-bulk",
            serde_json::json!({ "read_states": read_states }),
        )
        .await
    }

    /// Moves the read marker back so `message` and later are unread.
    pub async fn mark_unread(
        &self,
        channel: Snowflake,
        before: Snowflake,
        mention_count: u32,
    ) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/messages/{before}/ack"),
            serde_json::json!({ "manual": true, "mention_count": mention_count }),
        )
        .await
    }

    /// Patches the user's notification settings for a guild (`None` for DMs).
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

    // Server settings, as the web client's Server Settings pages send them.

    /// Changes server fields: `name`, `icon` (a data URI) and the like.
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

    pub async fn update_guild(&self, guild: Snowflake, fields: serde_json::Value) -> Result<()> {
        self.send_json_discard(Method::PATCH, &format!("/guilds/{guild}"), fields)
            .await
    }

    /// Creates a role named "new role" with no colour and no permissions,
    /// as Discord's "Create Role" does.
    pub async fn create_role(&self, guild: Snowflake) -> Result<crate::models::Role> {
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

    pub async fn rename_emoji(&self, guild: Snowflake, emoji: Snowflake, name: &str) -> Result<()> {
        self.send_json_discard(
            Method::PATCH,
            &format!("/guilds/{guild}/emojis/{emoji}"),
            serde_json::json!({ "name": name }),
        )
        .await
    }

    pub async fn delete_emoji(&self, guild: Snowflake, emoji: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/guilds/{guild}/emojis/{emoji}"))
            .await
    }

    pub async fn guild_invites(&self, guild: Snowflake) -> Result<Vec<crate::models::Invite>> {
        self.get(&format!("/guilds/{guild}/invites")).await
    }

    /// An invite to `channel` lasting a week with unlimited uses, the
    /// "Invite People" default.
    pub async fn create_invite(&self, channel: Snowflake) -> Result<crate::models::Invite> {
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

    pub async fn guild_bans(&self, guild: Snowflake) -> Result<Vec<crate::models::GuildBan>> {
        self.get(&format!("/guilds/{guild}/bans?limit=1000")).await
    }

    pub async fn unban(&self, guild: Snowflake, user: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/guilds/{guild}/bans/{user}"))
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

    /// Closes a one-to-one DM; reopening it later keeps its history. On a
    /// server channel the same request deletes it, so callers must only
    /// pass DMs.
    pub async fn close_dm(&self, channel: Snowflake) -> Result<()> {
        self.send_empty(Method::DELETE, &format!("/channels/{channel}?silent=false"))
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

    /// Rings the other members of a DM or group DM.
    pub async fn ring(&self, channel: Snowflake) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            &format!("/channels/{channel}/call/ring"),
            serde_json::json!({ "recipients": null }),
        )
        .await
    }

    // --- Channels ----------------------------------------------------------

    pub async fn channel(&self, channel: Snowflake) -> Result<Channel> {
        self.get(&format!("/channels/{channel}")).await
    }

    pub async fn guilds(&self) -> Result<Vec<PartialGuild>> {
        self.get("/users/@me/guilds?with_counts=true").await
    }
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll: Option<serde_json::Value>,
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

    /// Gives the file attached last its alt text.
    pub fn described(mut self, description: &str) -> Self {
        if let Some(meta) = self.attachments.last_mut()
            && !description.trim().is_empty()
        {
            meta.description = Some(description.trim().to_owned());
        }
        self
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
            ..Default::default()
        });
        self.files.push(UploadFile {
            filename,
            data: data.into(),
            content_type: None,
        });
        self
    }

    /// A poll, as the web client makes one: an empty message with the
    /// question, text answers, how many hours it runs, and whether more
    /// than one answer may be picked.
    pub fn poll(question: &str, answers: &[String], hours: u32, multiselect: bool) -> Self {
        let answers: Vec<serde_json::Value> = answers
            .iter()
            .map(|text| serde_json::json!({ "poll_media": { "text": text.trim() } }))
            .collect();
        Self {
            nonce: Some(Snowflake::nonce().to_string()),
            poll: Some(serde_json::json!({
                "question": { "text": question.trim() },
                "answers": answers,
                "allow_multiselect": multiselect,
                "duration": hours,
                "layout_type": 1,
            })),
            ..Default::default()
        }
    }

    /// Forwards `message` from `channel` (in `guild`, if any), as the web
    /// client does: an empty message referring to it.
    pub fn forward(guild: Option<Snowflake>, channel: Snowflake, message: Snowflake) -> Self {
        Self {
            nonce: Some(Snowflake::nonce().to_string()),
            message_reference: Some(MessageReference {
                kind: MessageReference::KIND_FORWARD,
                message_id: Some(message),
                channel_id: Some(channel),
                guild_id: guild,
                fail_if_not_exists: None,
            }),
            ..Default::default()
        }
    }

    /// A voice message: an Ogg Opus clip with its length and waveform
    /// (levels 0-255), as the web client sends one.
    pub fn voice_message(ogg: Vec<u8>, duration_secs: f64, waveform: &[u8]) -> Self {
        use base64::Engine as _;
        let filename = "voice-message.ogg".to_owned();
        Self {
            content: String::new(),
            nonce: Some(Snowflake::nonce().to_string()),
            flags: crate::models::Message::FLAG_IS_VOICE_MESSAGE,
            attachments: vec![AttachmentMeta {
                id: 0,
                filename: filename.clone(),
                duration_secs: Some(duration_secs),
                waveform: Some(base64::engine::general_purpose::STANDARD.encode(waveform)),
                description: None,
            }],
            files: vec![UploadFile {
                filename,
                data: ogg.into(),
                content_type: Some("audio/ogg"),
            }],
            ..Default::default()
        }
    }
}

/// The format GIF results come in: small animated WebP, as the web client
/// asks for where it can play them.
const GIF_FORMAT: &str = "tinywebp";

/// A GIF from Discord's GIF search. Sending one sends its page link.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Gif {
    pub id: String,
    /// The page to send; Discord embeds it as the GIF.
    pub url: String,
    /// The animation to show in the picker.
    pub src: String,
    pub width: u32,
    pub height: u32,
}

/// A trending search term and a GIF to show for it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GifCategory {
    pub name: String,
    pub src: String,
}

/// A page of saved messages.
#[derive(Debug, Clone, Default)]
pub struct SavedPage {
    /// The saved messages Discord still has; deleted ones are left out.
    pub messages: Vec<Message>,
    /// Every saved message's channel and ID, deleted ones included.
    pub saved: Vec<(Snowflake, Snowflake)>,
    /// Where the next page starts.
    pub next_before: Option<String>,
    pub has_more: bool,
}

impl SavedPage {
    fn from_json(body: &serde_json::Value) -> Self {
        let results = body["results"].as_array().map_or(&[][..], Vec::as_slice);
        Self {
            messages: results
                .iter()
                .filter_map(|r| serde_json::from_value(r["message"].clone()).ok())
                .collect(),
            saved: results.iter().filter_map(saved_ids).collect(),
            next_before: results
                .last()
                .and_then(|r| r["save_data"]["saved_at"].as_str())
                .map(str::to_owned),
            has_more: body["has_more"].as_bool().unwrap_or(false),
        }
    }
}

/// The channel and message a saved-message payload refers to, wherever
/// the payload keeps them.
pub fn saved_ids(value: &serde_json::Value) -> Option<(Snowflake, Snowflake)> {
    [
        value,
        &value["save_data"],
        &value["saved_message"],
        &value["saved_message"]["save_data"],
    ]
    .into_iter()
    .find_map(|v| {
        let id = |key: &str| v[key].as_str()?.parse::<u64>().ok().map(Snowflake);
        Some((id("channel_id")?, id("message_id")?))
    })
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AllowedMentions {
    pub parse: Vec<String>,
    pub replied_user: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AttachmentMeta {
    pub id: u32,
    pub filename: String,
    /// Alt text: what the picture shows, for those who can't see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waveform: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UploadFile {
    pub filename: String,
    /// Shared, since the upload is built again for each attempt.
    pub data: bytes::Bytes,
    /// Sent as the part's type; otherwise Discord goes by the extension.
    pub content_type: Option<&'static str>,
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
        assert!(json["attachments"][0].get("description").is_none());
        assert!(json.get("files").is_none());

        let msg = CreateMessage::text("hi")
            .attach("cat.png".into(), vec![1], false)
            .described("  a cat asleep ");
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["attachments"][0]["description"], "a cat asleep");
    }

    #[test]
    fn an_attached_file_is_shared_rather_than_copied() {
        let data = vec![1, 2, 3];
        let start = data.as_ptr();
        let msg = CreateMessage::text("hi").attach("a.png".into(), data, false);
        assert_eq!(msg.files[0].data.clone().as_ptr(), start);
    }

    #[test]
    fn gif_results_parse_into_links_and_previews() {
        let gifs: Vec<Gif> = serde_json::from_value(serde_json::json!([{
            "id": "abc", "title": "crab", "url": "https://klipy.com/gifs/crab",
            "src": "https://static.klipy.com/crab.webp", "gif_src": "https://x/crab.gif",
            "width": 220, "height": 124, "preview": "https://x/p.png"
        }]))
        .unwrap();
        assert_eq!(
            (gifs[0].url.as_str(), gifs[0].src.as_str(), gifs[0].height),
            (
                "https://klipy.com/gifs/crab",
                "https://static.klipy.com/crab.webp",
                124
            )
        );
    }

    #[test]
    fn saved_pages_keep_ids_and_the_next_cursor() {
        let page = SavedPage::from_json(&serde_json::json!({
            "results": [
                { "message": null,
                  "save_data": { "channel_id": "1", "message_id": "2", "saved_at": "t1" } },
                { "message": null,
                  "save_data": { "channel_id": "3", "message_id": "4", "saved_at": "t2" } },
            ],
            "has_more": true,
        }));
        assert_eq!(
            (page.saved, page.next_before, page.has_more),
            (
                vec![(Snowflake(1), Snowflake(2)), (Snowflake(3), Snowflake(4))],
                Some("t2".to_owned()),
                true
            )
        );
    }

    #[test]
    fn polls_send_their_question_answers_and_duration() {
        let msg = CreateMessage::poll(" Lunch? ", &["Tacos".into(), "Crab".into()], 24, false);
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            (json["content"].clone(), json["poll"].clone()),
            (
                serde_json::json!(""),
                serde_json::json!({
                    "question": { "text": "Lunch?" },
                    "answers": [
                        { "poll_media": { "text": "Tacos" } },
                        { "poll_media": { "text": "Crab" } },
                    ],
                    "allow_multiselect": false,
                    "duration": 24,
                    "layout_type": 1,
                })
            )
        );
    }

    #[test]
    fn forwards_refer_to_the_original_message() {
        let msg = CreateMessage::forward(None, Snowflake(2), Snowflake(3));
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            (json["content"].clone(), json["message_reference"].clone()),
            (
                serde_json::json!(""),
                serde_json::json!({ "type": 1, "message_id": "3", "channel_id": "2" })
            )
        );
    }

    #[test]
    fn voice_messages_carry_their_length_and_waveform() {
        let msg = CreateMessage::voice_message(vec![1], 2.5, &[0, 255]);
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            (
                json["flags"].clone(),
                json["attachments"][0].clone(),
                msg.files[0].content_type
            ),
            (
                serde_json::json!(8192),
                serde_json::json!({
                    "id": 0,
                    "filename": "voice-message.ogg",
                    "duration_secs": 2.5,
                    "waveform": "AP8=",
                }),
                Some("audio/ogg")
            )
        );
    }
}

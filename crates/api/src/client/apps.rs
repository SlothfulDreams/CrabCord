//! Apps: commands and interactions, Rich Presence assets, activities,
//! installing and OAuth2, and the App Directory.

use serde::Deserialize;
use wreq::Method;
use wreq::header;

use super::{API_BASE, Client, encode_path};
use crate::Snowflake;
use crate::error::{Error, Result};
use crate::models::*;

impl Client {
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

    /// A slash command index: `/guilds/{id}`, `/channels/{id}` (DMs) or
    /// `/users/@me` followed by `/application-command-index`. Null while
    /// Discord is still building it (a 202); ask again shortly.
    pub async fn command_index(&self, scope: &str) -> Result<serde_json::Value> {
        self.get(&format!("{scope}/application-command-index"))
            .await
    }

    /// An app's public name, as its activities are labelled.
    pub async fn application_name(&self, application: Snowflake) -> Result<String> {
        let info: serde_json::Value = self
            .get(&format!("/applications/{application}/rpc"))
            .await?;
        Ok(info["name"].as_str().unwrap_or_default().to_owned())
    }

    /// Sends an interaction built by [`crate::interactions`]. Discord
    /// answers on the gateway with INTERACTION_SUCCESS or _FAILURE.
    pub async fn interact(&self, body: serde_json::Value) -> Result<()> {
        self.send_json_discard(Method::POST, "/interactions", body)
            .await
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

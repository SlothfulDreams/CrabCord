//! Your own account: profile, password, email, two-factor, signed-in
//! devices, authorized apps and connections.

use wreq::Method;

use super::{Client, encode_path};
use crate::error::Result;
use crate::models::*;

impl Client {
    pub async fn current_user(&self) -> Result<CurrentUser> {
        self.get("/users/@me").await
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
            .into_iter()
            .flatten()
            .filter_map(|c| Some(c["code"].as_str()?.to_owned()))
            .collect())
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

    /// A short-lived token for your linked Spotify account (its connection
    /// `id`), to control your playback with.
    pub async fn spotify_token(&self, id: &str) -> Result<String> {
        let body: serde_json::Value = self
            .get(&format!(
                "/users/@me/connections/spotify/{}/access-token",
                encode_path(id)
            ))
            .await?;
        Ok(body["access_token"].as_str().unwrap_or_default().to_owned())
    }

    /// The page to link a `kind` account on, which happens in a browser.
    pub async fn connection_authorize_url(&self, kind: &str) -> Result<String> {
        let body: serde_json::Value = self
            .get(&format!("/connections/{}/authorize", encode_path(kind)))
            .await?;
        Ok(body["url"].as_str().unwrap_or_default().to_owned())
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

    /// Your frecency settings (the second settings proto, base64): the
    /// emoji, stickers and GIFs you use and favourite.
    pub async fn frecency_settings(&self) -> Result<String> {
        let body: serde_json::Value = self.get("/users/@me/settings-proto/2").await?;
        Ok(body["settings"].as_str().unwrap_or_default().to_owned())
    }

    pub async fn logout(&self) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            "/auth/logout",
            serde_json::json!({ "provider": null, "voip_provider": null }),
        )
        .await
    }
}

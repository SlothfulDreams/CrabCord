//! Client identification ("super properties").
//!
//! CrabCord presents itself as the Discord web client running in Chrome, the
//! same identity the login webview uses, so the session looks consistent from
//! the token's creation onward.

use base64::Engine as _;
use serde::Serialize;

/// Chrome major version advertised in the user agent.
pub const CHROME_MAJOR: u32 = 156;

/// Used when the build number cannot be scraped from the web app.
pub const FALLBACK_BUILD_NUMBER: u32 = 657_850;

#[derive(Debug, Clone, Serialize)]
pub struct ClientProperties {
    pub os: &'static str,
    pub browser: &'static str,
    pub device: &'static str,
    pub system_locale: String,
    pub has_client_mods: bool,
    pub browser_user_agent: String,
    pub browser_version: String,
    pub os_version: &'static str,
    pub referrer: &'static str,
    pub referring_domain: &'static str,
    pub referrer_current: &'static str,
    pub referring_domain_current: &'static str,
    pub release_channel: &'static str,
    pub client_build_number: u32,
    pub client_event_source: Option<()>,
    pub client_launch_id: String,
    pub launch_signature: String,
    pub client_heartbeat_session_id: String,
}

impl ClientProperties {
    pub fn new(build_number: u32) -> Self {
        let os = if cfg!(target_os = "windows") {
            "Windows"
        } else if cfg!(target_os = "macos") {
            "Mac OS X"
        } else {
            "Linux"
        };
        Self {
            os,
            browser: "Chrome",
            device: "",
            system_locale: system_locale(),
            has_client_mods: false,
            browser_user_agent: user_agent(),
            browser_version: format!("{CHROME_MAJOR}.0.0.0"),
            os_version: if cfg!(target_os = "windows") {
                "10"
            } else {
                ""
            },
            referrer: "",
            referring_domain: "",
            referrer_current: "",
            referring_domain_current: "",
            release_channel: "stable",
            client_build_number: build_number,
            client_event_source: None,
            client_launch_id: uuid::Uuid::new_v4().to_string(),
            launch_signature: uuid::Uuid::new_v4().to_string(),
            client_heartbeat_session_id: uuid::Uuid::new_v4().to_string(),
        }
    }

    /// The value of the `X-Super-Properties` header.
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).expect("client properties serialize");
        base64::engine::general_purpose::STANDARD.encode(json)
    }
}

/// The Chrome user agent for the current platform.
pub fn user_agent() -> String {
    let platform = if cfg!(target_os = "windows") {
        "Windows NT 10.0; Win64; x64"
    } else if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else {
        "X11; Linux x86_64"
    };
    format!(
        "Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_MAJOR}.0.0.0 Safari/537.36"
    )
}

pub fn system_locale() -> String {
    sys_locale::get_locale().unwrap_or_else(|| "en-US".to_owned())
}

/// Reads the current web client build number from the login page, which
/// embeds it as `"BUILD_NUMBER":"<digits>"`.
pub async fn fetch_build_number(http: &reqwest::Client) -> Option<u32> {
    let html = http
        .get("https://discord.com/login")
        .header(reqwest::header::USER_AGENT, user_agent())
        .send()
        .await
        .ok()?
        .text()
        .await
        .ok()?;
    parse_build_number(&html)
}

fn parse_build_number(html: &str) -> Option<u32> {
    let start = html.find("\"BUILD_NUMBER\"")? + "\"BUILD_NUMBER\"".len();
    let digits: String = html[start..]
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_build_number() {
        let html = r#"window.GLOBAL_ENV = {"API_VERSION":9,"BUILD_NUMBER":"657850","X":1}"#;
        assert_eq!(parse_build_number(html), Some(657850));
        assert_eq!(parse_build_number("nothing"), None);
    }

    #[test]
    fn encodes_base64_json() {
        let props = ClientProperties::new(1);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(props.encode())
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(value["client_build_number"], 1);
        assert_eq!(value["browser"], "Chrome");
    }
}

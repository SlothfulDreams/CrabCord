//! Client identification ("super properties").
//!
//! CrabCord presents itself as the Discord web client running in Chrome, the
//! same identity the login webview uses, so the session looks consistent from
//! the token's creation onward.

use base64::Engine as _;
use serde::Serialize;

/// A known Chrome stable release: its major version and release date. The
/// date is checked at compile time.
const CHROME_ANCHOR: (u32, chrono::NaiveDate) = (
    142,
    match chrono::NaiveDate::from_ymd_opt(2025, 10, 28) {
        Some(date) => date,
        None => panic!("invalid Chrome anchor date"),
    },
);

/// Chrome ships a new major version every four weeks.
const CHROME_CADENCE_DAYS: i64 = 28;

/// Bits of the launch signature that the official client sets when it
/// detects a client mod (BetterDiscord, Vencord, ...). They must be clear.
const LAUNCH_SIGNATURE_MOD_BITS: u128 =
    0b00000000100000000001000000010000000010000001000000001000000000000010000010000001000000000100000000000001000000000000100000000000;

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
            browser_version: format!("{}.0.0.0", chrome_major()),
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
            launch_signature: launch_signature(),
            client_heartbeat_session_id: uuid::Uuid::new_v4().to_string(),
        }
    }

    /// The value of the `X-Super-Properties` header.
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).expect("client properties serialize");
        base64::engine::general_purpose::STANDARD.encode(json)
    }
}

/// A random UUID with the client-mod bits cleared, like an unmodified
/// official client generates.
fn launch_signature() -> String {
    let random = uuid::Uuid::new_v4().as_u128();
    uuid::Uuid::from_u128(random & !LAUNCH_SIGNATURE_MOD_BITS).to_string()
}

/// The current Chrome stable major version, estimated from the release
/// cadence so the user agent doesn't go stale. It lags one version behind
/// because stable rollouts are staged, so a version that may not have
/// reached users yet is never claimed.
pub fn chrome_major() -> u32 {
    chrome_major_on(chrono::Utc::now().date_naive())
}

fn chrome_major_on(today: chrono::NaiveDate) -> u32 {
    let (major, anchor) = CHROME_ANCHOR;
    let releases = (today - anchor).num_days().max(0) / CHROME_CADENCE_DAYS;
    (major + releases as u32).saturating_sub(1).max(major)
}

/// The `Accept-Language` header Chrome sends for `locale`.
pub fn accept_language(locale: &str) -> String {
    match locale.split_once('-') {
        Some((language, _)) => format!("{locale},{language};q=0.9"),
        None => locale.to_owned(),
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
        "Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36",
        chrome_major()
    )
}

pub fn system_locale() -> String {
    sys_locale::get_locale().unwrap_or_else(|| "en-US".to_owned())
}

/// Reads the current web client build number from the login page, which
/// embeds it as `"BUILD_NUMBER":"<digits>"`.
pub async fn fetch_build_number(http: &wreq::Client) -> Option<u32> {
    let (headers, order) = crate::http::navigation_headers();
    let html = http
        .get("https://discord.com/login")
        .default_headers(false)
        .headers(headers)
        .orig_headers(order)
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
    fn launch_signature_has_no_mod_bits() {
        for _ in 0..100 {
            let signature: uuid::Uuid = launch_signature().parse().unwrap();
            assert_eq!(signature.as_u128() & LAUNCH_SIGNATURE_MOD_BITS, 0);
        }
    }

    #[test]
    fn estimates_chrome_version() {
        let date = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!(chrome_major_on(date(2025, 10, 28)), 142);
        assert_eq!(chrome_major_on(date(2025, 11, 25)), 142);
        assert_eq!(chrome_major_on(date(2025, 12, 23)), 143);
        assert_eq!(chrome_major_on(date(2026, 11, 1)), 154);
    }

    #[test]
    fn formats_accept_language() {
        assert_eq!(accept_language("en-US"), "en-US,en;q=0.9");
        assert_eq!(accept_language("fr"), "fr");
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

//! Every connection to Discord goes through here. The TLS handshake,
//! HTTP/2 settings, header set and header order all match Chrome, so the
//! traffic looks like the Discord web app running in Chrome rather than a
//! Rust program.

use std::sync::LazyLock;

use wreq::Version;
use wreq::header::{HeaderMap, HeaderName, HeaderValue, OrigHeaderMap};
use wreq_util::{Platform, Profile};

use crate::properties::{accept_language, chrome_major, system_locale, user_agent};

/// The newest Chrome transport profile available. Chrome's TLS and HTTP/2
/// settings haven't changed since version 132, so it matches the newer
/// version the headers advertise.
const TRANSPORT: Profile = Profile::Chrome149;

const ACCEPT_ENCODING: &str = "gzip, deflate, br, zstd";

/// The order Chrome sends headers in for a `fetch()` from the web app.
const API_HEADER_ORDER: &[&str] = &[
    "content-length",
    "sec-ch-ua-platform",
    "authorization",
    "x-debug-options",
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "x-discord-timezone",
    "x-super-properties",
    "x-discord-locale",
    "user-agent",
    "content-type",
    "accept",
    "origin",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-dest",
    "referer",
    "accept-encoding",
    "accept-language",
    "cookie",
    "priority",
];

/// The order Chrome sends headers in for a top-level page load.
const NAVIGATION_HEADER_ORDER: &[&str] = &[
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-platform",
    "upgrade-insecure-requests",
    "user-agent",
    "accept",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-user",
    "sec-fetch-dest",
    "accept-encoding",
    "accept-language",
    "cookie",
    "priority",
];

/// The order Chrome sends headers in for an `<img>` from another site.
const PAGE_ASSET_HEADER_ORDER: &[&str] = &[
    "sec-ch-ua-platform",
    "user-agent",
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "accept",
    "origin",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-dest",
    "referer",
    "accept-encoding",
    "accept-language",
    "priority",
];

const IMAGE_HEADER_ORDER: &[&str] = &[
    "sec-ch-ua-platform",
    "user-agent",
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "accept",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-dest",
    "referer",
    "accept-encoding",
    "accept-language",
    "priority",
];

/// Chrome's WebSocket handshake goes over HTTP/1.1, where header case shows.
const WEBSOCKET_HEADER_ORDER: &[&str] = &[
    "Host",
    "Connection",
    "Pragma",
    "Cache-Control",
    "User-Agent",
    "Upgrade",
    "Origin",
    "Sec-WebSocket-Version",
    "Accept-Encoding",
    "Accept-Language",
    "Sec-WebSocket-Key",
];

fn platform() -> Platform {
    if cfg!(target_os = "windows") {
        Platform::Windows
    } else if cfg!(target_os = "macos") {
        Platform::MacOS
    } else {
        Platform::Linux
    }
}

fn sec_ch_ua_platform() -> &'static str {
    match platform() {
        Platform::Windows => "\"Windows\"",
        Platform::MacOS => "\"macOS\"",
        _ => "\"Linux\"",
    }
}

/// The `sec-ch-ua` brand list Chrome sends for `major`, including the
/// "GREASE" brand whose spelling, version and position Chromium derives
/// from the major version.
pub fn sec_ch_ua(major: u32) -> String {
    const CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
    const VERSIONS: [&str; 3] = ["8", "99", "24"];
    const ORDERS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let seed = major as usize;
    let greased = format!(
        "\"Not{}A{}Brand\";v=\"{}\"",
        CHARS[seed % CHARS.len()],
        CHARS[(seed + 1) % CHARS.len()],
        VERSIONS[seed % VERSIONS.len()]
    );
    let brands = [
        greased,
        format!("\"Chromium\";v=\"{major}\""),
        format!("\"Google Chrome\";v=\"{major}\""),
    ];
    let mut shuffled = [const { String::new() }; 3];
    for (brand, position) in brands.into_iter().zip(ORDERS[seed % ORDERS.len()]) {
        shuffled[position] = brand;
    }
    shuffled.join(", ")
}

fn order(names: &[&'static str]) -> OrigHeaderMap {
    let mut order = OrigHeaderMap::new();
    for name in names {
        order.insert(*name);
    }
    order
}

fn insert(headers: &mut HeaderMap, name: &'static str, value: &str) {
    match HeaderValue::from_str(value) {
        Ok(value) => {
            headers.insert(HeaderName::from_static(name), value);
        }
        // Only the system locale or timezone could be unsendable; the
        // request goes without that header rather than not at all.
        Err(_) => tracing::warn!(header = name, value, "skipping unsendable header"),
    }
}

/// Client hints and user agent, sent on every request.
fn browser_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    insert(&mut headers, "sec-ch-ua", &sec_ch_ua(chrome_major()));
    insert(&mut headers, "sec-ch-ua-mobile", "?0");
    insert(&mut headers, "sec-ch-ua-platform", sec_ch_ua_platform());
    insert(&mut headers, "user-agent", &user_agent());
    insert(&mut headers, "accept-encoding", ACCEPT_ENCODING);
    insert(
        &mut headers,
        "accept-language",
        &accept_language(&system_locale()),
    );
    headers
}

/// Headers of a `fetch()` from the web app at discord.com.
fn api_headers() -> HeaderMap {
    let mut headers = browser_headers();
    insert(&mut headers, "accept", "*/*");
    insert(&mut headers, "sec-fetch-site", "same-origin");
    insert(&mut headers, "sec-fetch-mode", "cors");
    insert(&mut headers, "sec-fetch-dest", "empty");
    insert(&mut headers, "referer", "https://discord.com/channels/@me");
    insert(&mut headers, "priority", "u=1, i");
    insert(&mut headers, "x-debug-options", "bugReporterEnabled");
    insert(&mut headers, "x-discord-locale", &system_locale());
    insert(&mut headers, "x-discord-timezone", &timezone());
    headers
}

/// Headers of an `<img>` on discord.com loading from the CDN.
fn image_headers() -> HeaderMap {
    let mut headers = browser_headers();
    insert(
        &mut headers,
        "accept",
        "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
    );
    insert(&mut headers, "sec-fetch-site", "cross-site");
    insert(&mut headers, "sec-fetch-mode", "no-cors");
    insert(&mut headers, "sec-fetch-dest", "image");
    insert(&mut headers, "referer", "https://discord.com/");
    insert(&mut headers, "priority", "i");
    headers
}

/// Headers of a top-level page load typed into the address bar.
pub(crate) fn navigation_headers() -> (HeaderMap, OrigHeaderMap) {
    let mut headers = browser_headers();
    insert(&mut headers, "upgrade-insecure-requests", "1");
    insert(
        &mut headers,
        "accept",
        "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7",
    );
    insert(&mut headers, "sec-fetch-site", "none");
    insert(&mut headers, "sec-fetch-mode", "navigate");
    insert(&mut headers, "sec-fetch-user", "?1");
    insert(&mut headers, "sec-fetch-dest", "document");
    insert(&mut headers, "priority", "u=0, i");
    (headers, order(NAVIGATION_HEADER_ORDER))
}

fn timezone() -> String {
    iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_owned())
}

/// A client builder with Chrome's transport (TLS and HTTP/2) but none of
/// its default headers, which are for page loads; each request kind sets
/// its own.
fn chrome() -> wreq::ClientBuilder {
    let transport = wreq_util::Emulation::builder()
        .profile(TRANSPORT)
        .platform(platform())
        .headers(false)
        .build();
    wreq::Client::builder().emulation(transport)
}

/// A client for the REST API. It keeps cookies, like the browser would.
pub(crate) fn api_client() -> wreq::Client {
    chrome()
        .default_headers(api_headers())
        .orig_headers(order(API_HEADER_ORDER))
        .cookie_store(true)
        .build()
        .expect("http client builds")
}

/// A client for images and other media from Discord's CDN, as loaded by
/// the web app's `<img>` tags.
pub fn media_client() -> wreq::Client {
    chrome()
        .default_headers(image_headers())
        .orig_headers(order(IMAGE_HEADER_ORDER))
        .build()
        .expect("media client builds")
}

static MEDIA_CLIENT: LazyLock<wreq::Client> = LazyLock::new(media_client);

/// Downloads a file from Discord's CDN, as the web app's media requests do.
pub async fn fetch_media(url: &str) -> wreq::Result<Vec<u8>> {
    let response = MEDIA_CLIENT.get(url).send().await?.error_for_status()?;
    Ok(response.bytes().await?.into())
}

/// Downloads a file published outside Discord, following the redirects
/// to wherever it's stored.
pub async fn fetch_file(url: &str) -> wreq::Result<Vec<u8>> {
    let response = MEDIA_CLIENT
        .get(url)
        .redirect(wreq::redirect::Policy::limited(5))
        .send()
        .await?
        .error_for_status()?;
    Ok(response.bytes().await?.into())
}

/// What the web app's page loads from discord.com besides images.
#[derive(Clone, Copy)]
pub(crate) enum PageAsset {
    Stylesheet,
    Font,
}

/// Downloads one of discord.com's own stylesheets or fonts, with the
/// headers its `<link>` and `@font-face` loads carry.
pub(crate) async fn fetch_page_asset(url: &str, kind: PageAsset) -> wreq::Result<Vec<u8>> {
    let mut headers = browser_headers();
    let (accept, mode, dest) = match kind {
        PageAsset::Stylesheet => ("text/css,*/*;q=0.1", "no-cors", "style"),
        PageAsset::Font => ("*/*", "cors", "font"),
    };
    insert(&mut headers, "accept", accept);
    if matches!(kind, PageAsset::Font) {
        insert(&mut headers, "origin", "https://discord.com");
    }
    insert(&mut headers, "sec-fetch-site", "same-origin");
    insert(&mut headers, "sec-fetch-mode", mode);
    insert(&mut headers, "sec-fetch-dest", dest);
    insert(&mut headers, "referer", "https://discord.com/app");
    insert(&mut headers, "priority", "u=0");
    let response = MEDIA_CLIENT
        .get(url)
        .default_headers(false)
        .headers(headers)
        .orig_headers(order(PAGE_ASSET_HEADER_ORDER))
        .send()
        .await?
        .error_for_status()?;
    Ok(response.bytes().await?.into())
}

/// How many bytes a file on Discord's CDN has, from the start of its
/// download (which is then dropped).
pub async fn media_length(url: &str) -> wreq::Result<u64> {
    let response = open_media(url, 0).await?;
    Ok(response.content_length().unwrap_or(0))
}

/// Starts downloading a file from Discord's CDN from byte `from` on, to be
/// read as it arrives. A server that honours `from` answers 206.
pub async fn open_media(url: &str, from: u64) -> wreq::Result<wreq::Response> {
    let mut request = MEDIA_CLIENT.get(url);
    if from > 0 {
        request = request.header(wreq::header::RANGE, format!("bytes={from}-"));
    }
    request.send().await?.error_for_status()
}

static WEBSOCKET_CLIENT: LazyLock<wreq::Client> =
    LazyLock::new(|| chrome().build().expect("websocket client builds"));

pub type WebSocket = wreq::ws::WebSocket;
pub use wreq::Error as HttpError;
pub use wreq::ws::message::{CloseCode, CloseFrame, Message};

/// Opens a WebSocket the way the web app's `new WebSocket(url)` does.
pub async fn websocket(url: &str) -> wreq::Result<WebSocket> {
    let mut headers = HeaderMap::new();
    insert(&mut headers, "pragma", "no-cache");
    insert(&mut headers, "cache-control", "no-cache");
    insert(&mut headers, "user-agent", &user_agent());
    insert(&mut headers, "origin", "https://discord.com");
    insert(&mut headers, "accept-encoding", ACCEPT_ENCODING);
    insert(
        &mut headers,
        "accept-language",
        &accept_language(&system_locale()),
    );
    WEBSOCKET_CLIENT
        .websocket(url)
        .version(Version::HTTP_11)
        .headers(headers)
        .orig_headers(order(WEBSOCKET_HEADER_ORDER))
        .send()
        .await?
        .into_websocket()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec_ch_ua_matches_chrome() {
        // Values Chrome actually sent for these versions.
        let cases = [
            (
                138,
                r#""Not)A;Brand";v="8", "Chromium";v="138", "Google Chrome";v="138""#,
            ),
            (
                145,
                r#""Not:A-Brand";v="99", "Google Chrome";v="145", "Chromium";v="145""#,
            ),
            (
                147,
                r#""Google Chrome";v="147", "Not.A/Brand";v="8", "Chromium";v="147""#,
            ),
            (
                148,
                r#""Chromium";v="148", "Google Chrome";v="148", "Not/A)Brand";v="99""#,
            ),
            (
                149,
                r#""Google Chrome";v="149", "Chromium";v="149", "Not)A;Brand";v="24""#,
            ),
        ];
        for (major, expected) in cases {
            assert_eq!(sec_ch_ua(major), expected, "Chrome {major}");
        }
    }

    /// Checks the fingerprint an echo service sees against Chrome's.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs network access"]
    async fn fingerprint_matches_chrome() {
        let response = api_client()
            .get("https://tls.browserleaks.com/json")
            .send()
            .await
            .unwrap();
        let seen: serde_json::Value = response.json().await.unwrap();
        assert_eq!(seen["ja4"], "t13d1516h2_8daaf6152771_d8a2da3f94cd");
        assert_eq!(
            seen["akamai_text"],
            "1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p"
        );
        assert_eq!(seen["user_agent"], user_agent());
    }
}

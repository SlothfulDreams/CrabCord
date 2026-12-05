//! URL builders for Discord's media CDN.

use crate::Snowflake;

pub const CDN_BASE: &str = "https://cdn.discordapp.com";
pub const MEDIA_PROXY_BASE: &str = "https://media.discordapp.net";

/// Animated assets have hashes prefixed with `a_`; asking for WebP gets
/// their first frame. Like Discord, avatars, icons and banners only move
/// where they're meant to (on hover, in profiles), and a still frame decodes
/// to one image instead of dozens.
fn extension(hash: &str, animate: bool) -> &'static str {
    if animate && hash.starts_with("a_") {
        "gif"
    } else {
        "webp"
    }
}

pub fn user_avatar(user: Snowflake, hash: &str, size: u32, animate: bool) -> String {
    format!(
        "{CDN_BASE}/avatars/{user}/{hash}.{}?size={size}",
        extension(hash, animate)
    )
}

/// A soundboard sound's audio file (MP3 or Ogg Vorbis).
pub fn soundboard_sound(sound: Snowflake) -> String {
    format!("{CDN_BASE}/soundboard-sounds/{sound}")
}

pub fn default_avatar(index: u64) -> String {
    format!("{CDN_BASE}/embed/avatars/{index}.png")
}

pub fn user_banner(user: Snowflake, hash: &str, size: u32, animate: bool) -> String {
    format!(
        "{CDN_BASE}/banners/{user}/{hash}.{}?size={size}",
        extension(hash, animate)
    )
}

pub fn guild_icon(guild: Snowflake, hash: &str, size: u32, animate: bool) -> String {
    format!(
        "{CDN_BASE}/icons/{guild}/{hash}.{}?size={size}",
        extension(hash, animate)
    )
}

/// A profile badge's picture.
pub fn badge_icon(icon: &str) -> String {
    format!("{CDN_BASE}/badge-icons/{icon}.png")
}

/// A server tag's badge, the small picture before the tag.
pub fn clan_badge(guild: Snowflake, hash: &str, size: u32) -> String {
    format!("{CDN_BASE}/clan-badges/{guild}/{hash}.png?size={size}")
}

pub fn app_icon(app: Snowflake, hash: &str, size: u32) -> String {
    format!("{CDN_BASE}/app-icons/{app}/{hash}.png?size={size}")
}

pub fn guild_banner(guild: Snowflake, hash: &str, size: u32, animate: bool) -> String {
    format!(
        "{CDN_BASE}/banners/{guild}/{hash}.{}?size={size}",
        extension(hash, animate)
    )
}

/// `size` rounded up to one the CDN serves: a power of two from 16 to 4096.
fn served_size(size: u32) -> u32 {
    size.clamp(16, 4096).next_power_of_two()
}

/// The CDN only serves power-of-two sizes, so `width` is rounded up to one.
/// The banner a server shows on its profile (its tag's popout).
pub fn guild_profile_banner(guild: Snowflake, hash: &str, size: u32) -> String {
    format!("{CDN_BASE}/discovery-splashes/{guild}/{hash}.jpg?size={size}")
}

pub fn discovery_splash(guild: Snowflake, hash: &str, width: u32) -> String {
    let width = served_size(width);
    format!("{CDN_BASE}/discovery-splashes/{guild}/{hash}.jpg?size={width}")
}

/// An invite splash; same size rule as [`discovery_splash`].
pub fn guild_splash(guild: Snowflake, hash: &str, width: u32) -> String {
    let width = served_size(width);
    format!("{CDN_BASE}/splashes/{guild}/{hash}.jpg?size={width}")
}

pub fn channel_icon(channel: Snowflake, hash: &str, size: u32) -> String {
    format!("{CDN_BASE}/channel-icons/{channel}/{hash}.webp?size={size}")
}

pub fn emoji(id: Snowflake, animated: bool, size: u32) -> String {
    let ext = if animated { "gif" } else { "webp" };
    format!("{CDN_BASE}/emojis/{id}.{ext}?size={size}&quality=lossless")
}

pub fn sticker(id: Snowflake, format_type: u8, size: u32) -> String {
    match format_type {
        3 => format!("{CDN_BASE}/stickers/{id}.json"),
        4 => format!("{MEDIA_PROXY_BASE}/stickers/{id}.gif?size={size}"),
        _ => format!("{MEDIA_PROXY_BASE}/stickers/{id}.png?size={size}"),
    }
}

/// An avatar decoration's still image; Discord animates them only on hover.
/// The CDN only serves power-of-two sizes, so `size` is rounded up to one.
pub fn avatar_decoration(asset: &str, size: u32) -> String {
    let size = served_size(size);
    format!("{CDN_BASE}/avatar-decoration-presets/{asset}.png?size={size}")
}

/// Asks the media proxy for a resized copy of an attachment or embed image.
pub fn resized(proxy_url: &str, width: u32, height: u32) -> String {
    let sep = if proxy_url.contains('?') { '&' } else { '?' };
    // The proxy's WebP of a GIF is a still, so GIFs stay GIFs to animate.
    let path = proxy_url.split('?').next().unwrap_or(proxy_url);
    if path.to_ascii_lowercase().ends_with(".gif") {
        format!("{proxy_url}{sep}width={width}&height={height}")
    } else {
        format!("{proxy_url}{sep}width={width}&height={height}&format=webp")
    }
}

/// An image as a `data:` URI, the form uploads for icons and emoji take.
pub fn data_uri(mime: &str, bytes: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

#[cfg(test)]
mod tests {
    use super::{avatar_decoration, resized};

    #[test]
    fn decorations_ask_for_a_size_the_cdn_serves() {
        assert!(avatar_decoration("a_1", 77).ends_with("?size=128"));
        assert!(avatar_decoration("a_1", 128).ends_with("?size=128"));
    }

    #[test]
    fn gifs_keep_their_format_so_they_animate() {
        assert_eq!(
            [
                resized("https://media.discordapp.net/a/x.GIF?ex=1", 10, 20),
                resized("https://media.discordapp.net/a/x.png", 10, 20),
            ],
            [
                "https://media.discordapp.net/a/x.GIF?ex=1&width=10&height=20".to_owned(),
                "https://media.discordapp.net/a/x.png?width=10&height=20&format=webp".to_owned(),
            ]
        );
    }
}

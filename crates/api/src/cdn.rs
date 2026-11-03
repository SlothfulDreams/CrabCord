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

pub fn guild_banner(guild: Snowflake, hash: &str, size: u32, animate: bool) -> String {
    format!(
        "{CDN_BASE}/banners/{guild}/{hash}.{}?size={size}",
        extension(hash, animate)
    )
}

pub fn channel_icon(channel: Snowflake, hash: &str, size: u32) -> String {
    format!("{CDN_BASE}/channel-icons/{channel}/{hash}.webp?size={size}")
}

pub fn role_icon(role: Snowflake, hash: &str, size: u32) -> String {
    format!("{CDN_BASE}/role-icons/{role}/{hash}.webp?size={size}")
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

pub fn avatar_decoration(asset: &str, size: u32) -> String {
    format!("{CDN_BASE}/avatar-decoration-presets/{asset}.png?size={size}&passthrough=true")
}

/// Asks the media proxy for a resized copy of an attachment or embed image.
pub fn resized(proxy_url: &str, width: u32, height: u32) -> String {
    let sep = if proxy_url.contains('?') { '&' } else { '?' };
    format!("{proxy_url}{sep}width={width}&height={height}&format=webp")
}

/// An image as a `data:` URI, the form uploads for icons and emoji take.
pub fn data_uri(mime: &str, bytes: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

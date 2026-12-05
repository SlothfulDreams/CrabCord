//! The players Discord puts in link embeds: YouTube, Twitch, Vimeo,
//! SoundCloud, TikTok and Spotify. The embed shows its picture with a play
//! button; pressing it opens the provider's own player in a window of its
//! own (see `crabcord_login::player`). One plays at a time, as in Discord.

use std::cell::RefCell;

use crabcord_api::models::Embed;
use crabcord_login::player::{PARENT_HOST, PlayerWindow};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::*;

thread_local! {
    /// The open player; a new one replaces it.
    static PLAYING: RefCell<Option<PlayerWindow>> = const { RefCell::new(None) };
}

/// What an embed plays: the player's address and its size.
#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    pub src: String,
    pub width: u32,
    pub height: u32,
}

/// The player for `embed`, if Discord would give it one.
pub fn player_for(embed: &Embed) -> Option<Player> {
    if let Some(link) = embed.url.as_deref()
        && let Some((src, height)) = spotify(link)
    {
        return Some(Player {
            src,
            width: 400,
            height,
        });
    }
    let video = embed.video.as_ref()?;
    let provider = embed.provider.as_ref().and_then(|p| p.name.as_deref());
    let src = player_src(provider, &video.url)?;
    let (width, height) = match (video.width, video.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
        _ => (1280, 720),
    };
    // Players open at a size that fits on screen, keeping their shape.
    let scale = (960.0 / width as f32).min(540.0 / height as f32).min(1.0);
    Some(Player {
        src,
        width: (width as f32 * scale).round() as u32,
        height: (height as f32 * scale).round() as u32,
    })
}

/// The address to play a provider's embedded player at: autoplay on, as
/// the click that opens it is the play click, and Twitch told where it's
/// embedded. None for anything that isn't such a player.
fn player_src(provider: Option<&str>, url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let (add, drop): (&[(&str, &str)], &[&str]) = if provider == Some("YouTube")
        || matches!(
            host.as_str(),
            "www.youtube.com" | "www.youtube-nocookie.com"
        ) {
        (&[("autoplay", "1"), ("auto_play", "1")], &[])
    } else if provider == Some("Twitch") || host.ends_with("twitch.tv") {
        (
            &[("parent", PARENT_HOST), ("autoplay", "true")],
            &["parent"],
        )
    } else if provider == Some("TikTok") || host == "www.tiktok.com" {
        (&[("autoplay", "1")], &[])
    } else if host == "w.soundcloud.com" {
        (&[("auto_play", "true")], &[])
    } else if host == "player.vimeo.com" {
        (&[("autoplay", "1")], &[])
    } else {
        return None;
    };
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let mut pairs: Vec<String> = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| {
            let key = pair.split('=').next().unwrap_or_default();
            !drop.contains(&key) && !add.iter().any(|(k, _)| *k == key)
        })
        .map(str::to_owned)
        .collect();
    pairs.extend(add.iter().map(|(key, value)| format!("{key}={value}")));
    Some(format!("{base}?{}", pairs.join("&")))
}

/// Spotify's player for an `open.spotify.com` link, at the height Discord
/// gives each kind.
fn spotify(link: &str) -> Option<(String, u32)> {
    let rest = link.strip_prefix("https://open.spotify.com/")?;
    let path = rest.split(['?', '#']).next()?;
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    // Localised links ("intl-de/track/…") play the same thing.
    if parts.first().is_some_and(|p| p.starts_with("intl-")) {
        parts.remove(0);
    }
    let (kind, id) = match parts.as_slice() {
        ["user", _, "playlist", id, ..] => ("playlist", *id),
        [kind, id, ..] => (*kind, *id),
        _ => return None,
    };
    let height = match kind {
        "track" => 80,
        "episode" | "show" => 232,
        "album" | "artist" | "playlist" => 352,
        _ => return None,
    };
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some((
        format!("https://open.spotify.com/embed/{kind}/{id}?utm_source=discord&utm_medium=desktop"),
        height,
    ))
}

/// Opens `player`, closing the one playing before.
pub fn play(player: &Player, title: &str) {
    let opened = PlayerWindow::open(&player.src, title, player.width, player.height);
    match opened {
        Ok(window) => PLAYING.with_borrow_mut(|playing| *playing = Some(window)),
        Err(err) => tracing::warn!("couldn't open the player: {err}"),
    }
}

/// Discord's play button, over the middle of an embed's picture.
pub fn play_button(id: ElementId, player: Player, title: String) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(
            div()
                .size_12()
                .rounded_full()
                .bg(black().opacity(0.6))
                .hover(|s| s.bg(black().opacity(0.8)))
                .flex()
                .items_center()
                .justify_center()
                .text_color(white())
                .child(Icon::new(IconName::Play).size_6()),
        )
        // Middle and right clicks reach click handlers too; only a plain
        // click plays.
        .on_click(move |event, _, _| {
            if event.standard_click() {
                play(&player, &title);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::{player_src, spotify};

    #[test]
    fn players_autoplay_and_twitch_learns_its_parent() {
        assert_eq!(
            player_src(Some("YouTube"), "https://www.youtube.com/embed/dQw4w9WgXcQ").as_deref(),
            Some("https://www.youtube.com/embed/dQw4w9WgXcQ?autoplay=1&auto_play=1")
        );
        assert_eq!(
            player_src(
                Some("Twitch"),
                "https://player.twitch.tv/?channel=x&parent=meta.tag"
            )
            .as_deref(),
            Some("https://player.twitch.tv/?channel=x&parent=discord.com&autoplay=true")
        );
        assert_eq!(
            player_src(None, "https://player.vimeo.com/video/1?h=2").as_deref(),
            Some("https://player.vimeo.com/video/1?h=2&autoplay=1")
        );
        assert!(player_src(None, "https://example.com/video.mp4").is_none());
        assert!(player_src(Some("YouTube"), "http://www.youtube.com/embed/x").is_none());
    }

    #[test]
    fn spotify_links_become_its_player() {
        assert_eq!(
            spotify("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=abc"),
            Some((
                "https://open.spotify.com/embed/track/4cOdK2wGLETKBW3PvgPWqT?utm_source=discord&utm_medium=desktop".into(),
                80
            ))
        );
        assert_eq!(
            spotify("https://open.spotify.com/intl-de/album/abc123").map(|s| s.1),
            Some(352)
        );
        assert_eq!(
            spotify("https://open.spotify.com/user/x/playlist/abc123").map(|s| s.0),
            Some("https://open.spotify.com/embed/playlist/abc123?utm_source=discord&utm_medium=desktop".into())
        );
        assert!(spotify("https://example.com/track/abc").is_none());
        assert!(spotify("https://open.spotify.com/track/a%2Fb").is_none());
    }
}

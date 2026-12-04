//! Twemoji, the emoji artwork Discord draws in place of the system's. The
//! web app shows each emoji as a picture; GPUI lays text out with fonts, so
//! CrabCord uses Twemoji built as a colour font, fetched once and cached,
//! as the first of the text's fallback fonts (see
//! [`crate::theme::font_fallbacks`]). Until it's there, emoji come from the
//! system's emoji font.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::*;
use sha2::{Digest as _, Sha256};

mod sfnt;

/// Twemoji 16 as a COLRv0 font, which every platform's text renderer draws
/// in colour (Linux's only draws COLR fonts of that version).
const URL: &str =
    "https://github.com/Nerixyz/twemoji-colr-font/releases/download/v0.0.2/Twemoji_GlyfColr0.ttf";
const SHA256: &str = "0a75e5744aba8ba9692bf814522d24f85b4846e9619d26bbacebc2af386d385a";
/// The name it's saved under, which an installed Twemoji can't clash with.
const FAMILY: &str = "CrabCord Twemoji";
const FILE: &str = "twemoji-16-colr0-crabcord.ttf";

static LOADED: AtomicBool = AtomicBool::new(false);

fn path() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("crabcord").join("emoji").join(FILE))
}

/// Twemoji's family, once it's loaded.
pub fn family() -> Option<&'static str> {
    LOADED.load(Ordering::Relaxed).then_some(FAMILY)
}

/// Loads Twemoji from the cache or, the first time, once it's downloaded.
pub fn load(cx: &mut App) {
    if register(cx) {
        return;
    }
    let (done, fetched) = futures::channel::oneshot::channel();
    crate::session::runtime().spawn(async move {
        done.send(download().await).ok();
    });
    cx.spawn(async move |cx| {
        if fetched.await == Ok(true) {
            cx.update(|cx| {
                if register(cx) {
                    crate::ui::apply_font_fallbacks(cx);
                }
            });
        }
    })
    .detach();
}

async fn download() -> bool {
    let Some(path) = path() else {
        return false;
    };
    let font = match crabcord_api::http::fetch_file(URL).await {
        Ok(font) => font,
        Err(err) => {
            tracing::warn!("could not fetch Twemoji; using the system's emoji: {err}");
            return false;
        }
    };
    if format!("{:x}", Sha256::digest(&font)) != SHA256 {
        tracing::warn!("the Twemoji download isn't the release it should be; not using it");
        return false;
    }
    // On Linux GPUI only uses fonts with an `m` as fallbacks, and draws
    // colour glyphs only from the font named Noto Color Emoji.
    let postscript = if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        "NotoColorEmoji"
    } else {
        "CrabCordTwemoji"
    };
    let Some(font) = sfnt::adapt(&font, FAMILY, postscript) else {
        tracing::warn!("Twemoji isn't laid out as expected; using the system's emoji");
        return false;
    };
    let saved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, font));
    if let Err(err) = saved {
        tracing::warn!("could not save Twemoji: {err}");
        return false;
    }
    true
}

fn register(cx: &mut App) -> bool {
    let Some(font) = path().and_then(|path| std::fs::read(path).ok()) else {
        return false;
    };
    if let Err(err) = cx.text_system().add_fonts(vec![font.into()]) {
        tracing::warn!("could not load Twemoji: {err:#}");
        return false;
    }
    LOADED.store(true, Ordering::Relaxed);
    true
}

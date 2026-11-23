//! gg sans, Discord's typeface. CrabCord doesn't ship it: like the web app,
//! it loads it from discord.com, then keeps it in the cache, decoded. Until
//! then, and if that fails, the UI uses the system font.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::*;

const FAMILY: &str = "gg sans";

static LOADED: AtomicBool = AtomicBool::new(false);

fn dir() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("crabcord").join("fonts"))
}

/// Registers the cached typeface, or starts fetching it for next time and
/// for the windows already open.
pub fn load(cx: &mut App) {
    if register(cx) {
        return;
    }
    let (done, fetched) = futures::channel::oneshot::channel();
    crate::session::runtime().spawn(async move {
        let saved = match crabcord_api::web_font::fetch_gg_sans().await {
            Some(fonts) => save(&fonts),
            None => {
                tracing::warn!("could not fetch Discord's typeface; using the system font");
                false
            }
        };
        done.send(saved).ok();
    });
    cx.spawn(async move |cx| {
        if fetched.await == Ok(true) {
            cx.update(|cx| {
                if register(cx) {
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

/// Decodes the fonts and writes them to the cache.
fn save(fonts: &[crabcord_api::web_font::WebFont]) -> bool {
    let Some(dir) = dir() else {
        return false;
    };
    if let Err(err) = std::fs::create_dir_all(&dir) {
        tracing::warn!("could not create the font cache: {err}");
        return false;
    }
    let mut saved = false;
    for font in fonts {
        let ttf = match wuff::decompress_woff2(&font.woff2) {
            Ok(ttf) => ttf,
            Err(err) => {
                tracing::warn!("could not decode gg sans {}: {err}", font.weight);
                continue;
            }
        };
        let name = format!(
            "gg-sans-{}{}.ttf",
            font.weight,
            if font.italic { "-italic" } else { "" }
        );
        match std::fs::write(dir.join(name), ttf) {
            Ok(()) => saved = true,
            Err(err) => tracing::warn!("could not save gg sans {}: {err}", font.weight),
        }
    }
    saved
}

/// Adds the cached font files to the text system and makes them the UI's
/// font; false if there are none.
fn register(cx: &mut App) -> bool {
    let Some(dir) = dir() else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return false;
    };
    let fonts: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "ttf"))
        .filter_map(|path| std::fs::read(path).ok())
        .map(Into::into)
        .collect();
    if fonts.is_empty() {
        return false;
    }
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("could not load gg sans: {err:#}");
        return false;
    }
    LOADED.store(true, Ordering::Relaxed);
    apply(cx);
    true
}

/// Makes gg sans the theme's font, once it's loaded. Switching themes
/// resets the theme's font, so this runs after each switch too.
pub fn apply(cx: &mut App) {
    if LOADED.load(Ordering::Relaxed) {
        component::Theme::global_mut(cx).font_family = FAMILY.into();
    }
}

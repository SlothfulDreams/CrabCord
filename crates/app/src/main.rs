mod accounts;
mod actions;
mod apng;
mod assets;
mod build_number;
mod global_ptt;
mod go_live;
mod lottie;
mod media_cache;
mod media_http;
mod session;
mod settings;
mod spell;
mod theme;
#[cfg(target_os = "linux")]
mod tray;
mod tts;
mod ui;
mod voice;

use std::sync::Arc;

use gpui_kit::*;

/// glibc raises its mmap threshold each time a large block is freed, after
/// which decoded images come from the heap and are never handed back. A
/// fixed threshold keeps them mmapped, so evicted images return their memory.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn tune_allocator() {
    // SAFETY: mallopt only adjusts allocator settings; called before any
    // threads start allocating concurrently.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
}

fn main() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    tune_allocator();
    // The same binary doubles as the login webview helper process.
    if std::env::args().any(|arg| arg == crabcord_login::HELPER_FLAG) {
        crabcord_login::run_helper();
    }
    let args: Vec<String> = std::env::args().collect();
    if let [_, flag, url, title, ..] = args.as_slice()
        && flag == crabcord_login::activity::ACTIVITY_FLAG
    {
        crabcord_login::activity::run_activity_helper(url, title);
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,crabcord=debug".into())
                // It reports every sound that stops playing as an error;
                // real ones reach the stream's own error callback.
                .add_directive(
                    "pulseaudio::client::reactor=off"
                        .parse()
                        .expect("the directive is valid"),
                ),
        )
        .init();

    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            if let Err(err) = cx.text_system().add_fonts(vec![
                theme::EMOJI_FONT_DATA.into(),
                theme::BLANK_FONT_DATA.into(),
                theme::SYMBOLS_FONT_DATA.into(),
            ]) {
                tracing::warn!("could not load the bundled fonts: {err:#}");
            }
            let app_settings = settings::AppSettings::load();
            actions::bind_keys(&app_settings.keybinds, cx);
            if app_settings.spellcheck {
                spell::load_in_background(app_settings.spellcheck_languages.clone());
            }
            app_settings.apply(cx);
            cx.set_global(app_settings);
            cx.set_http_client(Arc::new(media_http::MediaHttpClient::new()));
            theme::prewarm_fonts(cx);

            // The window may close into the tray; quitting is
            // `ui::closing_main_window`'s call.
            #[cfg(target_os = "linux")]
            {
                cx.set_quit_mode(QuitMode::Explicit);
                tray::start(ui::open_main_window, cx);
            }
            ui::open_main_window(cx);
            if settings::AppSettings::get(cx).start_minimized
                && let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied())
            {
                window
                    .update(cx, |_, window, _| window.minimize_window())
                    .ok();
            }
        });
}

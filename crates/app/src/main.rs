mod accounts;
mod actions;
mod apng;
mod assets;
mod build_number;
mod global_ptt;
mod lottie;
mod media_cache;
mod media_http;
mod session;
mod settings;
mod spell;
mod theme;
mod tray;
mod tts;
mod twemoji;
mod ui;
mod web_font;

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
    let args: Vec<String> = std::env::args().collect();
    // The same binary doubles as the login webview helper process.
    if args.iter().any(|arg| arg == crabcord_login::HELPER_FLAG) {
        crabcord_login::run_helper();
    }
    if let [_, flag, url, title, ..] = args.as_slice()
        && flag == crabcord_login::activity::ACTIVITY_FLAG
    {
        crabcord_login::activity::run_activity_helper(url, title);
    }
    if let [_, flag, src, title, width, height, ..] = args.as_slice()
        && flag == crabcord_login::player::PLAYER_FLAG
    {
        crabcord_login::player::run_player_helper(
            src,
            title,
            width.parse().unwrap_or(640),
            height.parse().unwrap_or(360),
        );
    }
    if let [_, flag, sitekey, rest @ ..] = args.as_slice()
        && flag == crabcord_login::captcha::CAPTCHA_FLAG
    {
        crabcord_login::captcha::run_captcha_helper(sitekey, rest.first().map(String::as_str));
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

    let app = gpui_kit::application().with_assets(assets::Assets);
    // Clicking the Dock icon with the window closed brings it back (macOS).
    app.on_reopen(ui::open_main_window);
    app.run(|cx| {
        gpui_kit::init(cx);
        if let Err(err) = cx.text_system().add_fonts(vec![
            theme::EMOJI_FONT_DATA.into(),
            theme::BLANK_FONT_DATA.into(),
            theme::SYMBOLS_FONT_DATA.into(),
        ]) {
            tracing::warn!("could not load the bundled fonts: {err:#}");
        }
        web_font::load(cx);
        twemoji::load(cx);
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
        cx.set_quit_mode(QuitMode::Explicit);
        tray::start(ui::open_main_window, cx);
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

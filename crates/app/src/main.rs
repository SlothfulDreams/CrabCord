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
            app_settings.theme.apply(cx);
            cx.set_global(app_settings);
            cx.set_http_client(Arc::new(media_http::MediaHttpClient::new()));
            theme::prewarm_fonts(cx);

            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            // CrabCord draws its own title bar, as Discord does.
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(940.), px(500.))),
                // Matches the desktop entry, which portals look the app up by.
                app_id: Some("io.github.slothfuldreams.crabcord".into()),
                window_decorations: Some(WindowDecorations::Client),
                ..gpui_kit::component::TitleBar::window_options()
            };
            let (window, _) = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| ui::CrabCordApp::new(window, cx))
            })
            .expect("failed to open main window");
            let start_minimized = settings::AppSettings::get(cx).start_minimized;
            window
                .update(cx, |_, window, cx| {
                    // On the root so menus, tooltips and dialogs get them too.
                    gpui_kit::base::Root::update(window, cx, |root, _, _| {
                        root.text_style().font_fallbacks = Some(theme::font_fallbacks());
                    });
                    if start_minimized {
                        window.minimize_window();
                    }
                })
                .ok();
        });
}

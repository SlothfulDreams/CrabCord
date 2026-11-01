mod accounts;
mod actions;
mod assets;
mod session;
mod theme;
mod ui;

use std::sync::Arc;

use gpui_kit::*;

fn main() {
    // The same binary doubles as the login webview helper process.
    if std::env::args().any(|arg| arg == crabcord_login::HELPER_FLAG) {
        crabcord_login::run_helper();
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,crabcord=debug".into()),
        )
        .init();

    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            actions::bind_keys(cx);
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
            match reqwest_client::ReqwestClient::user_agent(&crabcord_api::properties::user_agent())
            {
                Ok(client) => cx.set_http_client(Arc::new(client)),
                Err(err) => tracing::error!("could not create image HTTP client: {err:#}"),
            }

            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(940.), px(500.))),
                app_id: Some("crabcord".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("CrabCord".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| ui::CrabCordApp::new(window, cx))
            })
            .expect("failed to open main window");
        });
}

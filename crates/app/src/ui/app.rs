//! The main window: the login screen until there's a session, then the
//! workspace. Closing it into the tray keeps the session running.

use std::sync::Arc;

use crabcord_api::{Client, ClientProperties, Snowflake};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::login::{LoginEvent, LoginView};
use super::workspace::Workspace;
use crate::accounts::{Account, Accounts};
use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;

enum Screen {
    Starting,
    Login(Entity<LoginView>),
    Main(Entity<Workspace>),
}

/// The root view: shows the login screen until a session exists.
pub struct CrabCordApp {
    screen: Screen,
    /// The running session and its account, once there is one.
    current: Option<(Entity<Session>, Snowflake)>,
    /// Every image in the window loads through this bounded cache.
    images: Entity<super::image_cache::LruImageCache>,
    /// A Nitro colour theme's gradient, drawn for the window's shape:
    /// (preset id, rounded size, image).
    gradient: Option<(u32, (i32, i32), Arc<RenderImage>)>,
    _subscriptions: Vec<Subscription>,
}

impl CrabCordApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            screen: Screen::Starting,
            current: None,
            images: {
                let images = super::image_cache::LruImageCache::new(cx);
                cx.set_global(super::image_cache::SharedImageCache(images.clone()));
                images
            },
            gradient: None,
            _subscriptions: Vec::new(),
        };
        if cx.has_global::<Backgrounded>() {
            let kept = cx.remove_global::<Backgrounded>();
            this.show_session(kept.session, kept.account, window, cx);
            return this;
        }
        let accounts = Accounts::load();
        match accounts.active.zip(accounts.active_token()) {
            Some((account, token)) => this.open_saved(account, token, window, cx),
            None => this.show_login(None, window, cx),
        }
        this
    }

    /// Opens a saved account's session: straight away when last launch's
    /// build number is known, otherwise once the token is verified.
    fn open_saved(
        &mut self,
        account: Snowflake,
        token: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match crate::build_number::load() {
            Some(build) => self.resume_session(account, token, build, window, cx),
            None => self.start_session(token, Some(account), window, cx),
        }
    }

    /// Opens the workspace for a saved token right away, connecting with
    /// the build number seen last time; the gateway reports a token that
    /// stopped working, which logs out. The page is still loaded alongside,
    /// as the web app would, and its build number kept for next launch.
    fn resume_session(
        &mut self,
        account: Snowflake,
        token: String,
        build: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = Client::new(token, ClientProperties::new(build));
        let refresh = client.clone();
        crate::session::runtime().spawn(async move {
            if let Some(build) = refresh.fetch_build_number().await {
                crate::build_number::save(build);
            }
        });
        self.show_workspace(client, account, window, cx);
    }

    fn show_login(
        &mut self,
        error: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.current = None;
        let login = cx.new(|cx| LoginView::new(error, window, cx));
        self._subscriptions =
            vec![
                cx.subscribe_in(&login, window, |this, _, event: &LoginEvent, window, cx| {
                    match event {
                        LoginEvent::Token(token) => {
                            this.start_session(token.clone(), None, window, cx);
                        }
                        LoginEvent::UseSaved(account) => this.switch_to(*account, window, cx),
                    }
                }),
            ];
        self.screen = Screen::Login(login);
        cx.notify();
    }

    /// Verifies the token, saves the account and opens the main workspace.
    /// `saved` is the account the token was loaded from, if any; it's
    /// forgotten if Discord rejects the token.
    fn start_session(
        &mut self,
        token: String,
        saved: Option<Snowflake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.screen, Screen::Login(_)) {
            self.screen = Screen::Starting;
        }
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = on_tokio(async move {
                let client = Client::connect(token.clone()).await;
                client
                    .current_user()
                    .await
                    .map(|user| (client, user, token))
            })
            .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok((client, user, token)) => {
                    crate::build_number::save(client.properties().client_build_number);
                    let mut accounts = Accounts::load();
                    let account = Account {
                        id: user.user.id,
                        name: user.user.tag(),
                    };
                    if let Err(err) = accounts.add(account, &token) {
                        tracing::warn!("could not save account: {err:#}");
                    }
                    this.show_workspace(client, user.user.id, window, cx);
                }
                Err(err) => {
                    let message = match err {
                        crabcord_api::Error::Unauthorized => {
                            if let Some(account) = saved {
                                forget_account(account);
                            }
                            "That token is invalid or expired.".to_owned()
                        }
                        other => other.to_string(),
                    };
                    match &this.screen {
                        Screen::Login(login) => {
                            login.update(cx, |login, cx| login.set_error(Some(message.into()), cx));
                        }
                        _ => this.show_login(Some(message.into()), window, cx),
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens a saved account in place of the current one.
    fn switch_to(&mut self, account: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        match Accounts::load().activate(account) {
            Ok(token) => self.open_saved(account, token, window, cx),
            Err(err) => {
                tracing::warn!("couldn't open a saved account: {err:#}");
                self.show_login(
                    Some("That account needs logging in again.".into()),
                    window,
                    cx,
                );
            }
        }
    }

    /// Opens the workspace for `account`, which is forgotten if Discord
    /// logs it out (even before READY says who it is).
    fn show_workspace(
        &mut self,
        client: Client,
        account: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = cx.new(|cx| Session::new(client, cx));
        self.show_session(session, account, window, cx);
    }

    fn show_session(
        &mut self,
        session: Entity<Session>,
        account: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.current = Some((session.clone(), account));
        let workspace = cx.new(|cx| Workspace::new(session.clone(), window, cx));
        crate::tray::set_unread(session.read(cx).store.total_mentions(), cx);
        self._subscriptions = vec![
            cx.observe(&session, |_, session, cx| {
                crate::tray::set_unread(session.read(cx).store.total_mentions(), cx);
            }),
            cx.subscribe_in(
                &session,
                window,
                move |this, _, event: &SessionEvent, window, cx| match event {
                    SessionEvent::LoggedOut => {
                        forget_account(account);
                        this.show_login(Some("You have been logged out.".into()), window, cx);
                    }
                    SessionEvent::SwitchAccount(Some(other)) => this.switch_to(*other, window, cx),
                    SessionEvent::SwitchAccount(None) => this.show_login(None, window, cx),
                    _ => {}
                },
            ),
        ];
        self.screen = Screen::Main(workspace);
        cx.notify();
    }

    /// Hands the session to the app, to keep running (calls and all)
    /// once the window is gone, still notifying and keeping the tray's
    /// count. The next window picks it up.
    fn keep_in_background(&mut self, cx: &mut App) {
        let Some((session, account)) = self.current.take() else {
            return;
        };
        let events = cx.subscribe(&session, move |_, event: &SessionEvent, cx| match event {
            SessionEvent::Notify {
                channel,
                title,
                body,
            } if crate::settings::AppSettings::get(cx).notifications_enabled() => {
                cx.show_system_notification(SystemNotification {
                    tag: format!("channel-{channel}").into(),
                    title: title.clone(),
                    body: body.clone(),
                    actions: Vec::new(),
                });
            }
            SessionEvent::LoggedOut => {
                forget_account(account);
                cx.defer(|cx| {
                    if cx.has_global::<Backgrounded>() {
                        cx.remove_global::<Backgrounded>();
                    }
                });
            }
            _ => {}
        });
        let unread = cx.observe(&session, |session, cx| {
            crate::tray::set_unread(session.read(cx).store.total_mentions(), cx);
        });
        cx.set_global(Backgrounded {
            session,
            account,
            _subscriptions: [events, unread],
        });
    }
}

/// The session kept running while the window is closed into the tray.
struct Backgrounded {
    session: Entity<Session>,
    account: Snowflake,
    _subscriptions: [Subscription; 2],
}

impl Global for Backgrounded {}

/// The main window, to bring back rather than open twice.
struct MainWindow(WeakEntity<CrabCordApp>, AnyWindowHandle);

impl Global for MainWindow {}

/// Opens the main window, or brings it forward if it's open.
/// Sets the text's fallback fonts on the window's root, so menus, tooltips
/// and dialogs get them too.
fn set_font_fallbacks(window: &mut Window, cx: &mut App) {
    base::Root::update(window, cx, |root, _, _| {
        root.text_style().font_fallbacks = Some(crate::theme::font_fallbacks());
    });
}

/// Sets the fallback fonts again in every window, after one was added.
pub fn apply_font_fallbacks(cx: &mut App) {
    for window in cx.windows() {
        window
            .update(cx, |_, window, cx| {
                set_font_fallbacks(window, cx);
                window.refresh();
            })
            .ok();
    }
}

pub fn open_main_window(cx: &mut App) {
    if let Some(MainWindow(app, window)) = cx.try_global::<MainWindow>()
        && app.upgrade().is_some()
    {
        window
            .update(cx, |_, window, _| window.activate_window())
            .ok();
        return;
    }
    // CrabCord draws its own title bar, as Discord does.
    let options = WindowOptions {
        window_bounds: Some(saved_bounds(cx)),
        window_min_size: Some(size(px(940.), px(500.))),
        // Matches the desktop entry, which portals look the app up by.
        app_id: Some("io.github.slothfuldreams.crabcord".into()),
        window_decorations: Some(WindowDecorations::Client),
        ..component::TitleBar::window_options()
    };
    let opened = open_window(options, cx, |window, cx| {
        cx.new(|cx| CrabCordApp::new(window, cx))
    });
    let (window, app) = match opened {
        Ok(opened) => opened,
        Err(err) => {
            tracing::error!("couldn't open the window: {err:#}");
            return;
        }
    };
    cx.set_global(MainWindow(app.downgrade(), window));
    window
        .update(cx, |_, window, cx| {
            set_font_fallbacks(window, cx);
            window.on_window_should_close(cx, |window, cx| {
                save_bounds(window, cx);
                closing_main_window(cx);
                true
            });
        })
        .ok();
    // Quitting from the tray doesn't close the window first.
    cx.on_app_quit(move |cx| {
        window
            .update(cx, |_, window, cx| save_bounds(window, cx))
            .ok();
        async {}
    })
    .detach();
}

/// Where the window opens: where it last was, or centred at Discord's
/// size. A saved place off every screen (one since unplugged) is centred
/// instead; Wayland places windows itself and keeps only the size.
fn saved_bounds(cx: &App) -> WindowBounds {
    let default = size(px(1280.), px(800.));
    let Some(saved) = crate::settings::AppSettings::get(cx).window else {
        return WindowBounds::Windowed(Bounds::centered(None, default, cx));
    };
    let saved_size = size(px(saved.width.max(940.)), px(saved.height.max(500.)));
    let placed = Bounds::new(point(px(saved.x), px(saved.y)), saved_size);
    let on_screen = cx
        .displays()
        .iter()
        .any(|display| display.bounds().contains(&placed.center()));
    let bounds = if on_screen {
        placed
    } else {
        Bounds::centered(None, saved_size, cx)
    };
    if saved.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

/// Keeps the window's place for the next start.
fn save_bounds(window: &Window, cx: &mut App) {
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(bounds) => (bounds, false),
        WindowBounds::Maximized(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, true),
    };
    let saved = crate::settings::SavedWindow {
        x: bounds.origin.x.into(),
        y: bounds.origin.y.into(),
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
        maximized,
    };
    if crate::settings::AppSettings::get(cx).window != Some(saved) {
        crate::settings::AppSettings::update(cx, |settings| settings.window = Some(saved));
    }
}

/// The main window is closing: into the tray if there is one and that's
/// chosen, leaving the session running; otherwise CrabCord quits.
pub fn closing_main_window(cx: &mut App) {
    let into_tray = crate::settings::AppSettings::get(cx).close_to_tray && crate::tray::shown();
    if !into_tray {
        cx.quit();
        return;
    }
    if let Some(MainWindow(app, _)) = cx.try_global::<MainWindow>()
        && let Some(app) = app.upgrade()
    {
        app.update(cx, |app, cx| app.keep_in_background(cx));
    }
}

impl Render for CrabCordApp {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        super::chat::set_image_scale(window.scale_factor());
        let palette = palette();
        let content = match &self.screen {
            Screen::Starting => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(palette.text_muted)
                .child("Connecting…")
                .into_any_element(),
            Screen::Login(login) => login.clone().into_any_element(),
            Screen::Main(workspace) => workspace.clone().into_any_element(),
        };
        let gradient = crate::theme::client_theme().map(|preset| {
            let image = {
                let size = window.viewport_size();
                // Redrawn only when the window's shape changes noticeably.
                let key = (
                    (f32::from(size.width) / 32.) as i32,
                    (f32::from(size.height) / 32.) as i32,
                );
                match &self.gradient {
                    Some((id, at, image)) if *id == preset.id && *at == key => image.clone(),
                    _ => {
                        let image = crate::theme::client::gradient(
                            preset,
                            size.width.into(),
                            size.height.into(),
                        );
                        self.gradient = Some((preset.id, key, image.clone()));
                        image
                    }
                }
            };
            (preset, image)
        });
        image_cache(self.images.clone())
            .relative()
            .size_full()
            .bg(palette.frame)
            .text_color(palette.text)
            .when_some(gradient, |s, (preset, image)| {
                s.child(
                    img(image)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(crate::theme::client::frame_wash(preset)),
                )
            })
            .child(content)
    }
}

/// Removes a saved account and its token.
fn forget_account(account: Snowflake) {
    if let Err(err) = Accounts::load().remove(account) {
        tracing::warn!("could not remove account: {err:#}");
    }
}

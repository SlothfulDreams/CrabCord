mod account_access;
mod account_pages;
mod add_server;
mod autocomplete;
mod avatar;
mod call;
mod channel_dialogs;
mod channel_permissions;
mod chat;
mod community;
mod components;
mod discovery;
mod dragging;
mod embeds;
mod emoji_picker;
mod events;
mod forum;
mod forward;
mod friends;
mod guild_rail;
pub(crate) mod image_cache;
mod inline_video;
mod invites;
mod links;
mod login;
mod markdown;
mod media;
mod media_picker;
mod members;
mod menus;
mod modal;
mod moderation;
mod notifications;
mod panel;
mod poll;
mod profile;
mod profile_editor;
mod reactions;
mod security;
mod server_pages;
mod server_settings;
mod settings_view;
mod sidebar;
mod switcher;
mod uploads;
mod user_actions;
mod user_panel;
mod voice_message;
mod voice_settings;
mod workspace;

use crabcord_api::{Client, ClientProperties, Snowflake};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::accounts::{Account, Accounts};
use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;
use login::{LoginEvent, LoginView};
use workspace::Workspace;

enum Screen {
    Starting,
    Login(Entity<LoginView>),
    Main(Entity<Workspace>),
}

/// The root view: shows the login screen until a session exists.
pub struct CrabCordApp {
    screen: Screen,
    /// Every image in the window loads through this bounded cache.
    images: Entity<image_cache::LruImageCache>,
    _subscriptions: Vec<Subscription>,
}

impl CrabCordApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            screen: Screen::Starting,
            images: {
                let images = image_cache::LruImageCache::new(cx);
                cx.set_global(image_cache::SharedImageCache(images.clone()));
                images
            },
            _subscriptions: Vec::new(),
        };
        let accounts = Accounts::load();
        match accounts.active.zip(accounts.active_token()) {
            Some((account, token)) => match crate::build_number::load() {
                Some(build) => this.resume_session(account, token, build, window, cx),
                None => this.start_session(token, Some(account), window, cx),
            },
            None => this.show_login(None, window, cx),
        }
        this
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
            Ok(token) => match crate::build_number::load() {
                Some(build) => self.resume_session(account, token, build, window, cx),
                None => self.start_session(token, Some(account), window, cx),
            },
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
        let workspace = cx.new(|cx| Workspace::new(session.clone(), window, cx));
        self._subscriptions = vec![cx.subscribe_in(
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
        )];
        self.screen = Screen::Main(workspace);
        cx.notify();
    }
}

impl Render for CrabCordApp {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        chat::set_image_scale(window.scale_factor());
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
        image_cache(self.images.clone())
            .size_full()
            .bg(palette.rail)
            .text_color(palette.text)
            .child(content)
    }
}

/// A tooltip builder for `.tooltip()`, naming an icon-only button.
pub fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text).build(window, cx)
}

/// The tag after a bot's name ("APP") or Discord's own account
/// ("OFFICIAL").
fn author_tag(user: &crabcord_api::models::User) -> Option<Div> {
    let (label, bg) = if user.system {
        ("OFFICIAL", crate::theme::hex(0x5865f2))
    } else if user.bot {
        ("APP", palette().accent)
    } else {
        return None;
    };
    Some(
        div()
            .px_1()
            .rounded_sm()
            .bg(bg)
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(gpui_kit::white())
            .child(label),
    )
}

/// Groups thousands like Discord: 1,234,567.
pub fn format_count(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Removes a saved account and its token.
fn forget_account(account: Snowflake) {
    if let Err(err) = Accounts::load().remove(account) {
        tracing::warn!("could not remove account: {err:#}");
    }
}

/// Asks for a file; resolves to its bytes and file name, or None if none
/// was picked.
pub fn pick_file(
    prompt: &'static str,
    cx: &mut App,
) -> impl std::future::Future<Output = Option<(Vec<u8>, String)>> + use<> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    async move {
        let path = paths.await.ok()?.ok()??.into_iter().next()?;
        let bytes = std::fs::read(&path).ok()?;
        let name = path.file_name()?.to_str()?.to_owned();
        Some((bytes, name))
    }
}

/// Asks for an image file; resolves to it as a data URI, with the file's
/// name, or None if none was picked.
pub fn pick_image(
    cx: &mut App,
) -> impl std::future::Future<Output = Option<(String, String)>> + use<> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Choose an image".into()),
    });
    async move {
        let path = paths.await.ok()?.ok()??.into_iter().next()?;
        let bytes = std::fs::read(&path).ok()?;
        let mime = match path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_lowercase)
        {
            Some(ext) if ext == "gif" => "image/gif",
            Some(ext) if ext == "jpg" || ext == "jpeg" => "image/jpeg",
            Some(ext) if ext == "webp" => "image/webp",
            _ => "image/png",
        };
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("image")
            .to_owned();
        Some((crabcord_api::cdn::data_uri(mime, &bytes), name))
    }
}

#[cfg(test)]
mod tests {
    use super::format_count;

    #[test]
    fn groups_thousands() {
        assert_eq!(format_count(7), "7");
        assert_eq!(format_count(1234), "1,234");
        assert_eq!(format_count(1234567), "1,234,567");
    }
}

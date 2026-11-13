//! Settings pages about who and what can get into your account: devices
//! signed in, apps you've authorized, whether your activity shows, and
//! the language Discord uses with you.

use chrono::{DateTime, Local};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;
use std::sync::Arc;

use super::security::{Request, with_mfa};
use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;

/// A list loaded for a page: None while loading.
type Loading = Option<Result<Vec<Value>, String>>;

fn loading_or_error(loaded: &Loading) -> Option<AnyElement> {
    match loaded {
        None => Some(div().text_sm().child("Loading…").into_any_element()),
        Some(Err(err)) => Some(
            div()
                .text_sm()
                .text_color(palette().danger)
                .child(format!("Couldn't load them: {err}"))
                .into_any_element(),
        ),
        Some(Ok(_)) => None,
    }
}

fn row() -> Div {
    let palette = palette();
    div()
        .py_3()
        .flex()
        .items_center()
        .gap_3()
        .border_b_1()
        .border_color(palette.divider)
}

/// The devices signed in to your account, each to sign out.
pub struct DevicesView {
    session: Entity<Session>,
    devices: Loading,
}

impl DevicesView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            session,
            devices: None,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let devices = on_tokio(async move { client.auth_sessions().await }).await;
            this.update(cx, |this, cx| {
                this.devices = Some(devices.map_err(|err| err.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn log_out(&mut self, hashes: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let request: Request<()> = Arc::new(move |client, mfa| {
            let hashes = hashes.clone();
            Box::pin(async move { client.logout_sessions(&hashes, mfa.as_deref()).await })
        });
        let (session, this) = (self.session.clone(), cx.weak_entity());
        with_mfa(
            session.read(cx).client.clone(),
            request,
            move |result, _, cx| {
                session.update(cx, |_, cx| match result {
                    Ok(()) => cx.emit(SessionEvent::Notice("Signed out".into())),
                    Err(err) => cx.emit(SessionEvent::Error(
                        format!("Couldn't sign it out: {err}").into(),
                    )),
                });
                this.update(cx, |this, cx| this.load(cx)).ok();
            },
            window,
            cx,
        );
    }
}

impl Render for DevicesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        if let Some(status) = loading_or_error(&self.devices) {
            return div().child(status);
        }
        let devices = match &self.devices {
            Some(Ok(devices)) => devices.clone(),
            _ => Vec::new(),
        };
        let all: Vec<String> = devices
            .iter()
            .filter_map(|d| d["id_hash"].as_str().map(str::to_owned))
            .collect();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .pb_2()
                    .child("Everywhere you're signed in to Discord besides here."),
            )
            .children(devices.into_iter().filter_map(|device| {
                let hash = device["id_hash"].as_str()?.to_owned();
                let info = &device["client_info"];
                let what = [info["platform"].as_str(), info["os"].as_str()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                let when = device["approx_last_used_time"]
                    .as_str()
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                    .map(|t| t.with_timezone(&Local).format("%b %-d, %Y").to_string())
                    .unwrap_or_default();
                let place = info["location"].as_str().unwrap_or_default().to_owned();
                Some(
                    row()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().child(if what.is_empty() {
                                    "Unknown device".to_owned()
                                } else {
                                    what
                                }))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_faint)
                                        .child(format!("{place} · last used {when}")),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("logout-{hash}")))
                                .small()
                                .ghost()
                                .label("Sign Out")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.log_out(vec![hash.clone()], window, cx);
                                })),
                        ),
                )
            }))
            .when(all.len() > 1, |s| {
                s.child(
                    div().pt_3().child(
                        Button::new("logout-all")
                            .danger()
                            .label("Sign Out of All Other Devices")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.log_out(all.clone(), window, cx);
                            })),
                    ),
                )
            })
    }
}

/// The apps you've let into your account, each to remove.
pub struct AuthorizedAppsView {
    session: Entity<Session>,
    apps: Loading,
}

impl AuthorizedAppsView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            session,
            apps: None,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let apps = on_tokio(async move { client.authorized_apps().await }).await;
            this.update(cx, |this, cx| {
                this.apps = Some(apps.map_err(|err| err.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove(&mut self, token: String, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let removed = on_tokio(async move { client.deauthorize_app(&token).await }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = removed {
                    this.session.update(cx, |_, cx| {
                        cx.emit(SessionEvent::Error(
                            format!("Couldn't remove it: {err}").into(),
                        ));
                    });
                }
                this.load(cx);
            })
            .ok();
        })
        .detach();
    }
}

impl Render for AuthorizedAppsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        if let Some(status) = loading_or_error(&self.apps) {
            return div().child(status);
        }
        let apps = match &self.apps {
            Some(Ok(apps)) => apps.clone(),
            _ => Vec::new(),
        };
        if apps.is_empty() {
            return div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("You haven't authorized any apps.");
        }
        div()
            .flex()
            .flex_col()
            .children(apps.into_iter().filter_map(|app| {
                let token = app["id"].as_str()?.to_owned();
                let name = app["application"]["name"]
                    .as_str()
                    .unwrap_or("App")
                    .to_owned();
                let about = app["application"]["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let scopes = app["scopes"]
                    .as_array()
                    .map(|s| {
                        s.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                Some(
                    row()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                                .when(!about.is_empty(), |s| {
                                    s.child(
                                        div().text_sm().text_color(palette.text_muted).child(about),
                                    )
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_faint)
                                        .child(format!("Can: {scopes}")),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("deauthorize-{token}")))
                                .small()
                                .danger()
                                .label("Deauthorize")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove(token.clone(), cx);
                                })),
                        ),
                )
            }))
    }
}

/// Whether the game you're playing shows on your profile.
pub fn activity_privacy(session: &Entity<Session>, cx: &App) -> AnyElement {
    let palette = palette();
    let showing = session.read(cx).store.settings.show_current_game != Some(false);
    let session = session.clone();
    row()
        .child(
            div()
                .flex_1()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child("Share your activity status"),
                )
                .child(
                    div().text_sm().text_color(palette.text_muted).child(
                        "Show the game you're playing, from Rich Presence, on your profile.",
                    ),
                ),
        )
        .child(
            Switch::new("share-activity")
                .checked(showing)
                .on_click(move |value, _, cx| {
                    let show = *value;
                    session.update(cx, |s, cx| s.set_show_current_game(show, cx));
                }),
        )
        .into_any_element()
}

/// The languages Discord offers, by locale code.
const LANGUAGES: [(&str, &str); 20] = [
    ("en-US", "English (US)"),
    ("en-GB", "English (UK)"),
    ("de", "Deutsch"),
    ("es-ES", "Español"),
    ("es-419", "Español (Latinoamérica)"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("pt-BR", "Português (Brasil)"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("sv-SE", "Svenska"),
    ("tr", "Türkçe"),
    ("cs", "Čeština"),
    ("ro", "Română"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("zh-CN", "中文"),
    ("zh-TW", "繁體中文"),
];

/// The language Discord uses with you: in emails, Discovery and the
/// names apps give their commands. CrabCord itself is in English.
pub fn language(session: &Entity<Session>, cx: &App) -> AnyElement {
    let palette = palette();
    let current = session
        .read(cx)
        .store
        .settings
        .locale
        .clone()
        .unwrap_or_else(|| "en-US".to_owned());
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(div().text_sm().text_color(palette.text_muted).child(
            "The language Discord uses with you: in emails, Discovery and the names apps give their commands. CrabCord itself stays in English.",
        ))
        .child(div().flex().flex_wrap().gap_2().children(LANGUAGES.iter().map(|(code, name)| {
            let (session, code) = (session.clone(), (*code).to_owned());
            Button::new(SharedString::from(format!("locale-{code}")))
                .small()
                .label(*name)
                .map(|b| if current == code { b.primary() } else { b.secondary() })
                .on_click(move |_, _, cx| {
                    let code = code.clone();
                    session.update(cx, |s, cx| s.set_locale(code, cx));
                })
        })))
        .into_any_element()
}

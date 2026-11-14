//! The App Directory: finding bots and apps by name or category, and
//! adding one to a server or to your account. Apps with their own install
//! page, and adds Discord wants a captcha for, go to the browser.

use crabcord_api::cdn;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::avatar::avatar;
use super::security::{Request, with_mfa};
use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;
use crabcord_api::{Permissions, Snowflake};
use gpui_kit::component::Disableable as _;
use std::sync::Arc;

pub fn open(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| AppDirectory::new(session, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(880.))
            .title("App Directory")
            .child(view.clone())
    });
}

struct AppDirectory {
    session: Entity<Session>,
    search: Entity<InputState>,
    /// (id, name)
    categories: Vec<(u32, String)>,
    category: Option<u32>,
    /// None while loading.
    apps: Option<Result<Vec<Value>, String>>,
    _search: Subscription,
    _load: Option<Task<()>>,
}

impl AppDirectory {
    fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search for an app"));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.load(cx);
            }
        });
        let client = session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let categories = on_tokio(async move { client.app_directory_categories().await })
                .await
                .unwrap_or_default();
            this.update(cx, |this, cx| {
                this.categories = categories
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| {
                        let id = u32::try_from(c["id"].as_u64()?).ok()?;
                        Some((id, c["name"].as_str()?.to_owned()))
                    })
                    .collect();
                cx.notify();
            })
            .ok();
        })
        .detach();
        let mut this = Self {
            session,
            search,
            categories: Vec::new(),
            category: None,
            apps: None,
            _search: subscription,
            _load: None,
        };
        this.load(cx);
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        let query = self.search.read(cx).value().trim().to_owned();
        let category = self.category;
        self.apps = None;
        self._load = Some(cx.spawn(async move |this, cx| {
            let page =
                on_tokio(async move { client.app_directory(&query, category, 1).await }).await;
            this.update(cx, |this, cx| {
                this.apps = Some(
                    page.map(|page| {
                        page["results"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|r| r["type"] == 1)
                            .map(|r| r["data"].clone())
                            .collect()
                    })
                    .map_err(|err| err.to_string()),
                );
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn render_card(&self, app: &Value, index: usize) -> Option<AnyElement> {
        let palette = palette();
        let id = app["id"].as_str()?.to_owned();
        let name = app["name"].as_str()?.to_owned();
        let icon = app["icon"]
            .as_str()
            .map(|hash| format!("{}/app-icons/{id}/{hash}.png?size=64", cdn::CDN_BASE))
            .unwrap_or_default();
        let about = app["directory_entry"]["short_description"]
            .as_str()
            .or_else(|| app["description"].as_str())
            .unwrap_or_default();
        // About three lines' worth.
        let about = match about.char_indices().nth(100) {
            Some((end, _)) => format!("{}…", about[..end].trim_end()),
            None => about.to_owned(),
        };
        let servers = app["directory_entry"]["guild_count"].as_u64();
        let custom = app["custom_install_url"].as_str().map(str::to_owned);
        let (session, app) = (self.session.clone(), app.clone());
        let page = format!("https://discord.com/application-directory/{id}");
        Some(
            div()
                .w(px(272.))
                .p_3()
                .rounded_lg()
                .bg(palette.panel)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(avatar(icon, px(40.), None))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(name),
                                )
                                .children(servers.map(|n| {
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_faint)
                                        .child(format!("In {} servers", super::format_count(n)))
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(about),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!("app-add-{index}")))
                                .small()
                                .primary()
                                .label("Add App")
                                .on_click(move |_, window, cx| match &custom {
                                    // Its own site, which signs you in to it.
                                    Some(url) => cx.open_url(url),
                                    None => open_install(session.clone(), &app, window, cx),
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("app-page-{index}")))
                                .small()
                                .ghost()
                                .label("View Page")
                                .on_click(move |_, _, cx| cx.open_url(&page)),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Render for AppDirectory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let chip = |id: SharedString, label: String, value: Option<u32>, selected: bool| {
            Button::new(id)
                .small()
                .label(label)
                .map(|b| if selected { b.primary() } else { b.ghost() })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.category = value;
                    this.load(cx);
                }))
        };
        let results: AnyElement = match &self.apps {
            None => div()
                .p_4()
                .text_color(palette.text_muted)
                .child("Loading…")
                .into_any_element(),
            Some(Err(err)) => div()
                .p_4()
                .text_color(palette.danger)
                .child(err.clone())
                .into_any_element(),
            Some(Ok(apps)) if apps.is_empty() => div()
                .p_4()
                .text_color(palette.text_muted)
                .child("No apps found.")
                .into_any_element(),
            Some(Ok(apps)) => div()
                .flex()
                .flex_wrap()
                .gap_3()
                .children(
                    apps.iter()
                        .enumerate()
                        .filter_map(|(i, app)| self.render_card(app, i)),
                )
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.search)))
                    .child(
                        Button::new("apps-search")
                            .primary()
                            .label("Search")
                            .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(chip(
                        "apps-all".into(),
                        "Popular".into(),
                        None,
                        self.category.is_none(),
                    ))
                    .children(self.categories.iter().map(|(id, name)| {
                        chip(
                            SharedString::from(format!("apps-category-{id}")),
                            name.clone(),
                            Some(*id),
                            self.category == Some(*id),
                        )
                    })),
            )
            .child(
                div()
                    .id("apps-results")
                    .h(px(520.))
                    .overflow_y_scroll()
                    .child(results),
            )
    }
}

/// What an app asks for when added one way: its scopes and, for a
/// server, its bot's permissions.
#[derive(Clone)]
struct InstallParams {
    scopes: Vec<String>,
    permissions: String,
}

impl InstallParams {
    /// For a server install (`kind` "0") or your account ("1"), if the app
    /// offers it.
    fn of(app: &Value, kind: &str) -> Option<Self> {
        let config = &app["integration_types_config"];
        let params = config[kind]
            .get("oauth2_install_params")
            .or_else(|| (kind == "0").then_some(&app["install_params"]))
            .filter(|p| !p.is_null());
        if params.is_none() && config.get(kind).is_none() {
            return None;
        }
        // Offered with nothing given means just its commands.
        let scopes: Vec<String> = params
            .and_then(|p| p["scopes"].as_array())
            .map(|s| {
                s.iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            scopes: if scopes.is_empty() {
                vec!["applications.commands".to_owned()]
            } else {
                scopes
            },
            permissions: params
                .and_then(|p| p["permissions"].as_str())
                .unwrap_or("0")
                .to_owned(),
        })
    }
}

/// The permissions worth naming when an app asks for them.
const NAMED_PERMISSIONS: [(&str, Permissions); 11] = [
    ("Manage Server", Permissions::MANAGE_GUILD),
    ("Manage Roles", Permissions::MANAGE_ROLES),
    ("Manage Channels", Permissions::MANAGE_CHANNELS),
    ("Kick Members", Permissions::KICK_MEMBERS),
    ("Ban Members", Permissions::BAN_MEMBERS),
    ("Timeout Members", Permissions::MODERATE_MEMBERS),
    ("Manage Nicknames", Permissions::MANAGE_NICKNAMES),
    ("Manage Messages", Permissions::MANAGE_MESSAGES),
    ("Manage Webhooks", Permissions::MANAGE_WEBHOOKS),
    ("View Audit Log", Permissions::VIEW_AUDIT_LOG),
    ("Mention Everyone", Permissions::MENTION_EVERYONE),
];

/// "Administrator", or the notable permissions asked for and how many
/// others.
fn describe_permissions(bits: &str) -> Option<String> {
    let asked = Permissions::from_bits_truncate(bits.parse().ok()?);
    if asked.is_empty() {
        return None;
    }
    if asked.contains(Permissions::ADMINISTRATOR) {
        return Some("Administrator (everything)".to_owned());
    }
    let named: Vec<&str> = NAMED_PERMISSIONS
        .iter()
        .filter(|(_, p)| asked.contains(*p))
        .map(|(name, _)| *name)
        .collect();
    let others = asked.bits().count_ones() as usize - named.len();
    let mut text = named.join(", ");
    if others > 0 {
        if !text.is_empty() {
            text.push_str(", and ");
        }
        text.push_str(&format!("{others} more"));
    }
    Some(text)
}

/// The dialog adding an app: to one of your servers, or to your account.
fn open_install(session: Entity<Session>, app: &Value, window: &mut Window, cx: &mut App) {
    let Some(id) = app["id"].as_str().and_then(|id| id.parse().ok()) else {
        return;
    };
    let name = app["name"].as_str().unwrap_or("App").to_owned();
    let install = Install {
        session,
        app: Snowflake(id),
        name: name.clone(),
        server: InstallParams::of(app, "0"),
        account: InstallParams::of(app, "1"),
        guilds: None,
        guild: None,
        adding: false,
    };
    let view = cx.new(|cx| {
        install.load_guilds(cx);
        install
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(440.))
            .title(format!("Add {name}"))
            .child(view.clone())
    });
}

/// A server you could add an app to: its ID, name and icon.
type Choice = (Snowflake, String, Option<String>);

struct Install {
    session: Entity<Session>,
    app: Snowflake,
    name: String,
    server: Option<InstallParams>,
    account: Option<InstallParams>,
    /// Servers you may add it to (those you manage), None while loading.
    guilds: Option<Result<Vec<Choice>, String>>,
    guild: Option<Snowflake>,
    adding: bool,
}

/// The servers in an install preview where you can add apps.
fn manageable(preview: &Value) -> Vec<Choice> {
    preview["guilds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| {
            let permissions =
                Permissions::from_bits_truncate(g["permissions"].as_str()?.parse().ok()?);
            if !permissions.intersects(Permissions::MANAGE_GUILD | Permissions::ADMINISTRATOR) {
                return None;
            }
            let id = Snowflake(g["id"].as_str()?.parse().ok()?);
            let icon = g["icon"]
                .as_str()
                .map(|hash| format!("{}/icons/{id}/{hash}.png?size=64", cdn::CDN_BASE));
            Some((id, g["name"].as_str()?.to_owned(), icon))
        })
        .collect()
}

impl Install {
    fn load_guilds(&self, cx: &mut Context<Self>) {
        let Some(params) = &self.server else {
            return;
        };
        let (client, app) = (self.session.read(cx).client.clone(), self.app);
        let scopes = params.scopes.clone();
        cx.spawn(async move |this, cx| {
            let preview =
                on_tokio(async move { client.preview_install(app, &scopes, 0).await }).await;
            this.update(cx, |this, cx| {
                this.guilds = Some(
                    preview
                        .map(|preview| manageable(&preview))
                        .map_err(|err| err.to_string()),
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Adds it to `guild`, or to your account when that's None.
    fn add(&mut self, guild: Option<Snowflake>, window: &mut Window, cx: &mut Context<Self>) {
        let params = if guild.is_some() {
            self.server.clone()
        } else {
            self.account.clone()
        };
        let Some(params) = params else {
            return;
        };
        self.adding = true;
        cx.notify();
        let app = self.app;
        let request: Request<()> = Arc::new(move |client, mfa| {
            let params = params.clone();
            Box::pin(async move {
                client
                    .install_app(
                        app,
                        &params.scopes,
                        guild,
                        &params.permissions,
                        mfa.as_deref(),
                    )
                    .await
            })
        });
        let (session, this, name) = (self.session.clone(), cx.weak_entity(), self.name.clone());
        with_mfa(
            session.read(cx).client.clone(),
            request,
            move |result, window, cx| {
                this.update(cx, |this, cx| {
                    this.adding = false;
                    cx.notify();
                })
                .ok();
                let notice = match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        format!("Added {name}")
                    }
                    // Usually a captcha, which only the browser can show.
                    Err(err) => {
                        tracing::warn!("couldn't add {name}: {err}");
                        cx.open_url(&format!(
                            "https://discord.com/oauth2/authorize?client_id={app}"
                        ));
                        format!("Opened {name} in your browser to add it")
                    }
                };
                session.update(cx, |_, cx| cx.emit(SessionEvent::Notice(notice.into())));
            },
            window,
            cx,
        );
    }

    fn render_guilds(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let muted = |text: String| div().text_sm().text_color(palette.text_muted).child(text);
        let guilds = match &self.guilds {
            None => return muted("Loading your servers…".into()).into_any_element(),
            Some(Err(err)) => {
                return muted(format!("Couldn't load your servers: {err}")).into_any_element();
            }
            Some(Ok(guilds)) if guilds.is_empty() => {
                return muted("You don't manage any servers to add it to.".into())
                    .into_any_element();
            }
            Some(Ok(guilds)) => guilds,
        };
        div()
            .id("install-guilds")
            .max_h(px(240.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .children(guilds.iter().map(|(id, name, icon)| {
                let (id, picked) = (*id, self.guild == Some(*id));
                div()
                    .id(SharedString::from(format!("install-guild-{id}")))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(picked, |s| s.bg(palette.selected))
                    .hover(|s| s.bg(palette.hover))
                    .child(avatar(icon.clone().unwrap_or_default(), px(24.), None))
                    .child(div().text_sm().child(name.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.guild = Some(id);
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }
}

impl Render for Install {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let muted = |text: String| div().text_sm().text_color(palette.text_muted).child(text);
        let guild = self.guild;
        let any_guild = matches!(&self.guilds, Some(Ok(guilds)) if !guilds.is_empty());
        let server_part = self.server.as_ref().map(|params| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Add to a server"),
                )
                .children(
                    describe_permissions(&params.permissions)
                        .map(|asked| muted(format!("It asks for: {asked}"))),
                )
                .child(self.render_guilds(cx))
                .when(any_guild, |s| {
                    s.child(
                        Button::new("install-server")
                            .primary()
                            .label("Add to Server")
                            .loading(self.adding)
                            .disabled(guild.is_none() || self.adding)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if guild.is_some() {
                                    this.add(guild, window, cx);
                                }
                            })),
                    )
                })
        });
        let account_part = self.account.is_some().then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Add to your account"),
                )
                .child(muted(
                    "Use its commands anywhere, even where it isn't added.".into(),
                ))
                .child(
                    Button::new("install-account")
                        .secondary()
                        .label("Add to My Apps")
                        .loading(self.adding)
                        .disabled(self.adding)
                        .on_click(cx.listener(|this, _, window, cx| this.add(None, window, cx))),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(server_part)
            .children(account_part)
            .when(self.server.is_none() && self.account.is_none(), |s| {
                s.child(muted(format!("{} can't be added from here.", self.name)))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{InstallParams, describe_permissions};

    #[test]
    fn reads_how_an_app_installs() {
        let app = serde_json::json!({
            "integration_types_config": {
                "0": { "oauth2_install_params": { "scopes": ["bot", "applications.commands"], "permissions": "8" } },
                "1": {},
            }
        });
        let server = InstallParams::of(&app, "0").unwrap();
        assert_eq!(server.scopes, ["bot", "applications.commands"]);
        assert_eq!(server.permissions, "8");
        let account = InstallParams::of(&app, "1").unwrap();
        assert_eq!(account.scopes, ["applications.commands"]);
        let old =
            serde_json::json!({ "install_params": { "scopes": ["bot"], "permissions": "0" } });
        assert!(InstallParams::of(&old, "0").is_some() && InstallParams::of(&old, "1").is_none());
    }

    #[test]
    fn names_the_permissions_asked_for() {
        assert_eq!(
            describe_permissions("8").as_deref(),
            Some("Administrator (everything)")
        );
        assert_eq!(describe_permissions("0"), None);
        // Kick and Ban, plus Send Messages.
        assert_eq!(
            describe_permissions(&((1u64 << 1) | (1 << 2) | (1 << 11)).to_string()).as_deref(),
            Some("Kick Members, Ban Members, and 1 more")
        );
    }
}

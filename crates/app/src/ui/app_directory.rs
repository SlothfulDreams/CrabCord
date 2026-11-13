//! The App Directory: finding bots and apps by name or category, and
//! adding one, which Discord's own page in the browser finishes.

use crabcord_api::cdn;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::avatar::avatar;
use crate::session::{Session, on_tokio};
use crate::theme::palette;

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

    fn render_card(app: &Value, index: usize) -> Option<AnyElement> {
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
        let install = app["custom_install_url"].as_str().map_or_else(
            || format!("https://discord.com/oauth2/authorize?client_id={id}"),
            str::to_owned,
        );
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
                                .on_click(move |_, _, cx| cx.open_url(&install)),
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
                        .filter_map(|(i, app)| Self::render_card(app, i)),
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

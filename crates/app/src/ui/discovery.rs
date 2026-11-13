//! Server Discovery: browse public servers by category, search them, and
//! join one.

use crabcord_api::models::{DiscoverableGuild, DiscoveryCategory, DiscoveryPage};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;

/// Servers fetched per page, as the web client does.
const PAGE: u32 = 48;

pub fn open_discovery(session: Entity<Session>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| Discovery::new(session, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(880.))
            .title("Discover Servers")
            .child(view.clone())
    });
}

pub struct Discovery {
    session: Entity<Session>,
    search: Entity<InputState>,
    categories: Vec<DiscoveryCategory>,
    /// None for featured servers.
    category: Option<u32>,
    page: Option<Result<DiscoveryPage, String>>,
    /// Servers being joined, so their button waits.
    joining: Vec<crabcord_api::Snowflake>,
    _search: Subscription,
    _load: Option<Task<()>>,
}

impl Discovery {
    fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search for a server"));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.load(cx);
            }
        });
        let mut this = Self {
            session,
            search,
            categories: Vec::new(),
            category: None,
            page: None,
            joining: Vec::new(),
            _search: subscription,
            _load: None,
        };
        this.load_categories(cx);
        this.load(cx);
        this
    }

    fn load_categories(&self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let categories = on_tokio(async move { client.discovery_categories("en-US").await })
                .await
                .unwrap_or_default();
            this.update(cx, |this, cx| {
                this.categories = categories.into_iter().filter(|c| c.is_primary).collect();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Fetches the servers for the search or category picked.
    fn load(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        let query = self.search.read(cx).value().trim().to_owned();
        let category = self.category;
        self.page = None;
        self._load = Some(cx.spawn(async move |this, cx| {
            let page = on_tokio(async move {
                if query.is_empty() {
                    client.discoverable_guilds(category, 0, PAGE).await
                } else {
                    client
                        .search_discoverable_guilds(&query, category, 0, PAGE)
                        .await
                }
            })
            .await;
            this.update(cx, |this, cx| {
                this.page = Some(page.map_err(|e| e.to_string()));
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn pick_category(&mut self, category: Option<u32>, cx: &mut Context<Self>) {
        self.category = category;
        self.load(cx);
    }

    fn join(&mut self, guild: &DiscoverableGuild, cx: &mut Context<Self>) {
        let (id, name, web) = (guild.id, guild.name.clone(), guild.web_url());
        self.joining.push(id);
        let client = self.session.read(cx).client.clone();
        cx.spawn(async move |this, cx| {
            let joined = on_tokio(async move { client.join_guild(id).await }).await;
            this.update(cx, |this, cx| {
                this.joining.retain(|j| *j != id);
                this.session.update(cx, |_, cx| match joined {
                    Ok(()) => cx.emit(SessionEvent::Notice(format!("Joined {name}").into())),
                    // Usually a captcha, which only the browser can show.
                    Err(err) => {
                        tracing::warn!("couldn't join {name}: {err}");
                        cx.open_url(&web);
                        cx.emit(SessionEvent::Notice(
                            format!("Opened {name} in your browser to join").into(),
                        ));
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_card(&self, guild: &DiscoverableGuild, cx: &Context<Self>) -> impl IntoElement {
        let palette = palette();
        let joined = self.session.read(cx).store.guilds.contains_key(&guild.id);
        let joining = self.joining.contains(&guild.id);
        let card_guild = guild.clone();
        let web = guild.web_url();
        div()
            .w(px(264.))
            .rounded_lg()
            .overflow_hidden()
            .bg(palette.sidebar)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(110.))
                    .w_full()
                    .overflow_hidden()
                    .bg(palette.rail)
                    .when_some(guild.splash_url(528), |s, url| {
                        s.child(img(url).size_full().object_fit(ObjectFit::Cover))
                    }),
            )
            .child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(avatar(
                                guild.icon_url(64).unwrap_or_default(),
                                px(32.),
                                None,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::BOLD)
                                    .child(guild.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .h(px(54.))
                            .overflow_hidden()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(guild.description.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_faint)
                            .child(format!(
                                "{} Online · {} Members",
                                super::format_count(guild.approximate_presence_count),
                                super::format_count(guild.approximate_member_count)
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new(SharedString::from(format!("join-{}", guild.id)))
                                    .small()
                                    .primary()
                                    .label(if joined {
                                        "Joined"
                                    } else if joining {
                                        "Joining…"
                                    } else {
                                        "Join"
                                    })
                                    .disabled(joined || joining)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.join(&card_guild, cx);
                                    })),
                            )
                            // Discovery lists only servers that can be
                            // previewed.
                            .when(!joined, |s| {
                                let id = guild.id;
                                s.child(
                                    Button::new(SharedString::from(format!("preview-{id}")))
                                        .small()
                                        .secondary()
                                        .label("Preview")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.session.update(cx, |session, cx| {
                                                session.preview_guild(id, cx);
                                            });
                                        })),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!("view-{}", guild.id)))
                                    .small()
                                    .ghost()
                                    .label("View in Browser")
                                    .on_click(move |_, _, cx| cx.open_url(&web)),
                            ),
                    ),
            )
    }
}

impl Render for Discovery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let chip = |id: SharedString, label: String, value: Option<u32>, selected: bool| {
            Button::new(id)
                .small()
                .label(label)
                .map(|b| if selected { b.primary() } else { b.ghost() })
                .on_click(cx.listener(move |this, _, _, cx| this.pick_category(value, cx)))
        };
        let results: AnyElement = match &self.page {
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
            Some(Ok(page)) if page.guilds.is_empty() => div()
                .p_4()
                .text_color(palette.text_muted)
                .child("No servers found.")
                .into_any_element(),
            Some(Ok(page)) => div()
                .flex()
                .flex_wrap()
                .gap_3()
                .children(page.guilds.iter().map(|g| self.render_card(g, cx)))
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
                        Button::new("discovery-search")
                            .primary()
                            .label("Search")
                            .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                    )
                    .child(
                        Button::new("discovery-apps")
                            .secondary()
                            .label("Browse Apps")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let session = this.session.clone();
                                window.close_dialog(cx);
                                super::app_directory::open(session, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(chip(
                        "category-all".into(),
                        "Featured".into(),
                        None,
                        self.category.is_none(),
                    ))
                    .children(self.categories.iter().map(|c| {
                        chip(
                            SharedString::from(format!("category-{}", c.id)),
                            c.name.clone(),
                            Some(c.id),
                            self.category == Some(c.id),
                        )
                    })),
            )
            .child(
                div()
                    .id("discovery-results")
                    .h(px(520.))
                    .overflow_y_scroll()
                    .child(results),
            )
    }
}

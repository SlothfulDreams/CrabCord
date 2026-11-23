//! The GIF and sticker picker: GIFs from Discord's GIF search, and the
//! stickers of your servers.

use std::time::Duration;

use crabcord_api::{Gif, GifCategory, Snowflake};
use crabcord_store::Store;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, on_tokio};
use crate::theme::palette;
use crate::ui::media::{lottie, media};

/// How long typing pauses before searching.
const SEARCH_DELAY: Duration = Duration::from_millis(350);
/// Two GIF columns, with a gap between.
const GIF_WIDTH: f32 = 229.;
const STICKER_SIZE: f32 = 88.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Gifs,
    Stickers,
}

pub enum MediaPickerEvent {
    /// Send this GIF's link.
    Gif {
        url: String,
    },
    Sticker(Snowflake),
    /// Switch to the emoji picker.
    Emoji,
    Dismissed,
}

impl EventEmitter<MediaPickerEvent> for MediaPicker {}

pub struct MediaPicker {
    session: Entity<Session>,
    guild: Option<Snowflake>,
    tab: Tab,
    search: Entity<InputState>,
    categories: Vec<GifCategory>,
    /// Results for the last search; None while showing categories.
    gifs: Option<Vec<Gif>>,
    /// What the shown GIFs were found for, sent along when one is picked.
    query: String,
    loading: bool,
    _search: Option<Task<()>>,
    _subscription: Subscription,
}

impl MediaPicker {
    pub fn new(
        session: Entity<Session>,
        guild: Option<Snowflake>,
        tab: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.schedule_search(cx);
            }
        });
        window.focus(&search.read(cx).focus_handle(cx), cx);
        let mut this = Self {
            session,
            guild,
            tab,
            search,
            categories: Vec::new(),
            gifs: None,
            query: String::new(),
            loading: false,
            _search: None,
            _subscription: subscription,
        };
        this.load_categories(cx);
        this
    }

    fn load_categories(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        self._search = Some(cx.spawn(async move |this, cx| {
            let categories = on_tokio(async move { client.gif_categories().await })
                .await
                .inspect_err(|err| tracing::warn!("couldn't load the GIF categories: {err}"));
            this.update(cx, |this, cx| {
                this.categories = categories.unwrap_or_default();
                cx.notify();
            })
            .ok();
        }));
    }

    /// Searches once typing pauses; an empty search shows the categories.
    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        if self.tab == Tab::Stickers {
            cx.notify();
            return;
        }
        let query = self.search.read(cx).value().trim().to_owned();
        if query.is_empty() {
            self.gifs = None;
            self._search = None;
            cx.notify();
            return;
        }
        self.run_search(query, SEARCH_DELAY, cx);
    }

    /// Shows the GIFs for `query` ("Trending" lists what's trending).
    fn run_search(&mut self, query: String, delay: Duration, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        self.loading = true;
        self._search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let term = query.clone();
            let gifs = on_tokio(async move {
                if term == TRENDING {
                    client.trending_gifs().await
                } else {
                    client.search_gifs(&term).await
                }
            })
            .await
            .inspect_err(|err| tracing::warn!("couldn't search for GIFs: {err}"));
            this.update(cx, |this, cx| {
                this.loading = false;
                this.gifs = Some(gifs.unwrap_or_default());
                this.query = query;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn pick_gif(&mut self, gif: &Gif, cx: &mut Context<Self>) {
        let (client, id, query) = (
            self.session.read(cx).client.clone(),
            gif.id.clone(),
            self.query.clone(),
        );
        // The web client reports picks; nothing waits on it.
        cx.background_spawn(on_tokio(async move {
            if let Err(err) = client.gif_selected(&id, &query).await {
                tracing::debug!("couldn't report the GIF picked: {err}");
            }
        }))
        .detach();
        cx.emit(MediaPickerEvent::Gif {
            url: gif.url.clone(),
        });
    }

    fn render_gifs(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        if self.loading && self.gifs.is_none() {
            return message("Searching…");
        }
        let Some(gifs) = &self.gifs else {
            // Categories, with Trending first.
            let trending = std::iter::once((TRENDING.to_owned(), None));
            let tiles = trending
                .chain(
                    self.categories
                        .iter()
                        .map(|c| (c.name.clone(), Some(c.src.clone()))),
                )
                .enumerate()
                .map(|(index, (name, src))| {
                    let term = name.clone();
                    div()
                        .id(ElementId::Integer(index as u64))
                        .relative()
                        .w(px(GIF_WIDTH))
                        .h(px(100.))
                        .rounded_md()
                        .overflow_hidden()
                        .bg(palette.input)
                        .cursor_pointer()
                        .children(
                            src.map(|src| media(src).size_full().object_fit(ObjectFit::Cover)),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(black().opacity(0.45))
                                .font_weight(FontWeight::BOLD)
                                .text_color(white())
                                .child(name),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_search(term.clone(), Duration::ZERO, cx);
                        }))
                });
            return grid(tiles);
        };
        if gifs.is_empty() {
            return message("No GIFs found.");
        }
        let tiles = gifs.iter().enumerate().map(|(index, gif)| {
            let height = if gif.width == 0 {
                GIF_WIDTH
            } else {
                (GIF_WIDTH * gif.height as f32 / gif.width as f32).clamp(60., 260.)
            };
            let picked = gif.clone();
            div()
                .id(ElementId::Integer(index as u64))
                .w(px(GIF_WIDTH))
                .h(px(height))
                .rounded_md()
                .overflow_hidden()
                .bg(palette.input)
                .cursor_pointer()
                .child(
                    media(gif.src.clone())
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.pick_gif(&picked, cx)))
        });
        grid(tiles)
    }

    fn render_stickers(&self, store: &Store, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let query = self.search.read(cx).value().trim().to_lowercase();
        // This server's stickers first, then the rest.
        let mut guilds: Vec<_> = store.guilds_in_order().collect();
        guilds.sort_by_key(|g| Some(g.properties.id) != self.guild);
        let tiles: Vec<_> = guilds
            .iter()
            .flat_map(|g| &g.stickers)
            .filter(|s| s.available)
            .filter(|s| query.is_empty() || s.name.to_lowercase().contains(&query))
            .map(|sticker| {
                let id = sticker.id;
                let url = crabcord_api::cdn::sticker(id, sticker.format_type, 160);
                let picture =
                    if sticker.format_type == crabcord_api::models::StickerItem::FORMAT_LOTTIE {
                        lottie(url, 160)
                    } else {
                        media(url)
                    };
                div()
                    .id(ElementId::Integer(id.0))
                    .size(px(STICKER_SIZE))
                    .p_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover))
                    .child(picture.size_full())
                    .tooltip({
                        let name = sticker.name.clone();
                        move |window, cx| {
                            component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                        }
                    })
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(MediaPickerEvent::Sticker(id))),
                    )
            })
            .collect();
        if tiles.is_empty() {
            return message("No stickers here.");
        }
        grid(tiles.into_iter())
    }
}

/// The category that lists what's trending rather than searching.
const TRENDING: &str = "Trending";

fn grid(tiles: impl Iterator<Item = impl IntoElement>) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .gap(px(8.))
        .children(tiles)
        .into_any_element()
}

fn message(text: &'static str) -> AnyElement {
    div()
        .p_4()
        .text_sm()
        .text_color(palette().text_muted)
        .child(text)
        .into_any_element()
}

impl Render for MediaPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let tab = |id: &'static str, label: &'static str, which: Tab, cx: &Context<Self>| {
            super::emoji_picker::expression_tab(id, label, self.tab == which).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.tab = which;
                    cx.notify();
                },
            ))
        };
        let body = match self.tab {
            Tab::Gifs => self.render_gifs(cx),
            Tab::Stickers => self.render_stickers(&self.session.read(cx).store, cx),
        };
        div()
            .id("media-picker")
            .w(px(super::emoji_picker::PICKER_WIDTH))
            .h(px(super::emoji_picker::PICKER_HEIGHT))
            .pt_4()
            .px_4()
            .pb_2()
            .rounded(px(8.))
            .bg(palette.input)
            .border_1()
            .border_color(palette.chip)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_3()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(MediaPickerEvent::Dismissed)))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .gap_2()
                    .child(tab("gif-tab", "GIFs", Tab::Gifs, cx))
                    .child(tab("sticker-tab", "Stickers", Tab::Stickers, cx))
                    .child(
                        super::emoji_picker::expression_tab("emoji-tab", "Emoji", false)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(MediaPickerEvent::Emoji))),
                    ),
            )
            .child(Input::new(&self.search))
            .child(
                div()
                    .id("media-picker-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

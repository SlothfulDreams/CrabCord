//! Emoji picker: the current server's emoji, other servers' emoji, then the
//! unicode set, filtered by a search box.

use std::ops::Range;

use crabcord_api::Snowflake;
use crabcord_api::models::PartialEmoji;
use crabcord_store::Store;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::image_cache::with_image_cache;
use crate::session::Session;
use crate::theme::{EMOJI_FONT, palette};

const COLUMNS: usize = 9;
const CELL: f32 = 40.;

#[derive(Debug, Clone)]
pub struct PickerEmoji {
    pub emoji: PartialEmoji,
    /// Shortcode without colons.
    pub name: String,
    /// The server it belongs to, or its unicode category.
    pub section: SharedString,
}

impl PickerEmoji {
    /// What to insert into the composer.
    pub fn as_text(&self) -> String {
        match self.emoji.id {
            Some(id) if self.emoji.animated => format!("<a:{}:{id}>", self.name),
            Some(id) => format!("<:{}:{id}>", self.name),
            None => self.emoji.name.clone().unwrap_or_default(),
        }
    }
}

pub enum PickerEvent {
    Picked(PickerEmoji),
    Dismissed,
}

/// A row of the picker grid: a section title or up to `COLUMNS` emoji.
enum PickerRow {
    Header(SharedString),
    Emoji(Range<usize>),
}

pub struct EmojiPicker {
    session: Entity<Session>,
    guild: Option<Snowflake>,
    search: Entity<InputState>,
    items: Vec<PickerEmoji>,
    rows: Vec<PickerRow>,
    scroll: UniformListScrollHandle,
    /// The emoji under the pointer, named in the footer.
    hovered: Option<usize>,
    _subscription: Subscription,
}

impl EventEmitter<PickerEvent> for EmojiPicker {}

impl EmojiPicker {
    pub fn new(
        session: Entity<Session>,
        guild: Option<Snowflake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find the perfect emoji"));
        let subscription = cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.refresh(cx),
                InputEvent::PressEnter { .. } => {
                    if let Some(first) = this.items.first().cloned() {
                        cx.emit(PickerEvent::Picked(first));
                    }
                }
                _ => {}
            },
        );
        window.focus(&search.read(cx).focus_handle(cx), cx);
        let mut this = Self {
            session,
            guild,
            search,
            items: Vec::new(),
            rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            hovered: None,
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_lowercase();
        self.items = search_emoji(&self.session.read(cx).store, self.guild, &query, usize::MAX);
        self.rows = layout_rows(&self.items);
        self.hovered = None;
        cx.notify();
    }
}

/// Groups consecutive emoji of the same section under a header.
fn layout_rows(items: &[PickerEmoji]) -> Vec<PickerRow> {
    let mut rows = Vec::new();
    let mut start = 0;
    while start < items.len() {
        let section = &items[start].section;
        let end = items[start..]
            .iter()
            .position(|item| &item.section != section)
            .map_or(items.len(), |len| start + len);
        rows.push(PickerRow::Header(section.clone()));
        for row_start in (start..end).step_by(COLUMNS) {
            rows.push(PickerRow::Emoji(row_start..(row_start + COLUMNS).min(end)));
        }
        start = end;
    }
    rows
}

/// An emoji's picture (custom) or glyph (unicode) at `size`.
fn emoji_face(item: &PickerEmoji, size: Pixels) -> AnyElement {
    match item.emoji.url(64) {
        Some(url) => super::media::media(url).size(size).into_any_element(),
        None => div()
            .text_size(size * 0.85)
            .font_family(EMOJI_FONT)
            .child(item.emoji.name.clone().unwrap_or_default())
            .into_any_element(),
    }
}

fn group_name(group: emojis::Group) -> &'static str {
    match group {
        emojis::Group::SmileysAndEmotion => "Smileys & Emotion",
        emojis::Group::PeopleAndBody => "People & Body",
        emojis::Group::AnimalsAndNature => "Animals & Nature",
        emojis::Group::FoodAndDrink => "Food & Drink",
        emojis::Group::TravelAndPlaces => "Travel & Places",
        emojis::Group::Activities => "Activities",
        emojis::Group::Objects => "Objects",
        emojis::Group::Symbols => "Symbols",
        emojis::Group::Flags => "Flags",
    }
}

/// Custom emoji the user may use here, then unicode emoji, matching `query`.
pub fn search_emoji(
    store: &Store,
    guild: Option<Snowflake>,
    query: &str,
    limit: usize,
) -> Vec<PickerEmoji> {
    let premium = store
        .me
        .as_ref()
        .is_some_and(|me| me.premium_type.unwrap_or(0) > 0);
    let matches = |name: &str| query.is_empty() || name.to_lowercase().contains(query);

    let mut guilds: Vec<_> = guild
        .and_then(|g| store.guilds.get(&g))
        .into_iter()
        .collect();
    if premium {
        guilds.extend(store.guilds_in_order().filter(|g| Some(g.id()) != guild));
    }
    let custom = guilds.into_iter().flat_map(|g| {
        let section = SharedString::from(g.properties.name.clone());
        g.emojis
            .iter()
            .filter(|e| e.available || e.id.is_none())
            .map(move |e| (section.clone(), e))
    });
    let mut items: Vec<PickerEmoji> = custom
        .filter_map(|(section, emoji)| {
            let name = emoji.name.clone()?;
            matches(&name).then(|| PickerEmoji {
                emoji: emoji.into(),
                name,
                section,
            })
        })
        .take(limit)
        .collect();

    for emoji in emojis::iter() {
        if items.len() >= limit {
            break;
        }
        if emoji
            .skin_tone()
            .is_some_and(|tone| tone != emojis::SkinTone::Default)
        {
            continue;
        }
        let Some(code) = emoji.shortcode() else {
            continue;
        };
        let hit = matches(code) || emoji.shortcodes().any(matches) || matches(emoji.name());
        if hit {
            items.push(PickerEmoji {
                emoji: PartialEmoji::unicode(emoji.as_str()),
                name: code.to_owned(),
                section: group_name(emoji.group()).into(),
            });
        }
    }
    items
}

impl Render for EmojiPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let list = uniform_list(
            "emoji-grid",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .map(|row| {
                        let (start, end) = match &this.rows[row] {
                            PickerRow::Header(title) => {
                                return div()
                                    .h(px(CELL))
                                    .px_1()
                                    .pb_1()
                                    .flex()
                                    .items_end()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_muted)
                                    .child(title.to_uppercase())
                                    .into_any_element();
                            }
                            PickerRow::Emoji(range) => (range.start, range.end),
                        };
                        let row = div().flex().children(
                            this.items[start..end].iter().cloned().enumerate().map(
                                |(offset, item)| {
                                    let index = start + offset;
                                    div()
                                        .id(ElementId::Integer(index as u64))
                                        .size(px(CELL))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(palette.hover))
                                        .child(emoji_face(&item, px(28.)))
                                        .on_hover(cx.listener(
                                            move |this, hovered: &bool, _, cx| {
                                                if *hovered && this.hovered != Some(index) {
                                                    this.hovered = Some(index);
                                                    cx.notify();
                                                }
                                            },
                                        ))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(PickerEvent::Picked(item.clone()));
                                        }))
                                },
                            ),
                        );
                        with_image_cache(row, cx)
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .h_full();

        // One button per section, showing its first emoji, that scrolls to it.
        let sections = self.rows.iter().enumerate().filter_map(|(row, entry)| {
            let PickerRow::Header(title) = entry else {
                return None;
            };
            let Some(PickerRow::Emoji(first)) = self.rows.get(row + 1) else {
                return None;
            };
            let item = &self.items[first.start];
            let scroll = self.scroll.clone();
            Some(
                div()
                    .id(ElementId::Name(format!("section-{row}").into()))
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover))
                    .child(emoji_face(item, px(22.)))
                    .tooltip({
                        let title = title.clone();
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(title.clone())
                                .build(window, cx)
                        }
                    })
                    .on_click(move |_, _, _| scroll.scroll_to_item(row, ScrollStrategy::Top)),
            )
        });
        let footer = self.hovered.and_then(|i| self.items.get(i)).map(|item| {
            div()
                .flex_none()
                .h(px(36.))
                .flex()
                .items_center()
                .gap_2()
                .child(emoji_face(item, px(24.)))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!(":{}:", item.name)),
                )
        });

        div()
            .id("emoji-picker")
            .w(px(CELL * COLUMNS as f32 + 24. + 40.))
            .h(px(420.))
            .p_3()
            .rounded_lg()
            .bg(palette.sidebar)
            .border_1()
            .border_color(palette.divider)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_2()
            .occlude()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PickerEvent::Dismissed)))
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(PickerEvent::Dismissed);
                }
            }))
            .child(Input::new(&self.search))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .id("emoji-sections")
                            .flex_none()
                            .w(px(32.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .overflow_y_scroll()
                            .children(sections),
                    )
                    .child(div().flex_1().min_w_0().child(list)),
            )
            .children(footer)
    }
}

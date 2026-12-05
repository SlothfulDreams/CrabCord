//! Emoji picker: the current server's emoji, other servers' emoji, then the
//! unicode set, filtered by a search box.

use std::ops::Range;

use crabcord_api::Snowflake;
use crabcord_api::models::PartialEmoji;
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::settings::AppSettings;
use crate::theme::{EMOJI_FONT, palette};
use crate::ui::image_cache::with_image_cache;

const COLUMNS: usize = 9;
const CELL: f32 = 48.;
/// The picker's size, the same as the GIF and sticker picker's.
pub const PICKER_WIDTH: f32 = 498.;
pub const PICKER_HEIGHT: f32 = 486.;

#[derive(Debug, Clone)]
pub struct PickerEmoji {
    pub emoji: PartialEmoji,
    /// Shortcode without colons.
    pub name: String,
    /// The server it belongs to, or its unicode category.
    pub section: SharedString,
}

impl PickerEmoji {
    /// What to insert into the composer: unicode emoji themselves, custom
    /// ones as `:name:`, which [`expand_custom_emoji`] turns into Discord's
    /// syntax on sending.
    pub fn as_text(&self) -> String {
        match self.emoji.id {
            Some(_) => format!(":{}:", self.name),
            None => self.emoji.name.clone().unwrap_or_default(),
        }
    }
}

pub enum PickerEvent {
    Picked(PickerEmoji),
    /// Switch to the GIF or sticker picker.
    Media(super::media_picker::Tab),
    Dismissed,
}

/// A row of the picker grid: a section title or up to `COLUMNS` emoji.
enum PickerRow {
    Header(SharedString, SectionMark),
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
    /// Whether the GIF and sticker tabs show: not when picking a reaction.
    tabs: bool,
    _subscription: Subscription,
}

impl EventEmitter<PickerEvent> for EmojiPicker {}

impl EmojiPicker {
    /// Discord's skin tone selector: a clapping hand in the chosen tone,
    /// opening all six.
    fn skin_tone_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::button::ButtonVariants as _;
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
        let now = usize::from(crate::settings::skin_tone());
        let this = cx.weak_entity();
        gpui_kit::component::button::Button::new("skin-tone")
            .text()
            .size_10()
            .child(
                div()
                    .font_family(crate::theme::EMOJI_FONT)
                    .text_size(px(24.))
                    .child(clapping(now)),
            )
            .tooltip(format!(
                "Select emoji skin tone, {}",
                SKIN_TONE_NAMES[now.min(5)]
            ))
            .dropdown_menu(move |mut menu, _, _| {
                for (tone, name) in SKIN_TONE_NAMES.into_iter().enumerate() {
                    let this = this.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .font_family(crate::theme::EMOJI_FONT)
                                        .text_size(px(22.))
                                        .child(clapping(tone)),
                                )
                                .child(div().text_sm().child(name))
                        })
                        .checked(tone == now)
                        .on_click(move |_, _, cx| {
                            let tone = tone as u8;
                            crate::settings::AppSettings::update(cx, |s| s.emoji_skin_tone = tone);
                            this.update(cx, |picker, cx| picker.refresh(cx)).ok();
                        }),
                    );
                }
                menu
            })
    }
}

impl EmojiPicker {
    pub fn new(
        session: Entity<Session>,
        guild: Option<Snowflake>,
        tabs: bool,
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
                        pick(first, cx);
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
            tabs,
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let store = &self.session.read(cx).store;
        let mut items = Vec::new();
        if query.is_empty() {
            items.extend(
                AppSettings::get(cx)
                    .frequent_emoji
                    .iter()
                    .map(|emoji| PickerEmoji {
                        emoji: emoji.clone(),
                        name: emoji.name.clone().map_or_default(|name| {
                            if emoji.id.is_some() {
                                name
                            } else {
                                emojis::get(&name)
                                    .and_then(emojis::Emoji::shortcode)
                                    .map_or(name, str::to_owned)
                            }
                        }),
                        section: FREQUENT.into(),
                    }),
            );
        }
        items.extend(search_emoji(store, self.guild, &query, usize::MAX));
        self.items = items;
        self.rows = layout_rows(store, &self.items);
        self.hovered = None;
        cx.notify();
    }
}

/// Remembers the emoji for Frequently Used, then hands it over.
fn pick(item: PickerEmoji, cx: &mut Context<EmojiPicker>) {
    AppSettings::update(cx, |s| s.note_emoji(&item.emoji));
    cx.emit(PickerEvent::Picked(item));
}

/// Groups consecutive emoji of the same section under a header.
fn layout_rows(store: &Store, items: &[PickerEmoji]) -> Vec<PickerRow> {
    let mut rows = Vec::new();
    let mut start = 0;
    while start < items.len() {
        let section = &items[start].section;
        let end = items[start..]
            .iter()
            .position(|item| &item.section != section)
            .map_or(items.len(), |len| start + len);
        rows.push(PickerRow::Header(
            section.clone(),
            section_mark(store, section),
        ));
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
        Some(url) => crate::ui::media::media(url).size(size).into_any_element(),
        None => div()
            .text_size(size * 0.85)
            .font_family(EMOJI_FONT)
            .child(item.emoji.name.clone().unwrap_or_default())
            .into_any_element(),
    }
}

/// Discord's names for the unicode categories, which fold smileys and
/// people together.
fn group_name(group: emojis::Group) -> &'static str {
    match group {
        emojis::Group::SmileysAndEmotion | emojis::Group::PeopleAndBody => "People",
        emojis::Group::AnimalsAndNature => "Nature",
        emojis::Group::FoodAndDrink => "Food",
        emojis::Group::TravelAndPlaces => "Travel",
        emojis::Group::Activities => "Activities",
        emojis::Group::Objects => "Objects",
        emojis::Group::Symbols => "Symbols",
        emojis::Group::Flags => "Flags",
    }
}

const FREQUENT: &str = "Frequently Used";

/// The mark for a section in the rail and its heading: a server's icon, or
/// one of Discord's category icons.
fn section_mark(store: &Store, section: &str) -> SectionMark {
    let icon = match section {
        FREQUENT => IconName::Clock,
        "People" => return SectionMark::Path(crate::assets::SMILE),
        "Nature" => IconName::Leaf,
        "Food" => IconName::Apple,
        "Activities" => IconName::Gamepad2,
        "Travel" => IconName::Bike,
        "Objects" => IconName::Lightbulb,
        "Symbols" => IconName::Heart,
        "Flags" => IconName::Flag,
        guild => {
            return store
                .guilds
                .values()
                .find(|g| g.properties.name == guild)
                .and_then(|g| g.properties.icon_url(64))
                .map_or(SectionMark::Icon(IconName::Users), SectionMark::Image);
        }
    };
    SectionMark::Icon(icon)
}

#[derive(Clone)]
enum SectionMark {
    Image(String),
    Icon(IconName),
    /// One of CrabCord's own icons, by its asset path.
    Path(&'static str),
}

impl SectionMark {
    fn render(&self, size: Pixels, color: Hsla) -> AnyElement {
        match self {
            Self::Image(url) => img(url.clone())
                .size(size)
                .rounded_full()
                .flex_none()
                .into_any_element(),
            Self::Icon(icon) => Icon::new(*icon)
                .size(size)
                .flex_none()
                .text_color(color)
                .into_any_element(),
            Self::Path(path) => Icon::empty()
                .path(*path)
                .size(size)
                .flex_none()
                .text_color(color)
                .into_any_element(),
        }
    }
}

/// `text` with each `:name:` of a custom emoji you may use here written as
/// Discord's `<:name:id>`, as its own client does on sending.
pub fn expand_custom_emoji(store: &Store, guild: Option<Snowflake>, text: &str) -> String {
    if !text.contains(':') {
        return text.to_owned();
    }
    let mut usable = std::collections::HashMap::new();
    for item in search_emoji(store, guild, "", usize::MAX) {
        if item.emoji.id.is_some() {
            usable.entry(item.name.clone()).or_insert(item.emoji);
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(':') {
        let after = &rest[start + 1..];
        let name_len = after
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(after.len());
        let emoji = (name_len > 0 && after[name_len..].starts_with(':'))
            .then(|| usable.get(&after[..name_len]))
            .flatten();
        match emoji.and_then(|e| Some((e, e.id?))) {
            Some((emoji, id)) => {
                out.push_str(&rest[..start]);
                let prefix = if emoji.animated { "a" } else { "" };
                out.push_str(&format!("<{prefix}:{}:{id}>", &after[..name_len]));
                rest = &after[name_len + 1..];
            }
            None => {
                out.push_str(&rest[..=start]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The tones the picker's hand offers, in Discord's order.
const SKIN_TONES: [emojis::SkinTone; 6] = [
    emojis::SkinTone::Default,
    emojis::SkinTone::Light,
    emojis::SkinTone::MediumLight,
    emojis::SkinTone::Medium,
    emojis::SkinTone::MediumDark,
    emojis::SkinTone::Dark,
];

/// What Discord calls each tone.
const SKIN_TONE_NAMES: [&str; 6] = [
    "Default",
    "Light skin tone",
    "Medium-light skin tone",
    "Medium skin tone",
    "Medium-dark skin tone",
    "Dark skin tone",
];

/// 👏 in `tone`.
fn clapping(tone: usize) -> &'static str {
    emojis::get("👏")
        .and_then(|e| e.with_skin_tone(SKIN_TONES[tone.min(5)]))
        .map_or("👏", |e| e.as_str())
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
            let name = emoji.name.as_deref()?;
            matches(name).then(|| PickerEmoji {
                emoji: emoji.into(),
                name: name.to_owned(),
                section,
            })
        })
        .take(limit)
        .collect();

    let tone = SKIN_TONES[usize::from(crate::settings::skin_tone().min(5))];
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
        // Shown, and picked, in the chosen skin tone where it has one.
        let shown = emoji.with_skin_tone(tone).unwrap_or(emoji);
        let Some(code) = emoji.shortcode() else {
            continue;
        };
        let hit = matches(code) || emoji.shortcodes().any(matches) || matches(emoji.name());
        if hit {
            items.push(PickerEmoji {
                emoji: PartialEmoji::unicode(shown.as_str()),
                name: code.to_owned(),
                section: group_name(emoji.group()).into(),
            });
        }
    }
    items
}

/// The GIFs / Stickers / Emoji tabs at the top of Discord's expression
/// picker.
pub fn expression_tab(id: &'static str, label: &'static str, selected: bool) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .px_3()
        .py_2()
        .rounded(px(8.))
        .cursor_pointer()
        .text_sm()
        .line_height(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if selected {
            palette.strong
        } else {
            palette.text
        })
        .when(selected, |s| s.bg(palette.chip_strong))
        .when(!selected, |s| s.hover(|s| s.bg(palette.chip)))
        .child(label)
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
                            PickerRow::Header(title, mark) => {
                                return div()
                                    .h(px(CELL))
                                    .pl_2()
                                    .pr_1()
                                    .pt_4()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_subtle)
                                    .child(mark.render(px(16.), palette.text_subtle))
                                    .child(title.clone())
                                    .into_any_element();
                            }
                            PickerRow::Emoji(range) => (range.start, range.end),
                        };
                        let row = div().pl_2().flex().children(
                            this.items[start..end].iter().cloned().enumerate().map(
                                |(offset, item)| {
                                    let index = start + offset;
                                    div()
                                        .id(ElementId::Integer(index as u64))
                                        .size(px(CELL))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(8.))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(palette.chip))
                                        .child(emoji_face(&item, px(40.)))
                                        .on_hover(cx.listener(
                                            move |this, hovered: &bool, _, cx| {
                                                if *hovered && this.hovered != Some(index) {
                                                    this.hovered = Some(index);
                                                    cx.notify();
                                                }
                                            },
                                        ))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            pick(item.clone(), cx);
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

        // One button per section in the rail, which scrolls to it.
        let mut first_guild = true;
        let mut sections: Vec<AnyElement> = Vec::new();
        for (row, entry) in self.rows.iter().enumerate() {
            let PickerRow::Header(title, mark) = entry else {
                continue;
            };
            let is_image = matches!(mark, SectionMark::Image(_));
            // Discord puts a line between the servers and the categories.
            if !is_image && !first_guild && title.as_ref() == "People" {
                sections.push(
                    div()
                        .flex_none()
                        .w_8()
                        .my_2()
                        .h(px(1.))
                        .bg(palette.chip)
                        .into_any_element(),
                );
            }
            if is_image {
                first_guild = false;
            }
            let scroll = self.scroll.clone();
            sections.push(
                div()
                    .id(ElementId::Name(format!("section-{row}").into()))
                    .size_8()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.chip))
                    .child(mark.render(
                        if is_image { px(32.) } else { px(24.) },
                        palette.text_subtle,
                    ))
                    .tooltip({
                        let title = title.clone();
                        move |_, cx| crate::ui::tip_view(title.clone(), cx)
                    })
                    .on_click(move |_, _, _| scroll.scroll_to_item(row, ScrollStrategy::Top))
                    .into_any_element(),
            );
        }
        let shown = self.hovered.or((!self.items.is_empty()).then_some(0));
        let footer = shown.and_then(|i| self.items.get(i)).map(|item| {
            div()
                .flex_none()
                .h_12()
                .px_4()
                .bg(palette.chat)
                .flex()
                .items_center()
                .gap_2()
                .child(emoji_face(item, px(28.)))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .child(format!(":{}:", item.name)),
                )
        });

        div()
            .id("emoji-picker")
            .w(px(PICKER_WIDTH))
            .h(px(if self.tabs {
                PICKER_HEIGHT
            } else {
                PICKER_HEIGHT - 42.
            }))
            .pt_4()
            .rounded(px(8.))
            .bg(palette.input)
            .border_1()
            .border_color(palette.chip)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap_3()
            .occlude()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PickerEvent::Dismissed)))
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(PickerEvent::Dismissed);
                }
            }))
            .when(self.tabs, |s| {
                s.child(
                    div()
                        .px_4()
                        .flex()
                        .gap_2()
                        .child(
                            expression_tab("gif-tab", "GIFs", false).on_click(cx.listener(
                                |_, _, _, cx| {
                                    cx.emit(PickerEvent::Media(super::media_picker::Tab::Gifs));
                                },
                            )),
                        )
                        .child(expression_tab("sticker-tab", "Stickers", false).on_click(
                            cx.listener(|_, _, _, cx| {
                                cx.emit(PickerEvent::Media(super::media_picker::Tab::Stickers));
                            }),
                        ))
                        .child(expression_tab("emoji-tab", "Emoji", true)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .px_4()
                            .pb_3()
                            .border_b_1()
                            .border_color(palette.chip)
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(300.))
                                    .h_10()
                                    .px_1()
                                    .flex()
                                    .items_center()
                                    .rounded(px(8.))
                                    .bg(black().opacity(0.08))
                                    .border_1()
                                    .border_color(palette.accent)
                                    .child(
                                        Input::new(&self.search).appearance(false).prefix(
                                            Icon::new(IconName::Search)
                                                .size_4()
                                                .text_color(palette.text),
                                        ),
                                    ),
                            )
                            .child(self.skin_tone_button(cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(
                                div()
                                    .id("emoji-sections")
                                    .flex_none()
                                    .w_12()
                                    .h_full()
                                    .py_2()
                                    .bg(palette.chat)
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap_0p5()
                                    .overflow_y_scroll()
                                    .children(sections),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().flex_1().min_h_0().child(list))
                                    .children(footer),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::expand_custom_emoji;

    #[test]
    fn leaves_text_without_known_emoji_alone() {
        let store = crabcord_store::Store::new();
        for text in ["hi", "at 10:30: lunch", ":nope: :", "a::b"] {
            assert_eq!(expand_custom_emoji(&store, None, text), text);
        }
    }
}

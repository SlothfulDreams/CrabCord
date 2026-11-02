//! Emoji picker: the current server's emoji, other servers' emoji, then the
//! unicode set, filtered by a search box.

use crabcord_api::Snowflake;
use crabcord_api::models::PartialEmoji;
use crabcord_store::Store;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::theme::{EMOJI_FONT, palette};

const COLUMNS: usize = 9;
const CELL: f32 = 40.;

#[derive(Debug, Clone)]
pub struct PickerEmoji {
    pub emoji: PartialEmoji,
    /// Shortcode without colons.
    pub name: String,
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

pub struct EmojiPicker {
    session: Entity<Session>,
    guild: Option<Snowflake>,
    search: Entity<InputState>,
    items: Vec<PickerEmoji>,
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
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_lowercase();
        self.items = search_emoji(&self.session.read(cx).store, self.guild, &query, usize::MAX);
        cx.notify();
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
    let custom = guilds
        .into_iter()
        .flat_map(|g| g.emojis.iter())
        .filter(|e| e.available || e.id.is_none());
    let mut items: Vec<PickerEmoji> = custom
        .filter_map(|emoji| {
            let name = emoji.name.clone()?;
            matches(&name).then(|| PickerEmoji {
                emoji: emoji.into(),
                name,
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
            });
        }
    }
    items
}

impl Render for EmojiPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let rows = self.items.len().div_ceil(COLUMNS);
        let list = uniform_list(
            "emoji-grid",
            rows,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|row| {
                        let start = row * COLUMNS;
                        let end = (start + COLUMNS).min(this.items.len());
                        div().flex().children(
                            this.items[start..end].iter().cloned().enumerate().map(
                                |(offset, item)| {
                                    let face: AnyElement = match item.emoji.url(64) {
                                        Some(url) => img(url).size(px(28.)).into_any_element(),
                                        None => div()
                                            .text_2xl()
                                            .font_family(EMOJI_FONT)
                                            .child(item.emoji.name.clone().unwrap_or_default())
                                            .into_any_element(),
                                    };
                                    div()
                                        .id(ElementId::Integer((start + offset) as u64))
                                        .size(px(CELL))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(palette.hover))
                                        .child(face)
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(PickerEvent::Picked(item.clone()))
                                        }))
                                },
                            ),
                        )
                    })
                    .collect()
            }),
        )
        .h_full();

        div()
            .id("emoji-picker")
            .w(px(CELL * COLUMNS as f32 + 24.))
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
            .child(div().flex_1().min_h_0().child(list))
    }
}

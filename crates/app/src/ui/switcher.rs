//! The quick switcher (Ctrl/Cmd+K): jump to any channel, DM or server.

use crabcord_api::Snowflake;
use crabcord_api::models::{Channel, ChannelType};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::sidebar::{channel_icon, private_channel_avatar};
use crate::session::Session;
use crate::theme::palette;

const MAX_RESULTS: usize = 12;

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Channel(Snowflake),
    Guild(Snowflake),
}

/// What's drawn before an entry's name.
#[derive(Debug, Clone)]
enum Glyph {
    /// A DM's avatar or a server's icon.
    Image(String),
    Icon(IconName),
}

#[derive(Debug, Clone)]
struct Entry {
    target: Target,
    label: String,
    /// The category, small after the name.
    note: Option<String>,
    /// The server, at the right.
    detail: Option<String>,
    glyph: Glyph,
    score: i32,
    mentions: u32,
    unread: bool,
}

/// A row of the list: a section's heading, or an entry.
enum Row {
    Heading(&'static str),
    Entry(usize),
}

/// An entry for a channel, DM or not.
fn channel_entry(store: &Store, channel: &Channel, score: i32) -> Entry {
    let id = channel.id;
    let (label, glyph, detail, note) = if channel.kind.is_private() {
        (
            store.private_channel_name(channel),
            dm_glyph(store, channel),
            None,
            None,
        )
    } else {
        let guild = channel.guild_id.and_then(|g| store.guilds.get(&g));
        let category = channel
            .parent_id
            .and_then(|p| store.channels.get(&p))
            .and_then(|c| c.name.clone());
        (
            channel.name.clone().unwrap_or_default(),
            Glyph::Icon(channel_icon(channel.kind)),
            guild.map(|g| g.properties.name.clone()),
            category,
        )
    };
    Entry {
        target: Target::Channel(id),
        label,
        note,
        detail,
        glyph,
        score,
        mentions: store.mention_count(id),
        unread: store.is_unread(id),
    }
}

fn dm_glyph(store: &Store, channel: &Channel) -> Glyph {
    Glyph::Image(private_channel_avatar(store, channel).0)
}

pub enum SwitcherEvent {
    Open(Target),
    Dismissed,
}

pub struct QuickSwitcher {
    session: Entity<Session>,
    input: Entity<InputState>,
    /// The channels visited lately, oldest first.
    recent: Vec<Snowflake>,
    entries: Vec<Entry>,
    rows: Vec<Row>,
    selected: usize,
    _subscription: Subscription,
}

impl EventEmitter<SwitcherEvent> for QuickSwitcher {}

/// Subsequence match score: higher is better, `None` if not all characters
/// appear in order. Matches at the start and contiguous runs rank higher.
fn fuzzy_score(haystack: &str, needle: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let haystack: Vec<char> = haystack.to_lowercase().chars().collect();
    let mut score = 0;
    let mut position = 0;
    let mut previous: Option<usize> = None;
    for wanted in needle.to_lowercase().chars() {
        let found = haystack[position..].iter().position(|c| *c == wanted)? + position;
        score += 10;
        if found == 0 {
            score += 15;
        }
        if previous.is_some_and(|p| p + 1 == found) {
            score += 8;
        }
        score -= (found - position) as i32;
        previous = Some(found);
        position = found + 1;
    }
    Some(score - haystack.len() as i32 / 4)
}

/// What's offered before anything is typed, as Discord does: the channels
/// you were just in, then the ones that mention you.
fn suggestions(store: &Store, recent: &[Snowflake]) -> (Vec<Entry>, Vec<Row>) {
    let mut entries = Vec::new();
    let mut rows = Vec::new();
    let mut section = |heading, channels: Vec<&Channel>, entries: &mut Vec<Entry>| {
        if channels.is_empty() {
            return;
        }
        rows.push(Row::Heading(heading));
        for channel in channels {
            rows.push(Row::Entry(entries.len()));
            entries.push(channel_entry(store, channel, 0));
        }
    };
    let previous: Vec<&Channel> = recent
        .iter()
        .rev()
        .filter_map(|id| store.channels.get(id))
        .take(4)
        .collect();
    section("Previous Channels", previous, &mut entries);
    let mut mentioned: Vec<&Channel> = store
        .channels
        .values()
        .filter(|c| store.mention_count(c.id) > 0 && !recent.contains(&c.id))
        .collect();
    mentioned.sort_by_key(|c| std::cmp::Reverse(store.mention_count(c.id)));
    mentioned.truncate(MAX_RESULTS);
    section("Mentions", mentioned, &mut entries);
    (entries, rows)
}

fn candidates(store: &Store, query: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    for id in &store.private_channels {
        let Some(channel) = store.channels.get(id) else {
            continue;
        };
        let label = store.private_channel_name(channel);
        if let Some(score) = fuzzy_score(&label, query) {
            entries.push(channel_entry(store, channel, score + 2));
        }
    }
    for guild in store.guilds_in_order() {
        let guild_name = &guild.properties.name;
        if let Some(score) = fuzzy_score(guild_name, query) {
            entries.push(Entry {
                target: Target::Guild(guild.id()),
                label: guild_name.clone(),
                note: None,
                detail: None,
                glyph: match guild.properties.icon_url(64) {
                    Some(url) => Glyph::Image(url),
                    None => Glyph::Icon(IconName::Users),
                },
                score,
                mentions: 0,
                unread: false,
            });
        }
        for id in guild.channels.iter().chain(&guild.threads) {
            let Some(channel) = store.channels.get(id) else {
                continue;
            };
            if channel.kind == ChannelType::GuildCategory || !store.can_view(*id) {
                continue;
            }
            let name = channel.name.clone().unwrap_or_default();
            if let Some(score) = fuzzy_score(&name, query) {
                let unread_bonus = if store.is_unread(*id) { 3 } else { 0 };
                entries.push(channel_entry(store, channel, score + unread_bonus));
            }
        }
    }
    entries.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.label.cmp(&b.label)));
    entries.truncate(MAX_RESULTS);
    entries
}

impl QuickSwitcher {
    pub fn new(
        session: Entity<Session>,
        recent: Vec<Snowflake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Where would you like to go?"));
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.refresh(cx),
            InputEvent::PressEnter { .. } => this.confirm(cx),
            _ => {}
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        let mut this = Self {
            session,
            input,
            recent,
            entries: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value();
        let query = value.trim().trim_start_matches(['#', '@', '*']);
        let store = &self.session.read(cx).store;
        if query.is_empty() {
            (self.entries, self.rows) = suggestions(store, &self.recent);
        } else {
            self.entries = candidates(store, query);
            self.rows = (0..self.entries.len()).map(Row::Entry).collect();
        }
        self.selected = 0;
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries.get(self.selected) {
            cx.emit(SwitcherEvent::Open(entry.target.clone()));
        }
    }
}

impl Render for QuickSwitcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let rows =
            self.rows.iter().map(|row| match row {
                Row::Heading(title) => div()
                    .h(px(34.))
                    .px(px(10.))
                    .pt_1()
                    .flex()
                    .items_center()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_subtle)
                    .child(*title)
                    .into_any_element(),
                Row::Entry(index) => {
                    let index = *index;
                    let entry = &self.entries[index];
                    let target = entry.target.clone();
                    let bright = entry.unread || entry.mentions > 0;
                    div()
                        .id(ElementId::Integer(index as u64))
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .when(index == self.selected, |s| s.bg(palette.chip_strong))
                        .hover(|s| s.bg(palette.chip))
                        .child(
                            div().w_5().mr(px(5.)).flex().justify_center().child(
                                match &entry.glyph {
                                    Glyph::Image(url) => img(url.clone())
                                        .flex_none()
                                        .size_4()
                                        .rounded_full()
                                        .into_any_element(),
                                    Glyph::Icon(icon) => Icon::new(*icon)
                                        .size_4()
                                        .text_color(palette.text_subtle)
                                        .into_any_element(),
                                },
                            ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if bright {
                                            palette.strong
                                        } else {
                                            palette.text_subtle
                                        })
                                        .child(entry.label.clone()),
                                )
                                .when(entry.mentions > 0, |s| {
                                    s.child(
                                        div()
                                            .px(px(6.))
                                            .h(px(18.))
                                            .flex()
                                            .items_center()
                                            .rounded(px(3.))
                                            .bg(palette.badge)
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(white())
                                            .child(entry.mentions.to_string()),
                                    )
                                })
                                .children(entry.note.clone().map(|note| {
                                    div()
                                        .flex_none()
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text_muted)
                                        .child(note)
                                })),
                        )
                        .children(entry.detail.clone().map(|detail| {
                            div()
                                .ml_1()
                                .max_w(px(180.))
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_subtle.opacity(0.6))
                                .child(detail)
                        }))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(SwitcherEvent::Open(target.clone()));
                        }))
                        .into_any_element()
                }
            });
        div()
            .id("quick-switcher")
            .w(px(680.))
            .pt_2()
            .pb_4()
            .rounded(px(12.))
            .bg(palette.input)
            .border_1()
            .border_color(palette.chip)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(SwitcherEvent::Dismissed)))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let count = this.entries.len().max(1);
                match event.keystroke.key.as_str() {
                    "escape" => cx.emit(SwitcherEvent::Dismissed),
                    "up" => this.selected = (this.selected + count - 1) % count,
                    "down" | "tab" => this.selected = (this.selected + 1) % count,
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .px_5()
                    .pt_3()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(70.))
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .bg(black().opacity(0.08))
                            .border_1()
                            .border_color(palette.chip_strong)
                            .text_2xl()
                            .child(Input::new(&self.input).appearance(false).text_2xl()),
                    )
                    .child(
                        div()
                            .id("switcher-results")
                            .mt_4()
                            .max_h(px(236.))
                            .overflow_y_scroll()
                            .children(rows),
                    ),
            )
            .child(
                div()
                    .mt_4()
                    .px_5()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.online)
                                    .child("Protip:"),
                            )
                            .child("Start searches with # or @ to narrow results."),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::fuzzy_score;

    #[test]
    fn fuzzy_ranking() {
        assert!(
            fuzzy_score("general", "gen").unwrap()
                > fuzzy_score("off-topic-general", "gen").unwrap()
        );
        assert!(fuzzy_score("general", "gnl").is_some());
        assert!(fuzzy_score("general", "xyz").is_none());
        assert_eq!(fuzzy_score("anything", ""), Some(0));
    }
}

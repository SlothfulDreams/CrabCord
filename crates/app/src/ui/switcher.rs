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
    detail: Option<String>,
    glyph: Glyph,
    score: i32,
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
    entries: Vec<Entry>,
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

fn candidates(store: &Store, query: &str) -> Vec<Entry> {
    // Before anything is typed, offer the most recent conversations rather
    // than every channel scoring the same.
    if query.is_empty() {
        return store
            .private_channels
            .iter()
            .filter_map(|id| store.channels.get(id))
            .take(MAX_RESULTS)
            .map(|channel| Entry {
                target: Target::Channel(channel.id),
                label: store.private_channel_name(channel),
                detail: None,
                glyph: dm_glyph(store, channel),
                score: 0,
            })
            .collect();
    }
    let mut entries = Vec::new();
    for id in &store.private_channels {
        let Some(channel) = store.channels.get(id) else {
            continue;
        };
        let label = store.private_channel_name(channel);
        if let Some(score) = fuzzy_score(&label, query) {
            entries.push(Entry {
                target: Target::Channel(*id),
                label,
                detail: None,
                glyph: dm_glyph(store, channel),
                score: score + 2,
            });
        }
    }
    for guild in store.guilds_in_order() {
        let guild_name = guild.properties.name.clone();
        if let Some(score) = fuzzy_score(&guild_name, query) {
            entries.push(Entry {
                target: Target::Guild(guild.id()),
                label: guild_name.clone(),
                detail: None,
                glyph: match guild.properties.icon_url(64) {
                    Some(url) => Glyph::Image(url),
                    None => Glyph::Icon(IconName::Users),
                },
                score,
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
                entries.push(Entry {
                    target: Target::Channel(*id),
                    label: name,
                    detail: Some(guild_name.clone()),
                    glyph: Glyph::Icon(channel_icon(channel.kind)),
                    score: score + unread_bonus,
                });
            }
        }
    }
    entries.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.label.cmp(&b.label)));
    entries.truncate(MAX_RESULTS);
    entries
}

impl QuickSwitcher {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            entries: Vec::new(),
            selected: 0,
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_owned();
        let query = query.trim_start_matches(['#', '@', '*']);
        self.entries = candidates(&self.session.read(cx).store, query);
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
        div()
            .id("quick-switcher")
            .w(px(560.))
            .p_4()
            .rounded_lg()
            .bg(palette.sidebar)
            .border_1()
            .border_color(palette.divider)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_2()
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
            .child(Input::new(&self.input))
            .children(self.entries.iter().enumerate().map(|(index, entry)| {
                let target = entry.target.clone();
                div()
                    .id(ElementId::Integer(index as u64))
                    .h(px(34.))
                    .px_2()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(index == self.selected, |s| s.bg(palette.selected))
                    .hover(|s| s.bg(palette.hover))
                    .child(match &entry.glyph {
                        Glyph::Image(url) => img(url.clone())
                            .flex_none()
                            .size(px(20.))
                            .rounded_full()
                            .into_any_element(),
                        Glyph::Icon(icon) => Icon::new(*icon)
                            .size_5()
                            .text_color(palette.text_faint)
                            .into_any_element(),
                    })
                    .child(div().flex_1().truncate().child(entry.label.clone()))
                    .children(
                        entry
                            .detail
                            .clone()
                            .map(|d| div().text_xs().text_color(palette.text_faint).child(d)),
                    )
                    .on_click(
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(SwitcherEvent::Open(target.clone()))
                        }),
                    )
            }))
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

//! Composer autocomplete for `@mentions`, `#channels`, `:emoji:` and
//! `/commands` with their options.

use crabcord_api::commands::CommandEntry;
use crabcord_api::models::ChannelType;
use crabcord_api::{Permissions, Snowflake};
use crabcord_store::Store;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use super::emoji_picker::search_emoji;
use crate::theme::{EMOJI_FONT, palette};

const MAX_SUGGESTIONS: usize = 10;

#[derive(Debug, Clone)]
pub struct Suggestion {
    pub label: String,
    pub detail: Option<String>,
    pub image: Option<String>,
    pub glyph: Option<String>,
    /// Replaces the trigger and query in the composer.
    pub replacement: String,
}

#[derive(Debug, Clone)]
pub struct Completion {
    /// Byte range of the trigger and query in the composer text.
    pub range: std::ops::Range<usize>,
    pub suggestions: Vec<Suggestion>,
    pub selected: usize,
}

/// Slash command suggestions: commands while the name is being typed,
/// then the chosen command's options not given yet.
pub fn complete_command(
    commands: &[CommandEntry],
    text: &str,
    cursor: usize,
) -> Option<Completion> {
    let before = text.get(..cursor)?;
    let suggestions: Vec<Suggestion> = match crabcord_api::commands::resolve(commands, before) {
        None => {
            let query = before.strip_prefix('/')?.to_lowercase();
            commands
                .iter()
                .filter(|c| c.name.starts_with(&query))
                .take(MAX_SUGGESTIONS)
                .map(|c| Suggestion {
                    label: format!("/{}", c.name),
                    detail: Some(if c.application_name.is_empty() {
                        c.description.clone()
                    } else {
                        format!("{} · {}", c.description, c.application_name)
                    }),
                    image: None,
                    glyph: None,
                    replacement: format!("/{} ", c.name),
                })
                .collect()
        }
        Some((entry, args)) => {
            // Not while an option's value is being typed.
            let word = args.rsplit(' ').next().unwrap_or_default();
            if word.contains(':') {
                return None;
            }
            entry
                .options
                .iter()
                .filter_map(|option| {
                    let name = option["name"].as_str()?;
                    let given = args.contains(&format!("{name}:"));
                    (!given && name.starts_with(word)).then(|| Suggestion {
                        label: format!("{name}:"),
                        detail: Some(format!(
                            "{}{}",
                            option["description"].as_str().unwrap_or_default(),
                            if option["required"].as_bool() == Some(true) {
                                " (required)"
                            } else {
                                ""
                            }
                        )),
                        image: None,
                        glyph: None,
                        replacement: format!("{name}:"),
                    })
                })
                .take(MAX_SUGGESTIONS)
                .collect()
        }
    };
    if suggestions.is_empty() {
        return None;
    }
    let start = match crabcord_api::commands::resolve(commands, before) {
        None => 0,
        Some(_) => before.rfind(' ').map_or(before.len(), |i| i + 1),
    };
    Some(Completion {
        range: start..cursor,
        suggestions,
        selected: 0,
    })
}

/// Finds the word being typed before `cursor` and, if it starts with a
/// trigger character, the matching suggestions.
pub fn complete(
    store: &Store,
    channel: Snowflake,
    text: &str,
    cursor: usize,
) -> Option<Completion> {
    let before = text.get(..cursor)?;
    let start = before.rfind(|c: char| c.is_whitespace()).map_or(0, |i| {
        i + before[i..].chars().next().map_or(1, char::len_utf8)
    });
    let word = &before[start..];
    let mut chars = word.chars();
    let trigger = chars.next()?;
    let query = chars.as_str().to_lowercase();
    let guild = store.channels.get(&channel).and_then(|c| c.guild_id);

    let suggestions = match trigger {
        '@' => mention_suggestions(store, channel, guild, &query),
        '#' if guild.is_some() => channel_suggestions(store, guild?, &query),
        ':' if query.chars().count() >= 2 && !query.contains(':') => {
            search_emoji(store, guild, &query, MAX_SUGGESTIONS)
                .into_iter()
                .map(|item| Suggestion {
                    label: format!(":{}:", item.name),
                    detail: None,
                    image: item.emoji.url(64),
                    glyph: item
                        .emoji
                        .id
                        .is_none()
                        .then(|| item.emoji.name.clone().unwrap_or_default()),
                    replacement: item.as_text(),
                })
                .collect()
        }
        _ => return None,
    };
    if suggestions.is_empty() {
        return None;
    }
    Some(Completion {
        range: start..cursor,
        suggestions,
        selected: 0,
    })
}

fn mention_suggestions(
    store: &Store,
    channel: Snowflake,
    guild: Option<Snowflake>,
    query: &str,
) -> Vec<Suggestion> {
    let mut users: Vec<Snowflake> = match guild.and_then(|g| store.guilds.get(&g)) {
        Some(guild) => guild.members.keys().copied().collect(),
        None => store
            .channels
            .get(&channel)
            .map(|c| c.recipient_ids.clone())
            .unwrap_or_default(),
    };
    // People who spoke recently first.
    if let Some(cache) = store.messages(channel) {
        for message in cache.iter().rev() {
            if !users.contains(&message.author.id) {
                users.push(message.author.id);
            }
        }
    }
    let mut matched: Vec<(usize, Suggestion)> = users
        .into_iter()
        .filter_map(|id| {
            let user = store.user(id)?;
            let display = store.display_name(guild, id);
            let haystacks = [display.to_lowercase(), user.username.to_lowercase()];
            let rank = haystacks
                .iter()
                .filter_map(|h| h.find(query).map(|i| if i == 0 { 0 } else { 1 }))
                .min()?;
            Some((
                rank,
                Suggestion {
                    label: display,
                    detail: Some(user.tag()),
                    image: Some(user.avatar_url(80)),
                    glyph: None,
                    replacement: format!("<@{id}>"),
                },
            ))
        })
        .collect();
    matched.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.cmp(&b.1.label)));
    matched.dedup_by(|a, b| a.1.replacement == b.1.replacement);
    let mut suggestions: Vec<Suggestion> = matched
        .into_iter()
        .map(|(_, s)| s)
        .take(MAX_SUGGESTIONS)
        .collect();

    if let Some(guild) = guild.and_then(|g| store.guilds.get(&g)) {
        let can_mention_everyone = store
            .permissions_in(channel)
            .contains(Permissions::MENTION_EVERYONE);
        for role in guild.sorted_roles() {
            if suggestions.len() >= MAX_SUGGESTIONS {
                break;
            }
            let everyone = role.id == guild.id();
            if (everyone && !can_mention_everyone)
                || (!everyone && !role.mentionable && !can_mention_everyone)
            {
                continue;
            }
            let name = if everyone {
                "everyone".to_owned()
            } else {
                role.name.clone()
            };
            if name.to_lowercase().starts_with(query) {
                suggestions.push(Suggestion {
                    label: format!("@{name}"),
                    detail: Some("Role".to_owned()),
                    image: None,
                    glyph: Some("@".to_owned()),
                    replacement: if everyone {
                        "@everyone".to_owned()
                    } else {
                        format!("<@&{}>", role.id)
                    },
                });
            }
        }
    }
    suggestions
}

fn channel_suggestions(store: &Store, guild: Snowflake, query: &str) -> Vec<Suggestion> {
    store
        .channel_groups(guild)
        .into_iter()
        .flat_map(|group| group.channels)
        .filter(|c| c.kind != ChannelType::GuildCategory)
        .filter(|c| {
            c.name
                .as_deref()
                .is_some_and(|n| n.to_lowercase().contains(query))
        })
        .take(MAX_SUGGESTIONS)
        .map(|c| Suggestion {
            label: c.name.clone().unwrap_or_default(),
            detail: None,
            image: None,
            glyph: Some("#".to_owned()),
            replacement: format!("<#{}>", c.id),
        })
        .collect()
}

pub fn render_suggestions(
    completion: &Completion,
    on_pick: impl Fn(usize, &mut Window, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let palette = palette();
    div()
        .mb_1()
        .p_1()
        .rounded_lg()
        .bg(palette.sidebar)
        .border_1()
        .border_color(palette.divider)
        .flex()
        .flex_col()
        .children(
            completion
                .suggestions
                .iter()
                .enumerate()
                .map(|(index, suggestion)| {
                    let on_pick = on_pick.clone();
                    let leading: AnyElement = match (&suggestion.image, &suggestion.glyph) {
                        (Some(url), _) => avatar(url.clone(), px(24.), None).into_any_element(),
                        (None, Some(glyph)) => div()
                            .size(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_lg()
                            .text_color(palette.text_muted)
                            // `@` and `#` stay in the UI font.
                            .when(!glyph.is_ascii(), |s| s.font_family(EMOJI_FONT))
                            .child(glyph.clone())
                            .into_any_element(),
                        (None, None) => div().size(px(24.)).into_any_element(),
                    };
                    div()
                        .id(ElementId::Integer(index as u64))
                        .h(px(36.))
                        .px_2()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .when(index == completion.selected, |s| s.bg(palette.selected))
                        .hover(|s| s.bg(palette.hover))
                        .child(leading)
                        .child(div().flex_1().truncate().child(suggestion.label.clone()))
                        .children(
                            suggestion
                                .detail
                                .clone()
                                .map(|d| div().text_xs().text_color(palette.text_faint).child(d)),
                        )
                        .on_click(move |_, window, cx| on_pick(index, window, cx))
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::complete;
    use crabcord_store::Store;

    #[test]
    fn no_trigger_no_completion() {
        let store = Store::new();
        assert!(complete(&store, Default::default(), "hello", 5).is_none());
        assert!(complete(&store, Default::default(), "a :x", 4).is_none());
    }
}

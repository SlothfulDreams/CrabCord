//! Renders parsed Discord markdown into GPUI elements.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::ops::Range;
use std::rc::Rc;

use chrono::{DateTime, Local, Utc};
use crabcord_api::Snowflake;
use crabcord_markdown::{Block, Inline};
use crabcord_store::Store;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{EMOJI_FONT, hex, palette};

/// Something clickable inside a message.
#[derive(Debug, Clone)]
pub enum LinkTarget {
    Url(String),
    /// A `[text](url)` link, confirmed before opening: its text needn't
    /// match where it goes.
    MaskedUrl(String),
    User(Snowflake),
    Channel(Snowflake),
    Message {
        channel: Snowflake,
        message: Snowflake,
    },
    RevealSpoilers,
}

/// The channel and message a `discord.com/channels/…` link points at.
fn discord_link(url: &str) -> Option<(Snowflake, Option<Snowflake>)> {
    let rest = url.strip_prefix("https://")?;
    let rest = rest
        .strip_prefix("ptb.")
        .or_else(|| rest.strip_prefix("canary."))
        .unwrap_or(rest);
    let path = rest
        .strip_prefix("discord.com/channels/")
        .or_else(|| rest.strip_prefix("discordapp.com/channels/"))?;
    let mut parts = path.split('/');
    let _guild = parts.next()?;
    let channel = parts.next()?.parse().ok().map(Snowflake)?;
    let message = match parts.next() {
        Some(id) => Some(id.parse().ok().map(Snowflake)?),
        None => None,
    };
    parts.next().is_none().then_some((channel, message))
}

pub type OnLink = Rc<dyn Fn(LinkTarget, &mut Window, &mut App)>;

pub struct MarkdownContext<'a> {
    pub store: &'a Store,
    pub guild: Option<Snowflake>,
    /// Prefix for element IDs so they are unique per message.
    pub id: SharedString,
    pub spoilers_revealed: bool,
    pub on_link: OnLink,
}

/// Emoji-only messages with at most this many emoji are shown large.
const JUMBO_LIMIT: usize = 30;

/// Parsed messages by their source text. Every redraw (hover, typing,
/// new messages) renders the visible messages again; this saves re-parsing
/// text that hasn't changed.
fn parsed(source: &str) -> Rc<Vec<Block>> {
    /// Entries kept before the cache starts over.
    const CAPACITY: usize = 4096;
    thread_local! {
        static CACHE: RefCell<HashMap<u64, Rc<Vec<Block>>>> = RefCell::new(HashMap::new());
    }
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    let key = hasher.finish();
    CACHE.with_borrow_mut(|cache| {
        if let Some(blocks) = cache.get(&key) {
            return blocks.clone();
        }
        if cache.len() >= CAPACITY {
            cache.clear();
        }
        let blocks = Rc::new(crabcord_markdown::parse(source));
        cache.insert(key, blocks.clone());
        blocks
    })
}

pub fn render_markdown(source: &str, cx: &MarkdownContext, app: &App) -> AnyElement {
    let blocks = parsed(source);
    let jumbo = is_jumbo(&blocks);
    let mut counter = 0;
    div()
        .flex()
        .flex_col()
        .gap_1()
        .children(
            blocks
                .iter()
                .map(|block| render_block(block, cx, jumbo, &mut counter, app)),
        )
        .into_any_element()
}

/// `text` with `:shortcode:`s of unicode emoji written as the emoji, which
/// Discord does when it draws a message.
fn with_shortcodes(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(':') {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(':') {
        let after = &rest[start + 1..];
        let len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+')))
            .unwrap_or(after.len());
        let emoji = (len > 0 && after[len..].starts_with(':'))
            .then(|| emojis::get_by_shortcode(&after[..len]))
            .flatten();
        match emoji {
            Some(emoji) => {
                out.push_str(&rest[..start]);
                out.push_str(emoji.as_str());
                rest = &after[len + 1..];
            }
            None => {
                out.push_str(&rest[..=start]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.into()
}

fn is_jumbo(blocks: &[Block]) -> bool {
    let [Block::Paragraph(inlines)] = blocks else {
        return false;
    };
    let mut emoji = 0;
    for inline in inlines {
        match inline {
            Inline::CustomEmoji { .. } => emoji += 1,
            Inline::Text(text) => {
                for c in with_shortcodes(text).chars() {
                    if c.is_whitespace() || is_emoji_modifier(c) {
                        continue;
                    }
                    if is_emoji_char(c) {
                        emoji += 1;
                    } else {
                        return false;
                    }
                }
            }
            _ => return false,
        }
    }
    emoji > 0 && emoji <= JUMBO_LIMIT
}

fn is_emoji_char(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x2300..=0x23FF | 0x3030 | 0x303D | 0x00A9 | 0x00AE | 0x2122)
}

fn is_emoji_modifier(c: char) -> bool {
    matches!(c as u32, 0x200D | 0xFE0F | 0xFE0E | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F | 0x20E3)
}

/// Byte ranges of the emoji sequences in `text`: emoji characters with their
/// modifiers and ZWJ-joined parts, plus characters made into emoji by U+FE0F
/// or a keycap (1️⃣). They're drawn with the colour emoji font, since the UI
/// font has monochrome glyphs for many of them.
fn emoji_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let next = chars.peek().map(|&(_, next)| next);
        // ©, ® and ™ are text unless followed by U+FE0F.
        let emoji_by_default = is_emoji_char(c) && !matches!(c, '©' | '®' | '™');
        let made_emoji = matches!(next, Some('\u{FE0F}' | '\u{20E3}'));
        if !emoji_by_default && !made_emoji {
            continue;
        }
        let mut end = start + c.len_utf8();
        while let Some(&(index, next)) = chars.peek() {
            let joined = text[..index].ends_with('\u{200D}') && is_emoji_char(next);
            if !is_emoji_modifier(next) && !joined {
                break;
            }
            end = index + next.len_utf8();
            chars.next();
        }
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
    ranges
}

fn render_block(
    block: &Block,
    cx: &MarkdownContext,
    jumbo: bool,
    counter: &mut usize,
    app: &App,
) -> AnyElement {
    let palette = palette();
    match block {
        Block::Paragraph(inlines) => render_inlines(inlines, cx, jumbo, counter, app),
        Block::Heading { level, content } => {
            let heading = div().font_weight(FontWeight::BOLD).mt_1();
            let heading = match level {
                1 => heading.text_2xl(),
                2 => heading.text_xl(),
                _ => heading.text_lg(),
            };
            heading
                .child(render_inlines(content, cx, false, counter, app))
                .into_any_element()
        }
        Block::Subtext(content) => div()
            .text_xs()
            .text_color(palette.text_faint)
            .child(render_inlines(content, cx, false, counter, app))
            .into_any_element(),
        Block::Quote(blocks) => div()
            .flex()
            .gap_3()
            .child(div().flex_none().w(px(4.)).rounded_sm().bg(palette.divider))
            .child(
                div().flex_1().min_w_0().flex().flex_col().gap_1().children(
                    blocks
                        .iter()
                        .map(|b| render_block(b, cx, false, counter, app)),
                ),
            )
            .into_any_element(),
        Block::CodeBlock { code, language } => {
            let colors = crate::theme::code_colors();
            let highlights =
                super::highlight::highlights(language.as_deref().unwrap_or_default(), code, colors);
            div()
                .w_full()
                .p_2()
                .rounded_md()
                .bg(palette.rail)
                .border_1()
                .border_color(palette.divider)
                .font_family(app.theme().mono_font_family.clone())
                .text_sm()
                .text_color(colors.text)
                .child(StyledText::new(code.clone()).with_highlights(highlights))
                .into_any_element()
        }
        Block::List {
            ordered,
            start,
            items,
        } => div()
            .flex()
            .flex_col()
            .gap_0p5()
            .children(items.iter().enumerate().map(|(index, item)| {
                let marker = if *ordered {
                    format!("{}.", *start as usize + index)
                } else {
                    "•".to_owned()
                };
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(16.))
                            .text_color(palette.text_muted)
                            .child(marker),
                    )
                    .child(
                        div().flex_1().min_w_0().flex().flex_col().children(
                            item.iter()
                                .map(|b| render_block(b, cx, false, counter, app)),
                        ),
                    )
            }))
            .into_any_element(),
    }
}

/// A flattened run of styled text plus inline images and click targets.
#[derive(Default)]
struct Flat {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    mono: Vec<Range<usize>>,
    links: Vec<(Range<usize>, LinkTarget)>,
    /// Custom emoji split the paragraph into segments: (byte offset, url, name).
    emoji: Vec<(usize, String, String)>,
}

#[derive(Clone, Copy, Default)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    spoiler: bool,
}

fn render_inlines(
    inlines: &[Inline],
    cx: &MarkdownContext,
    jumbo: bool,
    counter: &mut usize,
    app: &App,
) -> AnyElement {
    let mut flat = Flat::default();
    flatten(inlines, Style::default(), cx, &mut flat);
    *counter += 1;
    let id: SharedString = format!("{}-{}", cx.id, counter).into();

    if flat.emoji.is_empty() {
        let text = if jumbo { div().text_3xl() } else { div() };
        return text
            .child(styled(&flat, 0..flat.text.len(), &id, cx, app))
            .into_any_element();
    }

    let size = if jumbo { px(48.) } else { px(22.) };
    let mut children: Vec<AnyElement> = Vec::new();
    let mut start = 0;
    let emoji = std::mem::take(&mut flat.emoji);
    for (index, (offset, url, name)) in emoji.into_iter().enumerate() {
        if offset > start && !flat.text[start..offset].trim().is_empty() {
            children.push(text_run(styled(
                &flat,
                start..offset,
                &format!("{id}-{index}").into(),
                cx,
                app,
            )));
        }
        children.push(
            div()
                .flex_none()
                .size(size)
                .child(super::media::media(url).size_full())
                .id(ElementId::Name(format!("{id}-emoji-{index}").into()))
                .tooltip({
                    let name = format!(":{name}:");
                    move |_, cx| crate::ui::tip_view(name.clone(), cx)
                })
                .into_any_element(),
        );
        start = offset;
    }
    if start < flat.text.len() && !flat.text[start..].trim().is_empty() {
        children.push(text_run(styled(
            &flat,
            start..flat.text.len(),
            &format!("{id}-tail").into(),
            cx,
            app,
        )));
    }
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_0p5()
        .children(children)
        .into_any_element()
}

/// Text between custom emoji. Capped at the line's width so a long run
/// wraps instead of overflowing the row it shares with the emoji.
fn text_run(text: InteractiveText) -> AnyElement {
    div().max_w_full().child(text).into_any_element()
}

/// Builds the styled, clickable text for `range` of the flattened paragraph.
fn styled(
    flat: &Flat,
    range: Range<usize>,
    id: &SharedString,
    cx: &MarkdownContext,
    app: &App,
) -> InteractiveText {
    let clip = |r: &Range<usize>| -> Option<Range<usize>> {
        let start = r.start.max(range.start);
        let end = r.end.min(range.end);
        (start < end).then(|| start - range.start..end - range.start)
    };
    let text: SharedString = flat.text[range.clone()].to_owned().into();
    let highlights: Vec<_> = flat
        .highlights
        .iter()
        .filter_map(|(r, style)| clip(r).map(|r| (r, *style)))
        .collect();
    let mono: Vec<Range<usize>> = flat.mono.iter().filter_map(clip).collect();
    // Code keeps its monospace glyphs; emoji elsewhere use the emoji font.
    let emoji: Vec<Range<usize>> = emoji_ranges(&flat.text[range.clone()])
        .into_iter()
        .filter(|e| !mono.iter().any(|m| m.start < e.end && e.start < m.end))
        .collect();
    let highlights = split_at_emoji(highlights, &emoji);
    let mono_font = app.theme().mono_font_family.clone();
    let emoji_font: SharedString = EMOJI_FONT.into();
    let mut fonts: Vec<(Range<usize>, SharedString)> = mono
        .into_iter()
        .map(|r| (r, mono_font.clone()))
        .chain(emoji.into_iter().map(|e| (e, emoji_font.clone())))
        .collect();
    fonts.sort_by_key(|(r, _)| r.start);
    let (link_ranges, targets): (Vec<_>, Vec<_>) = flat
        .links
        .iter()
        .filter_map(|(r, target)| clip(r).map(|r| (r, target.clone())))
        .unzip();

    let styled = StyledText::new(text)
        .with_highlights(highlights)
        .with_font_family_overrides(fonts);
    let on_link = cx.on_link.clone();
    InteractiveText::new(ElementId::Name(id.clone()), styled).on_click(
        link_ranges,
        move |index, window, cx| {
            if let Some(target) = targets.get(index) {
                on_link(target.clone(), window, cx);
            }
        },
    )
}

/// GPUI applies a font override only to whole text runs, and every highlight
/// is a run, so this splits the highlights at emoji boundaries and covers the
/// remaining emoji with plain highlights. Highlights stay sorted and disjoint.
fn split_at_emoji(
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    emoji: &[Range<usize>],
) -> Vec<(Range<usize>, HighlightStyle)> {
    let cuts: Vec<usize> = emoji.iter().flat_map(|r| [r.start, r.end]).collect();
    let mut split = Vec::with_capacity(highlights.len() + emoji.len());
    for (range, style) in highlights {
        let mut start = range.start;
        for &cut in cuts
            .iter()
            .filter(|&&cut| range.start < cut && cut < range.end)
        {
            split.push((start..cut, style));
            start = cut;
        }
        split.push((start..range.end, style));
    }
    for range in emoji {
        let covered = split
            .iter()
            .any(|(h, _)| h.start < range.end && range.start < h.end);
        if !covered {
            split.push((range.clone(), HighlightStyle::default()));
        }
    }
    split.sort_by_key(|(r, _)| r.start);
    split
}

fn flatten(inlines: &[Inline], style: Style, cx: &MarkdownContext, flat: &mut Flat) {
    let palette = palette();
    for inline in inlines {
        match inline {
            Inline::Text(text) => push_text(flat, &with_shortcodes(text), style, cx, None),
            Inline::LineBreak => flat.text.push('\n'),
            Inline::Bold(children) => flatten(
                children,
                Style {
                    bold: true,
                    ..style
                },
                cx,
                flat,
            ),
            Inline::Italic(children) => flatten(
                children,
                Style {
                    italic: true,
                    ..style
                },
                cx,
                flat,
            ),
            Inline::Underline(children) => flatten(
                children,
                Style {
                    underline: true,
                    ..style
                },
                cx,
                flat,
            ),
            Inline::Strikethrough(children) => flatten(
                children,
                Style {
                    strike: true,
                    ..style
                },
                cx,
                flat,
            ),
            Inline::Spoiler(children) => {
                let start = flat.text.len();
                flatten(
                    children,
                    Style {
                        spoiler: true,
                        ..style
                    },
                    cx,
                    flat,
                );
                if !cx.spoilers_revealed {
                    flat.links
                        .push((start..flat.text.len(), LinkTarget::RevealSpoilers));
                }
            }
            Inline::Code(code) => {
                let start = flat.text.len();
                push_text(
                    flat,
                    code,
                    style,
                    cx,
                    Some(HighlightStyle {
                        background_color: Some(palette.rail),
                        ..Default::default()
                    }),
                );
                flat.mono.push(start..flat.text.len());
            }
            Inline::Link { label, url } => {
                let start = flat.text.len();
                flatten(label, style, cx, flat);
                let range = start..flat.text.len();
                flat.highlights.push((range.clone(), color(palette.link)));
                flat.links.push((range, LinkTarget::MaskedUrl(url.clone())));
            }
            Inline::Url(url) => {
                let start = flat.text.len();
                // Links to channels we can see read like Discord's
                // "#channel › 💬" pills and open in place.
                let known = discord_link(url).and_then(|(channel, message)| {
                    let name = cx.store.channels.get(&channel)?.name.as_deref()?;
                    Some((channel, message, name))
                });
                match known {
                    Some((channel, message, name)) => {
                        let label = match message {
                            Some(_) => format!("#{name} › 💬"),
                            None => format!("#{name}"),
                        };
                        push_text(flat, &label, style, cx, Some(mention_style()));
                        let target = match message {
                            Some(message) => LinkTarget::Message { channel, message },
                            None => LinkTarget::Channel(channel),
                        };
                        flat.links.push((start..flat.text.len(), target));
                    }
                    None => {
                        push_text(flat, url, style, cx, Some(color(palette.link)));
                        flat.links
                            .push((start..flat.text.len(), LinkTarget::Url(url.clone())));
                    }
                }
            }
            Inline::UserMention(id) => {
                let id = Snowflake(*id);
                let name = format!("@{}", cx.store.display_name(cx.guild, id));
                let start = flat.text.len();
                push_text(flat, &name, style, cx, Some(mention_style()));
                flat.links
                    .push((start..flat.text.len(), LinkTarget::User(id)));
            }
            Inline::RoleMention(id) => {
                let role = cx
                    .guild
                    .and_then(|g| cx.store.guilds.get(&g))
                    .and_then(|g| g.roles.get(&Snowflake(*id)));
                let (name, highlight) = match role {
                    Some(role) => {
                        let mut highlight = mention_style();
                        if let Some(c) = role.primary_color() {
                            let c = hex(c);
                            highlight.color = Some(c);
                            highlight.background_color = Some(c.opacity(0.15));
                        }
                        (format!("@{}", role.name), highlight)
                    }
                    None => ("@deleted-role".to_owned(), mention_style()),
                };
                push_text(flat, &name, style, cx, Some(highlight));
            }
            Inline::ChannelMention(id) => {
                let id = Snowflake(*id);
                let name = match cx.store.channels.get(&id) {
                    Some(channel) if channel.kind.is_private() => {
                        format!("@{}", cx.store.private_channel_name(channel))
                    }
                    Some(channel) => format!("#{}", channel.name.as_deref().unwrap_or_default()),
                    None => "#unknown".to_owned(),
                };
                let start = flat.text.len();
                push_text(flat, &name, style, cx, Some(mention_style()));
                flat.links
                    .push((start..flat.text.len(), LinkTarget::Channel(id)));
            }
            Inline::Everyone => push_text(flat, "@everyone", style, cx, Some(mention_style())),
            Inline::Here => push_text(flat, "@here", style, cx, Some(mention_style())),
            // Hidden inside an unrevealed spoiler: its name, covered like
            // the text around it, gives the click to reveal somewhere to land.
            Inline::CustomEmoji { name, .. } if style.spoiler && !cx.spoilers_revealed => {
                push_text(flat, &format!(":{name}:"), style, cx, None);
            }
            Inline::CustomEmoji { name, id, animated } => {
                let moving = *animated && crate::settings::animate_emoji();
                let url = crabcord_api::cdn::emoji(Snowflake(*id), moving, 96);
                flat.emoji.push((flat.text.len(), url, name.clone()));
            }
            Inline::Timestamp {
                unix,
                style: format,
            } => {
                let text = format_timestamp_tag(*unix, *format);
                push_text(
                    flat,
                    &text,
                    style,
                    cx,
                    Some(HighlightStyle {
                        background_color: Some(palette.input),
                        ..Default::default()
                    }),
                );
            }
            Inline::SlashCommand { name, .. } => {
                push_text(flat, &format!("/{name}"), style, cx, Some(mention_style()));
            }
        }
    }
}

fn color(color: Hsla) -> HighlightStyle {
    HighlightStyle {
        color: Some(color),
        ..Default::default()
    }
}

fn mention_style() -> HighlightStyle {
    let palette = palette();
    HighlightStyle {
        color: Some(palette.mention_text),
        background_color: Some(palette.mention_bg),
        font_weight: Some(FontWeight::MEDIUM),
        ..Default::default()
    }
}

fn push_text(
    flat: &mut Flat,
    text: &str,
    style: Style,
    cx: &MarkdownContext,
    extra: Option<HighlightStyle>,
) {
    let palette = palette();
    let start = flat.text.len();
    if style.spoiler && !cx.spoilers_revealed {
        // Colour emoji ignore the text colour that hides the rest, so
        // unrevealed ones become blanks of about their width.
        let mut last = 0;
        for range in emoji_ranges(text) {
            flat.text.push_str(&text[last..range.start]);
            flat.text.push('\u{2003}');
            last = range.end;
        }
        flat.text.push_str(&text[last..]);
    } else {
        flat.text.push_str(text);
    }
    let range = start..flat.text.len();
    let mut highlight = extra.unwrap_or_default();
    if style.bold {
        highlight.font_weight = Some(FontWeight::BOLD);
    }
    if style.italic {
        highlight.font_style = Some(FontStyle::Italic);
    }
    if style.underline {
        highlight.underline = Some(UnderlineStyle {
            thickness: px(1.),
            color: None,
            wavy: false,
        });
    }
    if style.strike {
        highlight.strikethrough = Some(StrikethroughStyle {
            thickness: px(1.),
            color: None,
        });
    }
    if style.spoiler && !cx.spoilers_revealed {
        highlight.color = Some(palette.rail);
        highlight.background_color = Some(palette.rail);
    } else if style.spoiler {
        highlight.background_color = Some(palette.input);
    }
    if highlight != HighlightStyle::default() {
        flat.highlights.push((range, highlight));
    }
}

/// Renders `<t:unix:style>` in the user's local time.
pub fn format_timestamp_tag(unix: i64, style: Option<char>) -> String {
    let Some(time) = DateTime::<Utc>::from_timestamp(unix, 0) else {
        return unix.to_string();
    };
    let local = time.with_timezone(&Local);
    match style.unwrap_or('f') {
        't' => local
            .format(crate::settings::time_format(false))
            .to_string(),
        'T' => local.format(crate::settings::time_format(true)).to_string(),
        'd' => local.format("%m/%d/%Y").to_string(),
        'D' => local.format("%B %-d, %Y").to_string(),
        'F' => local
            .format(&format!(
                "%A, %B %-d, %Y {}",
                crate::settings::time_format(false)
            ))
            .to_string(),
        'R' => relative(time, Utc::now()),
        _ => local
            .format(&format!(
                "%B %-d, %Y {}",
                crate::settings::time_format(false)
            ))
            .to_string(),
    }
}

fn relative(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = (time - now).num_seconds();
    let future = seconds > 0;
    let abs = seconds.unsigned_abs();
    let (value, unit) = match abs {
        0..60 => (abs, "second"),
        60..3600 => (abs / 60, "minute"),
        3600..86_400 => (abs / 3600, "hour"),
        86_400..2_592_000 => (abs / 86_400, "day"),
        2_592_000..31_536_000 => (abs / 2_592_000, "month"),
        _ => (abs / 31_536_000, "year"),
    };
    let plural = if value == 1 { "" } else { "s" };
    if future {
        format!("in {value} {unit}{plural}")
    } else {
        format!("{value} {unit}{plural} ago")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn writes_shortcodes_as_emoji() {
        assert_eq!(super::with_shortcodes("hi :hot_face: x"), "hi 🥵 x");
        assert_eq!(
            super::with_shortcodes("at 10:30: :nope:"),
            "at 10:30: :nope:"
        );
    }

    use super::discord_link;
    use crabcord_api::Snowflake;

    #[test]
    fn parses_discord_links() {
        assert_eq!(
            discord_link("https://discord.com/channels/1/2/3"),
            Some((Snowflake(2), Some(Snowflake(3))))
        );
        assert_eq!(
            discord_link("https://canary.discord.com/channels/@me/2"),
            Some((Snowflake(2), None))
        );
        assert_eq!(discord_link("https://discord.com/channels/1/x"), None);
        assert_eq!(discord_link("https://example.com/channels/1/2"), None);
    }

    use super::{emoji_ranges, is_jumbo, relative, split_at_emoji};
    use chrono::{Duration, Utc};
    use gpui_kit::{FontWeight, HighlightStyle};

    #[test]
    fn relative_times() {
        let now = Utc::now();
        assert_eq!(relative(now - Duration::minutes(5), now), "5 minutes ago");
        assert_eq!(relative(now + Duration::days(1), now), "in 1 day");
        assert_eq!(relative(now - Duration::hours(1), now), "1 hour ago");
    }

    #[test]
    fn finds_emoji_sequences() {
        fn ranges(text: &str) -> Vec<&str> {
            emoji_ranges(text).into_iter().map(|r| &text[r]).collect()
        }
        assert_eq!(ranges("hi 😀 there"), ["😀"]);
        assert_eq!(ranges("1\u{FE0F}\u{20E3}Click"), ["1\u{FE0F}\u{20E3}"]);
        assert_eq!(ranges("⚠ careful"), ["⚠"]);
        assert_eq!(ranges("👩\u{200D}💻 and 👍🏽"), ["👩\u{200D}💻", "👍🏽"]);
        assert_eq!(ranges("© 2026 and 1 apple"), Vec::<&str>::new());
        assert_eq!(ranges("🇺🇸"), ["🇺🇸"]);
    }

    #[test]
    fn emoji_get_their_own_runs() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        // "**a😀b** c😀"
        let split = split_at_emoji(vec![(0..6, bold)], &[1..5, 8..12]);
        let ranges: Vec<_> = split.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(ranges, [0..1, 1..5, 5..6, 8..12]);
        assert_eq!(split[1].1, bold);
        assert_eq!(split[3].1, HighlightStyle::default());
    }

    #[test]
    fn jumbo_detection() {
        assert!(is_jumbo(&crabcord_markdown::parse("😀 😀")));
        assert!(is_jumbo(&crabcord_markdown::parse("<:crab:1>")));
        assert!(!is_jumbo(&crabcord_markdown::parse("hi 😀")));
        assert!(!is_jumbo(&crabcord_markdown::parse("**😀**")));
    }
}

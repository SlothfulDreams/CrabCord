//! Renders parsed Discord markdown into GPUI elements.

use std::ops::Range;
use std::rc::Rc;

use chrono::{DateTime, Local, Utc};
use crabcord_api::Snowflake;
use crabcord_markdown::{Block, Inline};
use crabcord_store::Store;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{hex, palette};

/// Something clickable inside a message.
#[derive(Debug, Clone)]
pub enum LinkTarget {
    Url(String),
    User(Snowflake),
    Channel(Snowflake),
    RevealSpoilers,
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

pub fn render_markdown(source: &str, cx: &MarkdownContext, app: &App) -> AnyElement {
    let blocks = crabcord_markdown::parse(source);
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

fn is_jumbo(blocks: &[Block]) -> bool {
    let [Block::Paragraph(inlines)] = blocks else {
        return false;
    };
    let mut emoji = 0;
    for inline in inlines {
        match inline {
            Inline::CustomEmoji { .. } => emoji += 1,
            Inline::Text(text) => {
                for c in text.chars() {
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
        Block::CodeBlock { code, .. } => div()
            .w_full()
            .p_2()
            .rounded_md()
            .bg(palette.rail)
            .border_1()
            .border_color(palette.divider)
            .font_family(app.theme().mono_font_family.clone())
            .text_sm()
            .child(code.clone())
            .into_any_element(),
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
    for (index, (offset, url, name)) in flat.emoji.iter().enumerate() {
        if *offset > start && !flat.text[start..*offset].trim().is_empty() {
            children.push(
                styled(
                    &flat,
                    start..*offset,
                    &format!("{id}-{index}").into(),
                    cx,
                    app,
                )
                .into_any_element(),
            );
        }
        children.push(
            img(url.clone())
                .flex_none()
                .size(size)
                .object_fit(ObjectFit::Contain)
                .id(ElementId::Name(format!("{id}-emoji-{index}").into()))
                .tooltip({
                    let name = format!(":{name}:");
                    move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                    }
                })
                .into_any_element(),
        );
        start = *offset;
    }
    if start < flat.text.len() && !flat.text[start..].trim().is_empty() {
        children.push(
            styled(
                &flat,
                start..flat.text.len(),
                &format!("{id}-tail").into(),
                cx,
                app,
            )
            .into_any_element(),
        );
    }
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_0p5()
        .children(children)
        .into_any_element()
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
    let mono: Vec<_> = flat
        .mono
        .iter()
        .filter_map(|r| clip(r).map(|r| (r, app.theme().mono_font_family.clone())))
        .collect();
    let (link_ranges, targets): (Vec<_>, Vec<_>) = flat
        .links
        .iter()
        .filter_map(|(r, target)| clip(r).map(|r| (r, target.clone())))
        .unzip();

    let styled = StyledText::new(text)
        .with_highlights(highlights)
        .with_font_family_overrides(mono);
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

fn flatten(inlines: &[Inline], style: Style, cx: &MarkdownContext, flat: &mut Flat) {
    let palette = palette();
    for inline in inlines {
        match inline {
            Inline::Text(text) => push_text(flat, text, style, cx, None),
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
                flat.links.push((range, LinkTarget::Url(url.clone())));
            }
            Inline::Url(url) => {
                let start = flat.text.len();
                push_text(flat, url, style, cx, Some(color(palette.link)));
                flat.links
                    .push((start..flat.text.len(), LinkTarget::Url(url.clone())));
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
                    Some(channel) => format!("#{}", channel.name.clone().unwrap_or_default()),
                    None => "#unknown".to_owned(),
                };
                let start = flat.text.len();
                push_text(flat, &name, style, cx, Some(mention_style()));
                flat.links
                    .push((start..flat.text.len(), LinkTarget::Channel(id)));
            }
            Inline::Everyone => push_text(flat, "@everyone", style, cx, Some(mention_style())),
            Inline::Here => push_text(flat, "@here", style, cx, Some(mention_style())),
            Inline::CustomEmoji { name, id, animated } => {
                let url = crabcord_api::cdn::emoji(Snowflake(*id), *animated, 96);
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
                push_text(flat, &format!("/{name}"), style, cx, Some(mention_style()))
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
    flat.text.push_str(text);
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
        't' => local.format("%-I:%M %p").to_string(),
        'T' => local.format("%-I:%M:%S %p").to_string(),
        'd' => local.format("%m/%d/%Y").to_string(),
        'D' => local.format("%B %-d, %Y").to_string(),
        'F' => local.format("%A, %B %-d, %Y %-I:%M %p").to_string(),
        'R' => relative(time, Utc::now()),
        _ => local.format("%B %-d, %Y %-I:%M %p").to_string(),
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
    use super::{is_jumbo, relative};
    use chrono::{Duration, Utc};

    #[test]
    fn relative_times() {
        let now = Utc::now();
        assert_eq!(relative(now - Duration::minutes(5), now), "5 minutes ago");
        assert_eq!(relative(now + Duration::days(1), now), "in 1 day");
        assert_eq!(relative(now - Duration::hours(1), now), "1 hour ago");
    }

    #[test]
    fn jumbo_detection() {
        assert!(is_jumbo(&crabcord_markdown::parse("😀 😀")));
        assert!(is_jumbo(&crabcord_markdown::parse("<:crab:1>")));
        assert!(!is_jumbo(&crabcord_markdown::parse("hi 😀")));
        assert!(!is_jumbo(&crabcord_markdown::parse("**😀**")));
    }
}

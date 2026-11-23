//! Parser for Discord-flavoured markdown.
//!
//! Discord's dialect is a small subset of CommonMark plus chat extensions:
//! spoilers, underline, subtext, mentions, custom emoji and timestamps. The
//! parser never fails; anything that does not form valid syntax stays text.

#![warn(missing_docs)]

mod inline;

pub use inline::parse_inline;

/// A block-level element: one line or more of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Ordinary text; single newlines inside it are [`Inline::LineBreak`]s.
    Paragraph(Vec<Inline>),
    /// `# Title`, `## Title` or `### Title`.
    Heading {
        /// 1 to 3, the number of `#`s.
        level: u8,
        /// The heading text.
        content: Vec<Inline>,
    },
    /// `-# small grey text`
    Subtext(Vec<Inline>),
    /// `> quoted` lines, or everything after `>>> `.
    Quote(Vec<Self>),
    /// A fenced ```` ``` ```` block.
    CodeBlock {
        /// The word after the opening fence, if any.
        language: Option<String>,
        /// The text between the fences, unformatted.
        code: String,
    },
    /// `- item` or `1. item` lines.
    List {
        /// Numbered (`1.`) rather than bulleted (`-`).
        ordered: bool,
        /// The first item's number in an ordered list.
        start: u32,
        /// Each item's blocks, which may include nested lists.
        items: Vec<Vec<Self>>,
    },
}

/// An inline element within a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Plain text.
    Text(String),
    /// A single newline inside a paragraph.
    LineBreak,
    /// `**bold**`
    Bold(Vec<Self>),
    /// `*italic*` or `_italic_`
    Italic(Vec<Self>),
    /// `__underline__`
    Underline(Vec<Self>),
    /// `~~strikethrough~~`
    Strikethrough(Vec<Self>),
    /// `||spoiler||`, hidden until clicked.
    Spoiler(Vec<Self>),
    /// `` `code` ``
    Code(String),
    /// `[label](url)`
    Link {
        /// What the link shows, which may itself be formatted.
        label: Vec<Self>,
        /// Where it leads.
        url: String,
    },
    /// A bare or `<angle-bracketed>` URL.
    Url(String),
    /// `<@id>` or `<@!id>`
    UserMention(u64),
    /// `<@&id>`
    RoleMention(u64),
    /// `<#id>`
    ChannelMention(u64),
    /// `@everyone`
    Everyone,
    /// `@here`
    Here,
    /// `<:name:id>`, or `<a:name:id>` when animated.
    CustomEmoji {
        /// The emoji's name, shown as `:name:` where it can't be drawn.
        name: String,
        /// The emoji's ID, which locates its image on Discord's CDN.
        id: u64,
        /// Whether the image is a GIF.
        animated: bool,
    },
    /// `<t:unix>` or `<t:unix:style>`, shown in the reader's time zone.
    Timestamp {
        /// Seconds since the Unix epoch.
        unix: i64,
        /// Discord's format letter (`t`, `T`, `d`, `D`, `f`, `F` or `R`).
        style: Option<char>,
    },
    /// `</name:id>`, a clickable slash command.
    SlashCommand {
        /// The command's name, without the slash.
        name: String,
        /// The command's ID.
        id: u64,
    },
}

impl Inline {
    /// Plain-text rendering, used for previews and notifications.
    pub fn plain_text(nodes: &[Self]) -> String {
        let mut out = String::new();
        Self::push_plain_text(nodes, &mut out);
        out
    }

    fn push_plain_text(nodes: &[Self], out: &mut String) {
        for node in nodes {
            match node {
                Self::Text(text) | Self::Code(text) | Self::Url(text) => out.push_str(text),
                Self::LineBreak => out.push(' '),
                Self::Bold(children)
                | Self::Italic(children)
                | Self::Underline(children)
                | Self::Strikethrough(children)
                | Self::Link {
                    label: children, ..
                } => Self::push_plain_text(children, out),
                Self::Spoiler(_) => out.push_str("▮▮▮"),
                Self::UserMention(_) | Self::RoleMention(_) => out.push_str("@…"),
                Self::ChannelMention(_) => out.push_str("#…"),
                Self::Everyone => out.push_str("@everyone"),
                Self::Here => out.push_str("@here"),
                Self::CustomEmoji { name, .. } => {
                    out.push(':');
                    out.push_str(name);
                    out.push(':');
                }
                Self::Timestamp { unix, .. } => out.push_str(&unix.to_string()),
                Self::SlashCommand { name, .. } => {
                    out.push('/');
                    out.push_str(name);
                }
            }
        }
    }
}

/// A message as plain text, one line per text block, with spoilers hidden;
/// used for previews and notifications.
pub fn plain_text(source: &str) -> String {
    parse(source)
        .iter()
        .map(|block| match block {
            Block::Paragraph(inlines)
            | Block::Heading {
                content: inlines, ..
            }
            | Block::Subtext(inlines) => Inline::plain_text(inlines),
            Block::CodeBlock { code, .. } => code.clone(),
            _ => String::new(),
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parses a whole message.
pub fn parse(source: &str) -> Vec<Block> {
    let lines: Vec<&str> = source.split('\n').collect();
    parse_lines(&lines, 0)
}

const MAX_QUOTE_DEPTH: usize = 1;

fn parse_lines(lines: &[&str], quote_depth: usize) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut index = 0;

    let flush = |paragraph: &mut Vec<&str>, blocks: &mut Vec<Block>| {
        if paragraph.is_empty() {
            return;
        }
        let text = paragraph.join("\n");
        paragraph.clear();
        let inlines = parse_inline(&text);
        if !inlines.is_empty() {
            blocks.push(Block::Paragraph(inlines));
        }
    };

    while index < lines.len() {
        let line = lines[index];

        // Fenced code blocks may span many lines.
        if let Some(rest) = line.trim_start().strip_prefix("```")
            && let Some((block, consumed)) = parse_code_block(rest, &lines[index + 1..])
        {
            flush(&mut paragraph, &mut blocks);
            blocks.push(block);
            index += 1 + consumed;
            continue;
        }

        if quote_depth < MAX_QUOTE_DEPTH {
            // `>>> ` quotes everything that follows.
            if let Some(rest) = line.strip_prefix(">>> ") {
                flush(&mut paragraph, &mut blocks);
                let mut quoted = vec![rest];
                quoted.extend_from_slice(&lines[index + 1..]);
                blocks.push(Block::Quote(parse_lines(&quoted, quote_depth + 1)));
                break;
            }
            let quoted: Vec<&str> = lines[index..].iter().map_while(|l| quote_line(l)).collect();
            if !quoted.is_empty() {
                flush(&mut paragraph, &mut blocks);
                index += quoted.len();
                blocks.push(Block::Quote(parse_lines(&quoted, quote_depth + 1)));
                continue;
            }
        }

        if let Some((level, rest)) = heading(line) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Heading {
                level,
                content: parse_inline(rest),
            });
            index += 1;
            continue;
        }

        if let Some(rest) = line.strip_prefix("-# ").filter(|r| !r.trim().is_empty()) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Subtext(parse_inline(rest)));
            index += 1;
            continue;
        }

        if let Some((list, consumed)) = parse_list(&lines[index..], quote_depth) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(list);
            index += consumed;
            continue;
        }

        paragraph.push(line);
        index += 1;
    }
    flush(&mut paragraph, &mut blocks);
    blocks
}

fn quote_line(line: &str) -> Option<&str> {
    if line == ">" {
        return Some("");
    }
    line.strip_prefix("> ")
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    if !(1..=3).contains(&hashes) {
        return None;
    }
    let rest = line[hashes..].strip_prefix(' ')?;
    (!rest.trim().is_empty()).then_some((hashes as u8, rest))
}

struct ListItem<'a> {
    number: Option<u32>,
    text: &'a str,
    indent: usize,
}

/// Leading spaces and tabs; other whitespace isn't indentation, and byte
/// counts of it can't be used to slice.
fn indentation(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

fn list_item(line: &str) -> Option<ListItem<'_>> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let indent = indentation(line);
    if indent > 1 {
        return None;
    }
    for bullet in ["- ", "* "] {
        if let Some(text) = trimmed.strip_prefix(bullet)
            && !text.trim().is_empty()
        {
            return Some(ListItem {
                number: None,
                text,
                indent,
            });
        }
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) {
        let text = trimmed[digits..].strip_prefix(". ")?;
        if text.trim().is_empty() {
            return None;
        }
        return Some(ListItem {
            number: trimmed[..digits].parse().ok(),
            text,
            indent,
        });
    }
    None
}

/// Parses the list that starts on `lines[0]`, if there is one, returning it
/// and the number of lines consumed.
fn parse_list(lines: &[&str], quote_depth: usize) -> Option<(Block, usize)> {
    let first = list_item(lines.first()?)?;
    let ordered = first.number.is_some();
    let start = first.number.unwrap_or(1);
    let mut items = Vec::new();
    let mut index = 0;
    while let Some(item) = lines.get(index).and_then(|l| list_item(l)) {
        if item.number.is_some() != ordered {
            break;
        }
        // Continuation lines indented under the item belong to it.
        let mut body = vec![item.text];
        index += 1;
        while let Some(next) = lines.get(index) {
            let indent = indentation(next);
            if indent < 2 || next.trim().is_empty() {
                break;
            }
            body.push(&next[indent.min(item.indent + 2)..]);
            index += 1;
        }
        items.push(parse_lines(&body, quote_depth));
    }
    Some((
        Block::List {
            ordered,
            start,
            items,
        },
        index,
    ))
}

/// `first` is what follows the opening fence on its line.
fn parse_code_block(first: &str, rest: &[&str]) -> Option<(Block, usize)> {
    // Single-line form: ```code```
    if let Some(end) = first.find("```") {
        let code = &first[..end];
        if code.is_empty() {
            return None;
        }
        return Some((
            Block::CodeBlock {
                language: None,
                code: code.to_owned(),
            },
            0,
        ));
    }
    let language = first.trim();
    let language = (!language.is_empty() && !language.contains(char::is_whitespace))
        .then(|| language.to_owned());
    let mut code_lines: Vec<&str> = if language.is_none() && !first.trim().is_empty() {
        vec![first]
    } else {
        Vec::new()
    };
    for (offset, line) in rest.iter().enumerate() {
        if let Some(end) = line.find("```") {
            let before = &line[..end];
            if !before.is_empty() {
                code_lines.push(before);
            }
            return Some((
                Block::CodeBlock {
                    language,
                    code: code_lines.join("\n"),
                },
                offset + 1,
            ));
        }
        code_lines.push(line);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_hides_spoilers() {
        assert_eq!(plain_text("the end: ||he wins|| bye"), "the end: ▮▮▮ bye");
    }

    fn text(s: &str) -> Inline {
        Inline::Text(s.to_owned())
    }

    #[test]
    fn never_panics_on_truncated_input() {
        let samples = [
            "**😀 _é_ ~~ñ~~ ||ß||** `ç` [🦀](https://x.y) <@1> <a:x:2> <t:3:R> > q\n```rs\n😀\n```",
            "__*~~||`\\é😀*__",
            "- 😀\n  1. é\n>>> ü",
            // A full-width space is whitespace but not indentation.
            "- item\n\u{3000}text\n \u{3000} more",
        ];
        for sample in samples {
            for (index, _) in sample.char_indices() {
                parse(&sample[..index]);
                parse(&sample[index..]);
            }
        }
    }

    #[test]
    fn paragraphs_and_breaks() {
        assert_eq!(
            parse("hello\nworld"),
            vec![Block::Paragraph(vec![
                text("hello"),
                Inline::LineBreak,
                text("world")
            ])]
        );
    }

    #[test]
    fn code_blocks_keep_their_language() {
        assert_eq!(
            parse("```rust\nfn main() {}\n```"),
            vec![Block::CodeBlock {
                language: Some("rust".into()),
                code: "fn main() {}".into()
            }]
        );
        assert_eq!(
            parse("```inline```"),
            vec![Block::CodeBlock {
                language: None,
                code: "inline".into()
            }]
        );
        // Unclosed fences stay text.
        assert_eq!(
            parse("```oops"),
            vec![Block::Paragraph(vec![text("```oops")])]
        );
        // Markdown inside code is not parsed.
        assert_eq!(
            parse("```\n**not bold**\n```"),
            vec![Block::CodeBlock {
                language: None,
                code: "**not bold**".into()
            }]
        );
    }

    #[test]
    fn quotes_take_the_quoted_lines_only() {
        assert_eq!(
            parse("> a\n> b\nc"),
            vec![
                Block::Quote(vec![Block::Paragraph(vec![
                    text("a"),
                    Inline::LineBreak,
                    text("b")
                ])]),
                Block::Paragraph(vec![text("c")]),
            ]
        );
        assert_eq!(
            parse(">>> all\nof this"),
            vec![Block::Quote(vec![Block::Paragraph(vec![
                text("all"),
                Inline::LineBreak,
                text("of this")
            ])])]
        );
        // Quotes don't nest.
        assert_eq!(
            parse("> > x"),
            vec![Block::Quote(vec![Block::Paragraph(vec![text("> x")])])]
        );
    }

    #[test]
    fn headings_subtext_lists() {
        assert_eq!(
            parse("# Big\n-# small"),
            vec![
                Block::Heading {
                    level: 1,
                    content: vec![text("Big")]
                },
                Block::Subtext(vec![text("small")]),
            ]
        );
        assert_eq!(parse("#nope"), vec![Block::Paragraph(vec![text("#nope")])]);
        assert_eq!(
            parse("- one\n- two\n3. three"),
            vec![
                Block::List {
                    ordered: false,
                    start: 1,
                    items: vec![
                        vec![Block::Paragraph(vec![text("one")])],
                        vec![Block::Paragraph(vec![text("two")])],
                    ]
                },
                Block::List {
                    ordered: true,
                    start: 3,
                    items: vec![vec![Block::Paragraph(vec![text("three")])]]
                },
            ]
        );
    }
}

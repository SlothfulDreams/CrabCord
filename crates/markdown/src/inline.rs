use crate::Inline;

/// Formatting nested deeper than this is left as text.
const MAX_DEPTH: usize = 16;

/// Parses inline formatting within a block.
pub fn parse_inline(source: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    parse_into(source, &mut out, 0);
    out
}

fn parse_into(source: &str, out: &mut Vec<Inline>, depth: usize) {
    let mut text = String::new();
    let mut index = 0;
    while index < source.len() {
        let rest = &source[index..];
        let previous = source[..index].chars().next_back();

        if let Some(escaped) = rest.strip_prefix('\\').and_then(|r| r.chars().next())
            && (escaped.is_ascii_punctuation() || escaped == ' ')
        {
            text.push(escaped);
            index += 1 + escaped.len_utf8();
            continue;
        }

        if rest.starts_with('\n') {
            flush(&mut text, out);
            out.push(Inline::LineBreak);
            index += 1;
            continue;
        }

        if let Some((node, len)) = token(rest, previous, depth) {
            flush(&mut text, out);
            out.push(node);
            index += len;
            continue;
        }

        let Some(c) = rest.chars().next() else {
            break;
        };
        text.push(c);
        index += c.len_utf8();
    }
    flush(&mut text, out);
}

fn flush(text: &mut String, out: &mut Vec<Inline>) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(Inline::Text(previous)) => {
            previous.push_str(text);
            text.clear();
        }
        _ => out.push(Inline::Text(std::mem::take(text))),
    }
}

fn nested(content: &str, depth: usize) -> Vec<Inline> {
    let mut out = Vec::new();
    parse_into(content, &mut out, depth + 1);
    out
}

/// Tries to parse a token at the start of `rest`, returning it and the
/// number of bytes consumed.
fn token(rest: &str, previous: Option<char>, depth: usize) -> Option<(Inline, usize)> {
    let first = rest.as_bytes()[0];
    match first {
        b'`' => code_span(rest),
        b'<' => angle(rest),
        b'@' => everyone_or_here(rest, previous),
        b'h' => bare_url(rest, previous),
        b'[' if depth < MAX_DEPTH => masked_link(rest, depth),
        b'|' if depth < MAX_DEPTH => delimited(rest, "||", depth, Inline::Spoiler),
        b'~' if depth < MAX_DEPTH => delimited(rest, "~~", depth, Inline::Strikethrough),
        b'*' if depth < MAX_DEPTH => delimited(rest, "**", depth, Inline::Bold)
            .or_else(|| emphasis(rest, '*', previous, depth)),
        b'_' if depth < MAX_DEPTH => delimited(rest, "__", depth, Inline::Underline)
            .or_else(|| emphasis(rest, '_', previous, depth)),
        _ => None,
    }
}

fn code_span(rest: &str) -> Option<(Inline, usize)> {
    let ticks = rest.bytes().take_while(|b| *b == b'`').count();
    if ticks > 2 {
        return None;
    }
    let fence = &rest[..ticks];
    let body = &rest[ticks..];
    let end = body.find(fence)?;
    let content = &body[..end];
    if content.trim().is_empty() {
        return None;
    }
    // A single space of padding on both sides is dropped (``  `x`  ``).
    let content =
        if ticks == 2 && content.starts_with(' ') && content.ends_with(' ') && content.len() > 1 {
            &content[1..content.len() - 1]
        } else {
            content
        };
    Some((Inline::Code(content.to_owned()), ticks * 2 + end))
}

/// Finds the closing `delim` for content starting at `body`, preferring the
/// end of a run (so `***x***` closes `**` around `*x*`).
fn find_closing(body: &str, delim: &str) -> Option<usize> {
    let delim_char = delim.as_bytes()[0];
    let bytes = body.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => {
                index += 2;
                continue;
            }
            b'`' => {
                // Delimiters inside code spans don't count.
                if let Some((_, len)) = code_span(&body[index..]) {
                    index += len;
                    continue;
                }
            }
            _ => {}
        }
        // Byte comparison: `index` may sit inside a multi-byte character, but
        // delimiters are ASCII so a match is always on a char boundary.
        if index > 0 && bytes[index..].starts_with(delim.as_bytes()) {
            let run = bytes[index..]
                .iter()
                .take_while(|b| **b == delim_char)
                .count();
            return Some(index + run - delim.len());
        }
        index += 1;
    }
    None
}

fn delimited(
    rest: &str,
    delim: &str,
    depth: usize,
    wrap: fn(Vec<Inline>) -> Inline,
) -> Option<(Inline, usize)> {
    let body = rest.strip_prefix(delim)?;
    let end = find_closing(body, delim)?;
    let content = &body[..end];
    if content.is_empty() {
        return None;
    }
    Some((wrap(nested(content, depth)), delim.len() * 2 + end))
}

fn emphasis(
    rest: &str,
    marker: char,
    previous: Option<char>,
    depth: usize,
) -> Option<(Inline, usize)> {
    let body = &rest[1..];
    // `_` only opens at a word boundary (snake_case stays as text).
    if marker == '_' && previous.is_some_and(char::is_alphanumeric) {
        return None;
    }
    if body.starts_with(char::is_whitespace) {
        return None;
    }
    let mut search = 0;
    while let Some(offset) = body[search..].find(marker) {
        let end = search + offset;
        let content = &body[..end];
        let after = body[end + 1..].chars().next();
        let closes = !content.is_empty()
            && !content.ends_with(char::is_whitespace)
            && !content.ends_with('\\')
            && (marker != '_' || !after.is_some_and(char::is_alphanumeric));
        if closes {
            return Some((Inline::Italic(nested(content, depth)), end + 2));
        }
        search = end + 1;
    }
    None
}

fn masked_link(rest: &str, depth: usize) -> Option<(Inline, usize)> {
    let close = rest.find("](")?;
    let label = &rest[1..close];
    if label.trim().is_empty() || label.contains('\n') {
        return None;
    }
    let after = &rest[close + 2..];
    let end = after.find(')')?;
    let mut url = after[..end].trim();
    // Optional "title" after the URL is ignored.
    if let Some(space) = url.find(' ') {
        url = &url[..space];
    }
    let url = url.trim_start_matches('<').trim_end_matches('>');
    if !is_http_url(url) {
        return None;
    }
    Some((
        Inline::Link {
            label: nested(label, depth),
            url: url.to_owned(),
        },
        close + 2 + end + 1,
    ))
}

fn is_http_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && url.len() > "https://".len()
        && !url.contains(char::is_whitespace)
}

fn bare_url(rest: &str, previous: Option<char>) -> Option<(Inline, usize)> {
    if !(rest.starts_with("https://") || rest.starts_with("http://")) {
        return None;
    }
    if previous.is_some_and(char::is_alphanumeric) {
        return None;
    }
    let mut end = rest
        .find(|c: char| c.is_whitespace() || c == '<')
        .unwrap_or(rest.len());
    // Trailing punctuation belongs to the sentence, not the URL; a closing
    // parenthesis is kept when the URL has a matching opening one.
    loop {
        let url = &rest[..end];
        let Some(last) = url.chars().next_back() else {
            break;
        };
        let strip = match last {
            '.' | ',' | ':' | ';' | '"' | '\'' | '!' | '?' | ']' | '*' | '_' | '~' | '|' => true,
            ')' => url.matches('(').count() < url.matches(')').count(),
            _ => false,
        };
        if !strip {
            break;
        }
        end -= last.len_utf8();
    }
    let url = &rest[..end];
    is_http_url(url).then(|| (Inline::Url(url.to_owned()), end))
}

fn everyone_or_here(rest: &str, previous: Option<char>) -> Option<(Inline, usize)> {
    if previous.is_some_and(char::is_alphanumeric) {
        return None;
    }
    for (word, node) in [("@everyone", Inline::Everyone), ("@here", Inline::Here)] {
        if rest.starts_with(word)
            && !rest[word.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        {
            return Some((node, word.len()));
        }
    }
    None
}

/// Everything written as `<...>`: mentions, emoji, timestamps, commands and
/// suppressed-embed links.
fn angle(rest: &str) -> Option<(Inline, usize)> {
    let end = rest.find('>')?;
    let inner = &rest[1..end];
    let node = if is_http_url(inner) {
        Inline::Url(inner.to_owned())
    } else if let Some(mention) = inner.strip_prefix('@') {
        match mention.strip_prefix('&') {
            Some(role) => Inline::RoleMention(snowflake(role)?),
            None => Inline::UserMention(snowflake(mention.strip_prefix('!').unwrap_or(mention))?),
        }
    } else if let Some(channel) = inner.strip_prefix('#') {
        Inline::ChannelMention(snowflake(channel)?)
    } else if let Some(command) = inner.strip_prefix('/') {
        slash_command(command)?
    } else if let Some(timestamp) = inner.strip_prefix("t:") {
        timestamp_token(timestamp)?
    } else {
        custom_emoji(inner)?
    };
    Some((node, end + 1))
}

/// A Discord ID: up to 20 digits.
fn snowflake(digits: &str) -> Option<u64> {
    if digits.is_empty() || digits.len() > 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `name:id`, as written after `</`.
fn slash_command(command: &str) -> Option<Inline> {
    let (name, id) = command.rsplit_once(':')?;
    if name.is_empty() || name.len() > 100 {
        return None;
    }
    Some(Inline::SlashCommand {
        name: name.to_owned(),
        id: snowflake(id)?,
    })
}

/// `unix` or `unix:style`, as written after `<t:`.
fn timestamp_token(timestamp: &str) -> Option<Inline> {
    let (unix, style) = match timestamp.split_once(':') {
        Some((unix, style)) => {
            let mut chars = style.chars();
            let style = chars.next().filter(|c| "tTdDfFR".contains(*c))?;
            if chars.next().is_some() {
                return None;
            }
            (unix, Some(style))
        }
        None => (timestamp, None),
    };
    Some(Inline::Timestamp {
        unix: unix.parse().ok()?,
        style,
    })
}

/// `:name:id`, or `a:name:id` for animated emoji.
fn custom_emoji(inner: &str) -> Option<Inline> {
    let (animated, emoji) = match inner.strip_prefix("a:") {
        Some(emoji) => (true, emoji),
        None => (false, inner.strip_prefix(':')?),
    };
    let (name, id) = emoji.split_once(':')?;
    if name.len() < 2 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    Some(Inline::CustomEmoji {
        name: name.to_owned(),
        id: snowflake(id)?,
        animated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Inline::*;

    fn t(s: &str) -> Inline {
        Text(s.to_owned())
    }

    #[test]
    fn emphasis_and_nesting() {
        assert_eq!(parse_inline("**bold**"), vec![Bold(vec![t("bold")])]);
        assert_eq!(
            parse_inline("*it* _it_"),
            vec![Italic(vec![t("it")]), t(" "), Italic(vec![t("it")])]
        );
        assert_eq!(
            parse_inline("__u__ ~~s~~ ||sp||"),
            vec![
                Underline(vec![t("u")]),
                t(" "),
                Strikethrough(vec![t("s")]),
                t(" "),
                Spoiler(vec![t("sp")]),
            ]
        );
        assert_eq!(
            parse_inline("***both***"),
            vec![Bold(vec![Italic(vec![t("both")])])]
        );
        assert_eq!(
            parse_inline("**a *b* c**"),
            vec![Bold(vec![t("a "), Italic(vec![t("b")]), t(" c")])]
        );
    }

    #[test]
    fn stray_markers_stay_plain_text() {
        assert_eq!(parse_inline("snake_case_name"), vec![t("snake_case_name")]);
        assert_eq!(parse_inline("2 * 3 * 4"), vec![t("2 * 3 * 4")]);
        assert_eq!(parse_inline("**"), vec![t("**")]);
        assert_eq!(parse_inline(r"\*not\*"), vec![t("*not*")]);
        assert_eq!(parse_inline("unclosed **bold"), vec![t("unclosed **bold")]);
        assert_eq!(parse_inline("**😀 é**"), vec![Bold(vec![t("😀 é")])]);
        assert_eq!(parse_inline("*😀"), vec![t("*😀")]);
    }

    #[test]
    fn code_spans_keep_their_contents_unformatted() {
        assert_eq!(parse_inline("`a *b*`"), vec![Code("a *b*".into())]);
        assert_eq!(parse_inline("``a`b``"), vec![Code("a`b".into())]);
        assert_eq!(
            parse_inline("**`x**`**"),
            vec![Bold(vec![Code("x**".into())])]
        );
    }

    #[test]
    fn bare_urls_and_masked_links_are_recognised() {
        assert_eq!(
            parse_inline("see https://example.com/a_(b). ok"),
            vec![
                t("see "),
                Url("https://example.com/a_(b)".into()),
                t(". ok")
            ]
        );
        assert_eq!(
            parse_inline("[**site**](https://x.y)"),
            vec![Link {
                label: vec![Bold(vec![t("site")])],
                url: "https://x.y".into()
            }]
        );
        assert_eq!(
            parse_inline("[bad](javascript:x)"),
            vec![t("[bad](javascript:x)")]
        );
        assert_eq!(
            parse_inline("<https://quiet.link>"),
            vec![Url("https://quiet.link".into())]
        );
    }

    #[test]
    fn mentions_emoji_timestamps() {
        assert_eq!(
            parse_inline("<@123> <@!4> <@&5> <#6> @everyone @here"),
            vec![
                UserMention(123),
                t(" "),
                UserMention(4),
                t(" "),
                RoleMention(5),
                t(" "),
                ChannelMention(6),
                t(" "),
                Everyone,
                t(" "),
                Here,
            ]
        );
        assert_eq!(
            parse_inline("<:crab:42><a:dance:43>"),
            vec![
                CustomEmoji {
                    name: "crab".into(),
                    id: 42,
                    animated: false
                },
                CustomEmoji {
                    name: "dance".into(),
                    id: 43,
                    animated: true
                },
            ]
        );
        assert_eq!(
            parse_inline("<t:1700000000:R> <t:1700000000>"),
            vec![
                Timestamp {
                    unix: 1700000000,
                    style: Some('R')
                },
                t(" "),
                Timestamp {
                    unix: 1700000000,
                    style: None
                },
            ]
        );
        assert_eq!(
            parse_inline("</ban user:99>"),
            vec![SlashCommand {
                name: "ban user".into(),
                id: 99
            }]
        );
        assert_eq!(parse_inline("<notatag>"), vec![t("<notatag>")]);
        assert_eq!(
            parse_inline("mail@everyone.com"),
            vec![t("mail@everyone.com")]
        );
    }
}

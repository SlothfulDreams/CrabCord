//! Archiving and locking threads, in the steps the web client takes.

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadAction {
    Archive,
    Unarchive,
    Lock,
    Unlock,
}

/// The `PATCH /channels/{thread}` bodies for `action`, sent in order. A
/// locked state can't change while archived, so locking or unlocking an
/// archived thread unarchives it first and archives it again with the
/// change.
pub fn patches(action: ThreadAction, archived: bool) -> Vec<Value> {
    match action {
        ThreadAction::Archive => vec![json!({ "archived": true })],
        ThreadAction::Unarchive => vec![json!({ "archived": false })],
        ThreadAction::Lock | ThreadAction::Unlock => {
            let locked = action == ThreadAction::Lock;
            let mut steps = Vec::new();
            if archived {
                steps.push(json!({ "archived": false, "locked": !locked }));
            }
            steps.push(json!({ "locked": locked, "archived": archived }));
            steps
        }
    }
}

/// How long a new thread stays in the channel list without activity, in
/// minutes, when its channel doesn't set its own default: three days.
pub const DEFAULT_AUTO_ARCHIVE: u32 = 4320;

/// A thread's suggested name from the message it starts on, as the web
/// client makes it: the first line, without leading `#`, `-` or spaces, cut
/// at a word boundary within 40 characters.
pub fn default_name(content: &str) -> String {
    const MAX: usize = 40;
    let is_separator = |c: char| c.is_whitespace() || "!@#$%^&*()_-+={}[]:\";'<>?,./".contains(c);
    let first = content.lines().next().unwrap_or_default();
    let mut rest = first.trim_start_matches([' ', '#', '-']);
    // Alternating words and the separators between them.
    let mut pieces = Vec::new();
    while !rest.is_empty() {
        let starts_separator = rest.starts_with(is_separator);
        let end = rest
            .find(|c: char| is_separator(c) != starts_separator)
            .unwrap_or(rest.len());
        pieces.push(&rest[..end]);
        rest = &rest[end..];
    }
    let mut name = pieces.first().copied().unwrap_or_default().to_owned();
    for piece in pieces.iter().skip(1) {
        if name.chars().count() + piece.chars().count() > MAX {
            break;
        }
        name.push_str(piece);
    }
    name.chars()
        .take(MAX)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_names_take_whole_words_from_the_first_line() {
        assert_eq!(
            [
                default_name("# Hello there, crabs!\nsecond line"),
                default_name("a very long message that keeps on going past forty characters"),
            ],
            [
                "Hello there, crabs!".to_owned(),
                "a very long message that keeps on going".to_owned(),
            ]
        );
    }

    #[test]
    fn locking_an_archived_thread_unarchives_it_first() {
        assert_eq!(
            [
                patches(ThreadAction::Lock, true),
                patches(ThreadAction::Lock, false),
                patches(ThreadAction::Archive, false),
            ],
            [
                vec![
                    json!({ "archived": false, "locked": false }),
                    json!({ "locked": true, "archived": true }),
                ],
                vec![json!({ "locked": true, "archived": false })],
                vec![json!({ "archived": true })],
            ]
        );
    }
}

//! Spell checking for the composer, with the en_US Hunspell dictionary
//! from SCOWL (see `dictionaries/LICENSE-en_US.txt`).

use std::ops::Range;
use std::sync::OnceLock;

use spellbook::Dictionary;

/// How many corrections the right-click menu offers.
pub const MAX_SUGGESTIONS: usize = 5;

static DICTIONARY: OnceLock<Option<Dictionary>> = OnceLock::new();

/// The dictionary, parsed the first time it's needed (about a tenth of a
/// second); [`preload`] does that early, off the UI thread.
fn dictionary() -> Option<&'static Dictionary> {
    DICTIONARY
        .get_or_init(|| {
            let aff = include_str!("../dictionaries/en_US.aff");
            let dic = include_str!("../dictionaries/en_US.dic");
            Dictionary::new(aff, dic)
                .inspect_err(|err| tracing::warn!("couldn't load the dictionary: {err}"))
                .ok()
        })
        .as_ref()
}

pub fn preload() {
    std::thread::spawn(|| {
        dictionary();
    });
}

/// The byte ranges of misspelled words in a message. Code, links, mentions,
/// emoji, commands, words with digits and the word still being typed are
/// left alone, as are the words in `known` (lowercase).
pub fn misspellings(text: &str, known: &[String]) -> Vec<Range<usize>> {
    let Some(dictionary) = DICTIONARY.get().and_then(Option::as_ref) else {
        return Vec::new();
    };
    words(text)
        .filter(|range| {
            let word = &text[range.clone()];
            !dictionary.check(word) && !known.iter().any(|k| k.eq_ignore_ascii_case(word))
        })
        .collect()
}

/// Corrections for `word`, best first.
pub fn suggestions(word: &str) -> Vec<String> {
    let mut found = Vec::new();
    if let Some(dictionary) = dictionary() {
        dictionary.suggest(word, &mut found);
    }
    found.truncate(MAX_SUGGESTIONS);
    found
}

/// The words worth checking in `text`, as byte ranges.
fn words(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut in_code = false;
    let mut ranges = Vec::new();
    let mut offset = 0;
    for chunk in text.split_inclusive(char::is_whitespace) {
        let start = offset;
        offset += chunk.len();
        let token = chunk.trim_end();
        let fences = token.matches('`').count();
        let skip = in_code
            || fences > 0
            || token.contains("://")
            || token.starts_with("www.")
            || token.starts_with(['<', '@', '#', '/', ':'])
            || token.contains(['@', '_', '<', '>']);
        if fences % 2 == 1 {
            in_code = !in_code;
        }
        if skip {
            continue;
        }
        ranges.extend(word_ranges(token).map(|r| start + r.start..start + r.end));
    }
    // The last word is still being typed until something follows it.
    let typing = text
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || c == '\'');
    if typing {
        ranges.pop();
    }
    ranges.into_iter()
}

/// Runs of letters (with inner apostrophes) in one token, skipping any that
/// touch a digit.
fn word_ranges(token: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let is_part = |c: char| c.is_alphanumeric() || c == '\'' || c == '’';
    let mut ranges = Vec::new();
    let mut start = None;
    for (index, c) in token.char_indices().chain([(token.len(), ' ')]) {
        match (is_part(c), start) {
            (true, None) => start = Some(index),
            (false, Some(begin)) => {
                let word = token[begin..index].trim_matches(['\'', '’']);
                let lead = token[begin..index].len()
                    - token[begin..index].trim_start_matches(['\'', '’']).len();
                if word.chars().count() > 1 && !word.chars().any(|c| c.is_ascii_digit()) {
                    ranges.push(begin + lead..begin + lead + word.len());
                }
                start = None;
            }
            _ => {}
        }
    }
    ranges.into_iter()
}

#[cfg(test)]
mod tests {
    use super::{misspellings, suggestions, words};

    fn checked(text: &str) -> Vec<&str> {
        words(text).map(|r| &text[r]).collect()
    }

    #[test]
    fn skips_code_links_mentions_and_the_word_being_typed() {
        assert_eq!(
            checked("see `codez` at https://exampel.com <@123> :smiel: 4ever 'quoted' wor"),
            ["see", "at", "quoted"]
        );
        assert_eq!(checked("```\nfn mian\n``` donee "), ["donee"]);
    }

    #[test]
    fn finds_misspelled_words() {
        super::preload();
        assert!(super::dictionary().is_some());
        let text = "this sentance is fine, mostly. ";
        let wrong: Vec<&str> = misspellings(text, &[])
            .into_iter()
            .map(|r| &text[r])
            .collect();
        assert_eq!(wrong, ["sentance"]);
        assert!(misspellings(text, &["Sentance".into()]).is_empty());
        assert!(suggestions("sentance").iter().any(|s| s == "sentence"));
    }
}

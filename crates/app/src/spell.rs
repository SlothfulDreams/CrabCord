//! Spell checking for the composer, in the languages chosen in settings.
//! US English is built in, from SCOWL (see
//! `dictionaries/LICENSE-en_US.txt`); the others are Hunspell dictionaries
//! found on the system, or downloaded once from
//! [wooorm/dictionaries](https://github.com/wooorm/dictionaries) and kept.

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use spellbook::Dictionary;

/// How many corrections the right-click menu offers.
pub const MAX_SUGGESTIONS: usize = 5;

/// A language spelling can be checked in.
pub struct Language {
    /// As wooorm/dictionaries names it.
    pub code: &'static str,
    pub name: &'static str,
    /// The name its Hunspell files have on a system that has them.
    system_name: &'static str,
}

const fn language(code: &'static str, name: &'static str, system_name: &'static str) -> Language {
    Language {
        code,
        name,
        system_name,
    }
}

/// The built-in language, and the one checked unless others are chosen.
pub const US_ENGLISH: &str = "en-US";

/// The languages offered: those whose wooorm/dictionaries files Spellbook
/// reads (Danish and Turkish it doesn't).
pub const LANGUAGES: &[Language] = &[
    language(US_ENGLISH, "English (US)", "en_US"),
    language("en-GB", "English (UK)", "en_GB"),
    language("de", "German", "de_DE"),
    language("fr", "French", "fr_FR"),
    language("es", "Spanish", "es_ES"),
    language("it", "Italian", "it_IT"),
    language("pt", "Portuguese (Brazil)", "pt_BR"),
    language("pt-PT", "Portuguese (Portugal)", "pt_PT"),
    language("nl", "Dutch", "nl_NL"),
    language("pl", "Polish", "pl_PL"),
    language("ru", "Russian", "ru_RU"),
    language("uk", "Ukrainian", "uk_UA"),
    language("sv", "Swedish", "sv_SE"),
    language("nb", "Norwegian", "nb_NO"),
    language("cs", "Czech", "cs_CZ"),
    language("hu", "Hungarian", "hu_HU"),
    language("ro", "Romanian", "ro_RO"),
    language("el", "Greek", "el_GR"),
];

/// The version of wooorm/dictionaries downloaded from.
const DICTIONARIES: &str = "https://raw.githubusercontent.com/wooorm/dictionaries/8cfea406b505e4d7df52d5a19bce525df98c54ab/dictionaries";

/// Where Hunspell dictionaries are usually installed.
const SYSTEM_DIRS: &[&str] = &[
    "/usr/share/hunspell",
    "/usr/share/myspell",
    "/usr/share/myspell/dicts",
    "/Library/Spelling",
];

/// The dictionaries checked against, in the order chosen.
static LOADED: RwLock<Vec<(String, Arc<Dictionary>)>> = RwLock::new(Vec::new());

/// A dictionary, or why it couldn't be loaded.
type Loaded = Result<Arc<Dictionary>, String>;

/// Each dictionary loaded so far by language, kept when it's unchosen in
/// case it's chosen again.
static CACHE: Mutex<Option<HashMap<String, Loaded>>> = Mutex::new(None);

/// How a chosen language's dictionary is coming along.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Loading,
    Ready,
    Failed(String),
}

/// How the dictionary for `code` is coming along; None if it hasn't been
/// asked for.
pub fn status(code: &str) -> Option<Status> {
    let cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    match cache.as_ref().and_then(|cache| cache.get(code)) {
        Some(Ok(_)) => Some(Status::Ready),
        Some(Err(why)) => Some(Status::Failed(why.clone())),
        None => LOADING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&code.to_owned())
            .then_some(Status::Loading),
    }
}

/// The languages being loaded just now.
static LOADING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// [`load`]s on a thread of its own.
pub fn load_in_background(codes: Vec<String>) {
    std::thread::spawn(move || load(&codes));
}

/// Checks spelling in `codes` from now on, loading (and if need be
/// downloading) their dictionaries first. It blocks while it does: run it
/// off the UI thread.
pub fn load(codes: &[String]) {
    let mut loaded = Vec::new();
    for code in codes {
        let cached = CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .get(code)
            .cloned();
        let dictionary = match cached {
            Some(found) => found,
            None => {
                LOADING
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(code.clone());
                let found = open(code).map(Arc::new);
                if let Err(why) = &found {
                    tracing::warn!("couldn't load the {code} dictionary: {why}");
                }
                LOADING
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|loading| loading != code);
                CACHE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_or_insert_with(HashMap::new)
                    .insert(code.clone(), found.clone());
                found
            }
        };
        if let Ok(dictionary) = dictionary {
            loaded.push((code.clone(), dictionary));
        }
    }
    *LOADED.write().unwrap_or_else(PoisonError::into_inner) = loaded;
}

/// The dictionary for `code`: built in, from the system, kept from an
/// earlier download, or downloaded now.
fn open(code: &str) -> Result<Dictionary, String> {
    if code == US_ENGLISH {
        let aff = include_str!("../dictionaries/en_US.aff");
        let dic = include_str!("../dictionaries/en_US.dic");
        return Dictionary::new(aff, dic).map_err(|err| err.to_string());
    }
    let language = LANGUAGES
        .iter()
        .find(|language| language.code == code)
        .ok_or("it isn't a language CrabCord knows")?;
    let system = SYSTEM_DIRS.iter().map(|dir| {
        let path = PathBuf::from(dir).join(language.system_name);
        (path.with_extension("aff"), path.with_extension("dic"))
    });
    for (aff, dic) in system {
        // A system dictionary in another encoding than UTF-8 is passed over.
        if let (Ok(aff), Ok(dic)) = (std::fs::read_to_string(aff), std::fs::read_to_string(dic))
            && let Ok(dictionary) = Dictionary::new(&aff, &dic)
        {
            return Ok(dictionary);
        }
    }
    let kept = kept_dir().map(|dir| {
        (
            dir.join(format!("{code}.aff")),
            dir.join(format!("{code}.dic")),
        )
    });
    if let Some((aff, dic)) = &kept
        && let (Ok(aff), Ok(dic)) = (std::fs::read_to_string(aff), std::fs::read_to_string(dic))
    {
        return Dictionary::new(&aff, &dic).map_err(|err| err.to_string());
    }
    let (aff, dic) = download(code)?;
    let dictionary = Dictionary::new(&aff, &dic).map_err(|err| err.to_string())?;
    if let Some((aff_path, dic_path)) = kept {
        let saved = aff_path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&aff_path, &aff))
            .and_then(|()| std::fs::write(&dic_path, &dic));
        if let Err(err) = saved {
            tracing::warn!("couldn't keep the {code} dictionary: {err}");
        }
    }
    Ok(dictionary)
}

/// Where downloaded dictionaries are kept.
fn kept_dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("crabcord").join("dictionaries"))
}

/// Downloads the `.aff` and `.dic` files for `code`.
fn download(code: &str) -> Result<(String, String), String> {
    let fetch = |extension: &str| {
        let url = format!("{DICTIONARIES}/{code}/index.{extension}");
        let bytes = crate::session::runtime()
            .block_on(crabcord_api::http::fetch_media(&url))
            .map_err(|err| format!("couldn't download it: {err}"))?;
        String::from_utf8(bytes).map_err(|_| "it isn't UTF-8".to_owned())
    };
    Ok((fetch("aff")?, fetch("dic")?))
}

/// The byte ranges of misspelled words in a message: words none of the
/// chosen dictionaries know. Code, links, mentions, emoji, commands, words
/// with digits and the word still being typed are left alone, as are the
/// words in `known` (lowercase).
pub fn misspellings(text: &str, known: &[String]) -> Vec<Range<usize>> {
    let loaded = LOADED.read().unwrap_or_else(PoisonError::into_inner);
    if loaded.is_empty() {
        return Vec::new();
    }
    words(text)
        .filter(|range| {
            let word = &text[range.clone()];
            !loaded.iter().any(|(_, dictionary)| dictionary.check(word))
                && !known.iter().any(|k| k.eq_ignore_ascii_case(word))
        })
        .collect()
}

/// Corrections for `word` from each chosen dictionary, best first.
pub fn suggestions(word: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for (_, dictionary) in LOADED.read().unwrap_or_else(PoisonError::into_inner).iter() {
        let mut more = Vec::new();
        dictionary.suggest(word, &mut more);
        found.extend(
            more.into_iter()
                .filter(|s| !found.contains(s))
                .collect::<Vec<_>>(),
        );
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
    #[ignore = "downloads from GitHub"]
    fn downloads_a_dictionary() {
        let (aff, dic) = super::download("de").unwrap();
        let german = spellbook::Dictionary::new(&aff, &dic).unwrap();
        assert!(german.check("Haus") && !german.check("Hauss"));
    }

    #[test]
    fn finds_misspelled_words() {
        super::load(&[super::US_ENGLISH.to_owned()]);
        assert_eq!(super::status(super::US_ENGLISH), Some(super::Status::Ready));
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

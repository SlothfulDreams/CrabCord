//! Spell checking for the composer, in the languages chosen in settings.
//! US English is built in, from SCOWL (see
//! `dictionaries/LICENSE-en_US.txt`); the others are Hunspell dictionaries
//! found on the system, or downloaded once from
//! [wooorm/dictionaries](https://github.com/wooorm/dictionaries) and kept.

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use spellbook::{Dictionary, ParseDictionaryError, ParseDictionaryErrorSource};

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

/// The languages offered, as wooorm/dictionaries has them.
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
    language("da", "Danish", "da_DK"),
    language("tr", "Turkish", "tr_TR"),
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

/// How many malformed words a dictionary may have left out.
const MAX_SKIPPED_WORDS: usize = 20;

/// Reads a Hunspell dictionary, fixing up what Hunspell accepts and
/// Spellbook doesn't: flag 0 (Turkish's) is renumbered, and the odd
/// malformed word (a few of Danish's) is left out.
fn parse(aff: &str, dic: &str) -> Result<Dictionary, ParseDictionaryError> {
    let (aff, mut dic) = match renumber_flag_zero(aff, dic) {
        Some((aff, dic)) => (std::borrow::Cow::Owned(aff), dic),
        None => (std::borrow::Cow::Borrowed(aff), dic.to_owned()),
    };
    let mut skipped = 0;
    loop {
        match Dictionary::new(&aff, &dic) {
            Err(ParseDictionaryError {
                source: ParseDictionaryErrorSource::Dic,
                line_number: Some(line),
                ..
            }) if skipped < MAX_SKIPPED_WORDS && line > 1 => {
                skipped += 1;
                dic = dic
                    .lines()
                    .enumerate()
                    .filter(|(index, _)| index + 1 != line)
                    .map(|(_, text)| text)
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            parsed => return parsed,
        }
    }
}

/// What flag 0 becomes: Spellbook's flags start at 1.
const FLAG_ZERO_STANDIN: &str = "65535";

/// With numeric flags, gives flag 0 another number throughout, or None if
/// nothing uses it.
fn renumber_flag_zero(aff: &str, dic: &str) -> Option<(String, String)> {
    let numeric = aff
        .lines()
        .any(|line| line.split_whitespace().eq(["FLAG", "num"]));
    if !numeric {
        return None;
    }
    let flags = |list: &str| -> String {
        list.split(',')
            .map(|flag| if flag == "0" { FLAG_ZERO_STANDIN } else { flag })
            .collect::<Vec<_>>()
            .join(",")
    };
    // `word/flags`, keeping anything after the flags.
    let entry = |text: &str| -> String {
        match text.split_once('/') {
            Some((word, rest)) => {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                format!("{word}/{}{}", flags(&rest[..end]), &rest[end..])
            }
            None => text.to_owned(),
        }
    };
    let mut changed = false;
    let mut keep = |line: &str, renamed: String| {
        changed |= renamed.split_whitespace().ne(line.split_whitespace());
        renamed
    };
    let aff: Vec<String> = aff
        .lines()
        .map(|line| {
            let mut fields: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
            match fields.as_slice() {
                // `SFX flag cross count`, or a rule:
                // `SFX flag strip affix[/flags] condition`.
                [kind, ..] if kind == "SFX" || kind == "PFX" => {
                    if fields[1] == "0" {
                        FLAG_ZERO_STANDIN.clone_into(&mut fields[1]);
                    }
                    if fields.len() >= 5 {
                        fields[3] = entry(&fields[3]);
                    }
                }
                // Directives naming one flag, like `FORBIDDENWORD 0`.
                [directive, flag]
                    if flag == "0" && directive.chars().all(|c| c.is_ascii_uppercase()) =>
                {
                    FLAG_ZERO_STANDIN.clone_into(&mut fields[1]);
                }
                _ => return line.to_owned(),
            }
            keep(line, fields.join(" "))
        })
        .collect();
    let dic: Vec<String> = dic.lines().map(|line| keep(line, entry(line))).collect();
    changed.then(|| (aff.join("\n"), dic.join("\n")))
}

/// The dictionary for `code`: built in, from the system, kept from an
/// earlier download, or downloaded now.
fn open(code: &str) -> Result<Dictionary, String> {
    if code == US_ENGLISH {
        let aff = include_str!("../dictionaries/en_US.aff");
        let dic = include_str!("../dictionaries/en_US.dic");
        return parse(aff, dic).map_err(|err| err.to_string());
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
            && let Ok(dictionary) = parse(&aff, &dic)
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
        return parse(&aff, &dic).map_err(|err| err.to_string());
    }
    let (aff, dic) = download(code)?;
    let dictionary = parse(&aff, &dic).map_err(|err| err.to_string())?;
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
    #[ignore = "downloads from GitHub"]
    fn reads_danish_and_turkish() {
        let (aff, dic) = super::download("da").unwrap();
        let danish = super::parse(&aff, &dic).unwrap();
        assert!(danish.check("huset") && !danish.check("husett"));
        let (aff, dic) = super::download("tr").unwrap();
        let turkish = super::parse(&aff, &dic).unwrap();
        assert!(turkish.check("evde") && !turkish.check("evdee"));
    }

    #[test]
    fn renumbers_flag_zero() {
        let aff = "SET UTF-8\nFLAG num\nSFX 0 N 1\nSFX 0 0 de/1,0 .\nSFX 1 N 1\nSFX 1 0 ler .\n";
        let dic = "2\nev/0,1\nkitap/1\n";
        assert!(spellbook::Dictionary::new(aff, dic).is_err());
        let turkish = super::parse(aff, dic).unwrap();
        assert!(turkish.check("ev") && turkish.check("evde") && turkish.check("evler"));
        assert!(turkish.check("kitapler") && !turkish.check("kitapde"));
    }

    #[test]
    fn leaves_out_malformed_words() {
        let aff = "SET UTF-8\nFLAG num\nSFX 1 N 1\nSFX 1 0 e .\n";
        let dic = "3\n\"A/S\"\nhus/1\nbil\n";
        let danish = super::parse(aff, dic).unwrap();
        assert!(danish.check("huse") && danish.check("bil"));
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

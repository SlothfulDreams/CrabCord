//! Code blocks coloured by their language, as Discord colours them: syntect
//! finds what each piece of code is (TextMate scopes), and each scope takes
//! the colour Discord gives the matching highlight.js class.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::ops::Range;
use std::rc::Rc;
use std::sync::LazyLock;

use gpui_kit::{HighlightStyle, Hsla};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

use crate::theme::CodeColors;

/// Loading the syntaxes takes tens of milliseconds, so it happens on the
/// first code block shown.
static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// Code longer than this stays plain, as parsing it would stall drawing.
const MAX_LEN: usize = 32 * 1024;

/// What a piece of code is, named after the highlight.js class Discord
/// colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Keyword,
    Kind,
    Title,
    Variable,
    Attribute,
    Decorator,
    Property,
    Number,
    Operator,
    String,
    Regexp,
    Builtin,
    Comment,
    Tag,
    Section,
    Bullet,
    Link,
    Addition,
    Deletion,
}

type Roles = Rc<Vec<(Range<usize>, Role)>>;

/// The colours for `code` written in `language`, empty for a language
/// Discord wouldn't colour or one syntect doesn't know.
pub fn highlights(
    language: &str,
    code: &str,
    colors: &CodeColors,
) -> Vec<(Range<usize>, HighlightStyle)> {
    roles(language, code)
        .iter()
        .map(|(range, role)| (range.clone(), style(*role, colors)))
        .collect()
}

fn style(role: Role, colors: &CodeColors) -> HighlightStyle {
    let color = |color: Hsla| HighlightStyle {
        color: Some(color),
        ..Default::default()
    };
    match role {
        Role::Keyword => color(colors.keyword),
        Role::Kind => color(colors.kind),
        Role::Title => color(colors.title),
        Role::Variable => color(colors.variable),
        Role::Attribute => color(colors.attribute),
        Role::Decorator => color(colors.decorator),
        Role::Property => color(colors.property),
        Role::Number => color(colors.number),
        Role::Operator => color(colors.operator),
        Role::String => color(colors.string),
        Role::Regexp => color(colors.regexp),
        Role::Builtin => color(colors.builtin),
        Role::Comment => color(colors.comment),
        Role::Tag => color(colors.tag),
        Role::Section => HighlightStyle {
            font_weight: Some(gpui_kit::FontWeight::BOLD),
            ..color(colors.section)
        },
        Role::Bullet => color(colors.bullet),
        Role::Link => HighlightStyle {
            underline: Some(gpui_kit::UnderlineStyle {
                thickness: gpui_kit::px(1.),
                ..Default::default()
            }),
            ..color(colors.link)
        },
        Role::Addition => HighlightStyle {
            background_color: Some(colors.addition_bg),
            ..color(colors.addition)
        },
        Role::Deletion => HighlightStyle {
            background_color: Some(colors.deletion_bg),
            ..color(colors.deletion)
        },
    }
}

/// The roles in `code`, kept per code block: messages are drawn again on
/// every hover and keystroke.
fn roles(language: &str, code: &str) -> Roles {
    /// Entries kept before the cache starts over.
    const CAPACITY: usize = 512;
    thread_local! {
        static CACHE: RefCell<HashMap<u64, Roles>> = RefCell::new(HashMap::new());
    }
    let mut hasher = DefaultHasher::new();
    (language, code).hash(&mut hasher);
    let key = hasher.finish();
    if let Some(found) = CACHE.with_borrow(|cache| cache.get(&key).cloned()) {
        return found;
    }
    let found = Rc::new(match find_syntax(language) {
        Some(syntax) if code.len() <= MAX_LEN => parse(syntax, code),
        _ => Vec::new(),
    });
    CACHE.with_borrow_mut(|cache| {
        if cache.len() >= CAPACITY {
            cache.clear();
        }
        cache.insert(key, found.clone());
    });
    found
}

/// The syntax for a code block's language word: a name or file extension,
/// as highlight.js takes them (`rust`, `rs`, `py`, `c++`).
fn find_syntax(language: &str) -> Option<&'static SyntaxReference> {
    let language = language.trim().to_ascii_lowercase();
    if language.is_empty() {
        return None;
    }
    let alias = match language.as_str() {
        "c++" => "cpp",
        "c#" | "csharp" => "cs",
        "shell" | "console" | "zsh" => "bash",
        "golang" => "go",
        "kotlin" => "kt",
        "javascript" => "js",
        "typescript" => "ts",
        "python" => "py",
        "ruby" => "rb",
        "rust" => "rs",
        "markdown" => "md",
        "yml" => "yaml",
        other => other,
    };
    let syntaxes = &*SYNTAXES;
    [language.as_str(), alias]
        .into_iter()
        .find_map(|token| syntaxes.find_syntax_by_token(token))
        .filter(|syntax| syntax.name != "Plain Text")
}

fn parse(syntax: &SyntaxReference, code: &str) -> Vec<(Range<usize>, Role)> {
    let syntaxes = &*SYNTAXES;
    let mut parser = ParseState::new(syntax);
    let mut scopes = ScopeStack::new();
    let mut known = HashMap::<Scope, Option<Role>>::new();
    let mut found: Vec<(Range<usize>, Role)> = Vec::new();
    let mut push = |range: Range<usize>, scopes: &ScopeStack| {
        if range.is_empty() {
            return;
        }
        // The innermost scope with a colour wins, so a string's quotes take
        // the string's colour rather than none.
        let role = scopes
            .scopes
            .iter()
            .rev()
            .find_map(|scope| *known.entry(*scope).or_insert_with(|| role_of(*scope)));
        let Some(role) = role else {
            return;
        };
        match found.last_mut() {
            Some((last, last_role)) if last.end == range.start && *last_role == role => {
                last.end = range.end;
            }
            _ => found.push((range, role)),
        }
    };
    let mut offset = 0;
    for line in LinesWithEndings::from(code) {
        // A line syntect can't parse keeps the scopes it started with.
        if let Ok(operations) = parser.parse_line(line, syntaxes) {
            let mut cursor = 0;
            for (index, operation) in operations {
                push(offset + cursor..offset + index, &scopes);
                // A malformed stack just leaves the next piece uncoloured.
                scopes.apply(&operation).ok();
                cursor = index;
            }
            push(offset + cursor..offset + line.len(), &scopes);
        }
        offset += line.len();
    }
    found
}

/// The highlight.js class Discord would colour a TextMate scope as, or
/// None to let the scope around it decide.
fn role_of(scope: Scope) -> Option<Role> {
    let scope = scope.build_string();
    let is = |prefix: &str| {
        scope == prefix
            || scope
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.'))
    };
    // Delimiters belong to what they delimit; containers have no colour.
    if is("punctuation.definition.string")
        || is("punctuation.definition.comment")
        || is("punctuation")
        || is("invalid")
        || is("source")
        || is("text")
    {
        return None;
    }
    let role = if is("comment") {
        Role::Comment
    } else if is("markup.inserted") {
        Role::Addition
    } else if is("markup.deleted") {
        Role::Deletion
    } else if is("markup.heading") {
        Role::Section
    } else if is("markup.list") || is("punctuation.definition.list") {
        Role::Bullet
    } else if is("markup.underline.link") {
        Role::Link
    } else if is("string.regexp") {
        Role::Regexp
    } else if is("string") {
        Role::String
    } else if is("constant.numeric") {
        Role::Number
    } else if is("constant.language") || is("constant.other") || is("variable.parameter") {
        // highlight.js's literals and parameters.
        Role::Variable
    } else if is("constant.character.escape") || is("support.constant") {
        Role::Builtin
    } else if is("keyword.operator") {
        Role::Operator
    } else if is("meta.annotation") || is("meta.preprocessor") || is("keyword.control.import") {
        Role::Decorator
    } else if is("keyword") || is("storage.modifier") || is("variable.language") {
        Role::Keyword
    } else if is("storage.type") {
        // `fn`, `class` and `let` are keywords to highlight.js; `int` is a
        // type.
        let declares = [
            "class",
            "enum",
            "function",
            "impl",
            "interface",
            "module",
            "namespace",
            "struct",
            "trait",
            "type",
            "let",
            "var",
            "const",
            "def",
        ]
        .iter()
        .any(|word| scope.contains(word));
        if declares { Role::Keyword } else { Role::Kind }
    } else if is("entity.name.function")
        || is("support.function")
        || is("variable.function")
        || is("entity.name.type")
        || is("entity.name.class")
        || is("entity.name.struct")
        || is("entity.name.enum")
        || is("entity.name.trait")
        || is("entity.name.interface")
        || is("entity.other.inherited-class")
    {
        // highlight.js's `title`, `title.function_` and `title.class_`.
        Role::Title
    } else if is("support.type.property-name") || is("entity.other.attribute-name") {
        Role::Attribute
    } else if is("support.type") || is("support.class") {
        Role::Kind
    } else if is("entity.name.tag") {
        Role::Tag
    } else if is("variable.other.member") || is("variable.other.property") {
        Role::Property
    } else {
        return None;
    };
    Some(role)
}

#[cfg(test)]
mod tests {
    use super::{Role, find_syntax, roles};

    fn role_of_text(language: &str, code: &str, text: &str) -> Option<Role> {
        let start = code.find(text)?;
        roles(language, code)
            .iter()
            .find(|(range, _)| range.contains(&start))
            .map(|(_, role)| *role)
    }

    #[test]
    fn colours_code_by_language() {
        let rust = "fn main() { let x = 42; // done\n}";
        assert_eq!(role_of_text("rs", rust, "fn"), Some(Role::Keyword));
        assert_eq!(role_of_text("rust", rust, "main"), Some(Role::Title));
        assert_eq!(role_of_text("rust", rust, "42"), Some(Role::Number));
        assert_eq!(role_of_text("rust", rust, "// done"), Some(Role::Comment));
        let python = "print(\"hi\")";
        assert_eq!(role_of_text("py", python, "\"hi\""), Some(Role::String));
        let diff = "+added\n-removed\n";
        assert_eq!(role_of_text("diff", diff, "+added"), Some(Role::Addition));
        assert_eq!(role_of_text("diff", diff, "-removed"), Some(Role::Deletion));
    }

    #[test]
    fn unknown_or_missing_languages_stay_plain() {
        assert!(find_syntax("").is_none());
        assert!(find_syntax("not-a-language").is_none());
        assert!(roles("", "fn main() {}").is_empty());
        assert!(find_syntax("ts").is_some());
        assert!(find_syntax("c++").is_some());
    }
}

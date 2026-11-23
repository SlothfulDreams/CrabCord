//! Settings → Language: the language Discord uses with you.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::theme::palette;

/// The languages Discord offers, by locale code.
const LANGUAGES: [(&str, &str); 20] = [
    ("en-US", "English (US)"),
    ("en-GB", "English (UK)"),
    ("de", "Deutsch"),
    ("es-ES", "Español"),
    ("es-419", "Español (Latinoamérica)"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("pt-BR", "Português (Brasil)"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("sv-SE", "Svenska"),
    ("tr", "Türkçe"),
    ("cs", "Čeština"),
    ("ro", "Română"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("zh-CN", "中文"),
    ("zh-TW", "繁體中文"),
];

/// The language Discord uses with you: in emails, Discovery and the
/// names apps give their commands. CrabCord itself is in English.
pub fn language(session: &Entity<Session>, cx: &App) -> AnyElement {
    let palette = palette();
    let current = session
        .read(cx)
        .store
        .settings
        .locale
        .as_deref()
        .unwrap_or("en-US");
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(div().text_sm().text_color(palette.text_muted).child(
            "The language Discord uses with you: in emails, Discovery and the names apps give their commands. CrabCord itself stays in English.",
        ))
        .child(div().flex().flex_wrap().gap_2().children(LANGUAGES.iter().map(|(code, name)| {
            let (session, code) = (session.clone(), *code);
            Button::new(SharedString::from(format!("locale-{code}")))
                .small()
                .label(*name)
                .map(|b| if current == code { b.primary() } else { b.secondary() })
                .on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| s.set_locale(code.to_owned(), cx));
                })
        })))
        .into_any_element()
}

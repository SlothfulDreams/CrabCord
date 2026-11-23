//! Opening links that leave CrabCord. Masked links (`[text](url)`) can say
//! one thing and go somewhere else, so like Discord, CrabCord shows where
//! they really go first, unless their site has been trusted.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::settings::AppSettings;
use crate::theme::palette;

/// Opens a masked link once confirmed, or straight away for a trusted site.
pub fn open_masked(url: String, window: &mut Window, cx: &mut App) {
    let Some(domain) = domain(&url) else {
        tracing::warn!("not opening a masked link with no host: {url}");
        return;
    };
    if AppSettings::get(cx).trusted_domains.contains(&domain) {
        cx.open_url(&url);
        return;
    }
    let trust = Rc::new(Cell::new(false));
    window.open_dialog(cx, move |dialog, _, _| {
        let palette = palette();
        let (url, domain, trust) = (url.clone(), domain.clone(), trust.clone());
        dialog
            .w(px(440.))
            .title("Leaving CrabCord")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child("This link goes to:")
                    .child(
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(palette.input)
                            .text_sm()
                            .child(url.clone()),
                    )
                    .child(
                        Checkbox::new("trust-domain")
                            .label(format!("Trust {domain} links from now on"))
                            .checked(trust.get())
                            .on_click({
                                let trust = trust.clone();
                                move |checked, window, _| {
                                    trust.set(*checked);
                                    window.refresh();
                                }
                            }),
                    ),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("link-back")
                            .ghost()
                            .label("Go Back")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("link-visit")
                            .primary()
                            .label("Visit Site")
                            .on_click(move |_, window, cx| {
                                if trust.get() {
                                    let domain = domain.clone();
                                    AppSettings::update(cx, |settings| {
                                        settings.trusted_domains.push(domain);
                                    });
                                }
                                cx.open_url(&url);
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

/// The host a link goes to, lowercased, without credentials or port. None
/// for anything that isn't an http(s) link.
fn domain(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::domain;

    #[test]
    fn domains_ignore_credentials_ports_and_paths() {
        assert_eq!(
            [
                domain("https://Example.com/a?b#c"),
                domain("http://user:pw@evil.test:8080/x"),
                domain("javascript:alert(1)"),
                domain("https://"),
            ],
            [
                Some("example.com".to_owned()),
                Some("evil.test".to_owned()),
                None,
                None,
            ]
        );
    }
}

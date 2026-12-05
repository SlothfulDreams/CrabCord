//! Settings → Appearance: theme, how chat is drawn, and spellcheck.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::SettingsView;
use super::section_title;
use crate::settings::{AppSettings, ThemeChoice};
use crate::theme::palette;

impl SettingsView {
    /// How messages are laid out and how large things are drawn: what's
    /// Appearance's (`accessibility` false) or Accessibility's.
    fn display_rows(&self, accessibility: bool, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let settings = AppSettings::get(cx);
        let choice_row = |title: &'static str, buttons: Vec<Button>| {
            div()
                .py_4()
                .border_b_1()
                .border_color(palette.divider)
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().flex().flex_wrap().gap_2().children(buttons))
        };
        let pick = |id: String, label: String, on: bool, change: Box<dyn Fn(&mut AppSettings)>| {
            Button::new(SharedString::from(id))
                .small()
                .label(label)
                .map(|b| if on { b.primary() } else { b.secondary() })
                .on_click(move |_, _, cx| AppSettings::update(cx, |s| change(s)))
        };
        let layout = vec![
            pick(
                "display-cozy".into(),
                "Cozy".into(),
                !settings.compact,
                Box::new(|s| s.compact = false),
            ),
            pick(
                "display-compact".into(),
                "Compact".into(),
                settings.compact,
                Box::new(|s| s.compact = true),
            ),
        ];
        let sizes = [12.0, 14.0, 15.0, 16.0, 18.0, 20.0, 24.0]
            .into_iter()
            .map(|size: f32| {
                pick(
                    format!("font-{size}"),
                    format!("{size}px"),
                    (settings.chat_font_size - size).abs() < 0.1,
                    Box::new(move |s| s.chat_font_size = size),
                )
            })
            .collect();
        let zooms = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5]
            .into_iter()
            .map(|zoom: f32| {
                pick(
                    format!("zoom-{zoom}"),
                    format!("{:.0}%", zoom * 100.0),
                    (settings.zoom - zoom).abs() < 0.01,
                    Box::new(move |s| s.zoom = zoom),
                )
            })
            .collect();
        if accessibility {
            return div()
                .child(section_title("Text Readability"))
                .child(choice_row("Chat font size", sizes))
                .child(choice_row("Zoom", zooms))
                .child(section_title("Reduced Motion"))
                .child(self.toggle_row(
                    "reduced-motion",
                    "Reduce motion",
                    "Keep emoji still and don't play avatars on hover.",
                    settings.reduced_motion,
                    |s, v| s.reduced_motion = v,
                ))
                .child(self.toggle_row(
                    "animate-emoji",
                    "Play animated emoji",
                    "Otherwise animated emoji show still.",
                    settings.animate_emoji,
                    |s, v| s.animate_emoji = v,
                ))
                .child(section_title("Color & Contrast"))
                .child(self.toggle_row(
                    "role-colors",
                    "Show role colours in names",
                    "Names in chat and the member list take their highest coloured role's colour.",
                    settings.role_colors,
                    |s, v| s.role_colors = v,
                ))
                .into_any_element();
        }
        div()
            .child(choice_row("Message display", layout))
            .child(self.toggle_row(
                "show-embeds",
                "Show embeds and link previews",
                "Previews of links, and bots' embeds, under messages.",
                settings.show_embeds,
                |s, v| s.show_embeds = v,
            ))
            .child(self.toggle_row(
                "inline-media",
                "Show pictures and videos in chat",
                "Otherwise they're files to open, like any other.",
                settings.inline_media,
                |s, v| s.inline_media = v,
            ))
            .into_any_element()
    }

    /// Settings → Accessibility: text size, motion, colours, and speech.
    pub(super) fn render_accessibility(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .child(self.display_rows(true, cx))
            .child(section_title("Audio & Screen Reader"))
            .child(self.toggle_row(
                "tts",
                "Text-to-speech",
                "Read /tts messages aloud in the channel you have open, and let you send them.",
                AppSettings::get(cx).tts,
                |s, v| s.tts = v,
            ))
            .child(self.tts_notifications_row(cx))
            .into_any_element()
    }

    pub(super) fn render_appearance(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let settings = AppSettings::get(cx);
        let (theme, client) = (settings.theme, settings.client_theme);
        // Discord's square theme swatches, ringed and ticked when chosen.
        let swatch = |id: ElementId, label: &'static str, selected: bool, fill: AnyElement| {
            div()
                .id(id)
                .relative()
                .size(px(48.))
                .rounded(px(8.))
                .cursor_pointer()
                .child(
                    div()
                        .size_full()
                        .rounded(px(8.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(palette.divider)
                        .when(selected, |s| s.border_2().border_color(palette.accent))
                        .child(fill),
                )
                .when(selected, |s| {
                    s.child(
                        div()
                            .absolute()
                            .top(-px(6.))
                            .right(-px(6.))
                            .size(px(20.))
                            .rounded_full()
                            .bg(palette.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(white())
                            .child(Icon::new(IconName::Check).size_3()),
                    )
                })
                .tooltip(move |_, cx| crate::ui::tip_view(label, cx))
        };
        let default = |id: &'static str, label: &'static str, choice: ThemeChoice, colour: Hsla| {
            swatch(
                id.into(),
                label,
                client.is_none() && theme == choice,
                div().size_full().bg(colour).into_any_element(),
            )
            .on_click(move |_, _, cx| {
                AppSettings::update(cx, |s| {
                    s.theme = choice;
                    s.client_theme = None;
                });
            })
        };
        let colour_themes = crate::theme::client::PRESETS
            .iter()
            .filter(|p| p.id != crate::theme::client::HIDDEN)
            .map(|preset| {
                let id = preset.id;
                swatch(
                    ElementId::Name(format!("client-theme-{id}").into()),
                    preset.name,
                    client == Some(id),
                    img(crate::theme::client::swatch(preset))
                        .size_full()
                        .object_fit(ObjectFit::Fill)
                        .into_any_element(),
                )
                .on_click(move |_, _, cx| {
                    AppSettings::update(cx, |s| s.client_theme = Some(id));
                })
            });
        let label = |text: &'static str| {
            div()
                .pt_6()
                .pb_3()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.strong)
                .child(text)
        };
        div()
            .flex()
            .flex_col()
            .child(section_title("Theme"))
            .child(label("Default Themes"))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(default(
                        "theme-light",
                        "Light",
                        ThemeChoice::Light,
                        crate::theme::Palette::LIGHT.chat,
                    ))
                    .child(default(
                        "theme-ash",
                        "Ash",
                        ThemeChoice::Dark,
                        crate::theme::Palette::DARK.chat,
                    ))
                    .child(default(
                        "theme-dark",
                        "Dark",
                        ThemeChoice::Darker,
                        crate::theme::Palette::DARKER.chat,
                    ))
                    .child(default(
                        "theme-onyx",
                        "Onyx",
                        ThemeChoice::Midnight,
                        crate::theme::Palette::MIDNIGHT.chat,
                    )),
            )
            .child(label("Color Themes"))
            .child(div().flex().flex_wrap().gap_2().children(colour_themes))
            .child(self.toggle_row(
                "member-list-default",
                "Show member list",
                "Open the member list by default in servers.",
                AppSettings::get(cx).show_member_list,
                |s, v| s.show_member_list = v,
            ))
            .child(section_title("Messages"))
            .child(self.display_rows(false, cx))
            .child(section_title("Chat Box"))
            .child(self.toggle_row(
                "spellcheck",
                "Spellcheck",
                "Underline misspelled words in your messages; right-click one for corrections.",
                AppSettings::get(cx).spellcheck,
                |s, v| {
                    s.spellcheck = v;
                    if v {
                        crate::spell::load_in_background(s.spellcheck_languages.clone());
                    }
                },
            ))
            .when(AppSettings::get(cx).spellcheck, |s| {
                s.child(self.spellcheck_languages_row(cx))
            })
            .into_any_element()
    }

    /// The languages spelling is checked in; any of them may be on.
    fn spellcheck_languages_row(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = palette();
        let chosen = &AppSettings::get(cx).spellcheck_languages;
        let chips = crate::spell::LANGUAGES.iter().map(|language| {
            let on = chosen.iter().any(|code| code == language.code);
            let note = match crate::spell::status(language.code).filter(|_| on) {
                Some(crate::spell::Status::Loading) => " (downloading…)",
                Some(crate::spell::Status::Failed(_)) => " (couldn't load)",
                _ => "",
            };
            let code = language.code;
            Button::new(SharedString::from(format!("spell-{code}")))
                .label(format!("{}{note}", language.name))
                .small()
                .map(|b| if on { b.primary() } else { b.secondary() })
                .on_click(cx.listener(move |_, _, _, cx| {
                    let mut codes = Vec::new();
                    AppSettings::update(cx, |s| {
                        let languages = &mut s.spellcheck_languages;
                        if languages.iter().any(|chosen| chosen == code) {
                            languages.retain(|chosen| chosen != code);
                        } else {
                            languages.push(code.to_owned());
                        }
                        codes.clone_from(languages);
                    });
                    cx.spawn(async move |this, cx| {
                        let loading = cx
                            .background_executor()
                            .spawn(async move { crate::spell::load(&codes) });
                        // Shows it downloading meanwhile.
                        this.update(cx, |_, cx| cx.notify()).ok();
                        loading.await;
                        this.update(cx, |_, cx| cx.notify()).ok();
                    })
                    .detach();
                }))
        });
        div()
            .py_4()
            .border_b_1()
            .border_color(palette.divider)
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::MEDIUM).child("Spellcheck languages"))
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("A word is fine if it's right in any of them. US English is built in; the others download the first time."),
            )
            .child(div().flex().flex_wrap().gap_2().children(chips))
    }
}

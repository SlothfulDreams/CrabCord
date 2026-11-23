//! Spellcheck in the composer: underlines, suggestions and your own words.

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::settings::AppSettings;
use crate::theme::palette;
use crate::ui::chat::ChatView;

impl ChatView {
    pub(super) fn check_spelling(&mut self, cx: &mut Context<Self>) {
        let settings = AppSettings::get(cx);
        let misspelled = if settings.spellcheck {
            let text = self.composer.read(cx).value();
            crate::spell::misspellings(&text, &settings.dictionary)
        } else {
            Vec::new()
        };
        // The underlines are drawn by this view, so it redraws when they move.
        if misspelled != self.misspelled {
            self.misspelled = misspelled;
            cx.notify();
        }
    }

    /// The corrections to offer for a right-click in the composer, if the
    /// click (which moved the cursor) landed on a misspelled word.
    pub(super) fn spelling_menu(&mut self, cx: &mut Context<Self>) -> Option<Vec<String>> {
        let cursor = self.composer.read(cx).cursor();
        let range = self
            .misspelled
            .iter()
            .find(|r| r.start <= cursor && cursor <= r.end)?
            .clone();
        let word = self
            .composer
            .read(cx)
            .value()
            .get(range.clone())?
            .to_owned();
        let suggestions = crate::spell::suggestions(&word);
        self.spelling = Some((range, suggestions.clone()));
        Some(suggestions)
    }

    pub(super) fn use_suggestion(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((range, suggestions)) = self.spelling.take() else {
            return;
        };
        let Some(word) = suggestions.into_iter().nth(index) else {
            return;
        };
        self.composer.update(cx, |state, cx| {
            state.set_selected_range(range, cx);
            state.replace(word, window, cx);
        });
        self.check_spelling(cx);
        cx.notify();
    }

    pub(super) fn add_to_dictionary(&mut self, cx: &mut Context<Self>) {
        let Some((range, _)) = self.spelling.take() else {
            return;
        };
        let Some(word) = self
            .composer
            .read(cx)
            .value()
            .get(range)
            .map(str::to_lowercase)
        else {
            return;
        };
        AppSettings::update(cx, |s| {
            if !s.dictionary.contains(&word) {
                s.dictionary.push(word);
            }
        });
        self.check_spelling(cx);
        cx.notify();
    }

    /// Red wavy lines under the misspelled words, drawn over the composer
    /// where the textarea last laid them out.
    pub(super) fn spelling_underlines(&self) -> impl IntoElement + use<> {
        let composer = self.composer.clone();
        let words = self.misspelled.clone();
        canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                let state = composer.read(cx);
                let style = UnderlineStyle {
                    color: Some(palette().danger),
                    thickness: px(1.),
                    wavy: true,
                };
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for range in &words {
                        let Some(word) = state.range_to_bounds(range) else {
                            continue;
                        };
                        // A word wrapped onto two lines comes back as one
                        // odd box; leave it unmarked.
                        if word.size.width <= px(0.) || word.size.height > px(30.) {
                            continue;
                        }
                        let baseline = point(word.origin.x, word.bottom() - px(3.));
                        window.paint_underline(baseline, word.size.width, &style);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

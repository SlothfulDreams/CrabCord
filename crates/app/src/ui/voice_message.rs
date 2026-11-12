//! Voice messages in chat: a play button, the clip's waveform filling in
//! as it plays, and its length.

use crabcord_api::Snowflake;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::palette;

/// Bars in the waveform.
const BARS: usize = 40;

/// How a voice message is doing.
#[derive(Clone, Copy, Default)]
pub struct ClipView {
    /// Played so far, from 0 to 1.
    pub progress: f32,
    pub playing: bool,
    /// Downloading or decoding before it can play.
    pub loading: bool,
}

pub fn render_voice_message(
    attachment: Snowflake,
    levels: &[u8],
    duration_secs: f64,
    view: ClipView,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let palette = palette();
    let bars = bars(levels);
    let played_bars = (view.progress * bars.len() as f32).round() as usize;
    let shown = if view.playing || view.progress > 0.0 {
        duration_secs * f64::from(view.progress)
    } else {
        duration_secs
    };
    div()
        .id(ElementId::Name(
            format!("voice-message-{attachment}").into(),
        ))
        .mt_1()
        .w(px(320.))
        .h(px(48.))
        .px_2()
        .rounded_full()
        .bg(palette.input)
        .border_1()
        .border_color(palette.divider)
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .id(ElementId::Name(
                    format!("voice-message-play-{attachment}").into(),
                ))
                .flex_none()
                .size(px(32.))
                .rounded_full()
                .bg(palette.accent)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .text_color(gpui_kit::white())
                .when(view.loading, |s| s.opacity(0.6))
                .child(
                    Icon::new(if view.playing {
                        IconName::Pause
                    } else {
                        IconName::Play
                    })
                    .size_4(),
                )
                .on_click(move |_, window, cx| on_toggle(window, cx)),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .gap(px(2.))
                .children(bars.iter().enumerate().map(|(i, level)| {
                    div()
                        .w(px(3.))
                        .h(px(4. + f32::from(*level) / 255. * 22.))
                        .rounded_full()
                        .bg(if i < played_bars {
                            palette.accent
                        } else {
                            palette.text_faint
                        })
                })),
        )
        .child(
            div()
                .flex_none()
                .pr_2()
                .text_sm()
                .text_color(palette.text_muted)
                .child(clock(shown)),
        )
}

/// An audio file attached to a message: its name and size, then a play
/// button, a progress bar and the time. The length shows once it's decoded.
pub fn render_audio_file(
    attachment: Snowflake,
    name: &str,
    size: &str,
    length: Option<f64>,
    view: ClipView,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let palette = palette();
    let played = length.map(|l| l * f64::from(view.progress));
    let time = match (played, length) {
        (Some(played), Some(length)) => format!("{} / {}", clock(played), clock(length)),
        _ => "--:--".to_owned(),
    };
    div()
        .id(ElementId::Name(format!("audio-file-{attachment}").into()))
        .mt_1()
        .w(px(400.))
        .p_3()
        .rounded_lg()
        .bg(palette.input)
        .border_1()
        .border_color(palette.divider)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::Music)
                        .size_5()
                        .text_color(palette.text_muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_color(palette.link)
                                .child(name.to_owned()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_faint)
                                .child(size.to_owned()),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id(ElementId::Name(
                            format!("audio-file-play-{attachment}").into(),
                        ))
                        .flex_none()
                        .size(px(28.))
                        .rounded_full()
                        .bg(palette.accent)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(gpui_kit::white())
                        .when(view.loading, |s| s.opacity(0.6))
                        .child(
                            Icon::new(if view.playing {
                                IconName::Pause
                            } else {
                                IconName::Play
                            })
                            .size_4(),
                        )
                        .on_click(move |_, window, cx| on_toggle(window, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(4.))
                        .rounded_full()
                        .bg(palette.text_faint.opacity(0.4))
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(palette.accent)
                                .w(relative(view.progress.clamp(0.0, 1.0))),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(time),
                ),
        )
}

/// `levels` squeezed (or stretched) to [`BARS`] bars, each the loudest
/// point it covers.
fn bars(levels: &[u8]) -> Vec<u8> {
    if levels.is_empty() {
        return vec![0; BARS];
    }
    (0..BARS)
        .map(|bar| {
            let start = bar * levels.len() / BARS;
            let end = ((bar + 1) * levels.len() / BARS).max(start + 1);
            levels[start..end.min(levels.len())]
                .iter()
                .copied()
                .max()
                .unwrap_or(0)
        })
        .collect()
}

/// `0:07` or `12:30`.
pub(super) fn clock(secs: f64) -> String {
    let secs = secs.max(0.0).round() as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::{BARS, bars, clock};

    #[test]
    fn short_waveforms_stretch_to_every_bar() {
        assert_eq!(bars(&[10, 200]).len(), BARS);
    }

    #[test]
    fn long_waveforms_keep_their_loudest_points() {
        let mut levels = vec![0u8; 256];
        levels[100] = 250;
        assert!(bars(&levels).contains(&250));
    }

    #[test]
    fn clock_shows_minutes_and_padded_seconds() {
        assert_eq!(clock(67.4), "1:07");
    }
}

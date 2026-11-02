//! Settings → Voice & Video: devices, volumes and how the mic is opened.

use std::sync::Arc;
use std::time::Duration;

use crabcord_voice::audio::{AudioControl, input_devices, output_devices};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::settings::{AppSettings, InputMode};
use crate::theme::palette;

pub struct VoiceSettingsView {
    control: Arc<AudioControl>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    _meter: Task<()>,
}

impl VoiceSettingsView {
    pub fn new(control: Arc<AudioControl>, cx: &mut Context<Self>) -> Self {
        // Device enumeration can block briefly; keep it off the UI thread.
        let enumerate = cx
            .background_executor()
            .spawn(async { (input_devices(), output_devices()) });
        cx.spawn(async move |this, cx| {
            let (inputs, outputs) = enumerate.await;
            this.update(cx, |this, cx| {
                this.inputs = inputs;
                this.outputs = outputs;
                cx.notify();
            })
            .ok();
        })
        .detach();
        // Refresh the input meter while visible.
        let meter = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            control,
            inputs: Vec::new(),
            outputs: Vec::new(),
            _meter: meter,
        }
    }

    /// A dropdown showing the chosen device, listing the others.
    fn device_picker(
        &self,
        id: &'static str,
        title: &'static str,
        devices: &[String],
        selected: Option<&str>,
        apply: fn(&mut AppSettings, Option<String>),
    ) -> impl IntoElement {
        let palette = palette();
        let mut options: Vec<(String, Option<String>)> = vec![("Default".to_owned(), None)];
        options.extend(devices.iter().map(|d| (d.clone(), Some(d.clone()))));
        let selected = selected.map(str::to_owned);
        let current = selected.clone().unwrap_or_else(|| "Default".to_owned());
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(title))
            .child(
                Button::new(id)
                    .w_full()
                    .h(px(40.))
                    .bg(palette.rail)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().text_sm().child(current))
                            .child(
                                Icon::new(IconName::ChevronDown)
                                    .size_4()
                                    .text_color(palette.text_muted),
                            ),
                    )
                    .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                        for (label, value) in options.clone() {
                            let checked = value == selected;
                            menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                                move |_, _, cx| {
                                    let value = value.clone();
                                    AppSettings::update(cx, move |s| apply(s, value))
                                },
                            ));
                        }
                        menu
                    }),
            )
    }
}

fn heading(text: &'static str) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(palette().text_muted)
        .child(text)
}

/// A − value + control.
fn stepper(
    id: &'static str,
    label: String,
    on_change: impl Fn(f32, &mut App) + Clone + 'static,
    step: f32,
) -> impl IntoElement {
    let down = on_change.clone();
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            Button::new(SharedString::from(format!("{id}-down")))
                .ghost()
                .label("−")
                .on_click(move |_, _, cx| down(-step, cx)),
        )
        .child(div().w(px(72.)).text_center().child(label))
        .child(
            Button::new(SharedString::from(format!("{id}-up")))
                .ghost()
                .label("+")
                .on_click(move |_, _, cx| on_change(step, cx)),
        )
}

impl Render for VoiceSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let settings = AppSettings::get(cx).clone();
        let level = self.control.input_level_db();
        let threshold = settings.vad_threshold_db;
        // Map -100..0 dB onto the meter's width.
        let fraction = |db: f32| ((db + 100.0) / 100.0).clamp(0.0, 1.0);

        // Each stepper nudges a setting and pushes the new value to the audio thread.
        let settings_stepper =
            |id: &'static str,
             label: String,
             step: f32,
             apply: fn(&mut AppSettings, &AudioControl, f32)| {
                let control = self.control.clone();
                stepper(
                    id,
                    label,
                    move |delta, cx| {
                        let control = control.clone();
                        AppSettings::update(cx, move |s| apply(s, &control, delta))
                    },
                    step,
                )
            };
        let input_volume = settings_stepper(
            "input-volume",
            format!("{:.0}%", settings.input_volume * 100.0),
            0.1,
            |s, control, delta| {
                s.input_volume = (s.input_volume + delta).clamp(0.0, 2.0);
                control.set_input_volume(s.input_volume);
            },
        );
        let output_volume = settings_stepper(
            "output-volume",
            format!("{:.0}%", settings.output_volume * 100.0),
            0.1,
            |s, control, delta| {
                s.output_volume = (s.output_volume + delta).clamp(0.0, 2.0);
                control.set_output_volume(s.output_volume);
            },
        );
        let sensitivity = settings_stepper(
            "sensitivity",
            format!("{threshold:.0} dB"),
            0.5,
            |s, control, delta| {
                s.vad_threshold_db = (s.vad_threshold_db + delta * 10.0).clamp(-100.0, 0.0);
                control.set_vad_threshold(s.vad_threshold_db);
            },
        );

        let mode_button = |id: &'static str, label: &'static str, mode: InputMode| {
            let control = self.control.clone();
            let selected = settings.input_mode == mode;
            Button::new(id)
                .label(label)
                .when(selected, |b| b.primary())
                .on_click(move |_, _, cx| {
                    let control = control.clone();
                    AppSettings::update(cx, move |s| {
                        s.input_mode = mode;
                        control.push_to_talk.store(
                            mode == InputMode::PushToTalk,
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    })
                })
        };

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .flex()
                    .gap_6()
                    .child(self.device_picker(
                        "input-device",
                        "INPUT DEVICE",
                        &self.inputs,
                        settings.input_device.as_deref(),
                        |s, v| s.input_device = v,
                    ))
                    .child(self.device_picker(
                        "output-device",
                        "OUTPUT DEVICE",
                        &self.outputs,
                        settings.output_device.as_deref(),
                        |s, v| s.output_device = v,
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_6()
                    .child(div().flex_1().flex().flex_col().gap_1().child(heading("INPUT VOLUME")).child(input_volume))
                    .child(div().flex_1().flex().flex_col().gap_1().child(heading("OUTPUT VOLUME")).child(output_volume)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(heading("INPUT MODE"))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(mode_button("mode-vad", "Voice Activity", InputMode::VoiceActivity))
                            .child(mode_button("mode-ptt", "Push to Talk (hold `)", InputMode::PushToTalk)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(heading("INPUT SENSITIVITY"))
                    .child(sensitivity)
                    .child(
                        div()
                            .relative()
                            .h(px(8.))
                            .w_full()
                            .rounded_full()
                            .bg(palette.rail)
                            .child(
                                div()
                                    .absolute()
                                    .h_full()
                                    .rounded_full()
                                    .w(relative(fraction(level)))
                                    .bg(if level >= threshold { palette.online } else { palette.idle }),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(relative(fraction(threshold)))
                                    .h_full()
                                    .w(px(2.))
                                    .bg(palette.text),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_faint)
                            .child("The meter is live while you're in a call. Speech above the marker opens your mic."),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_faint)
                    .child("Device changes apply the next time you join a voice channel."),
            )
    }
}

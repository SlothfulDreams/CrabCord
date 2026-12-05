//! Settings → Voice & Video: devices, volumes and how the mic is opened.

use std::sync::Arc;
use std::time::Duration;

use crabcord_voice::audio::{AudioControl, input_devices, output_devices};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::settings::{AppSettings, InputMode};
use crate::theme::palette;
use crate::ui::field_label;
use crate::ui::menus::menu_item;

pub struct VoiceSettingsView {
    control: Arc<AudioControl>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    input_volume: Entity<SliderState>,
    output_volume: Entity<SliderState>,
    sensitivity: Entity<SliderState>,
    _meter: Task<()>,
    _sliders: Vec<Subscription>,
}

/// Wires a slider to a setting: the audio thread follows while dragging,
/// and the value is saved on release.
fn bind_slider(
    slider: &Entity<SliderState>,
    control: &Arc<AudioControl>,
    apply: fn(&mut AppSettings, &AudioControl, f32),
    cx: &mut Context<VoiceSettingsView>,
) -> Subscription {
    let control = control.clone();
    cx.subscribe(slider, move |_, _, event: &SliderEvent, cx| match event {
        SliderEvent::Change(value) => {
            // Applied to a scratch copy: only the audio thread changes until
            // release, so dragging doesn't rewrite the settings file.
            let mut preview = AppSettings::get(cx).clone();
            apply(&mut preview, &control, value.start());
            cx.notify();
        }
        SliderEvent::Release(value) => {
            let (control, value) = (control.clone(), value.start());
            AppSettings::update(cx, move |s| apply(s, &control, value));
        }
    })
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
        let settings = AppSettings::get(cx).clone();
        let slider = |min: f32, max: f32, step: f32, value: f32, cx: &mut Context<Self>| {
            cx.new(|_| {
                SliderState::new()
                    .min(min)
                    .max(max)
                    .step(step)
                    .default_value(value)
            })
        };
        let input_volume = slider(0., 200., 1., settings.input_volume * 100., cx);
        let output_volume = slider(0., 200., 1., settings.output_volume * 100., cx);
        let sensitivity = slider(-100., 0., 1., settings.vad_threshold_db, cx);
        let sliders = vec![
            bind_slider(
                &input_volume,
                &control,
                |s, control, value| {
                    s.input_volume = value / 100.;
                    control.set_input_volume(s.input_volume);
                },
                cx,
            ),
            bind_slider(
                &output_volume,
                &control,
                |s, control, value| {
                    s.output_volume = value / 100.;
                    control.set_output_volume(s.output_volume);
                },
                cx,
            ),
            bind_slider(
                &sensitivity,
                &control,
                |s, control, value| {
                    s.vad_threshold_db = value;
                    control.set_vad_threshold(value);
                },
                cx,
            ),
        ];
        Self {
            control,
            inputs: Vec::new(),
            outputs: Vec::new(),
            input_volume,
            output_volume,
            sensitivity,
            _meter: meter,
            _sliders: sliders,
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
        let current = selected.unwrap_or("Default").to_owned();
        let selected = selected.map(str::to_owned);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(field_label(title))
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
                            menu = menu.item(menu_item(label).checked(checked).on_click(
                                move |_, _, cx| {
                                    let value = value.clone();
                                    AppSettings::update(cx, move |s| apply(s, value));
                                },
                            ));
                        }
                        menu
                    }),
            )
    }
}

/// A slider with its current value beside it.
fn labelled_slider(slider: &Entity<SliderState>, label: String) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(div().flex_1().child(Slider::new(slider)))
        .child(div().w(px(56.)).text_sm().text_right().child(label))
}

impl Render for VoiceSettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let settings = AppSettings::get(cx);
        let level = self.control.input_level_db();
        // Map -100..0 dB onto the meter's width.
        let fraction = |db: f32| ((db + 100.0) / 100.0).clamp(0.0, 1.0);

        let input_volume = labelled_slider(
            &self.input_volume,
            format!("{:.0}%", self.input_volume.read(cx).value().start()),
        );
        let output_volume = labelled_slider(
            &self.output_volume,
            format!("{:.0}%", self.output_volume.read(cx).value().start()),
        );
        let threshold = self.sensitivity.read(cx).value().start();
        let sensitivity = labelled_slider(&self.sensitivity, format!("{threshold:.0} dB"));

        let mode_button = |id: &'static str, label: &'static str, mode: InputMode| {
            let control = self.control.clone();
            let selected = settings.input_mode == mode;
            Button::new(id)
                .label(label)
                .map(|b| if selected { b.primary() } else { b.secondary() })
                .on_click(move |_, _, cx| {
                    let control = control.clone();
                    AppSettings::update(cx, move |s| {
                        s.input_mode = mode;
                        control.set_push_to_talk(mode == InputMode::PushToTalk);
                    });
                })
        };

        let processing_switch =
            |id: &'static str, label: &'static str, on: bool, set: fn(&mut AppSettings, bool)| {
                let control = self.control.clone();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().child(label))
                    .child(Switch::new(id).checked(on).on_click(move |value, _, cx| {
                        let (value, control) = (*value, control.clone());
                        AppSettings::update(cx, move |s| {
                            set(s, value);
                            control.set_processing(s.voice_processing());
                        });
                    }))
            };
        let processing = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(field_label("VOICE PROCESSING"))
            .child(processing_switch(
                "echo-cancellation",
                "Echo Cancellation",
                settings.echo_cancellation,
                |s, v| s.echo_cancellation = v,
            ))
            .child(processing_switch(
                "noise-suppression",
                "Noise Suppression",
                settings.noise_suppression,
                |s, v| s.noise_suppression = v,
            ))
            .child(processing_switch(
                "automatic-gain-control",
                "Automatic Gain Control",
                settings.automatic_gain_control,
                |s, v| s.automatic_gain_control = v,
            ));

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
                    .child(div().flex_1().flex().flex_col().gap_1().child(field_label("INPUT VOLUME")).child(input_volume))
                    .child(div().flex_1().flex().flex_col().gap_1().child(field_label("OUTPUT VOLUME")).child(output_volume)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field_label("INPUT MODE"))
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
                    .child(field_label("INPUT SENSITIVITY"))
                    .child(sensitivity)
                    // Lined up under the slider so the marker sits below its thumb.
                    .child(div().flex().gap_3().child(
                        div()
                            .flex_1()
                            .relative()
                            .h(px(8.))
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
                    ).child(div().w(px(56.))))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_faint)
                            .child("The meter is live while you're in a call. Speech above the marker opens your mic."),
                    ),
            )
            .child(processing)
            .child({
                let control = self.control.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field_label("VIDEO"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_sm().child("Blur Camera Background"))
                            .child(
                                Switch::new("background-blur")
                                    .checked(settings.background_blur)
                                    .on_click(move |value, _, cx| {
                                        let (value, control) = (*value, control.clone());
                                        AppSettings::update(cx, move |s| {
                                            s.background_blur = value;
                                            control.set_background_blur(value);
                                        });
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_sm().child("Always preview video"))
                            .child(
                                Switch::new("always-preview-video")
                                    .checked(settings.always_preview_video)
                                    .on_click(|value, _, cx| {
                                        let value = *value;
                                        AppSettings::update(cx, move |s| s.always_preview_video = value);
                                    }),
                            ),
                    )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_faint)
                    .child("Device changes apply the next time you join a voice channel."),
            )
    }
}

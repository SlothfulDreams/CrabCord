//! Settings → Notifications and Streamer Mode.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::SettingsView;
use crate::settings::{AppSettings, TtsNotifications};
use crate::theme::palette;

impl SettingsView {
    /// Which arriving messages are read aloud, as Discord offers.
    pub(super) fn tts_notifications_row(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = palette();
        let chosen = AppSettings::get(cx).tts_notifications;
        let choice = |id: &'static str, label: &'static str, value: TtsNotifications| {
            Button::new(id)
                .label(label)
                .small()
                .map(|b| {
                    if chosen == value {
                        b.primary()
                    } else {
                        b.secondary()
                    }
                })
                .on_click(move |_, _, cx| {
                    AppSettings::update(cx, |s| s.tts_notifications = value);
                })
        };
        div()
            .py_4()
            .border_b_1()
            .border_color(palette.divider)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Text-to-speech notifications"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("Read new messages aloud as they arrive."),
            )
            .when(!crate::tts::available(), |s| {
                s.child(
                    div()
                        .text_sm()
                        .text_color(palette.danger)
                        .child(crate::tts::MISSING),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(choice(
                        "tts-all",
                        "For all channels",
                        TtsNotifications::AllChannels,
                    ))
                    .child(choice(
                        "tts-open",
                        "For the open channel",
                        TtsNotifications::OpenChannel,
                    ))
                    .child(choice("tts-never", "Never", TtsNotifications::Never)),
            )
    }

    pub(super) fn render_streamer_mode(&self, cx: &Context<Self>) -> AnyElement {
        let settings = AppSettings::get(cx);
        let options = settings.streamer;
        div()
            .child(self.toggle_row(
                "streamer-mode",
                "Enable Streamer Mode",
                "Hide personal details and quiet CrabCord while you stream.",
                settings.streamer_mode,
                |s, v| s.streamer_mode = v,
            ))
            .child(self.toggle_row(
                "streamer-personal",
                "Hide personal information",
                "Your email, phone number and connected accounts.",
                options.hide_personal_info,
                |s, v| s.streamer.hide_personal_info = v,
            ))
            .child(self.toggle_row(
                "streamer-invites",
                "Hide instant invite links",
                "Invite links you create and the codes in Server Settings.",
                options.hide_invite_links,
                |s, v| s.streamer.hide_invite_links = v,
            ))
            .child(self.toggle_row(
                "streamer-sounds",
                "Disable sounds",
                "No message, call or voice sounds.",
                options.disable_sounds,
                |s, v| s.streamer.disable_sounds = v,
            ))
            .child(self.toggle_row(
                "streamer-notifications",
                "Disable notifications",
                "No desktop notifications.",
                options.disable_notifications,
                |s, v| s.streamer.disable_notifications = v,
            ))
            .into_any_element()
    }

    pub(super) fn render_notifications(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .child(self.toggle_row(
                "desktop-notifications",
                "Enable desktop notifications",
                "Show a system notification for messages that match your notification settings.",
                AppSettings::get(cx).desktop_notifications,
                |s, v| s.desktop_notifications = v,
            ))
            .child(self.toggle_row(
                "play-sounds",
                "Play sounds",
                "Sounds for new messages, calls ringing, people joining and leaving, \
                 and muting or deafening.",
                AppSettings::get(cx).play_sounds,
                |s, v| s.play_sounds = v,
            ))
            .into_any_element()
    }
}

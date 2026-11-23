//! Settings → Keybinds: the shortcuts, and recording new ones.

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{Section, SettingsView};
use crate::actions;
use crate::settings::AppSettings;
use crate::theme::palette;
use crate::ui::field_label;

impl SettingsView {
    /// Switches to the keyboard shortcuts page.
    pub fn show_keybinds(&mut self, cx: &mut Context<Self>) {
        self.section = Section::Keybinds;
        cx.notify();
    }

    /// Waits for the next shortcut pressed and binds `action` to it. Esc
    /// cancels; keys without Ctrl, Alt or Cmd are ignored.
    fn record(&mut self, action: Box<dyn Action>, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let catcher = cx.intercept_keystrokes(move |event, _, cx| {
            cx.stop_propagation();
            this.update(cx, |this, cx| this.recorded(&event.keystroke, cx))
                .ok();
        });
        self.recording = Some((action, catcher));
        cx.notify();
    }

    fn recorded(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            self.recording = None;
        } else if actions::usable_shortcut(keystroke)
            && let Some((action, _)) = self.recording.take()
        {
            let keys = keystroke.unparse(cx.platform_info().os);
            actions::rebind(action.as_ref(), Some(&keys), cx);
            let name = action.name().to_owned();
            AppSettings::update(cx, |s| {
                s.keybinds.insert(name, keys);
            });
        }
        cx.notify();
    }

    fn reset_shortcut(&mut self, action: Box<dyn Action>, cx: &mut Context<Self>) {
        actions::rebind(action.as_ref(), None, cx);
        let name = action.name();
        AppSettings::update(cx, |s| {
            s.keybinds.remove(name);
        });
        cx.notify();
    }

    /// The keyboard shortcuts, read from the live key bindings.
    pub(super) fn render_keybinds(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let navigation: [(&str, &dyn Action); 12] = [
            ("Open the quick switcher", &actions::ToggleQuickSwitcher),
            ("Previous channel", &actions::PreviousChannel),
            ("Next channel", &actions::NextChannel),
            ("Previous unread channel", &actions::PreviousUnreadChannel),
            ("Next unread channel", &actions::NextUnreadChannel),
            (
                "Previous channel with mentions",
                &actions::PreviousMentionChannel,
            ),
            ("Next channel with mentions", &actions::NextMentionChannel),
            ("Previous server", &actions::PreviousServer),
            ("Next server", &actions::NextServer),
            ("Go back", &actions::NavigateBack),
            ("Go forward", &actions::NavigateForward),
            (
                "Return to the connected voice channel",
                &actions::ReturnToCall,
            ),
        ];
        let chat: [(&str, &dyn Action); 6] = [
            ("Toggle the inbox", &actions::ToggleInbox),
            ("Toggle pinned messages", &actions::TogglePins),
            ("Toggle the member list", &actions::ToggleMemberList),
            ("Open the emoji picker", &actions::OpenEmojiPicker),
            ("Upload a file", &actions::UploadFile),
            (
                "Jump to the oldest unread message",
                &actions::JumpToOldestUnread,
            ),
        ];
        // Keys the composer handles itself rather than global actions.
        let composer = [
            ("Send the message", "Enter"),
            ("New line", "Shift + Enter"),
            ("Edit your last message", "Up (empty message)"),
            ("Mark the channel read, or cancel a reply or edit", "Esc"),
            ("Scroll the chat", "Page Up / Page Down"),
        ];
        let voice: [(&str, &dyn Action); 3] = [
            ("Toggle mute", &actions::ToggleMute),
            ("Toggle deafen", &actions::ToggleDeafen),
            ("Start a call in a direct message", &actions::StartCall),
        ];
        let other: [(&str, &dyn Action); 6] = [
            ("Mark the server read", &actions::MarkServerRead),
            ("Toggle Streamer Mode", &actions::ToggleStreamerMode),
            ("Show keyboard shortcuts", &actions::ShowShortcuts),
            ("Open settings", &actions::OpenSettings),
            ("Open the help centre", &actions::OpenHelp),
            ("Quit CrabCord", &actions::Quit),
        ];
        let row = |label: &'static str, keys: AnyElement| {
            div()
                .py_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(palette.divider)
                .child(label)
                .child(keys)
        };
        let heading = |title: &'static str| field_label(title).pt_6().pb_1();
        let changed = &AppSettings::get(cx).keybinds;
        let recording = self.recording.as_ref().map(|(action, _)| action.name());
        let bound = |group: &[(&'static str, &dyn Action)]| {
            group
                .iter()
                .map(|(label, action)| {
                    let name = action.name();
                    let keys = if recording == Some(name) {
                        div()
                            .px_1p5()
                            .rounded_sm()
                            .bg(palette.accent)
                            .text_sm()
                            .text_color(white())
                            .child("Press a shortcut… (Esc to cancel)")
                            .into_any_element()
                    } else {
                        Kbd::global_binding_for_action(*action, window)
                            .map_or_else(|| div().into_any_element(), IntoElement::into_any_element)
                    };
                    let (edit, reset) = (action.boxed_clone(), action.boxed_clone());
                    let controls = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(keys)
                        .when(changed.contains_key(name), |s| {
                            s.child(
                                Button::new(SharedString::from(format!("reset-{name}")))
                                    .xsmall()
                                    .ghost()
                                    .label("Reset")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        // The button goes away; keep the keyboard here.
                                        window.focus(&this.focus_handle, cx);
                                        this.reset_shortcut(reset.boxed_clone(), cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!("edit-{name}")))
                                .xsmall()
                                .ghost()
                                .icon(IconName::Pencil)
                                .tooltip("Change shortcut")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.record(edit.boxed_clone(), cx);
                                })),
                        );
                    row(label, controls.into_any_element())
                })
                .collect::<Vec<_>>()
        };
        div()
            .flex()
            .flex_col()
            .child(heading("NAVIGATION"))
            .children(bound(&navigation))
            .child(heading("CHAT"))
            .children(bound(&chat))
            .children(composer.into_iter().map(|(label, keys)| {
                row(
                    label,
                    div()
                        .px_1p5()
                        .rounded_sm()
                        .bg(palette.input)
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(keys)
                        .into_any_element(),
                )
            }))
            .child(heading("VOICE AND CALLS"))
            .children(bound(&voice))
            .child(heading("OTHER"))
            .children(bound(&other))
            .into_any_element()
    }
}

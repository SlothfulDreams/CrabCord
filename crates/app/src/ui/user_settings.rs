//! The full-window user settings screen.

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::settings::AppSettings;
use crate::theme::palette;

mod appearance;
mod connections;
mod devices;
mod keybinds;
mod language;
mod my_account;
mod notifications;
mod privacy;
mod profile_editor;
pub mod security;
pub mod voice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Account,
    Profiles,
    Privacy,
    Devices,
    AuthorizedApps,
    Connections,
    ActivityPrivacy,
    StreamerMode,
    Appearance,
    Notifications,
    Voice,
    Keybinds,
    Language,
    Advanced,
}

impl Section {
    const ALL: [Self; 14] = [
        Self::Account,
        Self::Profiles,
        Self::Privacy,
        Self::Devices,
        Self::AuthorizedApps,
        Self::Connections,
        Self::ActivityPrivacy,
        Self::StreamerMode,
        Self::Appearance,
        Self::Notifications,
        Self::Voice,
        Self::Keybinds,
        Self::Language,
        Self::Advanced,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Account => "My Account",
            Self::Profiles => "Profiles",
            Self::Privacy => "Privacy & Safety",
            Self::Devices => "Devices",
            Self::AuthorizedApps => "Authorized Apps",
            Self::Connections => "Connections",
            Self::ActivityPrivacy => "Activity Privacy",
            Self::Language => "Language",
            Self::StreamerMode => "Streamer Mode",
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::Voice => "Voice & Video",
            Self::Keybinds => "Keybinds",
            Self::Advanced => "Advanced",
        }
    }
}

pub enum SettingsEvent {
    Close,
}

pub struct SettingsView {
    session: Entity<Session>,
    section: Section,
    focus_handle: FocusHandle,
    voice_panel: Option<AnyView>,
    /// Made the first time the Profiles page opens.
    profile_editor: Option<Entity<profile_editor::ProfileEditor>>,
    /// Made the first time the Connections page opens.
    connections: Option<Entity<connections::ConnectionsView>>,
    /// Made each time the Devices page opens, so the list is fresh.
    devices: Option<Entity<devices::DevicesView>>,
    /// Made each time the Authorized Apps page opens.
    authorized_apps: Option<Entity<devices::AuthorizedAppsView>>,
    /// The shortcut being recorded: its action, and the key catcher that
    /// stops the keys from doing anything else meanwhile.
    recording: Option<(Box<dyn Action>, Subscription)>,
    _session: Subscription,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    pub fn new(
        session: Entity<Session>,
        voice_panel: Option<AnyView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            _session: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            section: Section::Account,
            focus_handle,
            voice_panel,
            profile_editor: None,
            connections: None,
            devices: None,
            authorized_apps: None,
            recording: None,
        }
    }

    fn toggle_row(
        &self,
        id: &'static str,
        title: &'static str,
        description: &'static str,
        checked: bool,
        on_change: impl Fn(&mut AppSettings, bool) + 'static,
    ) -> impl IntoElement {
        let palette = palette();
        div()
            .py_4()
            .border_b_1()
            .border_color(palette.divider)
            .flex()
            .items_center()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .child(
                        div()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(description),
                    ),
            )
            .child(
                Switch::new(id)
                    .checked(checked)
                    .on_click(move |value, _, cx| {
                        let value = *value;
                        AppSettings::update(cx, |settings| on_change(settings, value));
                    }),
            )
    }

    fn render_advanced(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .child(self.toggle_row(
                "developer-mode",
                "Developer Mode",
                "Adds “Copy ID” to context menus for servers, channels, users and messages.",
                AppSettings::get(cx).developer_mode,
                |s, v| s.developer_mode = v,
            ))
            .child(self.toggle_row(
                "start-minimized",
                "Start minimized",
                "Open CrabCord in the background when it is launched.",
                AppSettings::get(cx).start_minimized,
                |s, v| s.start_minimized = v,
            ))
            .child(self.toggle_row(
                "close-to-tray",
                "Close to tray",
                "Closing the window keeps CrabCord running in the tray (the menu bar on macOS), where clicking its icon brings it back.",
                AppSettings::get(cx).close_to_tray,
                |s, v| s.close_to_tray = v,
            ))
            .into_any_element()
    }
}

/// A page's view, or nothing while it hasn't been made.
fn lazy_page<V: Render>(page: Option<&Entity<V>>) -> AnyElement {
    page.map_or_else(
        || div().into_any_element(),
        |page| page.clone().into_any_element(),
    )
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        if self.section == Section::Connections && self.connections.is_none() {
            let session = self.session.clone();
            self.connections = Some(cx.new(|cx| connections::ConnectionsView::new(session, cx)));
        }
        if self.section == Section::Devices && self.devices.is_none() {
            let session = self.session.clone();
            self.devices = Some(cx.new(|cx| devices::DevicesView::new(session, cx)));
        }
        if self.section == Section::AuthorizedApps && self.authorized_apps.is_none() {
            let session = self.session.clone();
            self.authorized_apps = Some(cx.new(|cx| devices::AuthorizedAppsView::new(session, cx)));
        }
        if self.section == Section::Profiles && self.profile_editor.is_none() {
            let session = self.session.clone();
            self.profile_editor =
                Some(cx.new(|cx| profile_editor::ProfileEditor::new(session, window, cx)));
        }
        let nav = Section::ALL.iter().map(|section| {
            let section = *section;
            let selected = self.section == section;
            div()
                .id(section.label())
                .px_2()
                .py_1p5()
                .rounded_md()
                .cursor_pointer()
                .text_color(if selected {
                    palette.text
                } else {
                    palette.text_muted
                })
                .when(selected, |s| s.bg(palette.selected))
                .hover(|s| s.bg(palette.hover).text_color(palette.text))
                .child(section.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.section = section;
                    this.devices = None;
                    this.authorized_apps = None;
                    cx.notify();
                }))
        });
        let content = match self.section {
            Section::Account => self.render_account(cx),
            Section::Privacy => {
                privacy::privacy(&self.session, self.session.read(cx).store.settings.privacy)
            }
            Section::Devices => lazy_page(self.devices.as_ref()),
            Section::AuthorizedApps => lazy_page(self.authorized_apps.as_ref()),
            Section::ActivityPrivacy => privacy::activity_privacy(&self.session, cx),
            Section::Language => language::language(&self.session, cx),
            Section::Connections => lazy_page(self.connections.as_ref()),
            Section::Profiles => lazy_page(self.profile_editor.as_ref()),
            Section::Appearance => self.render_appearance(cx),
            Section::Notifications => self.render_notifications(cx),
            Section::StreamerMode => self.render_streamer_mode(cx),
            Section::Advanced => self.render_advanced(cx),
            Section::Keybinds => self.render_keybinds(window, cx),
            Section::Voice => match &self.voice_panel {
                Some(panel) => panel.clone().into_any_element(),
                None => div()
                    .text_color(palette.text_muted)
                    .child("Voice is unavailable on this system.")
                    .into_any_element(),
            },
        };

        div()
            .size_full()
            .flex()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(SettingsEvent::Close);
                }
            }))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .bg(palette.sidebar)
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .w(px(220.))
                            .pt_16()
                            .px_2()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .px_2()
                                    .pb_1()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.text_faint)
                                    .child("USER SETTINGS"),
                            )
                            .children(nav)
                            .child(div().my_2().h(px(1.)).bg(palette.divider))
                            .child(
                                div()
                                    .id("settings-logout")
                                    .px_2()
                                    .py_1p5()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_color(palette.danger)
                                    .hover(|s| s.bg(palette.hover))
                                    .child("Log Out")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.session.update(cx, |s, cx| s.logout(cx));
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .id("settings-content")
                    .flex_grow(2.)
                    .flex_basis(px(0.))
                    .h_full()
                    .bg(palette.chat)
                    .overflow_y_scroll()
                    .child(
                        div()
                            .max_w(px(740.))
                            .pt_16()
                            .px_10()
                            .pb_20()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(self.section.label()),
                            )
                            .child(content),
                    ),
            )
            .child(
                div()
                    .pt_16()
                    .pr_6()
                    .bg(palette.chat)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("close-settings")
                            .size(px(36.))
                            .rounded_full()
                            .border_2()
                            .border_color(palette.text_faint)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(palette.text_muted)
                            .hover(|s| s.text_color(palette.text).border_color(palette.text))
                            .child(Icon::new(IconName::Close).size_4())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_faint)
                            .child("ESC"),
                    ),
            )
    }
}

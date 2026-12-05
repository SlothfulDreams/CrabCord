//! The full-window user settings screen.

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Input, InputEvent, InputState};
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
    Devices,
    Privacy,
    Notifications,
    Voice,
    Appearance,
    StreamerMode,
    Accessibility,
    Keybinds,
    Language,
    ActivityPrivacy,
    Connections,
    AuthorizedApps,
    Advanced,
}

impl Section {
    /// What the header and the page call it.
    fn label(self) -> &'static str {
        match self {
            Self::Account => "Account",
            Self::Profiles => "Profiles",
            Self::Devices => "Devices",
            Self::Privacy => "Messaging Permissions",
            Self::Notifications => "Notifications",
            Self::Voice => "Voice & Video",
            Self::Appearance => "Appearance",
            Self::StreamerMode => "Streamer Mode",
            Self::Accessibility => "Accessibility",
            Self::Keybinds => "System",
            Self::Language => "Language & Time",
            Self::ActivityPrivacy => "Activity Privacy",
            Self::Connections => "Connections",
            Self::AuthorizedApps => "Authorized Apps",
            Self::Advanced => "Developer",
        }
    }
}

/// An entry in the settings sidebar: a page, and the pages listed under it
/// while it's open.
struct NavItem {
    label: &'static str,
    icon: IconName,
    page: Section,
    subpages: &'static [(&'static str, Section)],
}

impl NavItem {
    const fn new(label: &'static str, icon: IconName, page: Section) -> Self {
        Self {
            label,
            icon,
            page,
            subpages: &[],
        }
    }

    fn holds(&self, section: Section) -> bool {
        self.page == section || self.subpages.iter().any(|(_, s)| *s == section)
    }
}

/// The sidebar, grouped as Discord's is. CrabCord has no billing pages.
const NAV: &[(&str, &[NavItem])] = &[
    (
        "General",
        &[
            NavItem {
                subpages: &[
                    ("Account Info", Section::Account),
                    ("Profiles", Section::Profiles),
                    ("Logged-in Devices", Section::Devices),
                ],
                ..NavItem::new("Account", IconName::User, Section::Account)
            },
            NavItem::new(
                "Messaging Permissions",
                IconName::MessageCircle,
                Section::Privacy,
            ),
            NavItem::new("Notifications", IconName::Bell, Section::Notifications),
        ],
    ),
    (
        "Experience",
        &[
            NavItem::new("Voice & Video", IconName::Mic, Section::Voice),
            NavItem {
                subpages: &[
                    ("Theme & Messages", Section::Appearance),
                    ("Streamer Mode", Section::StreamerMode),
                ],
                ..NavItem::new("Appearance", IconName::Palette, Section::Appearance)
            },
            NavItem::new(
                "Accessibility",
                IconName::Accessibility,
                Section::Accessibility,
            ),
            NavItem::new("System", IconName::Monitor, Section::Keybinds),
            NavItem::new("Language & Time", IconName::Globe, Section::Language),
        ],
    ),
    (
        "Games & Apps",
        &[
            NavItem::new(
                "Activity Privacy",
                IconName::Gamepad2,
                Section::ActivityPrivacy,
            ),
            NavItem {
                subpages: &[
                    ("Connections", Section::Connections),
                    ("Authorized Apps", Section::AuthorizedApps),
                ],
                ..NavItem::new("Connected Apps", IconName::Link, Section::Connections)
            },
        ],
    ),
    (
        "Other",
        &[NavItem::new(
            "Developer",
            IconName::SquareTerminal,
            Section::Advanced,
        )],
    ),
];

/// A heading inside a settings page, as Discord titles its groups.
pub(super) fn section_title(title: &'static str) -> Div {
    div()
        .pt_6()
        .pb_2()
        .text_2xl()
        .line_height(px(30.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette().strong)
        .child(title)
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
    /// Filters the sidebar.
    search: Entity<InputState>,
    _search: Subscription,
    _session: Subscription,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    /// Shows Voice & Video, as the voice menus' "Voice Settings" does.
    pub fn show_voice(&mut self, cx: &mut Context<Self>) {
        self.section = Section::Voice;
        cx.notify();
    }

    pub fn new(
        session: Entity<Session>,
        voice_panel: Option<AnyView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        Self {
            _search: cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            search,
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
                    .min_w_0()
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
            .into_any_element()
    }

    /// Settings → System: shortcuts, and how CrabCord starts and closes.
    fn render_system(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .child(section_title("Startup"))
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
            .child(section_title("Keybinds"))
            .child(self.render_keybinds(window, cx))
            .into_any_element()
    }

    /// Settings → Language & Time.
    fn render_language(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .child(language::language(&self.session, cx))
            .child(section_title("Time"))
            .child(self.toggle_row(
                "clock-24h",
                "24-hour clock",
                "Show times as 18:30 rather than 6:30 PM.",
                AppSettings::get(cx).clock_24h,
                |s, v| s.clock_24h = v,
            ))
            .into_any_element()
    }
}

impl SettingsView {
    /// The pages under the open sidebar entry, on a line like Discord's.
    fn render_subpages(
        &self,
        subpages: &'static [(&'static str, Section)],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        div()
            .ml(px(17.))
            .my_2()
            .pl_4()
            .border_l_2()
            .border_color(palette.chip)
            .flex()
            .flex_col()
            .gap_4()
            .children(subpages.iter().map(|(label, section)| {
                let (label, section) = (*label, *section);
                let active = self.section == section;
                div()
                    .id(label)
                    .cursor_pointer()
                    .text_color(if active {
                        palette.strong
                    } else {
                        palette.text_muted
                    })
                    .hover(|s| s.text_color(palette.strong))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = section;
                        this.devices = None;
                        this.authorized_apps = None;
                        cx.notify();
                    }))
            }))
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
        let me = self
            .session
            .read(cx)
            .store
            .me
            .as_ref()
            .map(|me| (me.user.display_name().to_owned(), me.user.avatar_url(96)));
        let query = self.search.read(cx).value().trim().to_lowercase();
        let open = |this: &mut Self, section: Section, cx: &mut Context<Self>| {
            this.section = section;
            this.devices = None;
            this.authorized_apps = None;
            cx.notify();
        };
        let mut groups: Vec<AnyElement> = Vec::new();
        for (index, (title, items)) in NAV.iter().enumerate() {
            let rows: Vec<AnyElement> = items
                .iter()
                .filter(|item| query.is_empty() || item.label.to_lowercase().contains(&query))
                .map(|item| {
                    let active = item.holds(self.section);
                    let page = item.page;
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id(item.label)
                                .h(px(36.))
                                .px_2()
                                .rounded(px(8.))
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if active {
                                    palette.strong
                                } else {
                                    palette.text_muted
                                })
                                .when(active, |s| s.bg(palette.chip_strong))
                                .when(!active, |s| {
                                    s.hover(|s| s.bg(palette.chip).text_color(palette.text))
                                })
                                .child(Icon::new(item.icon).size_5().flex_none())
                                .child(item.label)
                                .on_click(cx.listener(move |this, _, _, cx| open(this, page, cx))),
                        )
                        .when(active && !item.subpages.is_empty(), |s| {
                            s.child(self.render_subpages(item.subpages, cx))
                        })
                        .into_any_element()
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            groups.push(
                div()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(index + 1 < NAV.len(), |s| {
                        s.border_b_1().border_color(palette.chip)
                    })
                    // Discord leaves the first group untitled.
                    .when(index > 0, |s| {
                        s.child(
                            div()
                                .pt_1()
                                .text_sm()
                                .line_height(px(18.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_faint)
                                .child(*title),
                        )
                    })
                    .children(rows)
                    .into_any_element(),
            );
        }
        let content = match self.section {
            Section::Account => self.render_account(cx),
            Section::Privacy => {
                privacy::privacy(&self.session, self.session.read(cx).store.settings.privacy)
            }
            Section::Devices => lazy_page(self.devices.as_ref()),
            Section::AuthorizedApps => lazy_page(self.authorized_apps.as_ref()),
            Section::ActivityPrivacy => privacy::activity_privacy(&self.session, cx),
            Section::Language => self.render_language(cx),
            Section::Connections => lazy_page(self.connections.as_ref()),
            Section::Profiles => lazy_page(self.profile_editor.as_ref()),
            Section::Appearance => self.render_appearance(cx),
            Section::Accessibility => self.render_accessibility(cx),
            Section::Notifications => self.render_notifications(cx),
            Section::StreamerMode => self.render_streamer_mode(cx),
            Section::Advanced => self.render_advanced(cx),
            Section::Keybinds => self.render_system(window, cx),
            Section::Voice => match &self.voice_panel {
                Some(panel) => panel.clone().into_any_element(),
                None => div()
                    .text_color(palette.text_muted)
                    .child("Voice is unavailable on this system.")
                    .into_any_element(),
            },
        };

        // Discord's settings: a large dialog over the app, the sidebar on
        // the left and the page on a lighter panel.
        div()
            .size_full()
            .flex()
            .rounded(px(12.))
            .border_1()
            .border_color(palette.chip)
            .bg(palette.chat)
            .shadow_lg()
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(SettingsEvent::Close);
                }
            }))
            .child(
                div()
                    .flex_none()
                    .w(px(253.))
                    .h_full()
                    .pt_4()
                    .pl_3()
                    .border_r_1()
                    .border_color(palette.divider)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .pl_1()
                            .pr_4()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .when_some(me, |s, (name, avatar)| {
                                s.child(
                                    div()
                                        .id("settings-profile-card")
                                        .h(px(64.))
                                        .p_2()
                                        .rounded(px(8.))
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(palette.chip))
                                        .child(img(avatar).size_12().rounded_full().flex_none())
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.))
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(palette.strong)
                                                        .child(name),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1()
                                                        .text_sm()
                                                        .text_color(palette.text_muted)
                                                        .child("Edit Profiles")
                                                        .child(
                                                            Icon::new(IconName::Pencil).size_3(),
                                                        ),
                                                ),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            open(this, Section::Profiles, cx);
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .h_10()
                                    .px_1()
                                    .flex()
                                    .items_center()
                                    .rounded(px(8.))
                                    .bg(black().opacity(0.08))
                                    .border_1()
                                    .border_color(palette.text_faint.opacity(0.2))
                                    .child(
                                        Input::new(&self.search).appearance(false).prefix(
                                            Icon::new(IconName::Search)
                                                .size_4()
                                                .text_color(palette.text),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-nav")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .pt_3()
                            .pl_1()
                            .pr_4()
                            .pb_4()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(groups)
                            .child(
                                div()
                                    .id("settings-logout")
                                    .h(px(36.))
                                    .px_2()
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.danger)
                                    .hover(|s| s.bg(palette.chip))
                                    .child(Icon::new(IconName::LogOut).size_5())
                                    .child("Log Out")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.session.update(cx, |s, cx| s.logout(cx));
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(palette.panel)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .h(px(49.))
                            .pl_4()
                            .pr_2()
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(palette.chip.opacity(0.33))
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.strong)
                                    .child(self.section.label()),
                            )
                            .child(
                                div()
                                    .id("close-settings")
                                    .size_8()
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(palette.chip)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_color(palette.text_muted)
                                    .hover(|s| s.bg(palette.chip).text_color(palette.strong))
                                    .child(Icon::new(IconName::Close).size_4())
                                    .on_click(
                                        cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-content")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(728.))
                                    .px_4()
                                    .pt_12()
                                    .pb_20()
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .child(content),
                            ),
                    ),
            )
    }
}

//! The full-window user settings screen.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use crate::actions;
use crate::session::Session;
use crate::settings::{AppSettings, ThemeChoice, TtsNotifications};
use crate::theme::palette;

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
    profile_editor: Option<Entity<super::profile_editor::ProfileEditor>>,
    /// Made the first time the Connections page opens.
    connections: Option<Entity<super::account_pages::ConnectionsView>>,
    /// Made each time the Devices page opens, so the list is fresh.
    devices: Option<Entity<super::account_access::DevicesView>>,
    /// Made each time the Authorized Apps page opens.
    authorized_apps: Option<Entity<super::account_access::AuthorizedAppsView>>,
    /// The shortcut being recorded: its action, and the key catcher that
    /// stops the keys from doing anything else meanwhile.
    recording: Option<(Box<dyn Action>, Subscription)>,
    _session: Subscription,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    /// Switches to the keyboard shortcuts page.
    pub fn show_keybinds(&mut self, cx: &mut Context<Self>) {
        self.section = Section::Keybinds;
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

    /// Waits for the next shortcut pressed and binds `action` to it. Esc
    /// cancels; keys without Ctrl, Alt or Cmd are ignored.
    fn record(&mut self, action: Box<dyn Action>, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let catcher = cx.intercept_keystrokes(move |event, _, cx| {
            cx.stop_propagation();
            let keystroke = event.keystroke.clone();
            this.update(cx, |this, cx| this.recorded(&keystroke, cx))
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

    /// How messages are laid out and how large things are drawn.
    fn display_rows(&self, cx: &Context<Self>) -> impl IntoElement {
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
        div()
            .child(choice_row("Message display", layout))
            .child(choice_row("Chat font size", sizes))
            .child(choice_row("Zoom", zooms))
            .child(self.toggle_row(
                "clock-24h",
                "24-hour clock",
                "Show times as 18:30 rather than 6:30 PM.",
                settings.clock_24h,
                |s, v| s.clock_24h = v,
            ))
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
            .child(self.toggle_row(
                "animate-emoji",
                "Play animated emoji",
                "Otherwise animated emoji show still.",
                settings.animate_emoji,
                |s, v| s.animate_emoji = v,
            ))
            .child(self.toggle_row(
                "reduced-motion",
                "Reduce motion",
                "Keep emoji still and don't play avatars on hover.",
                settings.reduced_motion,
                |s, v| s.reduced_motion = v,
            ))
            .child(self.toggle_row(
                "role-colors",
                "Show role colours in names",
                "Names in chat and the member list take their highest coloured role's colour.",
                settings.role_colors,
                |s, v| s.role_colors = v,
            ))
    }

    /// Which arriving messages are read aloud, as Discord offers.
    fn tts_notifications_row(&self, cx: &Context<Self>) -> impl IntoElement {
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

    fn render_account(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let Some(me) = store.me.as_ref() else {
            return div().into_any_element();
        };
        let field = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_muted)
                        .child(label),
                )
                .child(div().child(value))
        };
        let hidden = AppSettings::get(cx).hide_personal_info();
        let email = match &me.email {
            _ if hidden => "Hidden by Streamer Mode".to_owned(),
            Some(email) => redact_email(email.clone()),
            None => "Not set".to_owned(),
        };
        let phone = match me.phone.as_deref() {
            _ if hidden => "Hidden by Streamer Mode".to_owned(),
            Some(phone) => redact_phone(phone),
            None => "Not set".to_owned(),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(palette.rail)
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(avatar(me.user.avatar_url(160), px(80.), None))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(me.user.display_name().to_owned()),
                            )
                            .child(div().text_color(palette.text_muted).child(me.user.tag())),
                    ),
            )
            .child(
                div()
                    .p_4()
                    .rounded_lg()
                    .bg(palette.rail)
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(field("DISPLAY NAME", me.user.display_name().to_owned()))
                    .child(field("USERNAME", me.user.username.clone()))
                    .child(field("EMAIL", email))
                    .child(field("PHONE NUMBER", phone))
                    .child(field(
                        "TWO-FACTOR AUTHENTICATION",
                        if me.mfa_enabled {
                            "Enabled".into()
                        } else {
                            "Disabled".into()
                        },
                    )),
            )
            .child({
                let (password, email, totp) = (
                    self.session.clone(),
                    self.session.clone(),
                    self.session.clone(),
                );
                let mfa_on = me.mfa_enabled;
                let (sms_on, has_phone) = (me.sms_mfa(), me.phone.is_some());
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("change-password")
                            .primary()
                            .label("Change Password")
                            .on_click(move |_, window, cx| {
                                super::account_pages::open_change_password(
                                    password.clone(),
                                    window,
                                    cx,
                                );
                            }),
                    )
                    .child(
                        Button::new("change-email")
                            .secondary()
                            .label("Change Email")
                            .on_click(move |_, window, cx| {
                                super::security::open_change_email(email.clone(), window, cx);
                            }),
                    )
                    .when(mfa_on && (sms_on || has_phone), |s| {
                        let session = self.session.clone();
                        s.child(
                            Button::new("toggle-sms")
                                .secondary()
                                .label(if sms_on {
                                    "Remove SMS Backup"
                                } else {
                                    "Add SMS Backup"
                                })
                                .on_click(move |_, window, cx| {
                                    super::security::open_sms_backup(
                                        session.clone(),
                                        !sms_on,
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
                    .when(mfa_on, |s| {
                        let session = self.session.clone();
                        s.child(
                            Button::new("security-keys")
                                .secondary()
                                .label("Security Keys")
                                .on_click(move |_, window, cx| {
                                    super::security::open_security_keys(
                                        session.clone(),
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
                    .child(
                        Button::new("toggle-totp")
                            .map(|b| if mfa_on { b.danger() } else { b.secondary() })
                            .label(if mfa_on {
                                "Remove Authenticator App"
                            } else {
                                "Enable Authenticator App"
                            })
                            .on_click(move |_, window, cx| {
                                if mfa_on {
                                    super::security::disable_totp(totp.clone(), window, cx);
                                } else {
                                    super::security::open_enable_totp(totp.clone(), window, cx);
                                }
                            }),
                    )
            })
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_faint)
                    .child("Changing your username opens Discord in your browser."),
            )
            .child(
                div().flex().gap_2().child(
                    Button::new("open-account-web")
                        .secondary()
                        .label("Manage account on discord.com")
                        .on_click(|_, _, cx| cx.open_url("https://discord.com/settings/account")),
                ),
            )
            .into_any_element()
    }

    fn render_appearance(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let theme = AppSettings::get(cx).theme;
        let option = |id: &'static str, label: &'static str, choice: ThemeChoice, swatch: Hsla| {
            let selected = theme == choice;
            // Discord's round theme swatches, ringed and ticked when chosen.
            div()
                .id(id)
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .child(
                    div()
                        .relative()
                        .size(px(60.))
                        .rounded_full()
                        .bg(swatch)
                        .border_1()
                        .border_color(palette.divider)
                        .when(selected, |s| s.border_2().border_color(palette.accent))
                        .when(selected, |s| {
                            s.child(
                                div()
                                    .absolute()
                                    .top(-px(2.))
                                    .right(-px(2.))
                                    .size(px(20.))
                                    .rounded_full()
                                    .bg(palette.accent)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(gpui_kit::white())
                                    .child(Icon::new(IconName::Check).size_3()),
                            )
                        }),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(if selected {
                            palette.text
                        } else {
                            palette.text_muted
                        })
                        .child(label),
                )
                .on_click(move |_, _, cx| AppSettings::update(cx, |s| s.theme = choice))
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.text_muted)
                    .child("THEME"),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(option(
                        "theme-dark",
                        "Dark",
                        ThemeChoice::Dark,
                        crate::theme::Palette::DARK.chat,
                    ))
                    .child(option(
                        "theme-light",
                        "Light",
                        ThemeChoice::Light,
                        crate::theme::Palette::LIGHT.chat,
                    )),
            )
            .child(self.toggle_row(
                "member-list-default",
                "Show member list",
                "Open the member list by default in servers.",
                AppSettings::get(cx).show_member_list,
                |s, v| s.show_member_list = v,
            ))
            .child(self.toggle_row(
                "tts",
                "Text-to-speech",
                "Read /tts messages aloud in the channel you have open, and let you send them.",
                AppSettings::get(cx).tts,
                |s, v| s.tts = v,
            ))
            .child(self.display_rows(cx))
            .child(self.tts_notifications_row(cx))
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

    fn render_streamer_mode(&self, cx: &Context<Self>) -> AnyElement {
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

    fn render_notifications(&self, cx: &Context<Self>) -> AnyElement {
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

    /// The keyboard shortcuts, read from the live key bindings.
    fn render_keybinds(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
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
        let heading = |title: &'static str| {
            div()
                .pt_6()
                .pb_1()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_muted)
                .child(title)
        };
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
                            .text_color(gpui_kit::white())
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
            .when(cfg!(target_os = "linux"), |s| {
                s.child(self.toggle_row(
                    "close-to-tray",
                    "Close to tray",
                    "Closing the window keeps CrabCord running in the tray, where clicking its icon brings it back.",
                    AppSettings::get(cx).close_to_tray,
                    |s, v| s.close_to_tray = v,
                ))
            })
            .into_any_element()
    }
}

fn redact_email(email: String) -> String {
    match email.split_once('@') {
        Some((_, domain)) => format!("**********@{domain}"),
        None => email,
    }
}

/// Keeps only the last four characters of a phone number.
fn redact_phone(phone: &str) -> String {
    let chars: Vec<char> = phone.chars().collect();
    let last_four: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    format!("******{last_four}")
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
            self.connections =
                Some(cx.new(|cx| super::account_pages::ConnectionsView::new(session, cx)));
        }
        if self.section == Section::Devices && self.devices.is_none() {
            let session = self.session.clone();
            self.devices = Some(cx.new(|cx| super::account_access::DevicesView::new(session, cx)));
        }
        if self.section == Section::AuthorizedApps && self.authorized_apps.is_none() {
            let session = self.session.clone();
            self.authorized_apps =
                Some(cx.new(|cx| super::account_access::AuthorizedAppsView::new(session, cx)));
        }
        if self.section == Section::Profiles && self.profile_editor.is_none() {
            let session = self.session.clone();
            self.profile_editor =
                Some(cx.new(|cx| super::profile_editor::ProfileEditor::new(session, window, cx)));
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
            Section::Privacy => super::account_pages::privacy(
                &self.session,
                self.session.read(cx).store.settings.privacy,
            ),
            Section::Devices => match &self.devices {
                Some(view) => view.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Section::AuthorizedApps => match &self.authorized_apps {
                Some(view) => view.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Section::ActivityPrivacy => super::account_access::activity_privacy(&self.session, cx),
            Section::Language => super::account_access::language(&self.session, cx),
            Section::Connections => match &self.connections {
                Some(view) => view.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Section::Profiles => match &self.profile_editor {
                Some(editor) => editor.clone().into_any_element(),
                None => div().into_any_element(),
            },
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

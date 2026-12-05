//! The account strip at the bottom of the sidebar: avatar, status menu,
//! custom status, mute, deafen and settings.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use crabcord_api::models::{ActivityType, Status};
use crabcord_api::proto::CustomStatus;
use crabcord_voice::app_audio::PlayingApp;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::decorated_avatar;
use super::tip;
use crate::session::Session;
use crate::session::VoiceStatus;
use crate::settings::{AppSettings, StreamQuality};
use crate::theme::palette;
use crate::ui::menus::menu_item;

/// A small icon-only button that tints the icon `hover_color` on hover.
fn icon_button(id: &'static str, icon: IconName, color: Hsla, hover_color: Hsla) -> Stateful<Div> {
    let palette = palette();
    div()
        .id(id)
        .flex_none()
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .cursor_pointer()
        .text_color(color)
        .hover(move |s| s.bg(palette.hover).text_color(hover_color))
        .child(Icon::new(icon).size_5())
}

/// The audio devices, listed once in the background (listing can block) for
/// the mute and deafen buttons' device menus.
fn audio_devices() -> (Vec<String>, Vec<String>) {
    static DEVICES: OnceLock<Mutex<(Vec<String>, Vec<String>)>> = OnceLock::new();
    let devices = DEVICES.get_or_init(|| {
        std::thread::spawn(|| {
            let listed = (
                crabcord_voice::audio::input_devices(),
                crabcord_voice::audio::output_devices(),
            );
            if let Some(devices) = DEVICES.get()
                && let Ok(mut devices) = devices.lock()
            {
                *devices = listed;
            }
        });
        Mutex::new((Vec::new(), Vec::new()))
    });
    devices.lock().map_or_default(|d| d.clone())
}

/// The chevron beside mute or deafen: Discord's Input Options or Output
/// Options, with the device, input profile, volume and Voice Settings.
pub(crate) fn device_menu(
    id: &'static str,
    output: bool,
    active: bool,
    session: &Entity<Session>,
) -> impl IntoElement {
    let palette = palette();
    let session = session.clone();
    // The text variant has no padding, which would squeeze the chevron out
    // of a button this narrow.
    let button = Button::new(id)
        .text()
        .w_4()
        .h_8()
        .child(
            Icon::new(IconName::ChevronDown)
                .size_4()
                .flex_none()
                .text_color(if active {
                    palette.danger
                } else {
                    palette.text_subtle
                }),
        )
        .tooltip(if output {
            "Output Options"
        } else {
            "Input Options"
        })
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, window, cx| {
            voice_options(menu, output, &session, window, cx)
        });
    div()
        .flex_none()
        .rounded_r(px(8.))
        .when(active, |s| s.bg(palette.chip))
        .hover(|s| s.bg(palette.chip))
        .child(button)
}

/// The contents of Input Options or Output Options.
fn voice_options(
    menu: PopupMenu,
    output: bool,
    session: &Entity<Session>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let settings = AppSettings::get(cx).clone();
    let selected = if output {
        settings.output_device.clone()
    } else {
        settings.input_device.clone()
    };
    let device_label = if output {
        "Output Device"
    } else {
        "Input Device"
    };
    let mut menu = menu.min_w(px(220.)).submenu(
        format!(
            "{device_label}: {}",
            selected.as_deref().unwrap_or("Default")
        ),
        window,
        cx,
        move |mut menu, _, _| {
            let (inputs, outputs) = audio_devices();
            let devices = if output { outputs } else { inputs };
            let options = std::iter::once(("Default".to_owned(), None))
                .chain(devices.into_iter().map(|d| (d.clone(), Some(d))));
            for (label, value) in options {
                let checked = value == selected;
                menu = menu.item(menu_item(label).checked(checked).on_click(move |_, _, cx| {
                    let value = value.clone();
                    AppSettings::update(cx, move |s| {
                        if output {
                            s.output_device = value;
                        } else {
                            s.input_device = value;
                        }
                    });
                }));
            }
            menu
        },
    );
    if !output {
        menu = menu.submenu(
            format!("Input Profile: {}", InputProfile::of(&settings).label()),
            window,
            cx,
            |mut menu, _, cx| {
                let current = InputProfile::of(AppSettings::get(cx));
                for profile in [
                    InputProfile::VoiceIsolation,
                    InputProfile::Studio,
                    InputProfile::Custom,
                ] {
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            let palette = palette();
                            div()
                                .flex()
                                .flex_col()
                                .child(div().text_sm().child(profile.label()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .child(profile.description()),
                                )
                        })
                        .checked(profile == current)
                        .on_click(move |_, window, cx| profile.choose(window, cx)),
                    );
                }
                menu
            },
        );
    }
    // The volume slider, as the menu's own row.
    let control = session.read(cx).voice_settings.control.clone();
    let start = if output {
        settings.output_volume
    } else {
        settings.input_volume
    };
    let slider = cx.new(|_| {
        gpui_kit::component::slider::SliderState::new()
            .min(0.)
            .max(200.)
            .step(1.)
            .default_value(start * 100.)
    });
    cx.subscribe(
        &slider,
        move |_, _, event: &gpui_kit::component::slider::SliderEvent, cx| {
            use gpui_kit::component::slider::SliderEvent;
            let (value, save) = match event {
                SliderEvent::Change(value) => (value.start() / 100., false),
                SliderEvent::Release(value) => (value.start() / 100., true),
            };
            // The audio follows while dragging; the setting is saved on release.
            if output {
                control.set_output_volume(value);
            } else {
                control.set_input_volume(value);
            }
            if save {
                AppSettings::update(cx, move |s| {
                    if output {
                        s.output_volume = value;
                    } else {
                        s.input_volume = value;
                    }
                });
            }
        },
    )
    .detach();
    let volume_label = if output {
        "Output Volume"
    } else {
        "Input Volume"
    };
    menu.separator()
        .item(PopupMenuItem::element(move |_, _| {
            let palette = palette();
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .py_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_muted)
                        .child(volume_label),
                )
                .child(gpui_kit::component::slider::Slider::new(&slider))
        }))
        .separator()
        .item(menu_item("Voice Settings").on_click(|_, window, cx| {
            window.dispatch_action(Box::new(crate::actions::OpenVoiceSettings), cx);
        }))
}

/// Discord's input profiles: presets of the voice processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputProfile {
    VoiceIsolation,
    Studio,
    Custom,
}

impl InputProfile {
    /// The profile the processing switches add up to.
    fn of(settings: &AppSettings) -> Self {
        match (
            settings.noise_suppression,
            settings.echo_cancellation,
            settings.automatic_gain_control,
        ) {
            (true, true, true) => Self::VoiceIsolation,
            (false, false, false) => Self::Studio,
            _ => Self::Custom,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::VoiceIsolation => "Voice Isolation",
            Self::Studio => "Studio",
            Self::Custom => "Custom",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::VoiceIsolation => "Just your beautiful voice: let Discord cut through the noise",
            Self::Studio => "Pure audio: open mic with no processing",
            Self::Custom => "Advanced mode: give me all the buttons and dials!",
        }
    }

    /// Voice Isolation and Studio set the processing; Custom opens the
    /// switches to set it by hand.
    fn choose(self, window: &mut Window, cx: &mut App) {
        let on = match self {
            Self::VoiceIsolation => true,
            Self::Studio => false,
            Self::Custom => {
                window.dispatch_action(Box::new(crate::actions::OpenVoiceSettings), cx);
                return;
            }
        };
        AppSettings::update(cx, |s| {
            s.noise_suppression = on;
            s.echo_cancellation = on;
            s.automatic_gain_control = on;
        });
    }
}

/// What Discord calls each status, under your name.
fn status_label(status: Status) -> &'static str {
    match status {
        Status::Online => "Online",
        Status::Idle => "Idle",
        Status::Dnd => "Do Not Disturb",
        _ => "Invisible",
    }
}

/// The status and custom status text the panel shows for the user.
pub fn my_status(state: &Session) -> (Status, Option<String>) {
    let store = &state.store;
    let me = store.my_id();
    let status = match store.status(me) {
        Status::Offline => state.chosen_status(),
        status => status,
    };
    let custom_text = store
        .presences
        .get(&me)
        .and_then(|p| p.activities.iter().find(|a| a.kind == ActivityType::Custom))
        .and_then(|a| a.state.clone())
        .or_else(|| {
            store
                .settings
                .custom_status
                .as_ref()
                .map(|c| c.text.clone())
        })
        .filter(|t| !t.is_empty());
    (status, custom_text)
}

pub fn render_user_panel(session: &Entity<Session>, cx: &App) -> AnyElement {
    let palette = palette();
    let state = session.read(cx);
    let store = &state.store;
    let Some(me) = store.me.as_ref() else {
        return div().into_any_element();
    };
    let user = &me.user;
    let (status, custom_text) = my_status(state);

    let menu_session = session.clone();
    // Under the name: the custom status, or else the status; the username
    // while hovered.
    let subtext = custom_text.unwrap_or_else(|| status_label(status).to_owned());
    let status_button = Button::new("status-menu")
        .ghost()
        .h(px(42.))
        .px_1()
        .rounded(px(4.))
        .child(
            div()
                .group("user-panel-name")
                .flex()
                .items_center()
                .gap_2()
                .child(decorated_avatar(
                    user.avatar_url(80),
                    px(32.),
                    Some(status),
                    palette.panel,
                    user.avatar_decoration_data.as_ref(),
                ))
                .child(
                    div()
                        .w(px(72.))
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(
                            div()
                                .w_full()
                                .line_height(px(18.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.strong)
                                .truncate()
                                .child(user.display_name().to_owned()),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_xs()
                                .line_height(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_subtle)
                                .relative()
                                // Swapped by visibility, not display: GPUI can see
                                // the hover change between prepaint and paint, and
                                // painting a child it skipped in prepaint panics.
                                .child(
                                    div()
                                        .truncate()
                                        .group_hover("user-panel-name", |s| s.invisible())
                                        .child(subtext),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .truncate()
                                        .invisible()
                                        .group_hover("user-panel-name", |s| s.visible())
                                        .child(user.tag()),
                                ),
                        ),
                ),
        )
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
            let mut menu = menu;
            for (label, value, color) in [
                ("Online", Status::Online, palette.online),
                ("Idle", Status::Idle, palette.idle),
                ("Do Not Disturb", Status::Dnd, palette.dnd),
                ("Invisible", Status::Invisible, palette.text_faint),
            ] {
                let session = menu_session.clone();
                let item = PopupMenuItem::element(move |_, _| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().size(px(10.)).rounded_full().bg(color))
                        .child(label)
                });
                menu = menu.item(item.checked(value == status).on_click(move |_, _, cx| {
                    session.update(cx, |session, cx| session.set_status(value, None, cx));
                }));
            }
            let session = menu_session.clone();
            menu = menu
                .separator()
                .item(
                    menu_item("Set Custom Status").on_click(move |_, window, cx| {
                        open_custom_status_dialog(session.clone(), status, window, cx);
                    }),
                );
            // Switch Accounts: the other saved accounts, then adding one.
            menu = menu.separator().label("SWITCH ACCOUNTS");
            let me = menu_session.read(cx).store.my_id();
            for account in crate::accounts::Accounts::load().accounts {
                if account.id == me {
                    continue;
                }
                let session = menu_session.clone();
                menu = menu.item(menu_item(account.name).on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| s.switch_account(Some(account.id), cx));
                }));
            }
            let session = menu_session.clone();
            menu.item(menu_item("Add an Account").on_click(move |_, _, cx| {
                session.update(cx, |s, cx| s.switch_account(None, cx));
            }))
        });

    let muted = state.voice_settings.muted();
    let deafened = state.voice_settings.deafened();
    let toggle = |id: &'static str,
                  label: &'static str,
                  icon: IconName,
                  active: bool,
                  action: fn(&mut Session, &mut Context<Session>)| {
        let session = session.clone();
        let color = if active {
            palette.danger
        } else {
            palette.text_subtle
        };
        // Discord pairs mute and deafen with a device menu, and tints the
        // pair while it's on.
        icon_button(id, icon, color, if active { color } else { palette.strong })
            .rounded_l(px(8.))
            .rounded_r(px(0.))
            .when(active, |s| s.bg(palette.chip))
            .tooltip(tip(label))
            .on_click(move |_, _, cx| session.update(cx, action))
    };
    let mute_button = toggle(
        "toggle-mute",
        if muted { "Unmute" } else { "Mute" },
        if muted {
            IconName::MicOff
        } else {
            IconName::Mic
        },
        muted,
        Session::toggle_mute,
    );
    let deafen_button = toggle(
        "toggle-deafen",
        if deafened { "Undeafen" } else { "Deafen" },
        if deafened {
            IconName::HeadphoneOff
        } else {
            IconName::Headphones
        },
        deafened,
        Session::toggle_deafen,
    );

    let pair = |button: Stateful<Div>, menu: AnyElement| {
        div().flex().gap(px(1.)).child(button).child(menu)
    };
    let strip = div()
        .flex_none()
        .h(px(56.))
        .pl(px(11.))
        .pr(px(11.))
        .flex()
        .items_center()
        .child(status_button)
        .child(div().flex_1())
        .child(pair(
            mute_button,
            device_menu("input-devices", false, muted, session).into_any_element(),
        ))
        .child(
            pair(
                deafen_button,
                device_menu("output-devices", true, deafened, session).into_any_element(),
            )
            .ml_2(),
        )
        .child(
            icon_button(
                "open-settings",
                IconName::Settings,
                palette.text_subtle,
                palette.strong,
            )
            .ml_2()
            .tooltip(tip("User Settings"))
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(crate::actions::OpenSettings), cx);
            }),
        );

    div()
        .flex_none()
        .m_2()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .border_1()
        .border_color(palette.chip.opacity(0.33))
        .bg(palette.panel)
        .overflow_hidden()
        .children(render_voice_panel(session, cx))
        .child(strip)
        .into_any_element()
}

/// Go Live: a menu of screens to stream, or a stop button while live.
pub(crate) fn go_live_button(session: &Entity<Session>, live: bool) -> AnyElement {
    let palette = palette();
    let session = session.clone();
    if live {
        return icon_button(
            "stop-stream",
            IconName::Monitor,
            palette.danger,
            palette.danger,
        )
        .tooltip(tip("Stop Streaming"))
        .on_click(move |_, _, cx| session.update(cx, |s, cx| s.stop_streaming(cx)))
        .into_any_element();
    }
    Button::new("go-live")
        .ghost()
        .icon(Icon::new(IconName::Monitor))
        .tooltip("Go Live")
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, cx| {
            let screens = crabcord_voice::capture::screens();
            if screens.is_empty() {
                return menu.item(menu_item("No screens found").disabled(true));
            }
            // Stream quality, which needs Nitro above 720p and 30 FPS.
            let nitro = session.read(cx).has_nitro();
            let current = AppSettings::get(cx).stream_quality;
            menu = menu.label("RESOLUTION");
            for resolution in StreamQuality::RESOLUTIONS {
                let quality = StreamQuality {
                    resolution,
                    ..current
                };
                let quality = if quality.allowed(nitro) {
                    quality
                } else {
                    StreamQuality {
                        resolution,
                        fps: 30,
                    }
                };
                menu = menu.item(
                    menu_item(StreamQuality::resolution_label(resolution))
                        .checked(current.resolution == resolution)
                        .disabled(!quality.allowed(nitro))
                        .on_click(move |_, _, cx| {
                            AppSettings::update(cx, |s| s.stream_quality = quality);
                        }),
                );
            }
            menu = menu.separator().label("FRAME RATE");
            for fps in StreamQuality::FRAME_RATES {
                let quality = StreamQuality { fps, ..current };
                menu = menu.item(
                    menu_item(format!("{fps} FPS"))
                        .checked(current.fps == fps)
                        .disabled(!quality.allowed(nitro))
                        .on_click(move |_, _, cx| {
                            AppSettings::update(cx, |s| s.stream_quality = quality);
                        }),
                );
            }
            menu = sound_choices(menu.separator().label("SOUND"), &session, cx).separator();
            for screen in screens {
                let session = session.clone();
                let source = screen.source;
                menu = menu.item(menu_item(format!("Stream {}", screen.name)).on_click(
                    move |_, _, cx| {
                        let source = source.clone();
                        session.update(cx, |s, cx| s.go_live(source, cx));
                    },
                ));
            }
            menu
        })
        .into_any_element()
}

/// What sound a Go Live stream sends: none, everything the computer plays,
/// or one of the apps playing now.
fn sound_choices(mut menu: PopupMenu, session: &Entity<Session>, cx: &App) -> PopupMenu {
    let on = AppSettings::get(cx).stream_audio;
    let chosen = session.read(cx).stream_app.clone();
    let choose = |app: Option<PlayingApp>, audio: bool| {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let app = app.clone();
            session.update(cx, |s, _| s.stream_app = app);
            AppSettings::update(cx, |s| s.stream_audio = audio);
        }
    };
    menu = menu
        .item(
            menu_item("No Sound")
                .checked(!on)
                .on_click(choose(None, false)),
        )
        .item(
            menu_item("Everything Playing")
                .checked(on && chosen.is_none())
                .on_click(choose(None, true)),
        );
    let apps = crabcord_voice::app_audio::playing_apps().unwrap_or_default();
    for app in apps {
        let checked = on && chosen.as_ref().is_some_and(|c| c.id == app.id);
        menu = menu.item(
            menu_item(format!("Only {}", app.name))
                .checked(checked)
                .on_click(choose(Some(app), true)),
        );
    }
    menu
}

/// A menu of the activities that can be started in the call.
pub(crate) fn activities_button(session: &Entity<Session>) -> AnyElement {
    let session = session.clone();
    Button::new("activities")
        .ghost()
        .icon(Icon::new(IconName::Rocket))
        .tooltip("Start an Activity")
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, cx| {
            let shelf = session.update(cx, |s, cx| s.activity_shelf(cx));
            let apps = shelf.in_order();
            if apps.is_empty() {
                return menu.item(menu_item("Loading activities…").disabled(true));
            }
            menu = menu.label("START AN ACTIVITY");
            for app in apps {
                let (id, name) = (app.id, app.name.clone());
                let session = session.clone();
                menu = menu.item(menu_item(app.name.clone()).on_click(move |_, _, cx| {
                    let name = name.clone();
                    session.update(cx, |s, cx| s.start_activity(id, name, cx));
                }));
            }
            menu.max_h(px(420.)).scrollable(true)
        })
        .into_any_element()
}

/// The soundboard: sounds to play to the call, grouped by server.
pub(crate) fn soundboard_button(session: &Entity<Session>) -> AnyElement {
    let session = session.clone();
    Button::new("soundboard")
        .ghost()
        .icon(Icon::new(IconName::Music))
        .tooltip("Soundboard")
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, cx| {
            let groups = session.update(cx, |s, cx| s.soundboard(cx));
            if groups.is_empty() {
                return menu.item(menu_item("Loading sounds…").disabled(true));
            }
            for (index, (name, sounds)) in groups.into_iter().enumerate() {
                if index > 0 {
                    menu = menu.separator();
                }
                menu = menu.label(name);
                for sound in sounds {
                    let label = match &sound.emoji_name {
                        Some(emoji) if sound.emoji_id.is_none() => {
                            format!("{emoji}  {}", sound.name)
                        }
                        _ => sound.name.clone(),
                    };
                    let session = session.clone();
                    menu = menu.item(menu_item(label).on_click(move |_, _, cx| {
                        let sound = sound.clone();
                        session.update(cx, |s, cx| s.send_sound(sound, cx));
                    }));
                }
            }
            menu.max_h(px(420.)).scrollable(true)
        })
        .into_any_element()
}

/// Camera / screen share menu, or a stop button while sending.
fn video_button(session: &Entity<Session>, sending: bool) -> AnyElement {
    let palette = palette();
    let session = session.clone();
    if sending {
        return icon_button(
            "stop-video",
            IconName::Video,
            palette.online,
            palette.online,
        )
        .tooltip(tip("Stop Video"))
        .on_click(move |_, _, cx| session.update(cx, |s, cx| s.set_video(None, cx)))
        .into_any_element();
    }
    Button::new("start-video")
        .ghost()
        .icon(Icon::new(IconName::Video))
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
            video_sources(menu, &session)
        })
        .into_any_element()
}

/// The call screen's camera arrow: the cameras and screens to send.
pub(crate) fn video_sources_button(id: &'static str, session: &Entity<Session>) -> AnyElement {
    let session = session.clone();
    Button::new(id)
        .text()
        .w_6()
        .h_12()
        .child(Icon::new(IconName::ChevronDown).size_4())
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
            video_sources(menu, &session)
        })
        .into_any_element()
}

fn video_sources(mut menu: PopupMenu, session: &Entity<Session>) -> PopupMenu {
    let sources: Vec<_> = crabcord_voice::capture::cameras()
        .into_iter()
        .map(|s| (format!("Camera: {}", s.name), s.source))
        .chain(
            crabcord_voice::capture::screens()
                .into_iter()
                .map(|s| (format!("Share screen: {}", s.name), s.source)),
        )
        .collect();
    if sources.is_empty() {
        return menu.item(menu_item("No cameras or screens found").disabled(true));
    }
    for (label, source) in sources {
        let session = session.clone();
        menu = menu.item(menu_item(label).on_click(move |_, window, cx| {
            crate::ui::dialogs::camera_preview::turn_on(
                session.clone(),
                source.clone(),
                window,
                cx,
            );
        }));
    }
    menu
}

/// "Voice Connected" box shown while in a call.
fn render_voice_panel(session: &Entity<Session>, cx: &App) -> Option<impl IntoElement> {
    let palette = palette();
    let state = session.read(cx);
    let call = state.voice.as_ref()?;
    let store = &state.store;
    let channel = store.channels.get(&call.channel_id);
    let permissions = store.permissions_in(call.channel_id);
    let can_use_soundboard = permissions.contains(crabcord_api::Permissions::USE_SOUNDBOARD);
    let can_stream = permissions.contains(crabcord_api::Permissions::STREAM);
    let can_start_activity =
        permissions.contains(crabcord_api::Permissions::USE_EMBEDDED_ACTIVITIES);
    let location = match (channel, call.guild_id.and_then(|g| store.guilds.get(&g))) {
        (Some(channel), Some(guild)) => format!(
            "{} / {}",
            channel.name.as_deref().unwrap_or_default(),
            guild.properties.name
        ),
        (Some(channel), None) => store.private_channel_name(channel),
        _ => String::new(),
    };
    let (status, color) = match (&call.error, call.status) {
        (Some(_), VoiceStatus::Requesting) => ("Reconnecting…", palette.idle),
        (_, VoiceStatus::Connected) => ("Voice Connected", palette.online),
        _ => ("Connecting…", palette.idle),
    };
    let privacy = call.privacy_code.clone();
    let leave = session.clone();
    // Discord's second row: one equal-width button per action.
    let action = |button: AnyElement| {
        div()
            .flex_1()
            .h_8()
            .rounded(px(8.))
            .bg(palette.chip.opacity(0.5))
            .flex()
            .items_center()
            .justify_center()
            .child(button)
    };
    let actions = div()
        .flex()
        .gap_2()
        .child(action(
            video_button(session, call.video_source.is_some()).into_any_element(),
        ))
        .when(can_stream, |s| {
            s.child(action(go_live_button(session, state.streaming.is_some())))
        })
        .when(can_start_activity, |s| {
            s.child(action(activities_button(session).into_any_element()))
        })
        .when(can_use_soundboard, |s| {
            s.child(action(soundboard_button(session).into_any_element()))
        });
    let status_row =
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(status)
                            .when_some(privacy, |s, code| {
                                s.child(
                                    div()
                                        .id("privacy-code")
                                        .text_color(palette.online)
                                        .child(Icon::new(IconName::ShieldCheck).size_3())
                                        .tooltip(move |_, cx| {
                                            crate::ui::tip_view(format!(
                                                "End-to-end encrypted. Verification code: {code}"
                                            ), cx)
                                        }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(palette.text_muted)
                            .child(location),
                    ),
            )
            .child(
                icon_button(
                    "leave-voice",
                    IconName::PhoneOff,
                    palette.text_muted,
                    palette.danger,
                )
                .tooltip(tip("Disconnect"))
                .on_click(move |_, _, cx| leave.update(cx, |s, cx| s.leave_voice(cx))),
            );
    Some(
        div()
            .px_2()
            .py_2()
            .border_b_1()
            .border_color(palette.divider)
            .bg(palette.rail.opacity(0.6))
            .flex()
            .flex_col()
            .gap_2()
            .child(status_row)
            .child(actions),
    )
}

fn open_custom_status_dialog(
    session: Entity<Session>,
    status: Status,
    window: &mut Window,
    cx: &mut App,
) {
    let current = session
        .read(cx)
        .store
        .settings
        .custom_status
        .as_ref()
        .map_or_default(|c| c.text.clone());
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("What's on your mind?")
            .default_value(current)
    });
    let focus_once = Rc::new(Cell::new(true));
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_once.replace(false) {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        let save_session = session.clone();
        let clear_session = session.clone();
        let save_input = input.clone();
        dialog
            .title("Set a custom status")
            .child(Input::new(&input))
            .footer(
                DialogFooter::new()
                    .child(Button::new("clear-status").ghost().label("Clear").on_click(
                        move |_, window, cx| {
                            clear_session.update(cx, |s, cx| {
                                s.set_status(status, Some(CustomStatus::default()), cx);
                            });
                            window.close_dialog(cx);
                        },
                    ))
                    .child(Button::new("save-status").primary().label("Save").on_click(
                        move |_, window, cx| {
                            let text = save_input.read(cx).value().trim().to_owned();
                            save_session.update(cx, |s, cx| {
                                s.set_status(
                                    status,
                                    Some(CustomStatus {
                                        text,
                                        ..Default::default()
                                    }),
                                    cx,
                                );
                            });
                            window.close_dialog(cx);
                        },
                    )),
            )
    });
}

//! The account strip at the bottom of the sidebar: avatar, status menu,
//! custom status and logout.

use std::cell::Cell;
use std::rc::Rc;

use crabcord_api::models::{ActivityType, Status};
use crabcord_api::proto::CustomStatus;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use crate::session::Session;
use crate::theme::palette;
use crate::voice::VoiceStatus;

pub fn render_user_panel(session: &Entity<Session>, cx: &App) -> AnyElement {
    let palette = palette();
    let store = &session.read(cx).store;
    let Some(me) = store.me.as_ref() else {
        return div().into_any_element();
    };
    let user = &me.user;
    let status = match store.status(user.id) {
        Status::Offline => match store.settings.status.as_deref() {
            Some("idle") => Status::Idle,
            Some("dnd") => Status::Dnd,
            Some("invisible") => Status::Invisible,
            _ => Status::Online,
        },
        status => status,
    };
    let custom_text = store
        .presences
        .get(&user.id)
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

    let menu_session = session.clone();
    let status_button = Button::new("status-menu")
        .ghost()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(avatar(user.avatar_url(64), px(32.), Some(status)))
                .child(
                    div()
                        .w(px(96.))
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(
                            div()
                                .w_full()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(user.display_name().to_owned()),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_xs()
                                .text_color(palette.text_faint)
                                .truncate()
                                .child(custom_text.unwrap_or_else(|| user.tag())),
                        ),
                ),
        )
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
            let mut menu = menu;
            for (label, value) in [
                ("Online", Status::Online),
                ("Idle", Status::Idle),
                ("Do Not Disturb", Status::Dnd),
                ("Invisible", Status::Invisible),
            ] {
                let session = menu_session.clone();
                menu = menu.item(PopupMenuItem::new(label).checked(value == status).on_click(
                    move |_, _, cx| {
                        session.update(cx, |session, cx| session.set_status(value, None, cx));
                    },
                ));
            }
            let session = menu_session.clone();
            menu.separator()
                .item(
                    PopupMenuItem::new("Set Custom Status").on_click(move |_, window, cx| {
                        open_custom_status_dialog(session.clone(), status, window, cx)
                    }),
                )
        });

    let voice = session.read(cx);
    let muted = voice.voice_settings.muted();
    let deafened = voice.voice_settings.deafened();
    let toggle = |id: &'static str,
                  icon: IconName,
                  active: bool,
                  action: fn(&mut Session, &mut Context<Session>)| {
        let session = session.clone();
        div()
            .id(id)
            .p_1p5()
            .rounded_md()
            .cursor_pointer()
            .text_color(if active {
                palette.danger
            } else {
                palette.text_muted
            })
            .hover(|s| s.bg(palette.hover))
            .child(Icon::new(icon).size_4())
            .on_click(move |_, _, cx| session.update(cx, action))
    };
    let mute_button = toggle(
        "toggle-mute",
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
        if deafened {
            IconName::HeadphoneOff
        } else {
            IconName::Headphones
        },
        deafened,
        Session::toggle_deafen,
    );

    let logout_session = session.clone();
    let strip = div()
        .flex_none()
        .h(px(56.))
        .px_2()
        .flex()
        .items_center()
        .justify_between()
        .bg(palette.rail.opacity(0.6))
        .child(status_button)
        .child(mute_button)
        .child(deafen_button)
        .child(
            div()
                .id("open-settings")
                .p_1p5()
                .rounded_md()
                .cursor_pointer()
                .text_color(palette.text_muted)
                .hover(|s| s.bg(palette.hover).text_color(palette.text))
                .child(Icon::new(IconName::Settings).size_4())
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(crate::actions::OpenSettings), cx)
                }),
        )
        .child(
            div()
                .id("logout")
                .p_1p5()
                .rounded_md()
                .cursor_pointer()
                .text_color(palette.text_muted)
                .hover(|s| s.bg(palette.hover).text_color(palette.text))
                .child(Icon::new(IconName::LogOut).size_4())
                .on_click(move |_, _, cx| logout_session.update(cx, |s, cx| s.logout(cx))),
        );

    div()
        .flex_none()
        .flex()
        .flex_col()
        .children(render_voice_panel(session, cx))
        .child(strip)
        .into_any_element()
}

/// Camera / screen share menu, or a stop button while sending.
fn video_button(session: &Entity<Session>, sending: bool) -> AnyElement {
    let palette = palette();
    let session = session.clone();
    if sending {
        return div()
            .id("stop-video")
            .p_1p5()
            .rounded_md()
            .cursor_pointer()
            .text_color(palette.online)
            .hover(|s| s.bg(palette.hover))
            .child(Icon::new(IconName::Video).size_4())
            .on_click(move |_, _, cx| session.update(cx, |s, cx| s.set_video(None, cx)))
            .into_any_element();
    }
    Button::new("start-video")
        .ghost()
        .icon(Icon::new(IconName::Video))
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
            let mut menu = menu;
            let sources = crabcord_voice::capture::cameras()
                .into_iter()
                .map(|s| (format!("Camera: {}", s.name), s.source))
                .chain(
                    crabcord_voice::capture::screens()
                        .into_iter()
                        .map(|s| (format!("Share screen: {}", s.name), s.source)),
                );
            let mut any = false;
            for (label, source) in sources {
                any = true;
                let session = session.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    let source = source.clone();
                    session.update(cx, |s, cx| s.set_video(Some(source), cx));
                }));
            }
            if !any {
                menu = menu.item(PopupMenuItem::new("No cameras or screens found").disabled(true));
            }
            menu
        })
        .into_any_element()
}

/// "Voice Connected" box shown while in a call.
fn render_voice_panel(session: &Entity<Session>, cx: &App) -> Option<impl IntoElement> {
    let palette = palette();
    let state = session.read(cx);
    let call = state.voice.as_ref()?;
    let store = &state.store;
    let channel = store.channels.get(&call.channel_id);
    let location = match (channel, call.guild_id.and_then(|g| store.guilds.get(&g))) {
        (Some(channel), Some(guild)) => format!(
            "{} / {}",
            channel.name.clone().unwrap_or_default(),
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
    Some(
        div()
            .px_2()
            .py_2()
            .border_b_1()
            .border_color(palette.divider)
            .bg(palette.rail.opacity(0.6))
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
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(format!(
                                                "End-to-end encrypted. Verification code: {code}"
                                            ))
                                            .build(window, cx)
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
            .child(video_button(session, call.video_source.is_some()))
            .child(
                div()
                    .id("leave-voice")
                    .p_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(palette.text_muted)
                    .hover(|s| s.bg(palette.hover).text_color(palette.danger))
                    .child(Icon::new(IconName::PhoneOff).size_4())
                    .on_click(move |_, _, cx| leave.update(cx, |s, cx| s.leave_voice(cx))),
            ),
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
        .map(|c| c.text.clone())
        .unwrap_or_default();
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
                                s.set_status(status, Some(CustomStatus::default()), cx)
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
                                )
                            });
                            window.close_dialog(cx);
                        },
                    )),
            )
    });
}

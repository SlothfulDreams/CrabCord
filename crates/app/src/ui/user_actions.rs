//! What a user's menu offers beyond moderation: adding a note, picking
//! their roles and inviting them to one of your servers.

use crabcord_api::{Permissions, Snowflake};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{ModerationAction, Session, VoiceModeration};
use crate::settings::AppSettings;
use crate::theme::palette;

/// Your note on `user`, which only you see.
pub fn open_note(session: Entity<Session>, user: Snowflake, window: &mut Window, cx: &mut App) {
    let current = session
        .read(cx)
        .store
        .user_notes
        .get(&user)
        .cloned()
        .unwrap_or_default();
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Click to add a note")
            .default_value(current)
    });
    input.read(cx).focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, _| {
        let (session, input) = (session.clone(), input.clone());
        dialog
            .w(px(400.))
            .title("Note")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().child("Only you can see this note."))
                    .child(Input::new(&input)),
            )
            .footer(
                DialogFooter::new().child(
                    Button::new("note-save").primary().label("Save").on_click(
                        move |_, window, cx| {
                            let note = input.read(cx).value().trim().to_owned();
                            session.update(cx, |s, cx| s.set_note(user, note, cx));
                            window.close_dialog(cx);
                        },
                    ),
                ),
            )
    });
}

/// The name you know a friend by, which only you see.
pub fn open_friend_nickname(
    session: Entity<Session>,
    user: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let current = session
        .read(cx)
        .store
        .relationships
        .get(&user)
        .and_then(|r| r.nickname.clone())
        .unwrap_or_default();
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Their name, as you know them")
            .default_value(current)
    });
    input.read(cx).focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, _| {
        let (session, input) = (session.clone(), input.clone());
        dialog
            .w(px(400.))
            .title("Edit Friend Nickname")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child("Only you see it, everywhere outside servers. Leave it empty to use their own name."),
                    )
                    .child(Input::new(&input)),
            )
            .footer(
                DialogFooter::new().child(
                    Button::new("friend-nickname-save").primary().label("Save").on_click(
                        move |_, window, cx| {
                            let nickname = input.read(cx).value().trim().to_owned();
                            session.update(cx, |s, cx| s.set_friend_nickname(user, nickname, cx));
                            window.close_dialog(cx);
                        },
                    ),
                ),
            )
    });
}

/// The roles you may give `user` in `guild`, each with a switch: those
/// below your own highest, unless you own the server.
pub fn open_roles(
    session: Entity<Session>,
    guild: Snowflake,
    user: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let palette = palette();
        let store = &session.read(cx).store;
        let Some(server) = store.guilds.get(&guild) else {
            return dialog;
        };
        let me = store.my_id();
        let owner = server.properties.owner_id == me;
        let position_of = |member: Snowflake| {
            store
                .member(guild, member)
                .into_iter()
                .flat_map(|m| m.roles.iter())
                .filter_map(|r| server.roles.get(r))
                .map(|r| r.position)
                .max()
                .unwrap_or(0)
        };
        let mine = position_of(me);
        let has: Vec<Snowflake> = store
            .member(guild, user)
            .map(|m| m.roles.clone())
            .unwrap_or_default();
        let rows = server
            .sorted_roles()
            .into_iter()
            // @everyone has the server's ID; managed roles belong to bots.
            .filter(|role| role.id != guild && !role.managed && (owner || role.position < mine))
            .map(|role| {
                let (session, role_id, on) = (session.clone(), role.id, has.contains(&role.id));
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(role.name.clone())
                    .child(
                        Switch::new(SharedString::from(format!("role-{role_id}")))
                            .checked(on)
                            .on_click(move |value, window, cx| {
                                session.update(cx, |s, cx| {
                                    s.moderate(
                                        ModerationAction::Role {
                                            guild,
                                            user,
                                            role: role_id,
                                            on: *value,
                                        },
                                        cx,
                                    );
                                });
                                window.refresh();
                            }),
                    )
            })
            .collect::<Vec<_>>();
        let empty = rows.is_empty().then(|| {
            div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("There are no roles you can give.")
        });
        dialog.w(px(380.)).title("Roles").child(
            div()
                .id("role-list")
                .max_h(px(420.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .children(rows)
                .children(empty),
        )
    });
}

/// Your servers you can invite people to, to send `user` an invite to.
pub fn open_invite(session: Entity<Session>, user: Snowflake, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let store = &session.read(cx).store;
        let servers = store
            .guild_order
            .iter()
            .filter_map(|id| store.guilds.get(id))
            .filter(|guild| {
                store
                    .guild_permissions(guild.id())
                    .contains(Permissions::CREATE_INSTANT_INVITE)
                    && store.member(guild.id(), user).is_none()
            })
            .map(|guild| {
                let (session, id) = (session.clone(), guild.id());
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(guild.properties.name.clone())
                    .child(
                        Button::new(SharedString::from(format!("invite-{id}")))
                            .secondary()
                            .label("Invite")
                            .on_click(move |_, window, cx| {
                                session.update(cx, |s, cx| s.invite_user(id, user, cx));
                                window.close_dialog(cx);
                            }),
                    )
            })
            .collect::<Vec<_>>();
        dialog.w(px(400.)).title("Invite to Server").child(
            div()
                .id("invite-servers")
                .max_h(px(420.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .children(servers),
        )
    });
}

/// A slider for how loud `user` plays in calls for you.
pub fn open_user_volume(
    session: Entity<Session>,
    user: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let current = AppSettings::get(cx)
        .user_volumes
        .get(&user.to_string())
        .copied()
        .unwrap_or(1.0);
    let slider = cx.new(|_| {
        SliderState::new()
            .min(0.)
            .max(200.)
            .step(1.)
            .default_value(current * 100.)
    });
    let subscription = cx.subscribe(&slider, move |_, event: &SliderEvent, cx| {
        let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
        let volume = value.start() / 100.;
        session.update(cx, |s, cx| s.set_user_volume(user, Some(volume), None, cx));
    });
    window.open_dialog(cx, move |dialog, _, cx| {
        // Lives as long as the dialog does.
        let _ = &subscription;
        let percent = slider.read(cx).value().start();
        dialog.w(px(360.)).title("User Volume").child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().child(Slider::new(&slider)))
                .child(div().w(px(48.)).text_sm().child(format!("{percent:.0}%"))),
        )
    });
}

/// The server's voice channels, to move `user` into one.
pub fn open_move(
    session: Entity<Session>,
    guild: Snowflake,
    user: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let store = &session.read(cx).store;
        let rows = store
            .channel_groups(guild)
            .iter()
            .flat_map(|group| group.channels.iter())
            .filter(|channel| channel.kind.is_voice())
            .map(|channel| {
                let (session, id) = (session.clone(), channel.id);
                Button::new(SharedString::from(format!("move-{id}")))
                    .ghost()
                    .w_full()
                    .label(channel.name.clone().unwrap_or_default())
                    .on_click(move |_, window, cx| {
                        session.update(cx, |s, cx| {
                            s.moderate_voice(guild, user, VoiceModeration::Move(Some(id)), cx);
                        });
                        window.close_dialog(cx);
                    })
            })
            .collect::<Vec<_>>();
        dialog.w(px(360.)).title("Move To").child(
            div()
                .id("move-channels")
                .max_h(px(420.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1()
                .children(rows),
        )
    });
}

/// Your servers' text channels that can take an announcement channel's
/// posts (where you may manage webhooks), to follow it into one.
pub fn open_follow(
    session: Entity<Session>,
    channel: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let store = &session.read(cx).store;
        let rows = store
            .guilds_in_order()
            .flat_map(|guild| {
                store
                    .channel_groups(guild.id())
                    .into_iter()
                    .flat_map(|group| group.channels)
                    .filter(|c| c.kind == crabcord_api::models::ChannelType::GuildText)
                    .filter(|c| {
                        store
                            .permissions_in(c.id)
                            .contains(Permissions::MANAGE_WEBHOOKS)
                    })
                    .map(move |c| (guild.properties.name.clone(), c))
            })
            .map(|(server, target)| {
                let (session, target_id) = (session.clone(), target.id);
                Button::new(SharedString::from(format!("follow-{target_id}")))
                    .ghost()
                    .w_full()
                    .label(format!(
                        "{server} — #{}",
                        target.name.clone().unwrap_or_default()
                    ))
                    .on_click(move |_, window, cx| {
                        session.update(cx, |s, cx| s.follow_channel(channel, target_id, cx));
                        window.close_dialog(cx);
                    })
            })
            .collect::<Vec<_>>();
        let empty = rows.is_empty().then(|| {
            div()
                .text_sm()
                .text_color(palette().text_muted)
                .child("None of your servers has a channel you can follow it into.")
        });
        dialog.w(px(420.)).title("Follow").child(
            div()
                .id("follow-targets")
                .max_h(px(420.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1()
                .children(rows)
                .children(empty),
        )
    });
}

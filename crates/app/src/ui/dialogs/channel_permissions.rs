//! A channel's permission overrides: for each role or member, which
//! permissions are allowed, denied, or left to their server roles.

use std::cell::Cell;
use std::rc::Rc;

use crabcord_api::models::{OverwriteKind, PermissionOverwrite};
use crabcord_api::{Permissions, Snowflake};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::theme::palette;

/// The permissions that mean something on a channel, as Discord lists them.
const CHANNEL_PERMISSIONS: [(&str, Permissions); 25] = [
    ("View Channel", Permissions::VIEW_CHANNEL),
    ("Manage Channel", Permissions::MANAGE_CHANNELS),
    ("Manage Permissions", Permissions::MANAGE_ROLES),
    ("Create Invite", Permissions::CREATE_INSTANT_INVITE),
    ("Send Messages", Permissions::SEND_MESSAGES),
    (
        "Send Messages in Threads",
        Permissions::SEND_MESSAGES_IN_THREADS,
    ),
    ("Create Public Threads", Permissions::CREATE_PUBLIC_THREADS),
    (
        "Create Private Threads",
        Permissions::CREATE_PRIVATE_THREADS,
    ),
    ("Embed Links", Permissions::EMBED_LINKS),
    ("Attach Files", Permissions::ATTACH_FILES),
    ("Add Reactions", Permissions::ADD_REACTIONS),
    ("Use External Emoji", Permissions::USE_EXTERNAL_EMOJIS),
    ("Mention Everyone", Permissions::MENTION_EVERYONE),
    ("Manage Messages", Permissions::MANAGE_MESSAGES),
    ("Manage Threads", Permissions::MANAGE_THREADS),
    ("Read Message History", Permissions::READ_MESSAGE_HISTORY),
    ("Send Voice Messages", Permissions::SEND_VOICE_MESSAGES),
    ("Create Polls", Permissions::SEND_POLLS),
    (
        "Use Application Commands",
        Permissions::USE_APPLICATION_COMMANDS,
    ),
    ("Connect", Permissions::CONNECT),
    ("Speak", Permissions::SPEAK),
    ("Video", Permissions::STREAM),
    ("Mute Members", Permissions::MUTE_MEMBERS),
    ("Deafen Members", Permissions::DEAFEN_MEMBERS),
    ("Move Members", Permissions::MOVE_MEMBERS),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Deny,
    Inherit,
    Allow,
}

fn state_of(overwrite: &PermissionOverwrite, flag: Permissions) -> State {
    if overwrite.allow.contains(flag) {
        State::Allow
    } else if overwrite.deny.contains(flag) {
        State::Deny
    } else {
        State::Inherit
    }
}

/// `overwrite` with `flag` set to `state`.
fn with_state(
    mut overwrite: PermissionOverwrite,
    flag: Permissions,
    state: State,
) -> PermissionOverwrite {
    overwrite.allow.remove(flag);
    overwrite.deny.remove(flag);
    match state {
        State::Allow => overwrite.allow.insert(flag),
        State::Deny => overwrite.deny.insert(flag),
        State::Inherit => {}
    }
    overwrite
}

pub fn open_channel_permissions(
    session: Entity<Session>,
    channel: Snowflake,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(guild) = session
        .read(cx)
        .store
        .channels
        .get(&channel)
        .and_then(|c| c.guild_id)
    else {
        return;
    };
    // @everyone's role shares the server's ID; it's selected first.
    let selected = Rc::new(Cell::new(guild));
    window.open_dialog(cx, move |dialog, _, cx| {
        let palette = palette();
        let store = &session.read(cx).store;
        let Some(current) = store.channels.get(&channel) else {
            return dialog.title("Permissions");
        };
        let roles = store.guilds.get(&guild).map(|g| &g.roles);
        let name_of = |o: &PermissionOverwrite| match o.kind {
            OverwriteKind::Role => roles
                .and_then(|r| r.get(&o.id))
                .map_or_else(|| "Role".to_owned(), |r| r.name.clone()),
            OverwriteKind::Member => store.display_name(Some(guild), o.id),
        };
        let mut overwrites = current.permission_overwrites.clone();
        if !overwrites.iter().any(|o| o.id == guild) {
            overwrites.insert(
                0,
                PermissionOverwrite {
                    id: guild,
                    ..Default::default()
                },
            );
        }
        let chosen = selected.get();
        let target = overwrites
            .iter()
            .find(|o| o.id == chosen)
            .cloned()
            .unwrap_or_default();
        let targets = overwrites.iter().map(|o| {
            let id = o.id;
            let picked = selected.clone();
            div()
                .id(ElementId::Integer(id.0))
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .truncate()
                .when(id == chosen, |s| s.bg(palette.hover))
                .hover(|s| s.bg(palette.hover))
                .child(name_of(o))
                .on_click(move |_, window, _| {
                    picked.set(id);
                    window.refresh();
                })
        });
        // Roles without an override yet, to add one for.
        let mut addable: Vec<_> = roles
            .into_iter()
            .flatten()
            .filter(|(id, _)| !overwrites.iter().any(|o| o.id == **id))
            .map(|(id, role)| (*id, role.name.as_str(), role.position))
            .collect();
        addable.sort_by_key(|(_, _, position)| std::cmp::Reverse(*position));
        let add = addable.into_iter().take(12).map(|(id, name, _)| {
            let (session, picked) = (session.clone(), selected.clone());
            div()
                .id(SharedString::from(format!("add-overwrite-{id}")))
                .px_2()
                .py_0p5()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .text_color(palette.text_muted)
                .hover(|s| s.bg(palette.hover).text_color(palette.text))
                .child(format!("+ {name}"))
                .on_click(move |_, _, cx| {
                    let overwrite = PermissionOverwrite {
                        id,
                        ..Default::default()
                    };
                    session.update(cx, |s, cx| s.set_overwrite(channel, overwrite, cx));
                    picked.set(id);
                })
        });
        let rows = CHANNEL_PERMISSIONS.iter().map(|&(label, flag)| {
            let state = state_of(&target, flag);
            let choice = |id: &'static str, text: &'static str, to: State| {
                let (session, overwrite) = (session.clone(), target.clone());
                Button::new(SharedString::from(format!("{id}-{}", flag.bits())))
                    .xsmall()
                    .label(text)
                    .map(|b| match (to == state, to) {
                        (true, State::Allow) => b.success(),
                        (true, State::Deny) => b.danger(),
                        (true, State::Inherit) => b.secondary(),
                        (false, _) => b.ghost(),
                    })
                    .on_click(move |_, _, cx| {
                        let updated = with_state(overwrite.clone(), flag, to);
                        session.update(cx, |s, cx| s.set_overwrite(channel, updated, cx));
                    })
            };
            div()
                .flex()
                .items_center()
                .justify_between()
                .py_1()
                .child(div().text_sm().child(label))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(choice("deny", "✕", State::Deny))
                        .child(choice("inherit", "/", State::Inherit))
                        .child(choice("allow", "✓", State::Allow)),
                )
        });
        let removable =
            chosen != guild && current.permission_overwrites.iter().any(|o| o.id == chosen);
        let (remove_session, reset) = (session.clone(), selected.clone());
        dialog
            .w(px(640.))
            .title(format!(
                "Permissions · #{}",
                current.name.as_deref().unwrap_or_default()
            ))
            .child(
                div()
                    .h(px(460.))
                    .flex()
                    .gap_4()
                    .child(
                        div()
                            .id("overwrite-targets")
                            .w(px(180.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .children(targets)
                            .child(
                                div()
                                    .mt_3()
                                    .text_xs()
                                    .text_color(palette.text_faint)
                                    .child("ADD A ROLE"),
                            )
                            .children(add),
                    )
                    .child(
                        div()
                            .id("overwrite-permissions")
                            .flex_1()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(rows)
                            .when(removable, |s| {
                                s.child(
                                    div().mt_3().child(
                                        Button::new("remove-overwrite")
                                            .small()
                                            .danger()
                                            .label("Remove Override")
                                            .on_click(move |_, _, cx| {
                                                remove_session.update(cx, |s, cx| {
                                                    s.delete_overwrite(channel, chosen, cx);
                                                });
                                                reset.set(guild);
                                            }),
                                    ),
                                )
                            }),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::{State, state_of, with_state};
    use crabcord_api::Permissions;
    use crabcord_api::models::PermissionOverwrite;

    #[test]
    fn each_permission_is_allowed_denied_or_left_alone() {
        let start = PermissionOverwrite {
            deny: Permissions::SEND_MESSAGES,
            ..Default::default()
        };
        let allowed = with_state(start, Permissions::SEND_MESSAGES, State::Allow);
        let cleared = with_state(allowed.clone(), Permissions::SEND_MESSAGES, State::Inherit);
        assert_eq!(
            [
                state_of(&allowed, Permissions::SEND_MESSAGES),
                state_of(&cleared, Permissions::SEND_MESSAGES),
            ],
            [State::Allow, State::Inherit]
        );
    }
}

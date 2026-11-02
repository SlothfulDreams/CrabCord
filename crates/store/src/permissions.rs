//! Discord's permission resolution: guild base permissions from roles, then
//! channel overwrites (@everyone, roles, member), then implicit denials.

use std::collections::HashMap;

use chrono::Utc;
use crabcord_api::models::{Channel, Member, OverwriteKind, Role};
use crabcord_api::{Permissions, Snowflake};

pub fn base_permissions(
    guild_id: Snowflake,
    owner_id: Snowflake,
    roles: &HashMap<Snowflake, Role>,
    user_id: Snowflake,
    member: Option<&Member>,
) -> Permissions {
    if user_id == owner_id {
        return Permissions::all();
    }
    // The @everyone role shares the guild's ID.
    let mut permissions = roles
        .get(&guild_id)
        .map(|role| role.permissions)
        .unwrap_or_default();
    if let Some(member) = member {
        for role in &member.roles {
            if let Some(role) = roles.get(role) {
                permissions |= role.permissions;
            }
        }
    }
    if permissions.contains(Permissions::ADMINISTRATOR) {
        return Permissions::all();
    }
    permissions
}

/// Permissions in `channel`. For a thread, pass its parent and `thread`.
pub fn channel_permissions(
    base: Permissions,
    guild_id: Snowflake,
    channel: &Channel,
    user_id: Snowflake,
    member: Option<&Member>,
    thread: bool,
) -> Permissions {
    if base.contains(Permissions::ADMINISTRATOR) {
        return Permissions::all();
    }
    let mut permissions = base;
    let overwrites = &channel.permission_overwrites;

    if let Some(everyone) = overwrites.iter().find(|o| o.id == guild_id) {
        permissions &= !everyone.deny;
        permissions |= everyone.allow;
    }

    let member_roles: &[Snowflake] = member.map_or(&[], |m| &m.roles);
    let mut allow = Permissions::empty();
    let mut deny = Permissions::empty();
    for overwrite in overwrites {
        if overwrite.kind == OverwriteKind::Role && member_roles.contains(&overwrite.id) {
            allow |= overwrite.allow;
            deny |= overwrite.deny;
        }
    }
    permissions &= !deny;
    permissions |= allow;

    if let Some(own) = overwrites
        .iter()
        .find(|o| o.kind == OverwriteKind::Member && o.id == user_id)
    {
        permissions &= !own.deny;
        permissions |= own.allow;
    }

    apply_implicit(permissions, member, thread)
}

/// Rules the server enforces on top of overwrites.
fn apply_implicit(
    mut permissions: Permissions,
    member: Option<&Member>,
    thread: bool,
) -> Permissions {
    // Timed-out members can only read.
    let timed_out = member
        .and_then(|m| m.communication_disabled_until)
        .is_some_and(|until| until > Utc::now());
    if timed_out {
        permissions &= Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
    }
    if !permissions.contains(Permissions::VIEW_CHANNEL) {
        return Permissions::empty();
    }
    // In a thread, posting is governed by its own permission.
    if thread {
        let allowed = permissions.contains(Permissions::SEND_MESSAGES_IN_THREADS);
        permissions.set(Permissions::SEND_MESSAGES, allowed);
    }
    if !permissions.contains(Permissions::SEND_MESSAGES) {
        permissions &= !(Permissions::SEND_TTS_MESSAGES
            | Permissions::MENTION_EVERYONE
            | Permissions::EMBED_LINKS
            | Permissions::ATTACH_FILES);
    }
    permissions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crabcord_api::models::PermissionOverwrite;

    fn role(id: u64, permissions: Permissions) -> (Snowflake, Role) {
        (
            Snowflake(id),
            Role {
                id: Snowflake(id),
                permissions,
                ..Default::default()
            },
        )
    }

    #[test]
    fn overwrites_apply_in_order() {
        let guild = Snowflake(1);
        let me = Snowflake(100);
        let roles: HashMap<_, _> = [
            role(1, Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
            role(2, Permissions::empty()),
        ]
        .into();
        let member = Member {
            roles: vec![Snowflake(2)],
            ..Default::default()
        };
        let base = base_permissions(guild, Snowflake(999), &roles, me, Some(&member));
        assert!(base.contains(Permissions::SEND_MESSAGES));

        let channel = Channel {
            permission_overwrites: vec![
                PermissionOverwrite {
                    id: guild,
                    kind: OverwriteKind::Role,
                    allow: Permissions::empty(),
                    deny: Permissions::VIEW_CHANNEL,
                },
                PermissionOverwrite {
                    id: Snowflake(2),
                    kind: OverwriteKind::Role,
                    allow: Permissions::VIEW_CHANNEL,
                    deny: Permissions::SEND_MESSAGES,
                },
            ],
            ..Default::default()
        };
        let perms = channel_permissions(base, guild, &channel, me, Some(&member), false);
        assert!(perms.contains(Permissions::VIEW_CHANNEL));
        assert!(!perms.contains(Permissions::SEND_MESSAGES));

        let outsider = channel_permissions(base, guild, &channel, me, None, false);
        assert!(outsider.is_empty());
    }

    #[test]
    fn thread_posters_keep_mentions() {
        let guild = Snowflake(1);
        let me = Snowflake(100);
        let roles: HashMap<_, _> = [role(
            1,
            Permissions::VIEW_CHANNEL
                | Permissions::SEND_MESSAGES_IN_THREADS
                | Permissions::MENTION_EVERYONE,
        )]
        .into();
        let base = base_permissions(guild, Snowflake(999), &roles, me, None);
        let parent = Channel::default();
        let perms = channel_permissions(base, guild, &parent, me, None, true);
        assert!(perms.contains(Permissions::SEND_MESSAGES | Permissions::MENTION_EVERYONE));
        let perms = channel_permissions(base, guild, &parent, me, None, false);
        assert!(!perms.intersects(Permissions::SEND_MESSAGES | Permissions::MENTION_EVERYONE));
    }

    #[test]
    fn owner_and_admin_get_everything() {
        let roles: HashMap<_, _> = [
            role(1, Permissions::empty()),
            role(5, Permissions::ADMINISTRATOR),
        ]
        .into();
        let owner = base_permissions(Snowflake(1), Snowflake(7), &roles, Snowflake(7), None);
        assert_eq!(owner, Permissions::all());
        let admin = Member {
            roles: vec![Snowflake(5)],
            ..Default::default()
        };
        let perms = base_permissions(
            Snowflake(1),
            Snowflake(7),
            &roles,
            Snowflake(8),
            Some(&admin),
        );
        assert_eq!(perms, Permissions::all());
    }
}

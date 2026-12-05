//! Reading the store: people and their names, channels and what you may do
//! in them, and who's where.

use super::{Guild, MessageCache, Store, TYPING_TIMEOUT_SECS};
use chrono::Utc;
use crabcord_api::models::*;
use crabcord_api::{Permissions, Snowflake};

impl Store {
    pub fn user(&self, id: Snowflake) -> Option<&User> {
        self.users.get(&id)
    }

    pub fn member(&self, guild: Snowflake, user: Snowflake) -> Option<&Member> {
        self.guilds.get(&guild)?.members.get(&user)
    }

    /// The owner Discord crowns in `guild`'s member list. Discord leaves the
    /// crown off when a role shown apart has Administrator, as the owner is
    /// no longer the one in charge to look at.
    pub fn crowned_owner(&self, guild: Snowflake) -> Option<Snowflake> {
        let guild = self.guilds.get(&guild)?;
        let hoisted_admin = guild.roles.values().any(|r| {
            r.hoist
                && r.permissions
                    .contains(crabcord_api::Permissions::ADMINISTRATOR)
        });
        (!hoisted_admin).then_some(guild.properties.owner_id)
    }

    pub fn status(&self, user: Snowflake) -> Status {
        self.presences
            .get(&user)
            .map_or(Status::Offline, |p| p.status)
    }

    /// Nickname, then global name, then username.
    pub fn display_name(&self, guild: Option<Snowflake>, user: Snowflake) -> String {
        if let Some(nick) = guild
            .and_then(|g| self.member(g, user))
            .and_then(|m| m.nick.clone())
        {
            return nick;
        }
        if let Some(friend_nick) = self
            .relationships
            .get(&user)
            .and_then(|r| r.nickname.clone())
        {
            return friend_nick;
        }
        self.user(user).map_or_else(
            || "Unknown User".to_owned(),
            |u| u.display_name().to_owned(),
        )
    }

    /// The name shown for a message's author. Webhooks name each message
    /// themselves; everyone else gets their nickname in the message's server.
    pub fn author_name(&self, message: &Message) -> String {
        if message.webhook_id.is_some() {
            return message.author.display_name().to_owned();
        }
        let guild = message.guild_id.or_else(|| {
            self.channels
                .get(&message.channel_id)
                .and_then(|c| c.guild_id)
        });
        self.display_name(guild, message.author.id)
    }

    /// The colour of a member's highest coloured role.
    pub fn member_color(&self, guild: Snowflake, user: Snowflake) -> Option<u32> {
        let guild = self.guilds.get(&guild)?;
        let member = guild.members.get(&user)?;
        member
            .roles
            .iter()
            .filter_map(|id| guild.roles.get(id))
            .filter(|role| role.primary_color().is_some())
            .max_by_key(|role| (role.position, std::cmp::Reverse(role.id)))
            .and_then(Role::primary_color)
    }

    pub fn guilds_in_order(&self) -> impl Iterator<Item = &Guild> {
        self.guild_order.iter().filter_map(|id| self.guilds.get(id))
    }

    /// The name for a DM or group DM.
    pub fn private_channel_name(&self, channel: &Channel) -> String {
        if let Some(name) = channel.name.as_deref().filter(|n| !n.is_empty()) {
            return name.to_owned();
        }
        let names: Vec<String> = channel
            .recipient_ids
            .iter()
            .map(|id| self.display_name(None, *id))
            .collect();
        if names.is_empty() {
            "Unnamed".to_owned()
        } else {
            names.join(", ")
        }
    }

    /// Your server-wide permissions from your roles, before any channel's
    /// overwrites: what Server Settings pages go by.
    pub fn guild_permissions(&self, guild_id: Snowflake) -> Permissions {
        let Some(guild) = self.guilds.get(&guild_id) else {
            return Permissions::empty();
        };
        let me = self.my_id();
        super::permissions::base_permissions(
            guild_id,
            guild.properties.owner_id,
            &guild.roles,
            me,
            guild.members.get(&me),
        )
    }

    pub fn permissions_in(&self, channel_id: Snowflake) -> Permissions {
        let Some(channel) = self.channels.get(&channel_id) else {
            return Permissions::empty();
        };
        let Some(guild_id) = channel.guild_id else {
            // DMs: everyone can talk and pin, nobody moderates the other
            // side's messages, and Discord's own system DM is read-only.
            let mut permissions = Permissions::all()
                & !(Permissions::MENTION_EVERYONE | Permissions::MANAGE_MESSAGES);
            let from_system = channel
                .recipient_ids
                .iter()
                .any(|id| self.user(*id).is_some_and(|u| u.system));
            if from_system {
                permissions.remove(Permissions::SEND_MESSAGES | Permissions::ADD_REACTIONS);
            }
            return permissions;
        };
        let thread = channel.kind.is_thread();
        // Threads inherit permissions from their parent channel.
        let source = if thread {
            channel
                .parent_id
                .and_then(|parent| self.channels.get(&parent))
                .unwrap_or(channel)
        } else {
            channel
        };
        let Some(guild) = self.guilds.get(&guild_id) else {
            return Permissions::empty();
        };
        let me = self.my_id();
        let member = guild.members.get(&me);
        let base = super::permissions::base_permissions(
            guild_id,
            guild.properties.owner_id,
            &guild.roles,
            me,
            member,
        );
        super::permissions::channel_permissions(base, guild_id, source, me, member, thread)
    }

    pub fn can_view(&self, channel: Snowflake) -> bool {
        self.permissions_in(channel)
            .contains(Permissions::VIEW_CHANNEL)
    }

    /// A guild's channels grouped under their categories, sorted the way
    /// Discord shows them and filtered to those the user can see.
    pub fn channel_groups(&self, guild_id: Snowflake) -> Vec<ChannelGroup<'_>> {
        let Some(guild) = self.guilds.get(&guild_id) else {
            return Vec::new();
        };
        let mut channels: Vec<&Channel> = guild
            .channels
            .iter()
            .filter_map(|id| self.channels.get(id))
            .collect();
        channels.sort_by_key(|c| (c.kind.is_voice(), c.position, c.id));

        let mut categories: Vec<&Channel> = channels
            .iter()
            .copied()
            .filter(|c| c.kind == ChannelType::GuildCategory)
            .collect();
        categories.sort_by_key(|c| (c.position, c.id));

        let visible = |c: &&Channel| c.kind != ChannelType::GuildCategory && self.can_view(c.id);
        let mut groups = vec![ChannelGroup {
            category: None,
            channels: channels
                .iter()
                .copied()
                .filter(|c| c.parent_id.is_none())
                .filter(visible)
                .collect(),
        }];
        for category in categories {
            let children: Vec<&Channel> = channels
                .iter()
                .copied()
                .filter(|c| c.parent_id == Some(category.id))
                .filter(visible)
                .collect();
            // Empty categories are only shown to those who can manage them.
            if !children.is_empty()
                || self
                    .permissions_in(category.id)
                    .contains(Permissions::MANAGE_CHANNELS)
            {
                groups.push(ChannelGroup {
                    category: Some(category),
                    channels: children,
                });
            }
        }
        groups
    }

    /// Everywhere a message can be sent: DMs and group DMs, most recent
    /// first, then each server's text channels you may post in, in the
    /// order Discord lists them.
    pub fn send_targets(&self) -> Vec<&Channel> {
        let private = self
            .private_channels
            .iter()
            .filter_map(|id| self.channels.get(id));
        let guild = self.guilds_in_order().flat_map(|guild| {
            self.channel_groups(guild.properties.id)
                .into_iter()
                .flat_map(|group| group.channels)
                .filter(|c| {
                    matches!(
                        c.kind,
                        ChannelType::GuildText | ChannelType::GuildAnnouncement
                    ) && self
                        .permissions_in(c.id)
                        .contains(Permissions::SEND_MESSAGES)
                })
        });
        private.chain(guild).collect()
    }

    /// Active, unarchived threads under a channel.
    pub fn threads_of(&self, channel: Snowflake) -> Vec<&Channel> {
        let Some(guild) = self
            .channels
            .get(&channel)
            .and_then(|c| c.guild_id)
            .and_then(|g| self.guilds.get(&g))
        else {
            return Vec::new();
        };
        let mut threads: Vec<&Channel> = guild
            .threads
            .iter()
            .filter_map(|id| self.channels.get(id))
            .filter(|t| t.parent_id == Some(channel))
            .filter(|t| !t.thread_metadata.as_ref().is_some_and(|m| m.archived))
            .filter(|t| t.member.is_some())
            .collect();
        threads.sort_by_key(|t| std::cmp::Reverse(t.last_message_id.unwrap_or(t.id)));
        threads
    }

    pub fn is_blocked(&self, user: Snowflake) -> bool {
        self.relationships
            .get(&user)
            .is_some_and(|r| r.kind == RelationshipType::Blocked)
    }

    /// Users currently typing in a channel (stale entries are skipped).
    pub fn typing_users(&self, channel: Snowflake) -> Vec<Snowflake> {
        let now = Utc::now();
        self.typing.get(&channel).map_or_default(|typers| {
            typers
                .iter()
                .filter(|(_, started)| (now - *started).num_seconds() < TYPING_TIMEOUT_SECS)
                .map(|(user, _)| *user)
                .collect()
        })
    }

    pub fn friends(&self) -> impl Iterator<Item = &Relationship> {
        self.relationships
            .values()
            .filter(|r| r.kind == RelationshipType::Friend)
    }

    pub fn messages(&self, channel: Snowflake) -> Option<&MessageCache> {
        self.messages.get(&channel)
    }

    /// Voice states for a voice channel.
    pub fn voice_members(&self, channel: Snowflake) -> Vec<&VoiceState> {
        let guild = self.channels.get(&channel).and_then(|c| c.guild_id);
        let states = match guild.and_then(|g| self.guilds.get(&g)) {
            Some(guild) => &guild.voice_states,
            None => &self.private_voice_states,
        };
        states
            .values()
            .filter(|s| s.channel_id == Some(channel))
            .collect()
    }
}

/// A category and the channels under it, for the sidebar.
#[derive(Debug)]
pub struct ChannelGroup<'a> {
    pub category: Option<&'a Channel>,
    pub channels: Vec<&'a Channel>,
}

//! What's unread, what mentions you, and what's muted or should notify.

use super::Store;
use chrono::Utc;
use crabcord_api::Snowflake;
use crabcord_api::models::*;

impl Store {
    /// Whether a new message should raise a desktop notification, following
    /// the user's mute, notification level and status settings.
    pub fn should_notify(&self, message: &Message) -> bool {
        let me = self.my_id();
        if message.author.id == me || message.flags & Message::FLAG_SUPPRESS_NOTIFICATIONS != 0 {
            return false;
        }
        let status = self.settings.status.as_deref().unwrap_or("online");
        if status == "dnd" {
            return false;
        }
        if self.is_blocked(message.author.id) {
            return false;
        }
        let Some(channel) = self.channels.get(&message.channel_id) else {
            return false;
        };
        if self.is_channel_muted(channel) {
            return false;
        }
        let muted = match channel.guild_id {
            Some(guild_id) => self.is_guild_muted(guild_id),
            // DMs and group DMs, muted together.
            None => self.is_dm_muted(),
        };
        if muted {
            return false;
        }
        let level = self.notification_level(channel);
        match level {
            NotificationLevel::AllMessages => true,
            NotificationLevel::OnlyMentions => self.mentions_me(message),
            _ => false,
        }
    }

    fn is_dm_muted(&self) -> bool {
        self.guild_settings_muted(None)
    }

    /// Whether the user muted a guild as a whole (`None` for DMs).
    fn guild_settings_muted(&self, guild: Option<Snowflake>) -> bool {
        self.guild_settings
            .get(&guild)
            .is_some_and(|s| is_mute_active(s.muted, s.mute_config.as_ref()))
    }

    /// The effective level: channel, then category, then guild override,
    /// then the guild's default.
    pub fn notification_level(&self, channel: &Channel) -> NotificationLevel {
        let settings = self.guild_settings.get(&channel.guild_id);
        let override_for = |id: Snowflake| {
            settings
                .and_then(|s| s.channel_overrides.iter().find(|o| o.channel_id == id))
                .map(|o| o.message_notifications)
                .filter(|level| *level != NotificationLevel::Inherit)
        };
        override_for(channel.id)
            .or_else(|| channel.parent_id.and_then(override_for))
            .or_else(|| {
                settings
                    .map(|s| s.message_notifications)
                    .filter(|level| *level != NotificationLevel::Inherit)
            })
            .unwrap_or_else(|| {
                let default = channel
                    .guild_id
                    .and_then(|g| self.guilds.get(&g))
                    .map_or(0, |g| g.properties.default_message_notifications);
                NotificationLevel::from(default)
            })
    }

    pub(super) fn mentions_me(&self, message: &Message) -> bool {
        let me = self.my_id();
        if message.mentions_user(me) {
            return true;
        }
        let is_dm = self
            .channels
            .get(&message.channel_id)
            .is_some_and(|c| c.kind.is_private());
        if is_dm {
            return true;
        }
        let Some(guild_id) = message.guild_id else {
            return false;
        };
        let settings = self.guild_settings.get(&Some(guild_id));
        if message.mention_everyone && !settings.is_some_and(|s| s.suppress_everyone) {
            return true;
        }
        let suppress_roles = settings.is_some_and(|s| s.suppress_roles);
        !suppress_roles
            && self
                .guilds
                .get(&guild_id)
                .and_then(|g| g.members.get(&me))
                .is_some_and(|m| message.mention_roles.iter().any(|r| m.roles.contains(r)))
    }

    /// The read state for a channel, created empty if we have none yet.
    pub(super) fn read_state_mut(&mut self, channel: Snowflake) -> &mut ReadState {
        self.read_states
            .entry(channel)
            .or_insert_with(|| ReadState {
                id: channel,
                ..Default::default()
            })
    }

    pub fn is_unread(&self, channel_id: Snowflake) -> bool {
        let Some(channel) = self.channels.get(&channel_id) else {
            return false;
        };
        let Some(last) = channel.last_message_id else {
            return false;
        };
        match self
            .read_states
            .get(&channel_id)
            .and_then(|s| s.last_message_id)
        {
            Some(read) => last > read,
            // Channels we never opened: unread only if the message is newer
            // than when we joined.
            None => channel
                .guild_id
                .and_then(|g| self.guilds.get(&g))
                .and_then(|g| g.joined_at)
                .is_some_and(|joined| last.created_at() > joined),
        }
    }

    /// Mentions waiting everywhere, DMs included: the app's badge.
    pub fn total_mentions(&self) -> u32 {
        self.read_states
            .iter()
            .filter(|(id, _)| self.channels.contains_key(id))
            .map(|(_, state)| state.mention_count)
            .sum()
    }

    pub fn mention_count(&self, channel: Snowflake) -> u32 {
        self.read_states
            .get(&channel)
            .map_or(0, |s| s.mention_count)
    }

    pub fn is_channel_muted(&self, channel: &Channel) -> bool {
        let Some(settings) = self.guild_settings.get(&channel.guild_id) else {
            return false;
        };
        let muted = |id: Snowflake| {
            settings
                .channel_overrides
                .iter()
                .any(|o| o.channel_id == id && is_mute_active(o.muted, o.mute_config.as_ref()))
        };
        muted(channel.id) || channel.parent_id.is_some_and(muted)
    }

    pub fn is_guild_muted(&self, guild: Snowflake) -> bool {
        self.guild_settings_muted(Some(guild))
    }

    pub fn guild_unread(&self, guild_id: Snowflake) -> bool {
        let Some(guild) = self.guilds.get(&guild_id) else {
            return false;
        };
        guild.channels.iter().any(|id| {
            self.channels.get(id).is_some_and(|c| {
                c.kind.is_text_based()
                    && !c.kind.is_voice()
                    && !self.is_channel_muted(c)
                    && self.is_unread(c.id)
                    && self.can_view(c.id)
            })
        })
    }

    pub fn guild_mentions(&self, guild_id: Snowflake) -> u32 {
        let Some(guild) = self.guilds.get(&guild_id) else {
            return 0;
        };
        guild
            .channels
            .iter()
            .chain(&guild.threads)
            .map(|id| self.mention_count(*id))
            .sum()
    }

    /// Records that we read a channel up to its latest message.
    pub fn mark_read(&mut self, channel: Snowflake) -> Option<Snowflake> {
        let last = self.channels.get(&channel)?.last_message_id?;
        let state = self.read_state_mut(channel);
        if state.last_message_id == Some(last) && state.mention_count == 0 {
            return None;
        }
        state.last_message_id = Some(last);
        state.mention_count = 0;
        Some(last)
    }
}

fn is_mute_active(muted: bool, config: Option<&MuteConfig>) -> bool {
    muted
        && config
            .and_then(|c| c.end_time)
            .is_none_or(|end| end > Utc::now())
}

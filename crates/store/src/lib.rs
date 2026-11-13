//! Client-side cache of Discord state, fed by the gateway.
//!
//! The store is plain data with no UI dependencies: the app feeds it gateway
//! events through [`Store::apply`] and REST results through the message cache
//! helpers, then reads from it while rendering.

mod messages;
mod permissions;

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use crabcord_api::models::*;
use crabcord_api::proto::{GuildFolder, UserSettings};
use crabcord_api::{Permissions, Snowflake};
use crabcord_gateway::{Event, Ready, ReadySupplemental};

pub use messages::{MAX_CACHED, MessageCache, PendingMessage};

/// How long a TYPING_START stays valid.
pub const TYPING_TIMEOUT_SECS: i64 = 10;

#[derive(Debug, Default)]
pub struct Guild {
    pub properties: GuildProperties,
    pub unavailable: bool,
    pub joined_at: Option<DateTime<Utc>>,
    pub member_count: u32,
    pub premium_subscription_count: u32,
    pub roles: HashMap<Snowflake, Role>,
    pub emojis: Vec<Emoji>,
    pub stickers: Vec<Sticker>,
    /// IDs of channels (not threads) in this guild.
    pub channels: Vec<Snowflake>,
    /// Active threads the user can see.
    pub threads: Vec<Snowflake>,
    pub members: HashMap<Snowflake, Member>,
    pub voice_states: HashMap<Snowflake, VoiceState>,
    /// How many events are scheduled or under way, as last heard.
    pub events: usize,
}

impl Guild {
    pub fn id(&self) -> Snowflake {
        self.properties.id
    }

    /// Roles from highest to lowest.
    pub fn sorted_roles(&self) -> Vec<&Role> {
        let mut roles: Vec<_> = self.roles.values().collect();
        roles.sort_by(|a, b| b.position.cmp(&a.position).then(a.id.cmp(&b.id)));
        roles
    }
}

/// A category and the channels under it, for the sidebar.
#[derive(Debug)]
pub struct ChannelGroup<'a> {
    pub category: Option<&'a Channel>,
    pub channels: Vec<&'a Channel>,
}

/// What an event touched, so the UI can decide what to refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Ready,
    Guilds,
    Guild(Snowflake),
    Channels(Option<Snowflake>),
    Messages(Snowflake),
    ReadState(Snowflake),
    Typing(Snowflake),
    Members(Snowflake),
    MemberList(Snowflake),
    Presences,
    Relationships,
    User,
    VoiceStates(Option<Snowflake>),
    None,
}

/// How many recently opened channels keep their message history in memory.
pub const MAX_CACHED_CHANNELS: usize = 20;

#[derive(Debug, Default)]
pub struct Store {
    pub me: Option<CurrentUser>,
    pub session_id: Option<String>,
    /// Servers being previewed rather than joined; it ends with the
    /// gateway session.
    pub previewing: HashSet<Snowflake>,
    pub users: HashMap<Snowflake, User>,
    /// DM calls and whom each is ringing, by channel.
    pub ringing: HashMap<Snowflake, Vec<Snowflake>>,
    /// Messages you've saved for later, as far as known: those in the
    /// saved list once loaded, and any saved or unsaved since.
    pub saved_messages: HashSet<Snowflake>,
    /// Your notes on users, as fetched; empty when there isn't one.
    pub user_notes: HashMap<Snowflake, String>,
    pub guilds: HashMap<Snowflake, Guild>,
    /// Guild display order.
    pub guild_order: Vec<Snowflake>,
    pub channels: HashMap<Snowflake, Channel>,
    pub private_channels: Vec<Snowflake>,
    pub relationships: HashMap<Snowflake, Relationship>,
    pub presences: HashMap<Snowflake, Presence>,
    pub read_states: HashMap<Snowflake, ReadState>,
    /// Keyed by guild; `None` holds the DM settings.
    pub guild_settings: HashMap<Option<Snowflake>, UserGuildSettings>,
    pub messages: HashMap<Snowflake, MessageCache>,
    /// Channels by when they were last opened, most recent first; only the
    /// first [`MAX_CACHED_CHANNELS`] keep their history.
    recent_channels: std::collections::VecDeque<Snowflake>,
    /// Channel → (user, started at).
    pub typing: HashMap<Snowflake, Vec<(Snowflake, DateTime<Utc>)>>,
    /// Voice states for DM calls, keyed by user.
    pub private_voice_states: HashMap<Snowflake, VoiceState>,
    /// Activities going on, by channel.
    pub activities: HashMap<Snowflake, Vec<EmbeddedActivity>>,
    /// Apps' names, for showing their activities.
    pub app_names: HashMap<Snowflake, String>,
    /// Live stages, by stage channel.
    pub stage_instances: HashMap<Snowflake, StageInstance>,
    pub settings: UserSettings,
    /// The member sidebar of the channel last subscribed to in each guild.
    pub member_lists: HashMap<Snowflake, MemberList>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailEntry {
    Guild(Snowflake),
    Folder {
        id: i64,
        name: Option<String>,
        color: Option<u32>,
        guilds: Vec<Snowflake>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberListEntry {
    Group { id: String, count: u32 },
    Member(Snowflake),
}

#[derive(Debug, Default)]
pub struct MemberList {
    pub id: String,
    pub member_count: u32,
    pub online_count: u32,
    /// Sparse: unsynced positions are `None`.
    pub entries: Vec<Option<MemberListEntry>>,
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn my_id(&self) -> Snowflake {
        self.me.as_ref().map(|me| me.user.id).unwrap_or_default()
    }

    pub fn apply(&mut self, event: Event) -> Change {
        match event {
            Event::Ready(ready) => {
                self.load_ready(*ready);
                Change::Ready
            }
            Event::ReadySupplemental(supplemental) => {
                self.load_supplemental(*supplemental);
                Change::Ready
            }
            Event::Resumed => Change::None,
            Event::GuildCreate(guild) => {
                let id = guild.id;
                self.insert_guild(*guild, Vec::new());
                if !self.guild_order.contains(&id) {
                    self.guild_order.insert(0, id);
                }
                Change::Guilds
            }
            Event::GuildUpdate(properties) => {
                let id = properties.id;
                if let Some(guild) = self.guilds.get_mut(&id) {
                    guild.properties = *properties;
                }
                Change::Guild(id)
            }
            Event::GuildDelete(delete) => {
                if delete.unavailable {
                    if let Some(guild) = self.guilds.get_mut(&delete.id) {
                        guild.unavailable = true;
                    }
                } else if let Some(guild) = self.guilds.remove(&delete.id) {
                    self.previewing.remove(&delete.id);
                    for channel in guild.channels.iter().chain(&guild.threads) {
                        self.channels.remove(channel);
                        self.messages.remove(channel);
                    }
                    self.guild_order.retain(|id| *id != delete.id);
                }
                Change::Guilds
            }
            Event::GuildRoleCreate(event) | Event::GuildRoleUpdate(event) => {
                if let Some(guild) = self.guilds.get_mut(&event.guild_id) {
                    guild.roles.insert(event.role.id, event.role);
                }
                Change::Guild(event.guild_id)
            }
            Event::GuildRoleDelete(event) => {
                if let Some(guild) = self.guilds.get_mut(&event.guild_id) {
                    guild.roles.remove(&event.role_id);
                }
                Change::Guild(event.guild_id)
            }
            Event::GuildMemberAdd(member) | Event::GuildMemberUpdate(member) => {
                let Some(guild_id) = member.guild_id else {
                    return Change::None;
                };
                self.insert_member(guild_id, *member);
                Change::Members(guild_id)
            }
            Event::GuildMemberRemove(event) => {
                if let Some(guild) = self.guilds.get_mut(&event.guild_id) {
                    guild.members.remove(&event.user.id);
                }
                Change::Members(event.guild_id)
            }
            Event::GuildMembersChunk(chunk) => {
                for member in chunk.members {
                    self.insert_member(chunk.guild_id, member);
                }
                for presence in chunk.presences {
                    self.insert_presence(presence);
                }
                Change::Members(chunk.guild_id)
            }
            Event::GuildMemberListUpdate(update) => {
                let guild_id = update.guild_id;
                self.apply_member_list(*update);
                Change::MemberList(guild_id)
            }
            Event::GuildEmojisUpdate(event) => {
                if let Some(guild) = self.guilds.get_mut(&event.guild_id) {
                    guild.emojis = event.emojis;
                }
                Change::Guild(event.guild_id)
            }
            Event::ChannelCreate(channel)
            | Event::ChannelUpdate(channel)
            | Event::ThreadCreate(channel)
            | Event::ThreadUpdate(channel) => {
                let guild = channel.guild_id;
                self.insert_channel(*channel);
                Change::Channels(guild)
            }
            Event::ChannelDelete(channel) | Event::ThreadDelete(channel) => {
                self.remove_channel(channel.id);
                Change::Channels(channel.guild_id)
            }
            Event::ThreadListSync(sync) => {
                for thread in sync.threads {
                    self.insert_channel(thread);
                }
                Change::Channels(Some(sync.guild_id))
            }
            Event::ChannelPinsUpdate(event) => {
                if let Some(channel) = self.channels.get_mut(&event.channel_id) {
                    channel.last_pin_timestamp = event.last_pin_timestamp;
                }
                Change::Channels(event.guild_id)
            }
            Event::ChannelUnreadUpdate(event) => {
                for update in event.channel_unread_updates {
                    self.set_last_message(update.id, update.last_message_id);
                }
                Change::Channels(Some(event.guild_id))
            }
            Event::PassiveUpdateV2(update) => {
                for unread in update.updated_channels {
                    self.set_last_message(unread.id, unread.last_message_id);
                }
                for member in update.updated_members {
                    self.insert_member(update.guild_id, member);
                }
                if let Some(guild) = self.guilds.get_mut(&update.guild_id) {
                    for user in update.removed_voice_states {
                        guild.voice_states.remove(&user);
                    }
                    for state in update.updated_voice_states {
                        guild.voice_states.insert(state.user_id, state);
                    }
                }
                Change::Channels(Some(update.guild_id))
            }
            Event::MessageCreate(message) => self.on_message_create(*message),
            Event::MessageUpdate(update) => {
                let channel = update.channel_id;
                if let Some(cache) = self.messages.get_mut(&channel) {
                    cache.update(&update);
                }
                Change::Messages(channel)
            }
            Event::MessageDelete(event) => {
                if let Some(cache) = self.messages.get_mut(&event.channel_id) {
                    cache.remove(event.id);
                }
                Change::Messages(event.channel_id)
            }
            Event::MessageDeleteBulk(event) => {
                if let Some(cache) = self.messages.get_mut(&event.channel_id) {
                    for id in event.ids {
                        cache.remove(id);
                    }
                }
                Change::Messages(event.channel_id)
            }
            Event::MessageAck(ack) => {
                let state = self.read_state_mut(ack.channel_id);
                state.last_message_id = Some(ack.message_id);
                state.mention_count = ack.mention_count.unwrap_or(0);
                Change::ReadState(ack.channel_id)
            }
            Event::ReactionAdd(event) => {
                let me = event.user_id == self.my_id();
                if let Some(cache) = self.messages.get_mut(&event.channel_id) {
                    cache.add_reaction(event.message_id, &event.emoji, me, event.burst);
                }
                Change::Messages(event.channel_id)
            }
            Event::PollVoteAdd(event) => self.on_poll_vote(&event, 1),
            Event::StageInstanceCreate(stage) | Event::StageInstanceUpdate(stage) => {
                let guild = stage.guild_id;
                self.stage_instances.insert(stage.channel_id, stage);
                Change::Guild(guild)
            }
            Event::EmbeddedActivityUpdate(activity) => {
                // Activities show under voice channels in the channel list.
                let change = Change::Channels(activity.location.guild_id);
                self.set_activity(activity);
                change
            }
            Event::StageInstanceDelete(stage) => {
                self.stage_instances.remove(&stage.channel_id);
                Change::Guild(stage.guild_id)
            }
            Event::PollVoteRemove(event) => self.on_poll_vote(&event, -1),
            Event::ReactionAddMany(event) => {
                let my_id = self.my_id();
                if let Some(cache) = self.messages.get_mut(&event.channel_id) {
                    for reaction in event.reactions {
                        for user in reaction.users {
                            cache.add_reaction(
                                event.message_id,
                                &reaction.emoji,
                                user == my_id,
                                false,
                            );
                        }
                    }
                }
                Change::Messages(event.channel_id)
            }
            Event::ReactionRemove(event) => {
                let me = event.user_id == self.my_id();
                if let Some(cache) = self.messages.get_mut(&event.channel_id) {
                    cache.remove_reaction(event.message_id, &event.emoji, me, event.burst);
                }
                Change::Messages(event.channel_id)
            }
            Event::ReactionRemoveAll(event) | Event::ReactionRemoveEmoji(event) => {
                if let Some(cache) = self.messages.get_mut(&event.channel_id) {
                    cache.clear_reactions(event.message_id, event.emoji.as_ref());
                }
                Change::Messages(event.channel_id)
            }
            Event::TypingStart(event) => {
                if event.user_id == self.my_id() {
                    return Change::None;
                }
                if let (Some(guild), Some(member)) = (event.guild_id, event.member) {
                    self.insert_member(guild, member);
                }
                let started =
                    DateTime::from_timestamp(event.timestamp as i64, 0).unwrap_or_else(Utc::now);
                let typers = self.typing.entry(event.channel_id).or_default();
                typers.retain(|(user, _)| *user != event.user_id);
                typers.push((event.user_id, started));
                Change::Typing(event.channel_id)
            }
            Event::PresenceUpdate(presence) => {
                self.insert_presence(*presence);
                Change::Presences
            }
            Event::RelationshipAdd(relationship) | Event::RelationshipUpdate(relationship) => {
                self.insert_relationship(*relationship);
                Change::Relationships
            }
            Event::RelationshipRemove(event) => {
                self.relationships.remove(&event.id);
                Change::Relationships
            }
            Event::UserUpdate(user) => {
                self.users.insert(user.user.id, user.user.clone());
                self.me = Some(*user);
                Change::User
            }
            Event::CallCreate(call) | Event::CallUpdate(call) => {
                self.ringing.insert(call.channel_id, call.ringing);
                Change::VoiceStates(None)
            }
            Event::CallDelete(call) => {
                self.ringing.remove(&call.channel_id);
                Change::VoiceStates(None)
            }
            Event::SavedMessageCreate(saved) => {
                if let Some((_, message)) = crabcord_api::saved_ids(&saved) {
                    self.saved_messages.insert(message);
                }
                Change::User
            }
            Event::SavedMessageDelete(saved) => {
                if let Some((_, message)) = crabcord_api::saved_ids(&saved) {
                    self.saved_messages.remove(&message);
                }
                Change::User
            }
            Event::UserNoteUpdate(note) => {
                self.user_notes.insert(note.id, note.note);
                Change::User
            }
            Event::UserSettingsProtoUpdate(update) => {
                if update.settings.kind != 1 {
                    return Change::None;
                }
                let Some(settings) = UserSettings::from_base64(&update.settings.proto) else {
                    return Change::None;
                };
                if update.partial {
                    // Partial updates only contain the changed sub-messages.
                    if !settings.guild_folders.is_empty() {
                        self.settings.guild_folders = settings.guild_folders;
                    }
                    if settings.status.is_some() {
                        self.settings.status = settings.status;
                    }
                    if settings.custom_status.is_some() {
                        self.settings.custom_status = settings.custom_status;
                    }
                    if settings.show_current_game.is_some() {
                        self.settings.show_current_game = settings.show_current_game;
                    }
                    if settings.locale.is_some() {
                        self.settings.locale = settings.locale;
                    }
                    self.settings.privacy.merge(settings.privacy);
                } else {
                    self.settings = settings;
                }
                self.apply_guild_order();
                Change::Guilds
            }
            Event::UserGuildSettingsUpdate(settings) => {
                self.guild_settings.insert(settings.guild_id, *settings);
                Change::Guilds
            }
            Event::VoiceStateUpdate(state) => {
                let guild_id = state.guild_id;
                self.insert_voice_state(*state);
                Change::VoiceStates(guild_id)
            }
            _ => Change::None,
        }
    }

    fn load_ready(&mut self, ready: Ready) {
        *self = Self::default();
        for user in ready.users {
            self.users.insert(user.id, user);
        }
        self.users
            .insert(ready.user.user.id, ready.user.user.clone());
        self.me = Some(ready.user);
        self.session_id = Some(ready.session_id);

        let mut members = ready.merged_members.into_iter();
        for guild in ready.guilds {
            self.guild_order.push(guild.id);
            self.insert_guild(guild, members.next().unwrap_or_default());
        }
        for channel in ready.private_channels {
            self.insert_channel(channel);
        }
        self.sort_private_channels();
        for relationship in ready.relationships {
            self.insert_relationship(relationship);
        }
        for state in ready.read_state.entries {
            self.read_states.insert(state.id, state);
        }
        for settings in ready.user_guild_settings.entries {
            self.guild_settings.insert(settings.guild_id, settings);
        }
        if let Some(settings) = ready
            .user_settings_proto
            .as_deref()
            .and_then(UserSettings::from_base64)
        {
            self.settings = settings;
        }
        self.apply_guild_order();
    }

    /// Orders guilds by the user's folders. Guilds missing from the folder
    /// list (just joined) go first, as Discord does.
    fn apply_guild_order(&mut self) {
        let in_folders: Vec<Snowflake> = self
            .settings
            .guild_folders
            .iter()
            .flat_map(|f| f.guild_ids.iter().copied())
            .filter(|id| self.guilds.contains_key(id))
            .collect();
        let mut order: Vec<Snowflake> = self
            .guild_order
            .iter()
            .copied()
            .filter(|id| !in_folders.contains(id))
            .collect();
        order.extend(in_folders);
        self.guild_order = order;
    }

    /// The rail as Discord stores it: every server, alone or in a folder,
    /// in order.
    fn rail_folders(&self) -> Vec<GuildFolder> {
        self.rail_entries()
            .into_iter()
            .map(|entry| match entry {
                RailEntry::Guild(id) => GuildFolder {
                    guild_ids: vec![id],
                    ..Default::default()
                },
                RailEntry::Folder {
                    id,
                    name,
                    color,
                    guilds,
                } => GuildFolder {
                    id: Some(id),
                    name,
                    color,
                    guild_ids: guilds,
                },
            })
            .collect()
    }

    /// Puts `folders` in place as the rail's order.
    fn set_rail(&mut self, folders: Vec<GuildFolder>) {
        self.guild_order = folders
            .iter()
            .flat_map(|folder| folder.guild_ids.iter().copied())
            .collect();
        self.settings.guild_folders = folders;
    }

    /// Moves a server to just before `before`: into `before`'s folder if
    /// it's in one, out of its own folder otherwise. Returns the rail's
    /// new order, for Discord to keep.
    pub fn move_guild(&mut self, guild: Snowflake, before: Snowflake) -> Option<Vec<GuildFolder>> {
        if guild == before {
            return None;
        }
        let mut folders = self.rail_folders();
        for folder in &mut folders {
            folder.guild_ids.retain(|id| *id != guild);
        }
        folders.retain(|folder| !folder.guild_ids.is_empty());
        let target = folders
            .iter()
            .position(|folder| folder.guild_ids.contains(&before))?;
        let folder = &mut folders[target];
        if folder.id.is_some() {
            let at = folder.guild_ids.iter().position(|id| *id == before)?;
            folder.guild_ids.insert(at, guild);
        } else {
            folders.insert(
                target,
                GuildFolder {
                    guild_ids: vec![guild],
                    ..Default::default()
                },
            );
        }
        self.set_rail(folders.clone());
        Some(folders)
    }

    /// Moves a server out to just before `folder`. Returns the rail's new
    /// order.
    pub fn move_guild_before_folder(
        &mut self,
        guild: Snowflake,
        folder: i64,
    ) -> Option<Vec<GuildFolder>> {
        let mut folders = self.rail_folders();
        for unit in &mut folders {
            unit.guild_ids.retain(|id| *id != guild);
        }
        folders.retain(|unit| !unit.guild_ids.is_empty());
        let target = folders.iter().position(|unit| unit.id == Some(folder))?;
        folders.insert(
            target,
            GuildFolder {
                guild_ids: vec![guild],
                ..Default::default()
            },
        );
        self.set_rail(folders.clone());
        Some(folders)
    }

    /// Moves a whole folder to just before the server `before` (or before
    /// the folder it's in). Returns the rail's new order.
    pub fn move_folder(&mut self, folder: i64, before: Snowflake) -> Option<Vec<GuildFolder>> {
        let mut folders = self.rail_folders();
        let from = folders.iter().position(|f| f.id == Some(folder))?;
        if folders[from].guild_ids.contains(&before) {
            return None;
        }
        let moving = folders.remove(from);
        let target = folders.iter().position(|f| f.guild_ids.contains(&before))?;
        folders.insert(target, moving);
        self.set_rail(folders.clone());
        Some(folders)
    }

    /// Moves a channel to just before `before`, in `before`'s category, or
    /// a category before another. Returns each moved channel's new
    /// position and category, for Discord to keep.
    pub fn move_channel(
        &mut self,
        channel: Snowflake,
        before: Snowflake,
    ) -> Option<Vec<(Snowflake, i32, Option<Snowflake>)>> {
        let target = self.channels.get(&before)?;
        let guild = target.guild_id?;
        let dragged = self.channels.get(&channel)?;
        if channel == before || dragged.guild_id != Some(guild) {
            return None;
        }
        let categories = dragged.kind == ChannelType::GuildCategory;
        if categories != (target.kind == ChannelType::GuildCategory) {
            return None;
        }
        let parent = if categories { None } else { target.parent_id };
        let mut siblings: Vec<Snowflake> = if categories {
            self.channel_groups(guild)
                .iter()
                .filter_map(|group| group.category.map(|c| c.id))
                .collect()
        } else {
            self.channel_groups(guild)
                .iter()
                .find(|group| group.category.map(|c| c.id) == parent)?
                .channels
                .iter()
                .map(|c| c.id)
                .collect()
        };
        siblings.retain(|id| *id != channel);
        let at = siblings.iter().position(|id| *id == before)?;
        siblings.insert(at, channel);
        let arrangement: Vec<(Snowflake, i32, Option<Snowflake>)> = siblings
            .iter()
            .enumerate()
            .map(|(position, id)| (*id, position as i32, parent))
            .collect();
        for (id, position, parent) in &arrangement {
            if let Some(channel) = self.channels.get_mut(id) {
                channel.position = *position;
                if !categories {
                    channel.parent_id = *parent;
                }
            }
        }
        Some(arrangement)
    }

    /// The rail layout: folders with more than one guild or a name, and
    /// loose guilds, in display order.
    pub fn rail_entries(&self) -> Vec<RailEntry> {
        let mut entries = Vec::new();
        let mut placed = std::collections::HashSet::new();
        let folders = &self.settings.guild_folders;
        for id in &self.guild_order {
            if placed.contains(id) {
                continue;
            }
            let folder = folders.iter().find(|f| f.guild_ids.contains(id));
            match folder {
                Some(folder) if folder.id.is_some() => {
                    let guilds: Vec<Snowflake> = folder
                        .guild_ids
                        .iter()
                        .copied()
                        .filter(|g| self.guilds.contains_key(g))
                        .collect();
                    placed.extend(guilds.iter().copied());
                    entries.push(RailEntry::Folder {
                        id: folder.id.unwrap_or_default(),
                        name: folder.name.clone(),
                        color: folder.color,
                        guilds,
                    });
                }
                _ => {
                    placed.insert(*id);
                    entries.push(RailEntry::Guild(*id));
                }
            }
        }
        entries
    }

    fn load_supplemental(&mut self, supplemental: ReadySupplemental) {
        let guild_ids: Vec<Snowflake> = supplemental.guilds.iter().map(|g| g.id).collect();
        for (guild_id, members) in guild_ids.iter().zip(supplemental.merged_members) {
            for member in members {
                self.insert_member(*guild_id, member);
            }
        }
        for guild in supplemental.guilds {
            for state in guild.voice_states {
                self.insert_voice_state(VoiceState {
                    guild_id: Some(guild.id),
                    ..state
                });
            }
        }
        for presence in supplemental.merged_presences.friends {
            self.insert_presence(presence);
        }
        for presences in supplemental.merged_presences.guilds {
            for presence in presences {
                self.insert_presence(presence);
            }
        }
        for channel in supplemental.lazy_private_channels {
            self.insert_channel(channel);
        }
        self.sort_private_channels();
    }

    fn insert_guild(&mut self, guild: GatewayGuild, members: Vec<Member>) {
        let id = guild.id;
        let mut entry = Guild {
            properties: guild.properties,
            unavailable: guild.unavailable,
            joined_at: guild.joined_at,
            member_count: guild.member_count,
            premium_subscription_count: guild.premium_subscription_count,
            roles: guild
                .roles
                .into_iter()
                .map(|role| (role.id, role))
                .collect(),
            emojis: guild.emojis,
            stickers: guild.stickers,
            events: guild.guild_scheduled_events.len(),
            ..Default::default()
        };
        // Unavailable guilds only carry an ID.
        entry.properties.id = id;
        if let Some(existing) = self.guilds.remove(&id) {
            entry.members = existing.members;
            entry.voice_states = existing.voice_states;
        }
        self.guilds.insert(id, entry);

        for channel in guild.channels.into_iter().chain(guild.threads) {
            self.insert_channel(Channel {
                guild_id: Some(id),
                ..channel
            });
        }
        for member in members.into_iter().chain(guild.members) {
            self.insert_member(id, member);
        }
        for state in guild.voice_states {
            self.insert_voice_state(VoiceState {
                guild_id: Some(id),
                ..state
            });
        }
        for activity in guild.activity_instances {
            self.set_activity(activity);
        }
        for stage in guild.stage_instances {
            self.stage_instances.insert(stage.channel_id, stage);
        }
    }

    fn insert_channel(&mut self, mut channel: Channel) {
        let id = channel.id;
        for user in channel.recipients.drain(..) {
            if !channel.recipient_ids.contains(&user.id) {
                channel.recipient_ids.push(user.id);
            }
            self.users.insert(user.id, user);
        }
        match channel.guild_id {
            Some(guild_id) => {
                if let Some(guild) = self.guilds.get_mut(&guild_id) {
                    let list = if channel.kind.is_thread() {
                        &mut guild.threads
                    } else {
                        &mut guild.channels
                    };
                    if !list.contains(&id) {
                        list.push(id);
                    }
                }
            }
            None if channel.kind.is_private() && !self.private_channels.contains(&id) => {
                self.private_channels.insert(0, id);
            }
            None => {}
        }
        self.channels.insert(id, channel);
    }

    fn remove_channel(&mut self, id: Snowflake) {
        let Some(channel) = self.channels.remove(&id) else {
            return;
        };
        self.messages.remove(&id);
        if let Some(guild) = channel.guild_id.and_then(|g| self.guilds.get_mut(&g)) {
            guild.channels.retain(|c| *c != id);
            guild.threads.retain(|c| *c != id);
        }
        self.private_channels.retain(|c| *c != id);
    }

    fn insert_member(&mut self, guild_id: Snowflake, mut member: Member) {
        if let Some(user) = member.user.take() {
            member.user_id = Some(user.id);
            self.users.insert(user.id, user);
        }
        let (Some(user_id), Some(guild)) = (member.user_id, self.guilds.get_mut(&guild_id)) else {
            return;
        };
        member.guild_id = Some(guild_id);
        guild.members.insert(user_id, member);
    }

    fn apply_member_list(&mut self, update: crabcord_gateway::MemberListUpdate) {
        use crabcord_gateway::{MemberListItem, MemberListOp};

        let guild_id = update.guild_id;
        let shown = self
            .member_lists
            .get(&guild_id)
            .map(|list| list.id.as_str());
        let is_sync = |op: &MemberListOp| matches!(op, MemberListOp::Sync { .. });
        // Discord keeps updating lists we subscribed to earlier. Only the
        // list last synced (the current channel's) is shown; an incremental
        // update to another list would replace it with an empty one.
        if shown.is_some_and(|id| id != update.id) && !update.ops.iter().any(is_sync) {
            return;
        }
        let mut list = self.member_lists.remove(&guild_id).unwrap_or_default();
        if list.id != update.id {
            list = MemberList {
                id: update.id,
                ..Default::default()
            };
        }
        list.member_count = update.member_count;
        list.online_count = update.online_count;

        let mut convert = |item: MemberListItem| -> Option<MemberListEntry> {
            if let Some(group) = item.group {
                return Some(MemberListEntry::Group {
                    id: group.id,
                    count: group.count,
                });
            }
            let entry = item.member?;
            let id = entry.member.id()?;
            self.insert_member(guild_id, entry.member);
            if let Some(presence) = entry.presence {
                self.insert_presence(Presence {
                    user_id: Some(id),
                    ..presence
                });
            }
            Some(MemberListEntry::Member(id))
        };

        let entries = &mut list.entries;
        for op in update.ops {
            match op {
                MemberListOp::Sync { range, items } => {
                    for (offset, item) in items.into_iter().enumerate() {
                        let index = range[0] + offset;
                        if entries.len() <= index {
                            entries.resize(index + 1, None);
                        }
                        entries[index] = convert(item);
                    }
                }
                MemberListOp::Insert { index, item } => {
                    let entry = convert(item);
                    if index <= entries.len() {
                        entries.insert(index, entry);
                    } else {
                        entries.resize(index, None);
                        entries.push(entry);
                    }
                }
                MemberListOp::Update { index, item } => {
                    let entry = convert(item);
                    if index < entries.len() {
                        entries[index] = entry;
                    }
                }
                MemberListOp::Delete { index } => {
                    if index < entries.len() {
                        entries.remove(index);
                    }
                }
                MemberListOp::Invalidate { range } => {
                    for entry in entries.iter_mut().take(range[1] + 1).skip(range[0]) {
                        *entry = None;
                    }
                }
            }
        }
        // Group rows only carry an ID; their sizes come in `groups`.
        for entry in list.entries.iter_mut().flatten() {
            if let MemberListEntry::Group { id, count } = entry
                && let Some(group) = update.groups.iter().find(|g| g.id == *id)
            {
                *count = group.count;
            }
        }
        self.member_lists.insert(guild_id, list);
    }

    fn insert_presence(&mut self, presence: Presence) {
        if let Some(user_id) = presence.user_id() {
            if presence.status == Status::Offline {
                self.presences.remove(&user_id);
            } else {
                self.presences.insert(user_id, presence);
            }
        }
    }

    fn insert_relationship(&mut self, mut relationship: Relationship) {
        if let Some(user) = relationship.user.take() {
            relationship.user_id = Some(user.id);
            self.users.insert(user.id, user);
        }
        self.relationships.insert(relationship.id, relationship);
    }

    fn insert_voice_state(&mut self, state: VoiceState) {
        let map = match state.guild_id {
            Some(guild_id) => {
                let Some(guild) = self.guilds.get_mut(&guild_id) else {
                    return;
                };
                &mut guild.voice_states
            }
            None => &mut self.private_voice_states,
        };
        if state.channel_id.is_some() {
            map.insert(state.user_id, state);
        } else {
            map.remove(&state.user_id);
        }
    }

    fn on_poll_vote(&mut self, event: &crabcord_gateway::PollVoteEvent, delta: i64) -> Change {
        let mine = event.user_id == self.my_id();
        if let Some(cache) = self.messages.get_mut(&event.channel_id) {
            cache.poll_vote(event.message_id, event.answer_id, delta, mine);
        }
        Change::Messages(event.channel_id)
    }

    fn on_message_create(&mut self, message: Message) -> Change {
        let channel_id = message.channel_id;
        let author = message.author.id;
        let mine = author == self.my_id();
        let mentioned = !mine && self.mentions_me(&message);
        if let Some(guild) = message.guild_id
            && let Some(member) = message.member.clone()
        {
            self.insert_member(
                guild,
                Member {
                    user_id: Some(author),
                    ..member
                },
            );
        }
        self.users
            .entry(author)
            .or_insert_with(|| message.author.clone());

        // A late copy (a send's API reply after newer messages arrived) must
        // not move the channel back or clear what came after it.
        let newest = self
            .channels
            .get(&channel_id)
            .and_then(|c| c.last_message_id)
            .is_none_or(|last| message.id >= last);
        if newest {
            self.set_last_message(channel_id, Some(message.id));
        }
        if self.private_channels.first() != Some(&channel_id)
            && self.private_channels.contains(&channel_id)
        {
            self.private_channels.retain(|c| *c != channel_id);
            self.private_channels.insert(0, channel_id);
        }
        if let Some(typers) = self.typing.get_mut(&channel_id) {
            typers.retain(|(user, _)| *user != author);
        }

        let state = self.read_state_mut(channel_id);
        if mine && newest {
            // Sending a message marks the channel read.
            state.last_message_id = Some(message.id);
            state.mention_count = 0;
        } else if mentioned {
            state.mention_count += 1;
        }

        if let Some(cache) = self.messages.get_mut(&channel_id) {
            cache.push(message);
        }
        Change::Messages(channel_id)
    }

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

    fn mentions_me(&self, message: &Message) -> bool {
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

    /// Remembers the users that appear in fetched messages (authors,
    /// mentions and reply authors), which the gateway never sends on its own.
    /// Webhook authors are per-message names, so they aren't stored.
    pub fn remember_users(&mut self, messages: &[Message]) {
        for message in messages {
            if message.webhook_id.is_none() {
                self.users
                    .entry(message.author.id)
                    .or_insert_with(|| message.author.clone());
            }
            for user in &message.mentions {
                self.users.entry(user.id).or_insert_with(|| user.clone());
            }
            if let Some(reply) = &message.referenced_message {
                self.remember_users(std::slice::from_ref(reply));
            }
        }
    }

    fn set_last_message(&mut self, channel: Snowflake, last_message_id: Option<Snowflake>) {
        if let Some(channel) = self.channels.get_mut(&channel) {
            channel.last_message_id = last_message_id;
        }
    }

    /// The read state for a channel, created empty if we have none yet.
    fn read_state_mut(&mut self, channel: Snowflake) -> &mut ReadState {
        self.read_states
            .entry(channel)
            .or_insert_with(|| ReadState {
                id: channel,
                ..Default::default()
            })
    }

    fn sort_private_channels(&mut self) {
        let channels = &self.channels;
        self.private_channels.sort_by_key(|id| {
            let channel = channels.get(id);
            std::cmp::Reverse(channel.and_then(|c| c.last_message_id).unwrap_or(*id))
        });
    }

    // --- Queries -----------------------------------------------------------

    pub fn user(&self, id: Snowflake) -> Option<&User> {
        self.users.get(&id)
    }

    pub fn member(&self, guild: Snowflake, user: Snowflake) -> Option<&Member> {
        self.guilds.get(&guild)?.members.get(&user)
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

    /// Adds or updates an activity; one nobody's in any more has ended.
    fn set_activity(&mut self, activity: EmbeddedActivity) {
        let channel = activity.location.channel_id;
        let running = self.activities.entry(channel).or_default();
        running.retain(|a| a.instance_id != activity.instance_id);
        if !activity.participants.is_empty() {
            running.push(activity);
        }
        if running.is_empty() {
            self.activities.remove(&channel);
        }
    }

    /// Your server-wide permissions from your roles, before any channel's
    /// overwrites: what Server Settings pages go by.
    pub fn guild_permissions(&self, guild_id: Snowflake) -> Permissions {
        let Some(guild) = self.guilds.get(&guild_id) else {
            return Permissions::empty();
        };
        let me = self.my_id();
        permissions::base_permissions(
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
        // Threads inherit permissions from their parent channel.
        let source = if channel.kind.is_thread() {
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
        let base = permissions::base_permissions(
            guild_id,
            guild.properties.owner_id,
            &guild.roles,
            me,
            member,
        );
        let thread = channel.kind.is_thread();
        permissions::channel_permissions(base, guild_id, source, me, member, thread)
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
        let settings = self.guild_settings.get(&channel.guild_id);
        let Some(settings) = settings else {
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

    pub fn is_blocked(&self, user: Snowflake) -> bool {
        self.relationships
            .get(&user)
            .is_some_and(|r| r.kind == RelationshipType::Blocked)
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

    /// Users currently typing in a channel (stale entries are skipped).
    pub fn typing_users(&self, channel: Snowflake) -> Vec<Snowflake> {
        let now = Utc::now();
        self.typing
            .get(&channel)
            .map(|typers| {
                typers
                    .iter()
                    .filter(|(_, started)| (now - *started).num_seconds() < TYPING_TIMEOUT_SECS)
                    .map(|(user, _)| *user)
                    .collect()
            })
            .unwrap_or_default()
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

    pub fn friends(&self) -> impl Iterator<Item = &Relationship> {
        self.relationships
            .values()
            .filter(|r| r.kind == RelationshipType::Friend)
    }

    pub fn messages(&self, channel: Snowflake) -> Option<&MessageCache> {
        self.messages.get(&channel)
    }

    /// Records that a channel was opened, and frees the history of channels
    /// left long ago. Channels with messages still sending keep theirs.
    pub fn touch_channel(&mut self, channel: Snowflake) {
        self.recent_channels.retain(|c| *c != channel);
        self.recent_channels.push_front(channel);
        while self.recent_channels.len() > MAX_CACHED_CHANNELS {
            let Some(oldest) = self.recent_channels.pop_back() else {
                break;
            };
            if self
                .messages
                .get(&oldest)
                .is_some_and(|c| c.pending.is_empty())
            {
                self.messages.remove(&oldest);
            }
        }
    }

    pub fn messages_mut(&mut self, channel: Snowflake) -> &mut MessageCache {
        self.messages.entry(channel).or_default()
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

fn is_mute_active(muted: bool, config: Option<&MuteConfig>) -> bool {
    muted
        && config
            .and_then(|c| c.end_time)
            .is_none_or(|end| end > Utc::now())
}

#[cfg(test)]
mod tests;

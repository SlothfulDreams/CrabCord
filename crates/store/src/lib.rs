//! Client-side cache of Discord state, fed by the gateway.
//!
//! The store is plain data with no UI dependencies: the app feeds it gateway
//! events through [`Store::apply`] and REST results through the message cache
//! helpers, then reads from it while rendering.

mod messages;
mod ordering;
mod permissions;
mod queries;
mod unread;

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{DateTime, Utc};
use crabcord_api::Snowflake;
use crabcord_api::models::*;
use crabcord_api::proto::UserSettings;
use crabcord_gateway::{Event, Ready, ReadySupplemental};

pub use messages::{MAX_CACHED, MessageCache, PendingMessage};
pub use ordering::RailEntry;
pub use queries::ChannelGroup;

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
    /// An event under way, shown above the channels.
    pub live_event: Option<LiveEvent>,
}

/// A scheduled event that has started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveEvent {
    pub id: Snowflake,
    pub name: String,
    /// Where it's held: a place's name, or a voice or stage channel.
    pub location: Option<String>,
    pub channel_id: Option<Snowflake>,
}

impl LiveEvent {
    /// The first event in `events` (raw scheduled events) that's active.
    fn find(events: &[serde_json::Value]) -> Option<Self> {
        // Status 2 is ACTIVE.
        let event = events.iter().find(|e| e["status"].as_u64() == Some(2))?;
        let id = |value: &serde_json::Value| value.as_str()?.parse().ok().map(Snowflake);
        Some(Self {
            id: id(&event["id"])?,
            name: event["name"].as_str()?.to_owned(),
            location: event["entity_metadata"]["location"]
                .as_str()
                .map(str::to_owned),
            channel_id: id(&event["channel_id"]),
        })
    }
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
    recent_channels: VecDeque<Snowflake>,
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
        self.me.as_ref().map_or_default(|me| me.user.id)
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
                for state in call.voice_states {
                    // DM calls' states can arrive without their channel.
                    let channel_id = state.channel_id.or(Some(call.channel_id));
                    self.insert_voice_state(VoiceState {
                        channel_id,
                        ..state
                    });
                }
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
                    tracing::warn!("couldn't read a user settings update");
                    return Change::None;
                };
                if update.partial {
                    self.merge_partial_settings(settings);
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

    /// Partial updates only contain the changed sub-messages, so anything
    /// absent keeps its current value.
    fn merge_partial_settings(&mut self, settings: UserSettings) {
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
        if settings.appearance.is_some() {
            self.settings.appearance = settings.appearance;
        }
        self.settings.privacy.merge(settings.privacy);
    }

    fn load_supplemental(&mut self, supplemental: ReadySupplemental) {
        let guild_ids = supplemental.guilds.iter().map(|g| g.id);
        for (guild_id, members) in guild_ids.zip(supplemental.merged_members) {
            for member in members {
                self.insert_member(guild_id, member);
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
            live_event: LiveEvent::find(&guild.guild_scheduled_events),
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

    fn sort_private_channels(&mut self) {
        let channels = &self.channels;
        self.private_channels.sort_by_key(|id| {
            let channel = channels.get(id);
            std::cmp::Reverse(channel.and_then(|c| c.last_message_id).unwrap_or(*id))
        });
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
}

#[cfg(test)]
mod tests;

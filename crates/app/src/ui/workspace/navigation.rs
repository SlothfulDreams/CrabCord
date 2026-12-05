//! Moving around: picking a server or channel, opening DMs and message
//! links, stepping back and forward, and which chats stay alive behind.

use std::time::{Duration, Instant};

use crabcord_api::Snowflake;
use crabcord_store::Store;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{MEMBER_LIST_MIN_WINDOW_WIDTH, Workspace};
use crate::actions::ToggleQuickSwitcher;
use crate::settings::AppSettings;
use crate::ui::chat::{ChatEvent, ChatView};
use crate::ui::forum::{ForumEvent, ForumView};
use crate::ui::friends::{FriendsEvent, FriendsView};
use crate::ui::members::MemberSource;
use crate::ui::panel::{PanelKind, parse_search};
use crate::ui::sidebar::SidebarSelection;
use crate::ui::switcher::{QuickSwitcher, SwitcherEvent, Target as SwitcherTarget};
use crabcord_api::SearchScope;
use crabcord_api::models::ChannelType;

impl Workspace {
    pub(super) fn select_guild(
        &mut self,
        guild: Option<Snowflake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_preview_for(guild, cx);
        self.selected_guild = guild;
        if guild.is_none() && !self.last_channel.contains_key(&None) {
            self.show_friends(window, cx);
            return;
        }
        let channel = self
            .last_channel
            .get(&guild)
            .copied()
            .or_else(|| self.default_channel(guild, cx));
        match channel {
            Some(channel) => self.open_channel(channel, window, cx),
            None => {
                self.chat = None;
                cx.notify();
            }
        }
    }

    /// The first text channel the user can read.
    fn default_channel(&self, guild: Option<Snowflake>, cx: &App) -> Option<Snowflake> {
        let store = &self.session.read(cx).store;
        match guild {
            Some(guild) => store
                .channel_groups(guild)
                .into_iter()
                .flat_map(|group| group.channels)
                .find(|c| c.kind.is_text_based() && !c.kind.is_voice())
                .map(|c| c.id),
            None => store.private_channels.first().copied(),
        }
    }

    pub(super) fn toggle_switcher(
        &mut self,
        _: &ToggleQuickSwitcher,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.switcher.take().is_some() {
            cx.notify();
            return;
        }
        let session = self.session.clone();
        // The channels before this one, each once, the latest last.
        let current = self.current_channel(cx);
        let mut recent: Vec<Snowflake> = Vec::new();
        for channel in self.back.iter().rev() {
            if Some(*channel) != current && !recent.contains(channel) {
                recent.insert(0, *channel);
            }
        }
        let switcher = cx.new(|cx| QuickSwitcher::new(session, recent, window, cx));
        let subscription = cx.subscribe_in(
            &switcher,
            window,
            |this, _, event: &SwitcherEvent, window, cx| {
                this.switcher = None;
                if let SwitcherEvent::Open(target) = event {
                    match target {
                        SwitcherTarget::Channel(channel) => {
                            this.open_channel_anywhere(*channel, window, cx);
                        }
                        SwitcherTarget::Guild(guild) => this.select_guild(Some(*guild), window, cx),
                    }
                }
                window.focus(&this.focus_handle, cx);
                cx.notify();
            },
        );
        self.switcher = Some((switcher, subscription));
        cx.notify();
    }

    /// Text channels in sidebar order for the current guild (or DMs).
    fn navigable_channels(&self, cx: &App) -> Vec<Snowflake> {
        let store = &self.session.read(cx).store;
        match self.selected_guild {
            Some(guild) => store
                .channel_groups(guild)
                .into_iter()
                .filter(|g| {
                    g.category
                        .is_none_or(|c| !self.collapsed_categories.contains(&c.id))
                })
                .flat_map(|g| g.channels)
                // Stepping onto a voice channel would join the call.
                .filter(|c| !c.kind.is_voice() && (c.kind.is_text_based() || is_forum(c.kind)))
                .map(|c| c.id)
                .collect(),
            None => store.private_channels.clone(),
        }
    }

    pub(super) fn step_channel(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let channels = self.navigable_channels(cx);
        if channels.is_empty() {
            return;
        }
        let current = self
            .current_channel(cx)
            .and_then(|c| channels.iter().position(|id| *id == c));
        let next = match current {
            Some(index) => (index as isize + delta).rem_euclid(channels.len() as isize) as usize,
            None => 0,
        };
        self.open_channel(channels[next], window, cx);
    }

    /// Opens the nearest sidebar channel in `delta`'s direction that
    /// `wanted` picks, wrapping around.
    pub(super) fn step_to(
        &mut self,
        delta: isize,
        wanted: fn(&Store, Snowflake) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let channels = self.navigable_channels(cx);
        let len = channels.len() as isize;
        let current = self.current_channel(cx);
        let start = current
            .and_then(|c| channels.iter().position(|id| *id == c))
            .map_or(if delta > 0 { -1 } else { 0 }, |i| i as isize);
        let store = &self.session.read(cx).store;
        let found = (1..=len)
            .map(|step| channels[(start + step * delta).rem_euclid(len) as usize])
            .find(|id| Some(*id) != current && wanted(store, *id));
        if let Some(channel) = found {
            self.open_channel(channel, window, cx);
        }
    }

    /// Selects the server above or below in the rail, Home first.
    pub(super) fn step_server(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let order: Vec<Option<Snowflake>> = std::iter::once(None)
            .chain(
                self.session
                    .read(cx)
                    .store
                    .guilds_in_order()
                    .map(|g| Some(g.id())),
            )
            .collect();
        let current = order
            .iter()
            .position(|g| *g == self.selected_guild)
            .unwrap_or(0) as isize;
        let next = order[(current + delta).rem_euclid(order.len() as isize) as usize];
        self.select_guild(next, window, cx);
    }

    /// Goes back (or forward) through the channels viewed.
    pub(super) fn navigate(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current_channel(cx);
        let (from, to) = if back {
            (&mut self.back, &mut self.forward)
        } else {
            (&mut self.forward, &mut self.back)
        };
        let Some(target) = from.pop() else {
            return;
        };
        to.extend(current);
        self.navigating = true;
        self.open_channel_anywhere(target, window, cx);
        self.navigating = false;
    }

    /// Runs `f` on the chat on screen, if there is one.
    pub(super) fn with_shown_chat(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut ChatView, &mut Context<ChatView>),
    ) {
        if let Some(chat) = self.shown_chat().cloned() {
            chat.update(cx, f);
        }
    }

    pub(super) fn current_channel(&self, cx: &App) -> Option<Snowflake> {
        self.chat
            .as_ref()
            .map(|chat| chat.read(cx).channel())
            .or_else(|| self.forum.as_ref().map(|forum| forum.read(cx).channel()))
    }

    /// A server that was only being previewed goes once something else
    /// is opened, as in Discord.
    fn leave_preview_for(&mut self, next: Option<Snowflake>, cx: &mut Context<Self>) {
        if let Some(previewed) = self.selected_guild.filter(|guild| Some(*guild) != next) {
            self.session
                .update(cx, |session, cx| session.stop_previewing(previewed, cx));
        }
    }

    /// Opens Nitro, Shop or Quests in the DM home.
    pub(super) fn show_home_page(
        &mut self,
        page: crate::ui::home_pages::HomePage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_preview_for(None, cx);
        window.focus(&self.focus_handle, cx);
        self.selected_guild = None;
        self.showing_friends = false;
        self.boosts = None;
        if self.home_page.as_ref().map(|(shown, _)| *shown) != Some(page) {
            let view = page.view(self.session.clone(), cx);
            self.home_page = Some((page, view));
        }
        cx.notify();
    }

    pub(super) fn show_friends(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_preview_for(None, cx);
        self.boosts = None;
        self.home_page = None;
        window.focus(&self.focus_handle, cx);
        self.selected_guild = None;
        self.showing_friends = true;
        if self.friends.is_none() {
            let session = self.session.clone();
            let friends = cx.new(|cx| FriendsView::new(session, window, cx));
            self._friends_subscription = Some(cx.subscribe_in(
                &friends,
                window,
                |this, _, event: &FriendsEvent, window, cx| match event {
                    FriendsEvent::OpenDm(user) => this.open_dm(*user, window, cx),
                    FriendsEvent::OpenProfile(user) => this.show_profile(*user, None, window, cx),
                },
            ));
            self.friends = Some(friends);
        }
        cx.notify();
    }

    pub(super) fn open_dm(&mut self, user: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let window_handle = window.window_handle();
        self.session.update(cx, |session, cx| {
            session.open_dm(user, cx, move |channel, cx| {
                window_handle
                    .update(cx, |_, window, cx| {
                        this.update(cx, |this, cx| {
                            this.open_channel_anywhere(channel, window, cx);
                        })
                        .ok();
                    })
                    .ok();
            });
        });
    }

    pub(super) fn on_friends_page(&self) -> bool {
        self.showing_friends && self.selected_guild.is_none()
    }

    /// The chat on screen: none while Friends or Settings covers it.
    pub(super) fn shown_chat(&self) -> Option<&Entity<ChatView>> {
        self.chat.as_ref().filter(|_| {
            // User settings open over the chat, which stays on screen.
            !self.on_friends_page() && self.server_settings.is_none()
        })
    }

    pub(super) fn open_channel(
        &mut self,
        channel: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.showing_friends = false;
        self.boosts = None;
        self.home_page = None;
        let target = self.session.read(cx).store.channels.get(&channel);
        let is_voice = target.is_some_and(|c| c.kind.is_voice());
        let is_forum = target.is_some_and(|c| is_forum(c.kind));
        let guild = target.and_then(|c| c.guild_id);
        let known = target.is_some();
        // Threads have no member list of their own; keep the parent's.
        let list_channel = target
            .filter(|c| c.kind.is_thread())
            .and_then(|c| c.parent_id)
            .unwrap_or(channel);
        if known {
            self.leave_preview_for(guild, cx);
        }
        if is_voice {
            self.session.update(cx, |s, cx| s.join_voice(channel, cx));
        }
        if self.current_channel(cx) == Some(channel) {
            // Still redraw: this may be leaving the Friends page for it.
            cx.notify();
            return;
        }
        if !self.navigating
            && let Some(previous) = self.current_channel(cx)
        {
            self.back.push(previous);
            if self.back.len() > MAX_HISTORY {
                self.back.remove(0);
            }
            self.forward.clear();
        }
        self.last_channel.insert(guild, channel);
        // Reopening a voice channel on start would join the call, and a
        // thread may not be loaded yet then, so its parent stands in.
        if !is_voice {
            AppSettings::remember_channel(cx, list_channel);
        }
        if let Some(guild) = guild {
            self.session.update(cx, |session, _| {
                session.subscribe_guild(guild, Some(list_channel));
            });
        }
        let session = self.session.clone();
        if is_forum {
            // Going back to a forum from one of its posts reuses the list
            // (and its scroll position) instead of fetching it again.
            self.recent_forums
                .retain(|_, (opened, _)| opened.elapsed() < FORUM_REUSE);
            let forum = match self.recent_forums.get(&channel) {
                Some((_, forum)) => forum.clone(),
                None => {
                    let forum = cx.new(|cx| ForumView::new(session, channel, window, cx));
                    self.recent_forums
                        .insert(channel, (Instant::now(), forum.clone()));
                    forum
                }
            };
            self._chat_subscription = Some(cx.subscribe_in(
                &forum,
                window,
                |this, _, event: &ForumEvent, window, cx| match event {
                    ForumEvent::OpenThread(thread) => this.open_channel(*thread, window, cx),
                },
            ));
            self.forum = Some(forum);
            self.chat = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return;
        }
        self.forum = None;
        // Recently left channels keep their view, so drafts and scroll
        // positions survive switching away and back.
        let chat = match self
            .recent_chats
            .iter()
            .position(|chat| chat.read(cx).channel() == channel)
        {
            Some(index) => {
                let chat = self.recent_chats.remove(index);
                chat.update(cx, |chat, cx| chat.reactivate(window, cx));
                chat
            }
            None => cx.new(|cx| ChatView::new(session, channel, window, cx)),
        };
        self.recent_chats.push(chat.clone());
        if self.recent_chats.len() > KEPT_CHATS {
            self.recent_chats.remove(0);
        }
        self._chat_subscription = Some(cx.subscribe_in(
            &chat,
            window,
            move |this, _, event: &ChatEvent, window, cx| match event {
                ChatEvent::OpenChannel(channel) => this.open_channel_anywhere(*channel, window, cx),
                ChatEvent::Jump { channel, message } => {
                    this.jump_to_message(*channel, *message, window, cx);
                }
                ChatEvent::OpenProfile(user) => this.show_profile(*user, guild, window, cx),
                ChatEvent::Notify(message) => {
                    window.push_notification(message.clone(), cx);
                }
                ChatEvent::StartCall => {
                    this.session.update(cx, |s, cx| s.start_call(channel, cx));
                }
                ChatEvent::ShowPins => this.open_panel(PanelKind::Pins(channel), window, cx),
                ChatEvent::Search(text) => {
                    let store = &this.session.read(cx).store;
                    let scope = match guild {
                        Some(guild) => SearchScope::Guild(guild),
                        None => SearchScope::Channel(channel),
                    };
                    let query = parse_search(store, guild, text);
                    this.open_panel(PanelKind::Search { scope, query }, window, cx);
                }
                ChatEvent::ToggleMembers => {
                    this.panel = None;
                    this.toggle_members(cx);
                }
            },
        ));
        self.chat = Some(chat);
        // Without a composer to type in, keep focus here so shortcuts work.
        let can_send = self
            .session
            .read(cx)
            .store
            .permissions_in(channel)
            .contains(crabcord_api::Permissions::SEND_MESSAGES);
        if !can_send {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// Opens a channel anywhere and scrolls to one of its messages.
    pub(super) fn jump_to_message(
        &mut self,
        channel: Snowflake,
        message: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_channel_anywhere(channel, window, cx);
        if let Some(chat) = &self.chat {
            chat.update(cx, |chat, cx| chat.jump_to(channel, message, cx));
        }
    }

    /// Opens a channel from a link, switching guilds if needed.
    pub(super) fn open_channel_anywhere(
        &mut self,
        channel: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = &self.session.read(cx).store;
        let Some(target) = store.channels.get(&channel) else {
            return;
        };
        if !store.can_view(channel) && target.guild_id.is_some() {
            return;
        }
        // Show the server even when it sits in a closed folder.
        let folder = target.guild_id.and_then(|guild| {
            store
                .settings
                .guild_folders
                .iter()
                .find(|f| f.guild_ids.contains(&guild))?
                .id
        });
        self.expanded_folders.extend(folder);
        self.selected_guild = target.guild_id;
        self.open_channel(channel, window, cx);
    }

    pub(super) fn toggle_category(&mut self, category: Snowflake, cx: &mut Context<Self>) {
        if !self.collapsed_categories.remove(&category) {
            self.collapsed_categories.insert(category);
        }
        cx.notify();
    }

    pub(super) fn sidebar_selection(&self, cx: &App) -> SidebarSelection {
        // The last chat stays alive behind the Friends page; it isn't shown.
        let selected_channel = self.current_channel(cx).filter(|_| !self.on_friends_page());
        let store = &self.session.read(cx).store;
        // A forum post isn't in the channel list; its forum is.
        let highlighted = selected_channel.map(|id| {
            store
                .channels
                .get(&id)
                .filter(|c| c.kind.is_thread())
                .and_then(|c| c.parent_id)
                .filter(|parent| store.channels.get(parent).is_some_and(|p| is_forum(p.kind)))
                .unwrap_or(id)
        });
        SidebarSelection {
            guild: self.selected_guild,
            highlighted,
            showing_friends: self.showing_friends,
            home_page: self
                .home_page
                .as_ref()
                .filter(|_| self.selected_guild.is_none())
                .map(|(page, _)| *page),
            collapsed: self.collapsed_categories.clone(),
        }
    }

    /// Whose members to show beside the chat, if the list is visible.
    pub(super) fn member_source(&self, window: &Window, cx: &App) -> Option<MemberSource> {
        // Like Discord, give a narrow window's width to the chat.
        let fits = window.viewport_size().width >= px(MEMBER_LIST_MIN_WINDOW_WIDTH);
        // Search results take the member list's place; popouts float over it.
        let side_panel = self.panel.as_ref().is_some_and(|p| !p.read(cx).is_popout());
        if !self.show_members || !fits || self.on_friends_page() || side_panel {
            return None;
        }
        let channel = self.current_channel(cx)?;
        let channel = self.session.read(cx).store.channels.get(&channel)?;
        match channel.guild_id {
            Some(guild) if !channel.kind.is_voice() => Some(MemberSource::Guild(guild)),
            None if channel.kind == ChannelType::GroupDm => Some(MemberSource::Group(channel.id)),
            _ => None,
        }
    }
}

/// Forum-style channels open a thread list instead of a chat.
fn is_forum(kind: ChannelType) -> bool {
    matches!(kind, ChannelType::GuildForum | ChannelType::GuildMedia)
}

/// How many channels back the back shortcut remembers.
const MAX_HISTORY: usize = 50;

/// How many recently opened chats keep their view.
const KEPT_CHATS: usize = 8;

/// How long a forum's post list is reused before it's fetched again.
const FORUM_REUSE: Duration = Duration::from_secs(120);

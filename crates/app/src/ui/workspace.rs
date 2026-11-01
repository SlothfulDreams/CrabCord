//! The main layout once logged in: guild rail, sidebar and chat.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_store::Change;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::chat::{ChatEvent, ChatView};
use super::forum::{ForumEvent, ForumView};
use super::friends::{FriendsEvent, FriendsView};
use super::guild_rail::{Rail, render_rail};
use super::members::{OnUser, render_group_members, render_guild_members};
use super::panel::{MessagePanel, PanelEvent, PanelKind, parse_search};
use super::profile::open_profile;
use super::sidebar::{SelectChannel, render_dm_sidebar, render_guild_sidebar};
use super::user_panel::render_user_panel;
use crate::session::{ConnectionState, Session, SessionEvent};
use crate::theme::palette;
use crabcord_api::SearchScope;
use crabcord_api::models::ChannelType;

pub struct Workspace {
    session: Entity<Session>,
    /// `None` is the DM home.
    selected_guild: Option<Snowflake>,
    /// The last channel opened in each guild (and in the DM home).
    last_channel: HashMap<Option<Snowflake>, Snowflake>,
    collapsed_categories: HashSet<Snowflake>,
    expanded_folders: HashSet<i64>,
    show_members: bool,
    showing_friends: bool,
    friends: Option<Entity<FriendsView>>,
    _friends_subscription: Option<Subscription>,
    panel: Option<Entity<MessagePanel>>,
    _panel_subscription: Option<Subscription>,
    chat: Option<Entity<ChatView>>,
    forum: Option<Entity<ForumView>>,
    _chat_subscription: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.subscribe_in(&session, window, Self::on_session_event),
        ];
        let mut this = Self {
            session,
            selected_guild: None,
            last_channel: HashMap::new(),
            collapsed_categories: HashSet::new(),
            expanded_folders: HashSet::new(),
            show_members: true,
            showing_friends: true,
            friends: None,
            _friends_subscription: None,
            panel: None,
            _panel_subscription: None,
            chat: None,
            forum: None,
            _chat_subscription: None,
            _subscriptions: subscriptions,
        };
        this.show_friends(window, cx);

        // Clicking a notification focuses the window and opens its channel.
        let workspace = cx.weak_entity();
        let window_handle = window.window_handle();
        cx.on_system_notification_response(move |response, cx| {
            let Some(channel) = response
                .tag
                .strip_prefix("channel-")
                .and_then(|id| id.parse().ok())
                .map(Snowflake)
            else {
                return;
            };
            let workspace = workspace.clone();
            window_handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    workspace
                        .update(cx, |this, cx| {
                            this.open_channel_anywhere(channel, window, cx)
                        })
                        .ok();
                })
                .ok();
        });
        this
    }

    fn on_session_event(
        &mut self,
        _: &Entity<Session>,
        event: &SessionEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SessionEvent::Changed(Change::Ready) => {
                // The selected guild or channel may be gone after a re-identify.
                let store = &self.session.read(cx).store;
                if self
                    .selected_guild
                    .is_some_and(|g| !store.guilds.contains_key(&g))
                {
                    self.selected_guild = None;
                }
                if let Some(chat) = &self.chat
                    && !store.channels.contains_key(&chat.read(cx).channel())
                {
                    self.chat = None;
                }
                cx.notify();
            }
            SessionEvent::Notify {
                channel,
                title,
                body,
            } => {
                let viewing = window.is_window_active()
                    && self
                        .chat
                        .as_ref()
                        .is_some_and(|chat| chat.read(cx).channel() == *channel);
                if !viewing {
                    cx.show_system_notification(SystemNotification {
                        tag: format!("channel-{channel}").into(),
                        title: title.clone(),
                        body: body.clone(),
                        actions: Vec::new(),
                    });
                }
            }
            SessionEvent::Error(message) => {
                use gpui_kit::component::WindowExt as _;
                window.push_notification(message.clone(), cx);
            }
            _ => {}
        }
    }

    fn select_guild(
        &mut self,
        guild: Option<Snowflake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    fn current_channel(&self, cx: &App) -> Option<Snowflake> {
        self.chat
            .as_ref()
            .map(|chat| chat.read(cx).channel())
            .or_else(|| self.forum.as_ref().map(|forum| forum.read(cx).channel()))
    }

    fn open_panel(&mut self, kind: PanelKind, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .panel
            .as_ref()
            .is_some_and(|p| *p.read(cx).kind() == kind)
        {
            self.panel = None;
            cx.notify();
            return;
        }
        let session = self.session.clone();
        let panel = cx.new(|cx| MessagePanel::new(session, kind, cx));
        self._panel_subscription = Some(cx.subscribe_in(
            &panel,
            window,
            |this, _, event: &PanelEvent, window, cx| match event {
                PanelEvent::Close => {
                    this.panel = None;
                    cx.notify();
                }
                PanelEvent::Jump { channel, message } => {
                    let (channel, message) = (*channel, *message);
                    this.open_channel_anywhere(channel, window, cx);
                    if let Some(chat) = &this.chat {
                        chat.update(cx, |chat, cx| chat.jump_to(channel, message, cx));
                    }
                }
            },
        ));
        self.panel = Some(panel);
        cx.notify();
    }

    fn show_friends(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    FriendsEvent::OpenProfile(user) => {
                        open_profile(this.session.clone(), *user, None, window, cx)
                    }
                },
            ));
            self.friends = Some(friends);
        }
        cx.notify();
    }

    fn open_dm(&mut self, user: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let window_handle = window.window_handle();
        self.session.update(cx, |session, cx| {
            session.open_dm(user, cx, move |channel, cx| {
                window_handle
                    .update(cx, |_, window, cx| {
                        this.update(cx, |this, cx| {
                            this.open_channel_anywhere(channel, window, cx)
                        })
                        .ok();
                    })
                    .ok();
            })
        });
    }

    fn open_channel(&mut self, channel: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        self.showing_friends = false;
        if self.current_channel(cx) == Some(channel) {
            return;
        }
        let (guild, is_forum) = self
            .session
            .read(cx)
            .store
            .channels
            .get(&channel)
            .map(|c| {
                (
                    c.guild_id,
                    matches!(c.kind, ChannelType::GuildForum | ChannelType::GuildMedia),
                )
            })
            .unwrap_or_default();
        self.last_channel.insert(guild, channel);
        if let Some(guild) = guild {
            self.session.update(cx, |session, _| {
                session.subscribe_guild(guild, Some(channel))
            });
        }
        let session = self.session.clone();
        if is_forum {
            let forum = cx.new(|cx| ForumView::new(session, channel, window, cx));
            self._chat_subscription = Some(cx.subscribe_in(
                &forum,
                window,
                |this, _, event: &ForumEvent, window, cx| match event {
                    ForumEvent::OpenThread(thread) => this.open_channel(*thread, window, cx),
                },
            ));
            self.forum = Some(forum);
            self.chat = None;
            cx.notify();
            return;
        }
        self.forum = None;
        let chat = cx.new(|cx| ChatView::new(session, channel, window, cx));
        self._chat_subscription = Some(cx.subscribe_in(
            &chat,
            window,
            move |this, _, event: &ChatEvent, window, cx| match event {
                ChatEvent::OpenChannel(channel) => this.open_channel_anywhere(*channel, window, cx),
                ChatEvent::OpenProfile(user) => {
                    open_profile(this.session.clone(), *user, guild, window, cx);
                }
                ChatEvent::Notify(message) => {
                    use gpui_kit::component::WindowExt as _;
                    window.push_notification(message.clone(), cx);
                }
                ChatEvent::ShowPins => this.open_panel(PanelKind::Pins(channel), window, cx),
                ChatEvent::ShowMentions => this.open_panel(PanelKind::Mentions, window, cx),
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
                    this.show_members = !this.show_members;
                    cx.notify();
                }
            },
        ));
        self.chat = Some(chat);
        cx.notify();
    }

    /// Opens a channel from a link, switching guilds if needed.
    fn open_channel_anywhere(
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
        self.selected_guild = target.guild_id;
        self.open_channel(channel, window, cx);
    }

    fn toggle_category(&mut self, category: Snowflake, cx: &mut Context<Self>) {
        if !self.collapsed_categories.remove(&category) {
            self.collapsed_categories.insert(category);
        }
        cx.notify();
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let session = self.session.read(cx);
        let store = &session.store;

        if store.me.is_none() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(palette.text_muted)
                .child("Connecting to Discord…");
        }

        let this = cx.weak_entity();
        let rail = render_rail(
            Rail::from_store(store),
            self.selected_guild,
            &self.expanded_folders,
            Rc::new({
                let this = this.clone();
                move |guild, window, cx| {
                    this.update(cx, |this, cx| this.select_guild(guild, window, cx))
                        .ok();
                }
            }),
            Rc::new({
                let this = this.clone();
                move |folder, _, cx| {
                    this.update(cx, |this, cx| {
                        if !this.expanded_folders.remove(&folder) {
                            this.expanded_folders.insert(folder);
                        }
                        cx.notify();
                    })
                    .ok();
                }
            }),
        );

        let selected_channel = self.current_channel(cx);
        let on_select: SelectChannel = Rc::new({
            let this = this.clone();
            move |channel, window, cx| {
                this.update(cx, |this, cx| this.open_channel(channel, window, cx))
                    .ok();
            }
        });
        let sidebar = match self.selected_guild {
            Some(guild) => {
                let on_toggle: SelectChannel = Rc::new({
                    let this = this.clone();
                    move |category, _, cx| {
                        this.update(cx, |this, cx| this.toggle_category(category, cx))
                            .ok();
                    }
                });
                render_guild_sidebar(
                    store,
                    guild,
                    selected_channel,
                    &self.collapsed_categories,
                    on_select,
                    on_toggle,
                )
            }
            None => render_dm_sidebar(store, selected_channel, self.showing_friends, on_select, {
                let this = this.clone();
                move |window, cx| {
                    this.update(cx, |this, cx| this.show_friends(window, cx))
                        .ok();
                }
            }),
        };
        let user_panel = render_user_panel(&self.session, cx);

        let on_user: OnUser = Rc::new({
            let this = this.clone();
            move |user, window, cx| {
                this.update(cx, |this, cx| {
                    open_profile(this.session.clone(), user, this.selected_guild, window, cx)
                })
                .ok();
            }
        });
        let side_panel = self.panel.clone().map(|p| p.into_any_element());
        let members = selected_channel
            .filter(|_| self.show_members && side_panel.is_none())
            .and_then(|channel| store.channels.get(&channel))
            .and_then(|channel| match channel.guild_id {
                Some(guild) if !channel.kind.is_voice() => {
                    Some(render_guild_members(store, guild, on_user.clone()))
                }
                None if channel.kind == ChannelType::GroupDm => {
                    Some(render_group_members(store, channel.id, on_user.clone()))
                }
                _ => None,
            });

        let mentions: u32 = store
            .guilds
            .keys()
            .map(|g| store.guild_mentions(*g))
            .chain(
                store
                    .private_channels
                    .iter()
                    .map(|c| store.mention_count(*c)),
            )
            .sum();
        let title = if mentions > 0 {
            format!("({mentions}) CrabCord")
        } else {
            "CrabCord".to_owned()
        };
        window.set_window_title(&title);

        let reconnecting = session.connection == ConnectionState::Reconnecting;
        let friends = self
            .friends
            .clone()
            .filter(|_| self.showing_friends && self.selected_guild.is_none());
        let main = match (&self.chat, friends) {
            (_, Some(friends)) => friends.into_any_element(),
            (Some(chat), None) => chat.clone().into_any_element(),
            (None, None) if self.forum.is_some() => self
                .forum
                .clone()
                .map(|f| f.into_any_element())
                .unwrap_or_else(|| div().into_any_element()),
            (None, None) => div()
                .size_full()
                .bg(palette.chat)
                .flex()
                .items_center()
                .justify_center()
                .text_color(palette.text_faint)
                .child("Pick a conversation to get started.")
                .into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .when(reconnecting, |s| {
                s.child(
                    div()
                        .flex_none()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(palette.idle)
                        .text_xs()
                        .text_color(gpui_kit::black())
                        .child("Connection lost. Reconnecting…"),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(rail)
                    .child(
                        div()
                            .flex_none()
                            .w(px(240.))
                            .h_full()
                            .flex()
                            .flex_col()
                            .bg(palette.sidebar)
                            .child(div().flex_1().min_h_0().child(sidebar))
                            .child(user_panel),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(main))
                    .children(side_panel)
                    .children(members),
            )
    }
}

//! The main layout once logged in: guild rail, sidebar and chat.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crabcord_api::Snowflake;
use crabcord_store::{Change, Store};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, TitleBar, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::chat::{ChatEvent, ChatView};
use super::forum::{ForumEvent, ForumView};
use super::friends::{FriendsEvent, FriendsView};
use super::guild_rail::{OnOpenDm, OnSelectGuild, OnToggleFolder, RailView};
use super::members::{MemberListView, MemberSource, OnUser};
use super::menus::{channel_menu, guild_menu};
use super::panel::{MessagePanel, PanelEvent, PanelKind, parse_search};
use super::profile::open_profile;
use super::server_settings::{ServerSettingsEvent, ServerSettingsView};
use super::settings_view::{SettingsEvent, SettingsView};
use super::sidebar::{OnFriends, SelectChannel, SidebarHandlers, SidebarSelection, SidebarView};
use super::switcher::{QuickSwitcher, SwitcherEvent, Target as SwitcherTarget};
use super::user_panel::render_user_panel;
use super::voice_settings::VoiceSettingsView;
use crate::actions::{
    JumpToOldestUnread, MarkServerRead, NavigateBack, NavigateForward, NextChannel,
    NextMentionChannel, NextServer, NextUnreadChannel, OpenEmojiPicker, OpenHelp, OpenSettings,
    PreviousChannel, PreviousMentionChannel, PreviousServer, PreviousUnreadChannel, ReturnToCall,
    ShowShortcuts, StartCall, ToggleDeafen, ToggleInbox, ToggleMemberList, ToggleMute, TogglePins,
    ToggleQuickSwitcher, ToggleStreamerMode, UploadFile,
};
use crate::session::{ConnectionState, Session, SessionEvent};
use crate::settings::AppSettings;
use crate::theme::palette;
use crate::voice::VoiceStatus;
use crabcord_api::SearchScope;
use crabcord_api::models::{ChannelType, Status};

/// Forum-style channels open a thread list instead of a chat.
fn is_forum(kind: ChannelType) -> bool {
    matches!(kind, ChannelType::GuildForum | ChannelType::GuildMedia)
}

pub struct Workspace {
    session: Entity<Session>,
    /// What this view shows from the session itself, outside its child views.
    overview: Overview,
    /// `None` is the DM home.
    selected_guild: Option<Snowflake>,
    /// The last channel opened in each guild (and in the DM home).
    last_channel: HashMap<Option<Snowflake>, Snowflake>,
    collapsed_categories: HashSet<Snowflake>,
    expanded_folders: HashSet<i64>,
    show_members: bool,
    member_list: Entity<MemberListView>,
    /// Chats opened recently, oldest first, kept to restore drafts and
    /// scroll positions.
    recent_chats: Vec<Entity<ChatView>>,
    /// Forum post lists loaded in the last few minutes, by channel.
    recent_forums: HashMap<Snowflake, (Instant, Entity<ForumView>)>,
    rail: Entity<RailView>,
    sidebar: Entity<SidebarView>,
    showing_friends: bool,
    /// Channels to go back and forward to, most recent last.
    back: Vec<Snowflake>,
    forward: Vec<Snowflake>,
    /// Set while moving through that history, so it isn't recorded again.
    navigating: bool,
    /// Whether the channel from the last session has been reopened.
    restored: bool,
    friends: Option<Entity<FriendsView>>,
    _friends_subscription: Option<Subscription>,
    panel: Option<Entity<MessagePanel>>,
    _panel_subscription: Option<Subscription>,
    focus_handle: FocusHandle,
    switcher: Option<(Entity<QuickSwitcher>, Subscription)>,
    settings: Option<(Entity<SettingsView>, Subscription)>,
    server_settings: Option<(Entity<ServerSettingsView>, Subscription)>,
    chat: Option<Entity<ChatView>>,
    forum: Option<Entity<ForumView>>,
    _chat_subscription: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

/// The session state the workspace draws itself: the title's mention count,
/// the connection banner and the user panel. Redrawing only when it changes
/// keeps presence, typing and message traffic from elsewhere off the screen;
/// the chat, lists and rail redraw themselves.
#[derive(Default, PartialEq)]
struct Overview {
    connection: Option<ConnectionState>,
    mentions: u32,
    status: Option<(Status, Option<String>)>,
    muted: bool,
    deafened: bool,
    call: Option<(Snowflake, VoiceStatus, bool, Option<String>, bool)>,
    incoming_call: Option<Snowflake>,
}

impl Overview {
    fn of(session: &Session) -> Self {
        let store = &session.store;
        let mentions = store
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
        Self {
            connection: store.me.is_some().then_some(session.connection),
            mentions,
            status: store
                .me
                .is_some()
                .then(|| super::user_panel::my_status(session)),
            muted: session.voice_settings.muted(),
            deafened: session.voice_settings.deafened(),
            call: session.voice.as_ref().map(|call| {
                (
                    call.channel_id,
                    call.status,
                    call.error.is_some(),
                    call.privacy_code.clone(),
                    call.video_source.is_some(),
                )
            }),
            incoming_call: session.incoming_call,
        }
    }
}

impl Workspace {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&session, |this, session, cx| {
                let overview = Overview::of(session.read(cx));
                if overview != this.overview {
                    this.overview = overview;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&session, window, Self::on_session_event),
            // The push-to-talk key's release goes to whichever app has focus.
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.session.read(cx).voice_settings.control.release_ptt();
                }
            }),
        ];
        let member_list = {
            let this = cx.weak_entity();
            let on_user: OnUser = Rc::new({
                let this = this.clone();
                move |user, window, cx| {
                    this.update(cx, |this, cx| {
                        open_profile(this.session.clone(), user, this.selected_guild, window, cx);
                    })
                    .ok();
                }
            });
            let on_message: OnUser = Rc::new(move |user, window, cx| {
                this.update(cx, |this, cx| this.open_dm(user, window, cx))
                    .ok();
            });
            let session = session.clone();
            cx.new(|cx| MemberListView::new(session, on_user, on_message, cx))
        };
        let rail = {
            let this = cx.weak_entity();
            let on_select: OnSelectGuild = Rc::new({
                let this = this.clone();
                move |guild, window, cx| {
                    this.update(cx, |this, cx| this.select_guild(guild, window, cx))
                        .ok();
                }
            });
            let on_toggle_folder: OnToggleFolder = Rc::new({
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
            });
            let on_open_dm: OnOpenDm = Rc::new(move |channel, window, cx| {
                this.update(cx, |this, cx| {
                    this.open_channel_anywhere(channel, window, cx);
                })
                .ok();
            });
            let session = session.clone();
            cx.new(|cx| RailView::new(session, on_select, on_toggle_folder, on_open_dm, cx))
        };
        let sidebar = {
            let this = cx.weak_entity();
            let on_select: SelectChannel = Rc::new({
                let this = this.clone();
                move |channel, window, cx| {
                    this.update(cx, |this, cx| this.open_channel(channel, window, cx))
                        .ok();
                }
            });
            let on_toggle_category: SelectChannel = Rc::new({
                let this = this.clone();
                move |category, _, cx| {
                    this.update(cx, |this, cx| this.toggle_category(category, cx))
                        .ok();
                }
            });
            let on_friends: OnFriends = Rc::new(move |window, cx| {
                this.update(cx, |this, cx| this.show_friends(window, cx))
                    .ok();
            });
            let handlers = SidebarHandlers {
                on_select,
                on_toggle_category,
                on_friends,
                menu: channel_menu(session.clone()),
                guild_menu: guild_menu(session.clone()),
            };
            let session = session.clone();
            cx.new(|cx| SidebarView::new(session, handlers, cx))
        };
        let mut this = Self {
            overview: Overview::default(),
            recent_chats: Vec::new(),
            recent_forums: HashMap::new(),
            rail,
            sidebar,
            member_list,
            session,
            selected_guild: None,
            last_channel: HashMap::new(),
            collapsed_categories: HashSet::new(),
            expanded_folders: HashSet::new(),
            show_members: AppSettings::get(cx).show_member_list,
            showing_friends: true,
            back: Vec::new(),
            forward: Vec::new(),
            navigating: false,
            restored: false,
            friends: None,
            _friends_subscription: None,
            panel: None,
            _panel_subscription: None,
            focus_handle: cx.focus_handle(),
            switcher: None,
            settings: None,
            server_settings: None,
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
                            this.open_channel_anywhere(channel, window, cx);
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
                self.recent_chats
                    .retain(|chat| store.channels.contains_key(&chat.read(cx).channel()));
                // Reopen where the last session left off, once.
                if !self.restored {
                    self.restored = true;
                    if let Some(channel) = AppSettings::get(cx).last_channel {
                        self.open_channel_anywhere(channel, window, cx);
                    }
                }
                cx.notify();
            }
            // The open channel was deleted or the DM closed.
            SessionEvent::Changed(Change::Channels(_)) => {
                let store = &self.session.read(cx).store;
                self.recent_chats
                    .retain(|chat| store.channels.contains_key(&chat.read(cx).channel()));
                let gone = self
                    .current_channel(cx)
                    .is_some_and(|c| !self.session.read(cx).store.channels.contains_key(&c));
                if gone {
                    self.chat = None;
                    self.forum = None;
                    if self.selected_guild.is_none() {
                        self.show_friends(window, cx);
                    }
                }
                // Names in the user panel's call details may have changed.
                cx.notify();
            }
            // The user panel shows the user's name, avatar and call location.
            SessionEvent::Changed(Change::User | Change::Guild(_) | Change::Guilds) => {
                cx.notify();
            }
            SessionEvent::OpenServerSettings(guild) => {
                self.open_server_settings(*guild, window, cx);
            }
            SessionEvent::OpenModal(modal) => {
                super::modal::open_app_modal(self.session.clone(), modal.clone(), window, cx);
            }
            SessionEvent::AuthorizeActivity {
                app,
                scopes,
                nonce,
                args,
            } => open_activity_authorize(
                self.session.clone(),
                app.clone(),
                scopes,
                nonce.clone(),
                args.clone(),
                window,
                cx,
            ),
            SessionEvent::OpenActivityLink(url) => {
                super::links::open_masked(url.to_string(), window, cx);
            }
            SessionEvent::Speak {
                channel,
                text,
                tts,
                notifies,
            } => {
                let settings = AppSettings::get(cx);
                let open = self
                    .shown_chat()
                    .is_some_and(|chat| chat.read(cx).channel() == *channel);
                let read = settings.tts_notifications.reads(open, *notifies);
                if settings.sounds_enabled() && (read || *tts && settings.tts && open) {
                    crate::tts::speak(text);
                }
            }
            SessionEvent::Notify {
                channel,
                title,
                body,
            } => {
                let enabled = AppSettings::get(cx).notifications_enabled();
                let viewing = !enabled
                    || window.is_window_active()
                        && self
                            .shown_chat()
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
            SessionEvent::Error(message) | SessionEvent::Notice(message) => {
                window.push_notification(message.clone(), cx);
            }
            SessionEvent::OpenChannel(channel) => {
                self.open_channel_anywhere(*channel, window, cx);
            }
            SessionEvent::Mention(user) => {
                if let Some(chat) = self.shown_chat().cloned() {
                    let mention = format!("<@{user}> ");
                    chat.update(cx, |chat, cx| chat.insert_text(&mention, window, cx));
                }
            }
            SessionEvent::ShowPreview(guild) => {
                // Discovery, where it was asked for, makes way for it.
                window.close_dialog(cx);
                self.select_guild(Some(*guild), window, cx);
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

    fn toggle_switcher(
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
        let switcher = cx.new(|cx| QuickSwitcher::new(session, window, cx));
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

    fn step_channel(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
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
    fn step_to(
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
    fn step_server(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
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
    fn navigate(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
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
    fn with_shown_chat(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut ChatView, &mut Context<ChatView>),
    ) {
        if let Some(chat) = self.shown_chat().cloned() {
            chat.update(cx, f);
        }
    }

    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let control = session.read(cx).voice_settings.control.clone();
        let voice_panel: AnyView = cx.new(|cx| VoiceSettingsView::new(control, cx)).into();
        let view = cx.new(|cx| SettingsView::new(session, Some(voice_panel), window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &SettingsEvent, window, cx| match event {
                SettingsEvent::Close => {
                    this.settings = None;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }
            },
        );
        self.settings = Some((view, subscription));
        cx.notify();
    }

    /// Holding the backtick key opens the mic in push-to-talk mode while
    /// CrabCord has focus; `global_ptt` covers the rest of the desktop.
    fn push_to_talk(&mut self, key: &str, pressed: bool, cx: &mut Context<Self>) {
        if key != "`" || AppSettings::get(cx).input_mode != crate::settings::InputMode::PushToTalk {
            return;
        }
        let control = self.session.read(cx).voice_settings.control.clone();
        control
            .ptt_active
            .store(pressed, std::sync::atomic::Ordering::Relaxed);
        cx.stop_propagation();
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
                    this.jump_to_message(*channel, *message, window, cx);
                }
            },
        ));
        self.panel = Some(panel);
        cx.notify();
    }

    /// A server that was only being previewed goes once something else
    /// is opened, as in Discord.
    fn leave_preview_for(&mut self, next: Option<Snowflake>, cx: &mut Context<Self>) {
        if let Some(previewed) = self.selected_guild.filter(|guild| Some(*guild) != next) {
            self.session
                .update(cx, |session, cx| session.stop_previewing(previewed, cx));
        }
    }

    fn show_friends(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_preview_for(None, cx);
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
                    FriendsEvent::OpenProfile(user) => {
                        open_profile(this.session.clone(), *user, None, window, cx);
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
                            this.open_channel_anywhere(channel, window, cx);
                        })
                        .ok();
                    })
                    .ok();
            });
        });
    }

    /// Discord's top bar: where the user is, the inbox, and on Linux and
    /// Windows the window controls.
    /// The card for a DM call ringing you, with Accept and Decline.
    fn render_incoming_call(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = palette();
        let session = self.session.read(cx);
        let channel = session.store.channels.get(&session.incoming_call?)?;
        let name = session.store.private_channel_name(channel);
        let (url, _) = super::sidebar::private_channel_avatar(&session.store, channel);
        let (accept, decline) = (self.session.clone(), self.session.clone());
        Some(
            div()
                .absolute()
                .top(px(48.))
                .right(px(16.))
                .w(px(260.))
                .p_3()
                .rounded_lg()
                .bg(palette.panel)
                .border_1()
                .border_color(palette.divider)
                .shadow_lg()
                .flex()
                .items_center()
                .gap_3()
                .child(super::avatar::avatar(url, px(40.), None))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("Incoming call…"),
                        ),
                )
                .child(
                    Button::new("decline-call")
                        .icon(Icon::new(IconName::PhoneOff))
                        .danger()
                        .tooltip("Decline")
                        .on_click(move |_, _, cx| decline.update(cx, |s, cx| s.decline_call(cx))),
                )
                .child(
                    Button::new("accept-call")
                        .icon(Icon::new(IconName::Phone))
                        .success()
                        .tooltip("Accept")
                        .on_click(move |_, _, cx| accept.update(cx, |s, cx| s.accept_call(cx))),
                )
                .into_any_element(),
        )
    }

    fn render_title_bar(&self, place: String, cx: &Context<Self>) -> impl IntoElement {
        let palette = palette();
        TitleBar::new()
            .h(px(32.))
            .on_close_window(|_, window, cx| {
                #[cfg(target_os = "linux")]
                super::closing_main_window(cx);
                window.remove_window();
            })
            .child(div().flex_1())
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text)
                    .truncate()
                    .child(place),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .pr_2()
                    .child(
                        div()
                            .id("saved-messages")
                            .p_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_color(palette.text_subtle)
                            .hover(|s| s.text_color(palette.text))
                            .child(Icon::new(IconName::Bookmark).size_5())
                            .tooltip(super::tip("Saved Messages"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_panel(PanelKind::Saved, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("inbox")
                            .p_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_color(palette.text_subtle)
                            .hover(|s| s.text_color(palette.text))
                            .child(Icon::new(IconName::Inbox).size_5())
                            .tooltip(super::tip("Inbox"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_panel(PanelKind::Mentions, window, cx);
                            })),
                    ),
            )
    }

    fn open_server_settings(
        &mut self,
        guild: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        let view = cx.new(|cx| ServerSettingsView::new(session, guild, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &ServerSettingsEvent, window, cx| match event {
                ServerSettingsEvent::Close => {
                    this.server_settings = None;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }
            },
        );
        self.server_settings = Some((view, subscription));
        cx.notify();
    }

    /// The chat on screen: none while Friends or Settings covers it.
    fn shown_chat(&self) -> Option<&Entity<ChatView>> {
        let on_friends_page = self.showing_friends && self.selected_guild.is_none();
        self.chat.as_ref().filter(|_| {
            !on_friends_page && self.settings.is_none() && self.server_settings.is_none()
        })
    }

    fn open_channel(&mut self, channel: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        self.showing_friends = false;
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
                ChatEvent::OpenProfile(user) => {
                    open_profile(this.session.clone(), *user, guild, window, cx);
                }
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
                    this.show_members = !this.show_members;
                    cx.notify();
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
    fn jump_to_message(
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

    fn toggle_category(&mut self, category: Snowflake, cx: &mut Context<Self>) {
        if !self.collapsed_categories.remove(&category) {
            self.collapsed_categories.insert(category);
        }
        cx.notify();
    }
}

impl Workspace {
    fn sidebar_selection(&self, cx: &App) -> SidebarSelection {
        let on_friends_page = self.showing_friends && self.selected_guild.is_none();
        // The last chat stays alive behind the Friends page; it isn't shown.
        let selected_channel = self.current_channel(cx).filter(|_| !on_friends_page);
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
            collapsed: self.collapsed_categories.clone(),
        }
    }

    /// Whose members to show beside the chat, if the list is visible.
    fn member_source(&self, window: &Window, cx: &App) -> Option<MemberSource> {
        // Like Discord, give a narrow window's width to the chat.
        let fits = window.viewport_size().width >= px(MEMBER_LIST_MIN_WINDOW_WIDTH);
        let on_friends_page = self.showing_friends && self.selected_guild.is_none();
        if !self.show_members || !fits || on_friends_page || self.panel.is_some() {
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

/// How many channels back the back shortcut remembers.
const MAX_HISTORY: usize = 50;

/// How many recently opened chats keep their view.
const KEPT_CHATS: usize = 8;

/// How long a forum's post list is reused before it's fetched again.
const FORUM_REUSE: Duration = Duration::from_secs(120);

/// Below this window width the member list is hidden to keep the chat
/// readable.
const MEMBER_LIST_MIN_WINDOW_WIDTH: f32 = 1100.;

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let (selected_guild, expanded) = (self.selected_guild, self.expanded_folders.clone());
        self.rail
            .update(cx, |rail, cx| rail.sync(selected_guild, &expanded, cx));
        // Only the chat on screen marks messages read.
        let shown = self.shown_chat().cloned();
        let member_source = self.member_source(window, cx);
        // The shown chat draws the member list under its own header.
        let chat_members = member_source
            .filter(|_| shown.is_some())
            .map(|_| AnyView::from(self.member_list.clone()));
        for chat in &self.recent_chats {
            let is_shown = shown.as_ref() == Some(chat);
            chat.update(cx, |chat, cx| {
                chat.set_shown(is_shown, cx);
                chat.set_aside(chat_members.clone().filter(|_| is_shown), cx);
            });
        }
        let selection = self.sidebar_selection(cx);
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.sync(selection, cx));
        if let Some(source) = member_source {
            self.member_list
                .update(cx, |list, cx| list.set_source(source, cx));
        }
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

        let rail = self
            .rail
            .clone()
            .cached(StyleRefinement::default().flex_none().w(px(72.)).h_full());
        let sidebar = self
            .sidebar
            .clone()
            .cached(StyleRefinement::default().size_full());

        let user_panel = render_user_panel(&self.session, cx);

        let side_panel = self.panel.clone().map(|p| p.into_any_element());
        let members = member_source.filter(|_| shown.is_none()).map(|_| {
            self.member_list
                .clone()
                .cached(
                    StyleRefinement::default()
                        .flex_none()
                        .w(super::members::MEMBER_LIST_WIDTH)
                        .h_full(),
                )
                .into_any_element()
        });

        let mentions = self.overview.mentions;
        let title = if mentions > 0 {
            format!("({mentions}) CrabCord")
        } else {
            "CrabCord".to_owned()
        };
        window.set_window_title(&title);

        let reconnecting = session.connection == ConnectionState::Reconnecting;
        let on_friends_page = self.showing_friends && self.selected_guild.is_none();
        let place = match self.selected_guild.and_then(|g| store.guilds.get(&g)) {
            Some(guild) => guild.properties.name.clone(),
            None if on_friends_page => "Friends".to_owned(),
            None => "Direct Messages".to_owned(),
        };
        let title_bar = self.render_title_bar(place, cx);
        let friends = self.friends.clone().filter(|_| on_friends_page);
        let main = if let Some(friends) = friends {
            friends.into_any_element()
        } else if let Some(chat) = &self.chat {
            // Not cached itself: a cached view redraws every cached view
            // inside it whenever it redraws, which would take the message
            // rows (cached on their own) along with each typing update.
            chat.clone().into_any_element()
        } else if let Some(forum) = &self.forum {
            forum.clone().into_any_element()
        } else {
            div()
                .size_full()
                .bg(palette.chat)
                .flex()
                .items_center()
                .justify_center()
                .text_color(palette.text_faint)
                .child("Pick a conversation to get started.")
                .into_any_element()
        };

        let switcher = self.switcher.as_ref().map(|(switcher, _)| {
            deferred(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .justify_center()
                    .items_start()
                    .pt(px(120.))
                    .bg(gpui_kit::black().opacity(0.4))
                    .child(switcher.clone()),
            )
            .with_priority(2)
        });

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .key_context("Workspace")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.push_to_talk(event.keystroke.key.as_str(), true, cx);
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                this.push_to_talk(event.keystroke.key.as_str(), false, cx);
            }))
            .on_action(cx.listener(Self::toggle_switcher))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(|this, _: &PreviousChannel, window, cx| {
                this.step_channel(-1, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &NextChannel, window, cx| this.step_channel(1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &PreviousUnreadChannel, window, cx| {
                this.step_to(-1, Store::is_unread, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextUnreadChannel, window, cx| {
                this.step_to(1, Store::is_unread, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousMentionChannel, window, cx| {
                this.step_to(-1, |s, c| s.mention_count(c) > 0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextMentionChannel, window, cx| {
                this.step_to(1, |s, c| s.mention_count(c) > 0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousServer, window, cx| {
                this.step_server(-1, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &NextServer, window, cx| this.step_server(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &NavigateBack, window, cx| this.navigate(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &NavigateForward, window, cx| {
                this.navigate(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleInbox, window, cx| {
                this.open_panel(PanelKind::Mentions, window, cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePins, window, cx| {
                if let Some(channel) = this.current_channel(cx) {
                    this.open_panel(PanelKind::Pins(channel), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleMute, _, cx| {
                this.session.update(cx, Session::toggle_mute);
            }))
            .on_action(cx.listener(|this, _: &ToggleDeafen, _, cx| {
                this.session.update(cx, Session::toggle_deafen);
            }))
            .on_action(cx.listener(|this, _: &MarkServerRead, _, cx| {
                if let Some(guild) = this.selected_guild {
                    this.session
                        .update(cx, |s, cx| s.mark_guild_read(guild, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &JumpToOldestUnread, _, cx| {
                this.with_shown_chat(cx, ChatView::jump_to_oldest_unread);
            }))
            .on_action(cx.listener(|this, _: &UploadFile, _, cx| {
                this.with_shown_chat(cx, |chat, cx| chat.pick_files(cx));
            }))
            .on_action(cx.listener(|this, _: &OpenEmojiPicker, window, cx| {
                this.with_shown_chat(cx, |chat, cx| chat.open_composer_emoji(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ReturnToCall, window, cx| {
                let call = this.session.read(cx).voice.as_ref().map(|c| c.channel_id);
                if let Some(channel) = call {
                    this.open_channel_anywhere(channel, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &StartCall, _, cx| {
                let Some(channel) = this.current_channel(cx) else {
                    return;
                };
                let private = this
                    .session
                    .read(cx)
                    .store
                    .channels
                    .get(&channel)
                    .is_some_and(|c| c.kind.is_private());
                if private {
                    this.session.update(cx, |s, cx| s.start_call(channel, cx));
                }
            }))
            .on_action(|_: &OpenHelp, _, cx| cx.open_url("https://support.discord.com"))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| {
                if this.settings.is_none() {
                    this.open_settings(&OpenSettings, window, cx);
                }
                if let Some((settings, _)) = &this.settings {
                    settings.update(cx, |settings, cx| settings.show_keybinds(cx));
                }
            }))
            .on_action(|_: &ToggleStreamerMode, _, cx| {
                AppSettings::update(cx, |s| s.streamer_mode = !s.streamer_mode);
            })
            .on_action(cx.listener(|this, _: &ToggleMemberList, _, cx| {
                this.show_members = !this.show_members;
                cx.notify();
            }))
            .children(switcher)
            .children(self.render_incoming_call(cx))
            .child(title_bar)
            .when(AppSettings::get(cx).streamer_mode, |s| {
                s.child(
                    div()
                        .flex_none()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .bg(palette.accent)
                        .text_xs()
                        .text_color(gpui_kit::white())
                        .child("Streamer Mode is on.")
                        .child(
                            div()
                                .id("streamer-mode-off")
                                .font_weight(FontWeight::BOLD)
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .child("Turn off")
                                .on_click(|_, _, cx| {
                                    AppSettings::update(cx, |s| s.streamer_mode = false);
                                }),
                        ),
                )
            })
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
            .when_some(self.settings.as_ref(), |s, (settings, _)| {
                s.child(div().flex_1().min_h_0().child(settings.clone()))
            })
            .when_some(
                self.server_settings
                    .as_ref()
                    .filter(|_| self.settings.is_none()),
                |s, (settings, _)| s.child(div().flex_1().min_h_0().child(settings.clone())),
            )
            .when(
                self.settings.is_none() && self.server_settings.is_none(),
                |s| {
                    s.child(
                        // Discord's frame: the page right of the server rail has
                        // a rounded top-left edge, and the user panel floats
                        // under both the rail and the channel list.
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .bg(palette.rail)
                            .child(
                                div()
                                    .flex_none()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div().flex_1().min_h_0().flex().child(rail).child(
                                            div()
                                                .flex_none()
                                                .w(super::sidebar::SIDEBAR_WIDTH)
                                                .h_full()
                                                .bg(palette.sidebar)
                                                .border_t_1()
                                                .border_l_1()
                                                .border_color(palette.divider)
                                                .rounded_tl(px(12.))
                                                .overflow_hidden()
                                                .child(sidebar),
                                        ),
                                    )
                                    .child(user_panel),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .border_t_1()
                                    .border_color(palette.divider)
                                    .child(main),
                            )
                            .children(side_panel)
                            .children(members),
                    )
                },
            )
    }
}

/// What an OAuth2 scope lets an app do, in words.
fn scope_description(scope: &str) -> String {
    match scope {
        "identify" => "Know your username, avatar and banner".into(),
        "email" => "Know your email address".into(),
        "guilds" => "Know what servers you're in".into(),
        "guilds.members.read" => "Read your member details in servers".into(),
        "connections" => "Know your linked accounts".into(),
        "rpc.voice.read" => "Know who's talking in your calls".into(),
        "rpc.activities.write" | "activities.write" => "Show what you're doing in it".into(),
        "applications.commands" => "Use its commands".into(),
        "relationships.read" => "Know who your friends are".into(),
        other => other.to_owned(),
    }
}

/// Asks whether an activity may access your account, like Discord's
/// authorization screen; the answer goes back to the activity either way.
fn open_activity_authorize(
    session: Entity<Session>,
    app: String,
    scopes: &[String],
    nonce: String,
    args: serde_json::Value,
    window: &mut Window,
    cx: &mut App,
) {
    let lines: Vec<String> = scopes
        .iter()
        .map(|s| format!("• {}", scope_description(s)))
        .collect();
    let answered = std::rc::Rc::new(std::cell::Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (approve, decline) = (session.clone(), session.clone());
        let (nonce_ok, args_ok) = (nonce.clone(), args.clone());
        let (nonce_no, args_no) = (nonce.clone(), args.clone());
        let (answered_ok, answered_no) = (answered.clone(), answered.clone());
        dialog
            .title(format!("{app} wants to access your Discord account"))
            .description(format!("It will be able to:\n{}", lines.join("\n")))
            .ok_text("Authorize")
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                answered_ok.set(true);
                let (nonce, args) = (nonce_ok.clone(), args_ok.clone());
                approve.update(cx, |s, cx| {
                    s.answer_activity_authorize(nonce, args, true, cx);
                });
                true
            })
            .on_close(move |_, _, cx| {
                if !answered_no.replace(true) {
                    let (nonce, args) = (nonce_no.clone(), args_no.clone());
                    decline.update(cx, |s, cx| {
                        s.answer_activity_authorize(nonce, args, false, cx);
                    });
                }
            })
    });
}

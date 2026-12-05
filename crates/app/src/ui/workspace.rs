//! The main layout once logged in: guild rail, sidebar and chat.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crabcord_api::Snowflake;
use crabcord_api::models::Status;
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::chat::ChatView;
use super::forum::ForumView;
use super::friends::FriendsView;
use super::guild_rail::{OnOpenDm, OnSelectGuild, OnToggleFolder, RailView};
use super::members::{MemberListView, OnUser};
use super::menus::{channel_menu, guild_header_menu};
use super::panel::{MessagePanel, PanelEvent, PanelKind};
use super::profile::{POPOUT_WIDTH, ProfileCard, ProfileEvent, open_profile};
use super::server_settings::{ServerSettingsEvent, ServerSettingsView};
use super::sidebar::{OnFriends, SelectChannel, SidebarHandlers, SidebarView};
use super::switcher::QuickSwitcher;
use super::user_panel::render_user_panel;
use super::user_settings::voice::VoiceSettingsView;
use super::user_settings::{SettingsEvent, SettingsView};
use crate::actions::{
    JumpToOldestUnread, MarkServerRead, NavigateBack, NavigateForward, NextChannel,
    NextMentionChannel, NextServer, NextUnreadChannel, OpenEmojiPicker, OpenHelp, OpenSettings,
    PreviousChannel, PreviousMentionChannel, PreviousServer, PreviousUnreadChannel, ReturnToCall,
    ShowShortcuts, StartCall, ToggleDeafen, ToggleInbox, ToggleMemberList, ToggleMute, TogglePins,
    ToggleStreamerMode, UploadFile,
};
use crate::session::VoiceStatus;
use crate::session::{ConnectionState, Session};
use crate::settings::AppSettings;
use crate::theme::palette;

mod events;
mod navigation;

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
    /// The voice channel from last time, offered back in a bar at the top
    /// until it's rejoined or dismissed.
    voice_notice: Option<Snowflake>,
    friends: Option<Entity<FriendsView>>,
    _friends_subscription: Option<Subscription>,
    panel: Option<Entity<MessagePanel>>,
    /// The popout last closed by a click outside it, and when: a click on
    /// its own button closes it that way, and mustn't open it again.
    closed_popout: Option<(PanelKind, Instant)>,
    _panel_subscription: Option<Subscription>,
    focus_handle: FocusHandle,
    switcher: Option<(Entity<QuickSwitcher>, Subscription)>,
    /// The profile beside a one-to-one DM: whose, and the card.
    dm_profile: Option<(Snowflake, Entity<ProfileCard>, Subscription)>,
    /// The profile popped out beside a name or avatar, and where.
    profile_popout: Option<(Entity<ProfileCard>, Point<Pixels>, Subscription)>,
    /// The card for a server tag that was clicked.
    tag_popout: Option<(Entity<super::guild_tag::GuildTagCard>, Point<Pixels>)>,
    settings: Option<(Entity<SettingsView>, Subscription)>,
    server_settings: Option<(Entity<ServerSettingsView>, Subscription)>,
    chat: Option<Entity<ChatView>>,
    forum: Option<Entity<ForumView>>,
    /// Nitro, Shop or Quests, shown instead of the DM home's chat.
    home_page: Option<(super::home_pages::HomePage, AnyView)>,
    /// A server's Server Boosts page, shown instead of the chat.
    boosts: Option<Entity<super::server_boosts::ServerBoosts>>,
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
                        this.show_profile(user, this.selected_guild, window, cx);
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
            let on_home_page: super::sidebar::OnHomePage = Rc::new({
                let this = this.clone();
                move |page, window, cx| {
                    this.update(cx, |this, cx| this.show_home_page(page, window, cx))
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
                on_home_page,
                menu: channel_menu(session.clone()),
                guild_menu: guild_header_menu(session.clone()),
            };
            let session = session.clone();
            cx.new(|cx| SidebarView::new(session, handlers, cx))
        };
        // Server tags beside names anywhere in the window pop out here.
        let this_tag = cx.weak_entity();
        cx.set_global(super::guild_tag::TagClick(Rc::new(
            move |guild, window, cx| {
                this_tag
                    .update(cx, |this, cx| this.show_guild_tag(guild, window, cx))
                    .ok();
            },
        )));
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
            voice_notice: AppSettings::get(cx).last_voice_channel,
            friends: None,
            _friends_subscription: None,
            panel: None,
            closed_popout: None,
            _panel_subscription: None,
            focus_handle: cx.focus_handle(),
            switcher: None,
            profile_popout: None,
            tag_popout: None,
            dm_profile: None,
            settings: None,
            server_settings: None,
            chat: None,
            forum: None,
            boosts: None,
            home_page: None,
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

    fn open_voice_settings(
        &mut self,
        _: &crate::actions::OpenVoiceSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(&OpenSettings, window, cx);
        if let Some((view, _)) = &self.settings {
            view.update(cx, |view, cx| view.show_voice(cx));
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
        self.session
            .read(cx)
            .voice_settings
            .control
            .ptt_active
            .store(pressed, std::sync::atomic::Ordering::Relaxed);
        cx.stop_propagation();
    }

    fn open_panel(&mut self, kind: PanelKind, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .closed_popout
            .take()
            .is_some_and(|(closed, at)| closed == kind && at.elapsed() < Duration::from_millis(300))
        {
            return;
        }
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
                    if let Some(panel) = this.panel.take() {
                        this.closed_popout = Some((panel.read(cx).kind().clone(), Instant::now()));
                    }
                    cx.notify();
                }
                PanelEvent::Show(kind) => {
                    this.panel = None;
                    this.open_panel(kind.clone(), window, cx);
                }
                PanelEvent::Jump { channel, message } => {
                    this.jump_to_message(*channel, *message, window, cx);
                }
            },
        ));
        self.panel = Some(panel);
        cx.notify();
    }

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

    /// Discord's top bar: where the user is, the inbox, and on Linux and
    /// Windows the window controls.
    /// The strip along the top of the window: where you are in the middle,
    /// Discord's inbox and help buttons at the right.
    /// Pops a user's profile out beside the pointer, as Discord does on a
    /// click of their name or avatar: to the right of it, or to the left
    /// near the window's right edge.
    pub(super) fn show_profile(
        &mut self,
        user: Snowflake,
        guild: Option<Snowflake>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        let card = cx.new(|cx| ProfileCard::popout(session, user, guild, cx));
        let subscription = cx.subscribe_in(&card, window, move |this, _, event, window, cx| {
            this.profile_popout = None;
            match event {
                ProfileEvent::OpenFull => {
                    open_profile(this.session.clone(), user, guild, window, cx);
                }
                ProfileEvent::Message(text) => this.message_user(user, text.clone(), window, cx),
            }
            cx.notify();
        });
        let pointer = window.mouse_position();
        let x = if pointer.x + px(28. + POPOUT_WIDTH) < window.viewport_size().width {
            pointer.x + px(28.)
        } else {
            pointer.x - px(28. + POPOUT_WIDTH)
        };
        self.profile_popout = Some((card, point(x, pointer.y - px(20.)), subscription));
        cx.notify();
    }

    /// Discord's bar for a voice channel you were in when you last left:
    /// Reconnect, or close it.
    fn render_voice_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let channel = self.voice_notice?;
        let session = self.session.read(cx);
        if session.voice.is_some() || !session.store.channels.contains_key(&channel) {
            return None;
        }
        let green = crate::theme::hex(0x248046);
        Some(
            div()
                .flex_none()
                .h(px(36.))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .gap_3()
                .bg(green)
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(white())
                .child(Icon::new(IconName::Volume2).size_4())
                .child("You were in a voice channel last time you left Discord.")
                .child(
                    div()
                        .id("voice-notice-reconnect")
                        .h_6()
                        .px_2()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(white())
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(white().opacity(0.1)))
                        .child("Reconnect")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.voice_notice = None;
                            this.session.update(cx, |s, cx| s.join_voice(channel, cx));
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("voice-notice-close")
                        .absolute()
                        .right_3()
                        .cursor_pointer()
                        .child(Icon::new(IconName::X).size_4())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.voice_notice = None;
                            AppSettings::update(cx, |s| s.last_voice_channel = None);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// Pops out the card for `guild`'s server tag beside the pointer.
    pub(super) fn show_guild_tag(
        &mut self,
        guild: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        let card = cx.new(|cx| super::guild_tag::GuildTagCard::new(session, guild, cx));
        let pointer = window.mouse_position();
        let width = px(super::guild_tag::CARD_WIDTH);
        let x = if pointer.x + px(12.) + width < window.viewport_size().width {
            pointer.x + px(12.)
        } else {
            pointer.x - px(12.) - width
        };
        self.tag_popout = Some((card, point(x, pointer.y - px(20.))));
        cx.notify();
    }

    /// The profile card beside a DM with `user`, made the first time.
    fn dm_profile(
        &mut self,
        user: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ProfileCard> {
        if let Some((shown, card, _)) = &self.dm_profile
            && *shown == user
        {
            return card.clone();
        }
        let session = self.session.clone();
        let card = cx.new(|cx| ProfileCard::panel(session, user, cx));
        let subscription =
            cx.subscribe_in(
                &card,
                window,
                move |this, _, event, window, cx| match event {
                    ProfileEvent::OpenFull => {
                        open_profile(this.session.clone(), user, None, window, cx);
                    }
                    ProfileEvent::Message(text) => {
                        this.message_user(user, text.clone(), window, cx);
                    }
                },
            );
        self.dm_profile = Some((user, card.clone(), subscription));
        card
    }

    /// Opens a DM with `user`, sends `text` there, and shows it.
    fn message_user(
        &mut self,
        user: Snowflake,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let window_handle = window.window_handle();
        let session = self.session.clone();
        self.session.update(cx, |s, cx| {
            s.open_dm(user, cx, move |channel, cx| {
                session.update(cx, |s, cx| {
                    s.send_message(channel, crabcord_api::CreateMessage::text(text), cx);
                });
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

    /// Shows or hides the member list, remembered across restarts as
    /// Discord does.
    fn toggle_members(&mut self, cx: &mut Context<Self>) {
        self.show_members = !self.show_members;
        let shown = self.show_members;
        AppSettings::update(cx, |s| s.show_member_list = shown);
        cx.notify();
    }

    fn render_title_bar(
        &self,
        (place, icon): (String, TitleIcon),
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let button = |id: &'static str, icon: IconName| {
            div()
                .id(id)
                .size_6()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(palette.text_muted)
                .hover(|s| s.text_color(palette.text))
                .child(Icon::new(icon).size(px(18.)))
        };
        TitleBar::new()
            .h(px(32.))
            .bg(palette.frame)
            .border_color(palette.frame)
            .on_close_window(|_, window, cx| {
                super::closing_main_window(cx);
                window.remove_window();
            })
            // Discord's back and forward arrows, through the channels
            // visited (also Alt+arrows).
            .child({
                let arrow = |id: &'static str, icon: IconName, can: bool, back: bool| {
                    div()
                        .id(id)
                        .size_6()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .text_color(if can {
                            palette.text_muted
                        } else {
                            palette.text_faint.opacity(0.5)
                        })
                        .when(can, |s| {
                            s.cursor_pointer()
                                .hover(|s| s.text_color(palette.text))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.navigate(back, window, cx);
                                }))
                        })
                        .child(Icon::new(icon).size(px(18.)))
                };
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .child(
                        arrow("back", IconName::ArrowLeft, !self.back.is_empty(), true)
                            .tooltip(super::tip("Back")),
                    )
                    .child(
                        arrow(
                            "forward",
                            IconName::ArrowRight,
                            !self.forward.is_empty(),
                            false,
                        )
                        .tooltip(super::tip("Forward")),
                    )
            })
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .map(|s| match icon {
                        TitleIcon::Image(url) => s.child(
                            img(url)
                                .flex_none()
                                .size_4()
                                .rounded(px(4.))
                                .object_fit(ObjectFit::Cover),
                        ),
                        TitleIcon::Logo => s.child(
                            svg()
                                .path(crate::assets::LOGO)
                                .flex_none()
                                .size_4()
                                .text_color(palette.text),
                        ),
                        TitleIcon::Friends => s.child(
                            Icon::new(IconName::Users)
                                .size_4()
                                .flex_none()
                                .text_color(palette.text),
                        ),
                        TitleIcon::None => s,
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text)
                            .truncate()
                            .child(place),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .gap_3()
                    .pr_3()
                    .child(
                        button("inbox", IconName::Inbox)
                            .tooltip(super::tip("Inbox"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_panel(PanelKind::Mentions, window, cx);
                            })),
                    )
                    .child(
                        button("help", IconName::CircleQuestionMark)
                            .tooltip(super::tip("Help"))
                            .on_click(|_, _, cx| cx.open_url("https://support.discord.com")),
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
}

/// Below this window width the member list is hidden to keep the chat
/// readable.
/// What's drawn before the place's name in the title bar.
enum TitleIcon {
    Image(SharedString),
    /// CrabCord's mark, where Discord shows its own: the DM home.
    Logo,
    Friends,
    None,
}

const MEMBER_LIST_MIN_WINDOW_WIDTH: f32 = 1100.;

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let (selected_guild, expanded) = (self.selected_guild, &self.expanded_folders);
        self.rail
            .update(cx, |rail, cx| rail.sync(selected_guild, expanded, cx));
        // Only the chat on screen marks messages read.
        let shown = self.shown_chat().cloned();
        let member_source = self.member_source(window, cx);
        // The shown chat draws the member list, or search results in its
        // place, under its own header.
        let search_panel = self
            .panel
            .clone()
            .filter(|p| !p.read(cx).is_popout() && shown.is_some());
        // A one-to-one DM shows the other person's profile beside it.
        let dm_user = shown
            .as_ref()
            .filter(|_| self.show_members && search_panel.is_none())
            .and_then(|chat| {
                let store = &self.session.read(cx).store;
                let channel = store.channels.get(&chat.read(cx).channel())?;
                (channel.kind == crabcord_api::models::ChannelType::Dm)
                    .then(|| channel.recipient_ids.first().copied())
                    .flatten()
            });
        let dm_profile = dm_user.map(|user| self.dm_profile(user, window, cx));
        let chat_members = match &search_panel {
            Some(panel) => Some((AnyView::from(panel.clone()), px(super::panel::SEARCH_WIDTH))),
            None if dm_profile.is_some() => {
                dm_profile.map(|card| (AnyView::from(card), px(super::profile::PANEL_WIDTH)))
            }
            None => member_source.filter(|_| shown.is_some()).map(|_| {
                (
                    AnyView::from(self.member_list.clone()),
                    super::members::MEMBER_LIST_WIDTH,
                )
            }),
        };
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

        // Pins and the inbox pop out under their buttons, search results
        // sit beside the chat.
        let (popout_panel, side_panel) = match &self.panel {
            Some(panel) if panel.read(cx).is_popout() => {
                let pins = matches!(panel.read(cx).kind(), PanelKind::Pins(_));
                let popout = deferred(
                    div()
                        .absolute()
                        .top(px(if pins { 81. } else { 36. }))
                        .right(px(if pins { 304. } else { 48. }))
                        .child(super::pop_in("popout-panel", panel.clone())),
                )
                .with_priority(1);
                (Some(popout), None)
            }
            Some(_) if search_panel.is_some() => (None, None),
            Some(panel) => (None, Some(panel.clone().into_any_element())),
            None => (None, None),
        };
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
        let on_friends_page = self.on_friends_page();
        let place = match self.selected_guild.and_then(|g| store.guilds.get(&g)) {
            Some(guild) => (
                guild.properties.name.clone(),
                guild
                    .properties
                    .icon_url(32)
                    .map_or(TitleIcon::None, |url| TitleIcon::Image(url.into())),
            ),
            None if on_friends_page => ("Friends".to_owned(), TitleIcon::Friends),
            None if self.home_page.is_some() => (
                self.home_page
                    .as_ref()
                    .map_or_default(|(page, _)| page.title().to_owned()),
                TitleIcon::Logo,
            ),
            None => ("Direct Messages".to_owned(), TitleIcon::Logo),
        };
        let title_bar = self.render_title_bar(place, cx);
        let friends = self.friends.clone().filter(|_| on_friends_page);
        let boosts = self
            .boosts
            .clone()
            .filter(|b| Some(b.read(cx).guild()) == self.selected_guild);
        let home_page = self
            .home_page
            .as_ref()
            .filter(|_| self.selected_guild.is_none())
            .map(|(_, view)| view.clone());
        let main = if let Some(boosts) = boosts {
            boosts.into_any_element()
        } else if let Some(page) = home_page {
            page.into_any_element()
        } else if let Some(friends) = friends {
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
                .bg(palette.chat_bg)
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
                    .items_center()
                    .bg(black().opacity(0.7))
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
            .on_action(cx.listener(Self::open_voice_settings))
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
            .on_action(|_: &ShowShortcuts, window, cx| {
                super::dialogs::shortcuts::open(window, cx);
            })
            .on_action(|_: &ToggleStreamerMode, _, cx| {
                AppSettings::update(cx, |s| s.streamer_mode = !s.streamer_mode);
            })
            .on_action(cx.listener(|this, _: &ToggleMemberList, _, cx| {
                this.toggle_members(cx);
            }))
            .children(switcher)
            .children(popout_panel)
            .children(self.profile_popout.as_ref().map(|(card, at, _)| {
                deferred(
                    anchored()
                        .position(*at)
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            div()
                                .occlude()
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                    this.profile_popout = None;
                                    cx.notify();
                                }))
                                .child(super::pop_in(
                                    "profile-popout",
                                    super::image_cache::with_image_cache(card.clone(), cx),
                                )),
                        ),
                )
                .with_priority(1)
            }))
            .children(self.tag_popout.as_ref().map(|(card, at)| {
                deferred(
                    anchored()
                        .position(*at)
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            div()
                                .occlude()
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                    this.tag_popout = None;
                                    cx.notify();
                                }))
                                .child(super::pop_in(
                                    "tag-popout",
                                    super::image_cache::with_image_cache(card.clone(), cx),
                                )),
                        ),
                )
                .with_priority(1)
            }))
            .children(self.render_incoming_call(cx))
            .child(title_bar)
            .children(self.render_voice_notice(cx))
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
                        .text_color(white())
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
                        .text_color(black())
                        .child("Connection lost. Reconnecting…"),
                )
            })
            .when_some(self.server_settings.as_ref(), |s, (settings, _)| {
                s.child(div().flex_1().min_h_0().child(settings.clone()))
            })
            .when(self.server_settings.is_none(), |s| {
                s.child(
                    // Discord's frame: the page right of the server rail has
                    // a rounded top-left edge, and the user panel floats
                    // under both the rail and the channel list.
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .bg(palette.frame)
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
                                            .bg(palette.frame)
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
            })
            // User settings open as Discord's do: a large dialog over the
            // app, which dims behind it.
            .when_some(self.settings.as_ref(), |s, (settings, _)| {
                let backdrop = div()
                    .id("settings-backdrop")
                    .absolute()
                    .inset_0()
                    .p(px(40.))
                    .bg(black().opacity(0.7))
                    .occlude()
                    .child(settings.clone());
                // Fades in as Discord's settings do.
                s.child(if crate::settings::animate_avatars() {
                    backdrop
                        .with_animation(
                            "settings-open",
                            Animation::new(std::time::Duration::from_millis(160))
                                .with_easing(ease_out_quint()),
                            |s, progress| s.opacity(progress),
                        )
                        .into_any_element()
                } else {
                    backdrop.into_any_element()
                })
            })
    }
}

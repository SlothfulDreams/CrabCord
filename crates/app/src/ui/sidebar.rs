//! The second column: a guild's channels or the DM list, with the user panel
//! at the bottom.

use std::collections::HashSet;

use crabcord_api::Snowflake;
use crabcord_api::models::{Channel, ChannelType, Status};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

mod server_top;

use super::avatar::avatar;
use super::dragging::{self, Dragged};
use super::home_pages::HomePage;
use super::menus::MenuFor;
use crate::session::{Session, SessionEvent};
use crate::theme::palette;
use crabcord_store::Change;
use gpui_kit::component::menu::ContextMenuExt as _;

pub type SelectChannel = std::rc::Rc<dyn Fn(Snowflake, &mut Window, &mut App)>;
/// Something a click in the sidebar does.
pub type OnClick = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
pub type OnFriends = OnClick;
pub type OnHomePage = std::rc::Rc<dyn Fn(HomePage, &mut Window, &mut App)>;

/// A channel's icon, with the server's rules channel marked as Discord does.
pub fn channel_icon_in(store: &Store, channel: &Channel) -> IconName {
    let rules = channel
        .guild_id
        .and_then(|g| store.guilds.get(&g))
        .and_then(|g| g.properties.rules_channel_id);
    if rules == Some(channel.id) {
        IconName::SquareCheckBig
    } else {
        channel_icon(channel.kind)
    }
}

pub fn channel_icon(kind: ChannelType) -> IconName {
    match kind {
        ChannelType::GuildVoice => IconName::Volume2,
        ChannelType::GuildStageVoice => IconName::Mic,
        ChannelType::GuildAnnouncement => IconName::Megaphone,
        ChannelType::GuildForum | ChannelType::GuildMedia => IconName::MessagesSquare,
        ChannelType::PublicThread
        | ChannelType::PrivateThread
        | ChannelType::AnnouncementThread => IconName::MessageCircle,
        _ => IconName::Hash,
    }
}

/// The channel list column's width, its left border included.
pub const SIDEBAR_WIDTH: Pixels = px(236.);

/// The strip above a channel list, as tall as the chat's header so their
/// bottom borders line up.
/// `on_banner` drops the line under it, which would cut across the banner.
fn sidebar_header(on_banner: bool, content: impl IntoElement) -> Div {
    let palette = palette();
    div()
        .relative()
        .flex_none()
        .h(px(49.))
        .px_2()
        .flex()
        .items_center()
        .gap_1()
        .when(!on_banner, |s| s.border_b_1().border_color(palette.hover))
        .child(content)
}

/// Lets a channel row (or category header) be dragged onto another, when
/// you may arrange the server's channels.
fn arrangeable(
    row: Stateful<Div>,
    id: Snowflake,
    name: Option<String>,
    arrange: Option<&ArrangeChannels>,
) -> Stateful<Div> {
    let Some(arrange) = arrange.cloned() else {
        return row;
    };
    let accent = palette().accent;
    row.on_drag(
        Dragged::Channel(id),
        dragging::label(name.unwrap_or_default()),
    )
    .drag_over::<Dragged>(move |style, _, _, _| style.border_t_2().border_color(accent))
    .on_drop(move |dragged: &Dragged, _, cx| {
        if let Dragged::Channel(channel) = *dragged {
            arrange(channel, id, cx);
        }
    })
}

/// Callbacks for the guild channel list.
pub struct ChannelListHandlers {
    pub on_select: SelectChannel,
    pub on_toggle_category: SelectChannel,
    pub menu: MenuFor,
    /// The server menu, opened from the header.
    pub guild_menu: MenuFor,
    /// For someone in one of the server's calls.
    pub voice_menu: MenuFor,
    /// Moves a channel before another, when you may arrange them.
    pub arrange: Option<ArrangeChannels>,
    /// Shows the server's events.
    pub on_events: OnClick,
    /// Invites people, or says you may not.
    pub on_invite: OnClick,
    /// Shows the server's boosts.
    pub on_boosts: OnClick,
    pub on_channels_and_roles: OnClick,
    /// Hides the card for the event under way, if it isn't already.
    pub on_dismiss_event: Option<OnClick>,
    /// A channel row's own buttons: Create Invite and Edit Channel.
    pub on_channel_button: OnChannelButton,
}

/// What a channel row's buttons do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelButton {
    Invite,
    Edit,
    /// A category's "+": a new channel in it.
    Create,
}

pub type OnChannelButton = std::rc::Rc<dyn Fn(ChannelButton, Snowflake, &mut Window, &mut App)>;

/// What every channel row in one list shares.
struct RowContext<'a> {
    selected: Option<Snowflake>,
    on_select: &'a SelectChannel,
    menu: &'a MenuFor,
    on_button: &'a OnChannelButton,
    /// Whether channels may be edited here, which shows their gear.
    can_edit: bool,
}

/// Moves the dragged channel before the one it's dropped on.
pub type ArrangeChannels = std::rc::Rc<dyn Fn(Snowflake, Snowflake, &mut App)>;

pub fn render_guild_sidebar(
    store: &Store,
    guild_id: Snowflake,
    selected: Option<Snowflake>,
    collapsed: &HashSet<Snowflake>,
    handlers: ChannelListHandlers,
    speaking: &HashSet<Snowflake>,
) -> Div {
    let ChannelListHandlers {
        on_select,
        on_toggle_category,
        menu,
        guild_menu,
        voice_menu,
        arrange,
        on_events,
        on_invite,
        on_boosts,
        on_channels_and_roles,
        on_dismiss_event,
        on_channel_button,
    } = handlers;
    let palette = palette();
    let Some(guild) = store.guilds.get(&guild_id) else {
        return div();
    };
    let row_context = RowContext {
        selected,
        on_select: &on_select,
        menu: &menu,
        on_button: &on_channel_button,
        can_edit: store
            .guild_permissions(guild_id)
            .contains(crabcord_api::Permissions::MANAGE_CHANNELS),
    };
    let banner = server_top::banner_url(guild);
    let on_banner = banner.is_some();
    let invite_width = px(36.);
    let header = sidebar_header(
        on_banner,
        Button::new("guild-menu")
            .ghost()
            .h(px(32.))
            // The dropdown wrapper doesn't stretch, so `w_full` can't
            // reach the sidebar's width; fill it explicitly.
            .w(SIDEBAR_WIDTH - px(17.) - invite_width)
            .px_2()
            .rounded(px(8.))
            .justify_start()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(if on_banner { white() } else { palette.strong })
                    .children(server_top::badge(guild))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(guild.properties.name.clone()),
                    )
                    .child(Icon::new(IconName::ChevronDown).size_4().flex_none()),
            )
            .dropdown_menu(move |popup, window, cx| guild_menu(popup, guild_id, window, cx)),
    )
    .child(
        div()
            .id("invite-people")
            .flex_none()
            .size_8()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .text_color(palette.strong)
            .hover(|s| s.bg(palette.hover))
            .child(Icon::new(IconName::UserPlus).size_5())
            .tooltip(super::tip("Invite to Server"))
            .on_click(move |_, window, cx| on_invite(window, cx)),
    );
    // Over the banner, if there's one, as in Discord.
    let header = match banner {
        Some(url) => div()
            .relative()
            .flex_none()
            .h(px(server_top::BANNER_HEIGHT))
            .child(
                img(url)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            .child(server_top::banner_shade())
            .child(header),
        None => div().flex_none().child(header),
    };

    let mut rows: Vec<AnyElement> = Vec::new();
    if let (Some(event), Some(on_dismiss)) = (&guild.live_event, on_dismiss_event) {
        rows.push(server_top::live_event(event, on_events.clone(), on_dismiss));
    }
    let mut pages = Vec::new();
    if guild.events > 0 {
        let label = if guild.events == 1 {
            "1 Event".to_owned()
        } else {
            format!("{} Events", guild.events)
        };
        pages.push(server_top::page_row(
            "server-events",
            IconName::Calendar,
            label,
            Some(guild.events),
            on_events,
        ));
    }
    if server_top::has_onboarding(guild) {
        pages.push(server_top::page_row(
            "channels-and-roles",
            IconName::ListChecks,
            "Channels & Roles".to_owned(),
            None,
            on_channels_and_roles,
        ));
    }
    if server_top::has_shop(guild) {
        let url = server_top::shop_url(guild_id);
        pages.push(server_top::page_row(
            "server-shop",
            IconName::Store,
            "Server Shop".to_owned(),
            None,
            std::rc::Rc::new(move |_, cx| cx.open_url(&url)),
        ));
    }
    let boost_goal = server_top::boost_goal(guild, on_boosts);
    let divided = boost_goal.is_some() || !pages.is_empty();
    rows.extend(boost_goal);
    rows.extend(pages);
    if divided {
        rows.push(
            div()
                .mx_2()
                .mt_3()
                .h_px()
                .bg(palette.chip)
                .into_any_element(),
        );
    }
    let settings = store.guild_settings.get(&Some(guild_id));
    // With "Hide muted channels" on, only the open one of those shows.
    let hide_muted = settings.is_some_and(|s| s.hide_muted_channels);
    // With only picked channels shown (Browse Channels), the others hide
    // unless they're open or mention you.
    let picked_only = settings.is_some_and(|s| s.flags & crate::session::OPT_IN_CHANNELS_ON != 0);
    let picked = |id: Snowflake| {
        settings.is_some_and(|s| {
            s.channel_overrides
                .iter()
                .any(|o| o.channel_id == id && o.flags & crate::session::OPT_IN_ENABLED != 0)
        })
    };
    let hidden = |channel: &Channel| {
        let open = Some(channel.id) == selected;
        let unpicked = picked_only
            && !picked(channel.id)
            && !channel.parent_id.is_some_and(picked)
            && store.mention_count(channel.id) == 0;
        !open && (unpicked || hide_muted && store.is_channel_muted(channel))
    };
    for mut group in store.channel_groups(guild_id) {
        group.channels.retain(|channel| !hidden(channel));
        if let Some(category) = group.category {
            let id = category.id;
            let is_collapsed = collapsed.contains(&id);
            let toggle = on_toggle_category.clone();
            let create = on_channel_button.clone();
            let group_name = SharedString::from(format!("category-{id}"));
            rows.push(
                div()
                    .id(ElementId::Integer(id.0))
                    .group(group_name.clone())
                    .pt_4()
                    .pl_2()
                    .pr_1()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_6()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_faint)
                            .hover(|s| s.text_color(palette.strong))
                            .cursor_pointer()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(category.name.clone().unwrap_or_default()),
                            )
                            .child(
                                Icon::new(if is_collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                })
                                .size_3()
                                .flex_none(),
                            ),
                    )
                    // Discord's Create Channel, on the category under the
                    // pointer.
                    .when(row_context.can_edit, |s| {
                        s.child(
                            div()
                                .id(ElementId::Name(format!("create-in-{id}").into()))
                                .flex_none()
                                .size_4()
                                .text_color(palette.text_faint)
                                .hover(|s| s.text_color(palette.strong))
                                .invisible()
                                .group_hover(group_name, |s| s.visible())
                                .child(Icon::new(IconName::Plus).size_4())
                                .tooltip(super::tip("Create Channel"))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    create(ChannelButton::Create, id, window, cx);
                                }),
                        )
                    })
                    .on_click(move |_, window, cx| toggle(id, window, cx))
                    .map(|s| arrangeable(s, id, category.name.clone(), arrange.as_ref()))
                    .context_menu({
                        let menu = menu.clone();
                        move |popup, window, cx| menu(popup, id, window, cx)
                    })
                    .into_any_element(),
            );
            if is_collapsed {
                // Collapsed categories still show the selected or unread channels.
                for channel in group
                    .channels
                    .iter()
                    .filter(|c| Some(c.id) == selected || store.is_unread(c.id))
                {
                    rows.push(channel_row(store, channel, &row_context, arrange.as_ref()));
                }
                continue;
            }
        }
        for channel in group.channels {
            rows.push(channel_row(store, channel, &row_context, arrange.as_ref()));
            for thread in store.threads_of(channel.id) {
                rows.push(channel_row(store, thread, &row_context, None));
            }
            if channel.kind.is_voice() {
                for state in store.voice_members(channel.id) {
                    let is_speaking = speaking.contains(&state.user_id);
                    rows.push(voice_member_row(
                        store,
                        guild_id,
                        state,
                        is_speaking,
                        &voice_menu,
                    ));
                }
            }
            for activity in store.activities.get(&channel.id).into_iter().flatten() {
                rows.push(activity_row(store, activity));
            }
        }
    }

    div().size_full().flex().flex_col().child(header).child(
        div()
            .id("channel-list")
            .flex_1()
            .overflow_y_scroll()
            .px_2()
            .pb_2()
            .children(rows),
    )
}

/// What the workspace has selected, mirrored into [`SidebarView`].
#[derive(Clone, Default, PartialEq)]
pub struct SidebarSelection {
    /// `None` is the DM home.
    pub guild: Option<Snowflake>,
    pub highlighted: Option<Snowflake>,
    pub showing_friends: bool,
    /// Nitro, Shop or Quests, when one of them is open.
    pub home_page: Option<HomePage>,
    pub collapsed: HashSet<Snowflake>,
}

/// Callbacks shared by both channel lists.
pub struct SidebarHandlers {
    pub on_select: SelectChannel,
    pub on_toggle_category: SelectChannel,
    pub on_friends: OnFriends,
    pub on_home_page: OnHomePage,
    pub menu: MenuFor,
    pub guild_menu: MenuFor,
}

/// The channel or DM list as its own view, so it's rebuilt only when what it
/// shows changes rather than on every chat redraw.
pub struct SidebarView {
    session: Entity<Session>,
    selection: SidebarSelection,
    speaking: HashSet<Snowflake>,
    /// The DM recipients' statuses, as last drawn.
    dm_statuses: Vec<Status>,
    /// Events under way whose card you closed.
    dismissed_events: HashSet<Snowflake>,
    handlers: SidebarHandlers,
    _subscriptions: [Subscription; 2],
}

impl SidebarView {
    pub fn new(
        session: Entity<Session>,
        handlers: SidebarHandlers,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            cx.subscribe(&session, |this, session, event: &SessionEvent, cx| {
                let SessionEvent::Changed(change) = event else {
                    return;
                };
                let relevant = match change {
                    Change::Typing(_) | Change::Members(_) | Change::MemberList(_) => false,
                    // Only the DM list shows statuses, and presence updates
                    // arrive for every server.
                    Change::Presences if this.selection.guild.is_none() => {
                        let statuses = dm_statuses(&session.read(cx).store);
                        let changed = statuses != this.dm_statuses;
                        this.dm_statuses = statuses;
                        changed
                    }
                    Change::Presences => false,
                    // Unread marks and mention counts of the listed channels.
                    Change::Messages(channel) | Change::ReadState(channel) => {
                        let store = &session.read(cx).store;
                        store.channels.get(channel).map(|c| c.guild_id)
                            == Some(this.selection.guild)
                    }
                    _ => true,
                };
                if relevant {
                    cx.notify();
                }
            }),
            // Speaking rings change without a store event.
            cx.observe(&session, |this, session, cx| {
                let speaking = session.read(cx).voice.as_ref().map(|v| &v.speaking);
                if speaking.unwrap_or(&HashSet::new()) != &this.speaking {
                    this.speaking = speaking.cloned().unwrap_or_default();
                    cx.notify();
                }
            }),
        ];
        Self {
            session,
            selection: SidebarSelection::default(),
            speaking: HashSet::new(),
            dm_statuses: Vec::new(),
            dismissed_events: HashSet::new(),
            handlers,
            _subscriptions: subscriptions,
        }
    }

    pub fn sync(&mut self, selection: SidebarSelection, cx: &mut Context<Self>) {
        if self.selection != selection {
            self.selection = selection;
            cx.notify();
        }
    }
}

impl Render for SidebarView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = &self.session.read(cx).store;
        let selection = &self.selection;
        let handlers = &self.handlers;
        match selection.guild {
            Some(guild) => render_guild_sidebar(
                store,
                guild,
                selection.highlighted,
                &selection.collapsed,
                ChannelListHandlers {
                    on_select: handlers.on_select.clone(),
                    on_toggle_category: handlers.on_toggle_category.clone(),
                    menu: handlers.menu.clone(),
                    guild_menu: handlers.guild_menu.clone(),
                    voice_menu: super::menus::voice_user_menu(self.session.clone(), guild),
                    on_events: {
                        let session = self.session.clone();
                        std::rc::Rc::new(move |window, cx| {
                            super::dialogs::events::open_events(session.clone(), guild, window, cx);
                        })
                    },
                    on_invite: {
                        let session = self.session.clone();
                        let channel = super::menus::invite_channel(store, guild);
                        std::rc::Rc::new(move |window: &mut Window, cx: &mut App| match channel {
                            Some(channel) => {
                                super::dialogs::invite::open(session.clone(), channel, window, cx);
                            }
                            None => super::dialogs::invite::open_denied(window, cx),
                        })
                    },
                    on_boosts: {
                        let session = self.session.clone();
                        std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                            session.update(cx, |_, cx| cx.emit(SessionEvent::ShowBoosts(guild)));
                        })
                    },
                    on_channels_and_roles: {
                        let session = self.session.clone();
                        std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                            super::dialogs::community::open_channels_and_roles(
                                session.clone(),
                                guild,
                                window,
                                cx,
                            );
                        })
                    },
                    on_channel_button: {
                        let session = self.session.clone();
                        std::rc::Rc::new(
                            move |which: ChannelButton,
                                  channel: Snowflake,
                                  window: &mut Window,
                                  cx: &mut App| {
                                match which {
                                    ChannelButton::Invite => super::dialogs::invite::open(
                                        session.clone(),
                                        channel,
                                        window,
                                        cx,
                                    ),
                                    ChannelButton::Create => {
                                        super::dialogs::channel::open_create_channel(
                                            session.clone(),
                                            guild,
                                            super::dialogs::channel::Creating::Channel(Some(
                                                channel,
                                            )),
                                            window,
                                            cx,
                                        );
                                    }
                                    ChannelButton::Edit => {
                                        super::dialogs::channel::open_edit_channel(
                                            session.clone(),
                                            channel,
                                            window,
                                            cx,
                                        );
                                    }
                                }
                            },
                        )
                    },
                    on_dismiss_event: store
                        .guilds
                        .get(&guild)
                        .and_then(|g| g.live_event.as_ref())
                        .filter(|event| !self.dismissed_events.contains(&event.id))
                        .map(|event| {
                            let id = event.id;
                            let this = cx.weak_entity();
                            std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                                this.update(cx, |this, cx| {
                                    this.dismissed_events.insert(id);
                                    cx.notify();
                                })
                                .ok();
                            }) as OnClick
                        }),
                    arrange: store
                        .guild_permissions(guild)
                        .contains(crabcord_api::Permissions::MANAGE_CHANNELS)
                        .then(|| {
                            let session = self.session.clone();
                            std::rc::Rc::new(move |channel, before, cx: &mut App| {
                                session.update(cx, |s, cx| s.move_channel(channel, before, cx));
                            }) as ArrangeChannels
                        }),
                },
                &self.speaking,
            ),
            None => render_dm_sidebar(
                store,
                selection,
                handlers.on_select.clone(),
                {
                    let session = self.session.clone();
                    // A group's X leaves it, so Discord asks first.
                    std::rc::Rc::new(move |channel, window: &mut Window, cx: &mut App| {
                        let group = session
                            .read(cx)
                            .store
                            .channels
                            .get(&channel)
                            .is_some_and(|c| c.kind == ChannelType::GroupDm);
                        if group {
                            crate::ui::dialogs::group_dm::open_leave(
                                session.clone(),
                                channel,
                                window,
                                cx,
                            );
                        } else {
                            session.update(cx, |s, cx| s.close_dm(channel, cx));
                        }
                    }) as SelectChannel
                },
                handlers.menu.clone(),
                {
                    let on_friends = handlers.on_friends.clone();
                    move |window, cx| on_friends(window, cx)
                },
                handlers.on_home_page.clone(),
            ),
        }
    }
}

fn channel_row(
    store: &Store,
    channel: &Channel,
    context: &RowContext,
    arrange: Option<&ArrangeChannels>,
) -> AnyElement {
    let RowContext {
        selected,
        on_select,
        menu,
        on_button,
        can_edit,
    } = *context;
    let palette = palette();
    let id = channel.id;
    let is_selected = selected == Some(id);
    let muted = store.is_channel_muted(channel);
    let unread = !muted && !channel.kind.is_voice() && store.is_unread(id);
    let mentions = store.mention_count(id);
    let is_thread = channel.kind.is_thread();
    let (text_color, icon_color) = if is_selected {
        (palette.strong, palette.strong)
    } else if unread {
        (palette.strong, palette.text_subtle)
    } else if muted {
        (palette.muted_channel, palette.muted_channel)
    } else {
        (palette.text_faint, palette.text_faint)
    };
    let on_select = on_select.clone();
    let group = SharedString::from(format!("channel-row-{id}"));
    div()
        .id(ElementId::Integer(id.0))
        .group(group.clone())
        .relative()
        .h(px(32.))
        .when(is_thread, |s| s.ml_6())
        .px_2()
        .my(px(1.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .text_color(text_color)
        .when(is_selected, |s| s.bg(palette.selected))
        .when(!is_selected, |s| {
            s.hover(|s| s.bg(palette.hover).text_color(palette.strong))
        })
        .when(unread && !is_selected, |s| {
            s.child(
                div()
                    .absolute()
                    .left(-px(8.))
                    .w(px(4.))
                    .h(px(8.))
                    .rounded_r(px(4.))
                    .bg(palette.unread_pill),
            )
        })
        .child(
            Icon::new(channel_icon_in(store, channel))
                .size_5()
                .flex_none()
                .text_color(icon_color),
        )
        .child(
            div()
                .flex_1()
                .truncate()
                .child(channel.name.clone().unwrap_or_default()),
        )
        .when(mentions > 0, |s| s.child(mention_badge(mentions)))
        // Discord's Create Invite and Edit Channel, on the row under the
        // pointer and the one open.
        .when(!is_thread, |s| {
            let button = |which: ChannelButton, icon: IconName, tip: &'static str| {
                let on_button = on_button.clone();
                div()
                    .id(ElementId::Name(format!("{which:?}-{id}").into()))
                    .flex_none()
                    .size_4()
                    .text_color(palette.text_subtle)
                    .hover(|s| s.text_color(palette.strong))
                    .when(!is_selected, |s| {
                        s.invisible().group_hover(group.clone(), |s| s.visible())
                    })
                    .child(Icon::new(icon).size_4())
                    .tooltip(super::tip(tip))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_button(which, id, window, cx);
                    })
            };
            let can_invite = store
                .permissions_in(id)
                .contains(crabcord_api::Permissions::CREATE_INSTANT_INVITE);
            s.when(can_invite, |s| {
                s.child(button(
                    ChannelButton::Invite,
                    IconName::UserPlus,
                    "Create Invite",
                ))
            })
            .when(can_edit, |s| {
                s.child(button(
                    ChannelButton::Edit,
                    IconName::Settings,
                    "Edit Channel",
                ))
            })
        })
        .on_click(move |_, window, cx| on_select(id, window, cx))
        .map(|s| arrangeable(s, id, channel.name.clone(), arrange))
        .context_menu({
            let menu = menu.clone();
            move |popup, window, cx| menu(popup, id, window, cx)
        })
        .into_any_element()
}

/// An activity running in a channel. CrabCord can't run activities itself,
/// so clicking opens the channel in the browser to join there.
fn activity_row(store: &Store, activity: &crabcord_api::models::EmbeddedActivity) -> AnyElement {
    let palette = palette();
    let link = activity_link(activity);
    div()
        .id(ElementId::Name(
            format!("activity-{}", activity.instance_id).into(),
        ))
        .ml_8()
        .h(px(24.))
        .px_1()
        .rounded_md()
        .flex()
        .items_center()
        .gap_1p5()
        .text_xs()
        .text_color(palette.text_muted)
        .cursor_pointer()
        .hover(|s| s.bg(palette.hover).text_color(palette.text))
        .child(Icon::new(IconName::Play).size_3())
        .child(activity_label(store, activity))
        .tooltip(super::tip("Join in your browser"))
        .on_click(move |_, _, cx| cx.open_url(&link))
        .into_any_element()
}

/// "Watch Together · 3 playing".
pub fn activity_label(store: &Store, activity: &crabcord_api::models::EmbeddedActivity) -> String {
    let name = store
        .app_names
        .get(&activity.application_id)
        .map_or("An activity", String::as_str);
    format!("{name} · {} playing", activity.participants.len())
}

/// The channel the activity runs in, on discord.com.
pub fn activity_link(activity: &crabcord_api::models::EmbeddedActivity) -> String {
    let place = activity
        .location
        .guild_id
        .map_or_else(|| "@me".to_owned(), |g| g.to_string());
    format!(
        "https://discord.com/channels/{place}/{}",
        activity.location.channel_id
    )
}

fn voice_member_row(
    store: &Store,
    guild: Snowflake,
    state: &crabcord_api::models::VoiceState,
    speaking: bool,
    menu: &MenuFor,
) -> AnyElement {
    let palette = palette();
    let user = state.user_id;
    let muted = state.self_mute || state.mute;
    let deafened = state.self_deaf || state.deaf;
    let url = store.user(user).map_or_default(|u| u.avatar_url(80));
    div()
        .id(ElementId::Name(format!("voice-{}", user.0).into()))
        .context_menu({
            let menu = menu.clone();
            move |popup, window, cx| menu(popup, user, window, cx)
        })
        .ml_8()
        .h(px(28.))
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .text_color(palette.text_muted)
        .child(
            div()
                .rounded_full()
                .border_2()
                .border_color(if speaking {
                    palette.online
                } else {
                    transparent_black()
                })
                .child(avatar(url, px(20.), None)),
        )
        .child(
            div()
                .flex_1()
                .truncate()
                .when(speaking, |s| s.text_color(palette.text))
                .child(store.display_name(Some(guild), user)),
        )
        .when(muted, |s| {
            s.child(
                Icon::new(IconName::MicOff)
                    .size_3()
                    .text_color(palette.danger),
            )
        })
        .when(deafened, |s| {
            s.child(
                Icon::new(IconName::HeadphoneOff)
                    .size_3()
                    .text_color(palette.danger),
            )
        })
        .when(state.self_stream, |s| {
            s.child(
                div()
                    .px_1()
                    .rounded_sm()
                    .bg(palette.danger)
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(white())
                    .child("LIVE"),
            )
        })
        .into_any_element()
}

pub fn mention_badge(count: u32) -> Div {
    let palette = palette();
    div()
        .flex_none()
        .min_w(px(16.))
        .h(px(16.))
        .px_1()
        .rounded_full()
        .bg(palette.danger)
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(white())
        .child(if count > 99 {
            "99+".to_owned()
        } else {
            count.to_string()
        })
}

pub fn render_dm_sidebar(
    store: &Store,
    selection: &SidebarSelection,
    on_select: SelectChannel,
    on_close: SelectChannel,
    menu: MenuFor,
    on_friends: impl Fn(&mut Window, &mut App) + 'static,
    on_home_page: OnHomePage,
) -> Div {
    let palette = palette();
    let (selected, friends_selected, home_page) = (
        selection.highlighted,
        selection.showing_friends,
        selection.home_page,
    );
    // Like Discord's "Find or start a conversation": opens the switcher.
    let header = sidebar_header(
        false,
        div()
            .id("find-conversation")
            .w_full()
            .h_8()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(palette.hover)
            .border_1()
            .border_color(palette.chip.opacity(0.33))
            .text_sm()
            .line_height(px(18.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text)
            .cursor_pointer()
            .hover(|s| s.bg(palette.selected))
            .child("Find or start a conversation")
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(crate::actions::ToggleQuickSwitcher), cx);
            }),
    );

    let pending = store
        .relationships
        .values()
        .filter(|r| r.kind == crabcord_api::models::RelationshipType::IncomingRequest)
        .count() as u32;
    // Discord's links above the conversations: Friends, then its store
    // pages, which open in the browser.
    let nav_row = |id: &'static str, icon: IconName, label: &'static str, selected: bool| {
        div()
            .id(id)
            .h(px(38.))
            .my(px(1.))
            .pl_2()
            .pr_4()
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap_3()
            .cursor_pointer()
            .font_weight(FontWeight::MEDIUM)
            .text_color(if selected {
                palette.text
            } else {
                palette.text_muted
            })
            .when(selected, |s| s.bg(palette.selected))
            .when(!selected, |s| {
                s.hover(|s| s.bg(palette.hover).text_color(palette.text))
            })
            .child(Icon::new(icon).size_5().flex_none())
            .child(div().flex_1().child(label))
    };
    let friends_row = nav_row(
        "friends-entry",
        IconName::Users,
        "Friends",
        friends_selected,
    )
    .when(pending > 0, |s| s.child(mention_badge(pending)))
    .on_click(move |_, window, cx| on_friends(window, cx));
    let store_rows = [
        ("nitro-entry", HomePage::Nitro),
        ("shop-entry", HomePage::Shop),
        ("quests-entry", HomePage::Quests),
    ]
    .map(|(id, page)| {
        let on_home_page = on_home_page.clone();
        nav_row(id, page.icon(), page.title(), home_page == Some(page))
            .on_click(move |_, window, cx| on_home_page(page, window, cx))
    });

    let row = |channel: &Channel| {
        let id = channel.id;
        let is_selected = !friends_selected && home_page.is_none() && selected == Some(id);
        let unread = store.is_unread(id);
        let mentions = store.mention_count(id);
        let is_group = channel.kind == ChannelType::GroupDm;
        let (url, status) = private_channel_avatar(store, channel);
        let recipient = (!is_group)
            .then(|| channel.recipient_ids.first().and_then(|u| store.user(*u)))
            .flatten();
        // Under the name: a group's size, or what the other person is up to.
        let subtitle = if is_group {
            Some(format!("{} Members", channel.recipient_ids.len() + 1))
        } else if recipient.is_some_and(|u| u.system) {
            Some("Official Discord Message".to_owned())
        } else {
            recipient.and_then(|u| super::members::activity_text(store, u.id))
        };
        let tags = recipient.map_or_default(|u| (super::guild_tag(u), super::author_tag(u)));
        let nameplate = recipient.and_then(|u| super::nameplate(u, is_selected, px(42.)));
        let decoration = recipient.and_then(|u| u.avatar_decoration_data.as_ref());
        let on_select = on_select.clone();
        let on_close = on_close.clone();
        let group = SharedString::from(format!("dm-{id}"));
        div()
            .id(ElementId::Integer(id.0))
            .group(group.clone())
            .relative()
            .h(px(42.))
            .px_2()
            .my(px(1.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap_3()
            .cursor_pointer()
            .font_weight(FontWeight::MEDIUM)
            .text_color(if is_selected || unread {
                palette.strong
            } else {
                palette.text_muted
            })
            .when(is_selected, |s| s.bg(palette.selected))
            .when(!is_selected, |s| {
                s.hover(|s| s.bg(palette.hover).text_color(palette.text))
            })
            .children(nameplate)
            .child(super::avatar::decorated_avatar(
                url,
                px(32.),
                status,
                if is_selected {
                    palette.selected
                } else {
                    palette.sidebar
                },
                decoration,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .line_height(px(20.))
                                    .child(store.private_channel_name(channel)),
                            )
                            .children(tags.0)
                            .children(tags.1),
                    )
                    .when_some(subtitle, |s, subtitle| {
                        s.child(
                            div()
                                .truncate()
                                .text_xs()
                                .line_height(px(16.))
                                .text_color(palette.text_faint)
                                .child(subtitle),
                        )
                    }),
            )
            .when(mentions > 0, |s| s.child(mention_badge(mentions)))
            // Discord's close button, on the row under the pointer.
            .child(
                div()
                    .id(ElementId::Name(format!("close-dm-{id}").into()))
                    .absolute()
                    .right_2()
                    .top(px(11.))
                    .size_5()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .invisible()
                    .group_hover(group, |s| s.visible())
                    .text_color(palette.text_muted)
                    .hover(|s| s.text_color(palette.strong))
                    .child(Icon::new(IconName::X).size_4())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_close(id, window, cx);
                    }),
            )
            .on_click(move |_, window, cx| on_select(id, window, cx))
            .context_menu({
                let menu = menu.clone();
                move |popup, window, cx| menu(popup, id, window, cx)
            })
    };
    // Message requests wait in a section of their own; ones Discord thinks
    // are spam stay out of sight.
    let channels = store
        .private_channels
        .iter()
        .filter_map(|id| store.channels.get(id))
        .filter(|c| !c.is_spam);
    let (requests, conversations): (Vec<&Channel>, Vec<&Channel>) =
        channels.partition(|c| c.is_message_request);
    let rows = conversations.into_iter().map(row).collect::<Vec<_>>();
    let request_rows = requests.into_iter().map(row).collect::<Vec<_>>();

    div().size_full().flex().flex_col().child(header).child(
        div()
            .id("dm-list")
            .flex_1()
            .overflow_y_scroll()
            .px_2()
            .py_2()
            .child(friends_row)
            .children(store_rows)
            .child(div().mx_2().my_2().h(px(1.)).bg(palette.hover))
            .when(!request_rows.is_empty(), |s| {
                s.child(dm_section_header(format!(
                    "Message Requests — {}",
                    request_rows.len()
                )))
                .children(request_rows)
            })
            .child(dm_section_header("Direct Messages".to_owned()))
            .children(rows),
    )
}

/// A heading in the DM list, in Discord's sentence case.
fn dm_section_header(label: String) -> Div {
    let palette = palette();
    div()
        .pt_2()
        .pb_1()
        .pl_2()
        .text_sm()
        .line_height(px(18.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_faint)
        .hover(|s| s.text_color(palette.text))
        .child(label)
}

fn dm_statuses(store: &Store) -> Vec<Status> {
    store
        .private_channels
        .iter()
        .filter_map(|id| store.channels.get(id))
        .filter_map(|channel| private_channel_avatar(store, channel).1)
        .collect()
}

/// A DM's or group DM's icon, and the recipient's presence for a DM.
pub fn private_channel_avatar(store: &Store, channel: &Channel) -> (String, Option<Status>) {
    if channel.kind == ChannelType::GroupDm {
        let url = channel
            .icon_url(64)
            .unwrap_or_else(|| crabcord_api::cdn::default_avatar(channel.id.0 % 6));
        return (url, None);
    }
    let recipient = channel.recipient_ids.first().copied().unwrap_or_default();
    let url = store.user(recipient).map_or_default(|u| u.avatar_url(80));
    (url, Some(store.status(recipient)))
}

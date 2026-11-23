//! The vertical strip of server icons and folders on the far left.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_store::{Change, RailEntry, Store};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::dragging::{self, Dragged};
use super::menus::MenuFor;
use crate::session::{Session, SessionEvent};
use crate::theme::{hex, palette};
use gpui_kit::component::menu::ContextMenuExt as _;

const ICON_SIZE: f32 = 40.;
/// Hover group for a rail button and the face inside it.
const RAIL_GROUP: &str = "rail-item";

#[derive(Clone, PartialEq)]
pub struct RailItem {
    pub id: Snowflake,
    pub name: SharedString,
    pub icon_url: Option<SharedString>,
    /// Only for animated icons, which play on hover.
    pub animated_icon_url: Option<SharedString>,
    pub acronym: SharedString,
    pub unread: bool,
    pub mentions: u32,
}

#[derive(PartialEq)]
pub struct Rail {
    pub entries: Vec<RailEntry>,
    pub items: HashMap<Snowflake, RailItem>,
    pub home_mentions: u32,
    /// DMs with unread messages, shown under Home like Discord does.
    pub unread_dms: Vec<UnreadDm>,
}

#[derive(PartialEq)]
pub struct UnreadDm {
    pub channel: Snowflake,
    pub name: SharedString,
    pub avatar_url: SharedString,
    pub mentions: u32,
}

impl Rail {
    pub fn from_store(store: &Store) -> Self {
        let items = store
            .guilds_in_order()
            .map(|guild| {
                let id = guild.id();
                let muted = store.is_guild_muted(id);
                (
                    id,
                    RailItem {
                        id,
                        name: guild.properties.name.clone().into(),
                        icon_url: guild.properties.icon_url(96).map(Into::into),
                        animated_icon_url: guild.properties.animated_icon_url(96).map(Into::into),
                        acronym: guild.properties.acronym().into(),
                        unread: !muted && store.guild_unread(id),
                        mentions: store.guild_mentions(id),
                    },
                )
            })
            .collect();
        let home_mentions = store
            .private_channels
            .iter()
            .map(|id| store.mention_count(*id))
            .sum();
        let unread_dms = store
            .private_channels
            .iter()
            .filter_map(|id| store.channels.get(id))
            .filter_map(|channel| {
                let mentions = store.mention_count(channel.id);
                (mentions > 0).then(|| UnreadDm {
                    channel: channel.id,
                    name: store.private_channel_name(channel).into(),
                    avatar_url: super::sidebar::private_channel_avatar(store, channel)
                        .0
                        .into(),
                    mentions,
                })
            })
            .collect();
        Self {
            entries: store.rail_entries(),
            items,
            home_mentions,
            unread_dms,
        }
    }
}

pub type OnSelectGuild = Rc<dyn Fn(Option<Snowflake>, &mut Window, &mut App)>;
pub type OnToggleFolder = Rc<dyn Fn(i64, &mut Window, &mut App)>;
pub type OnOpenDm = Rc<dyn Fn(Snowflake, &mut Window, &mut App)>;

/// Server icons are rounded squares, selected or not, as in Discord's
/// refreshed rail.
const ICON_RADIUS: Pixels = px(12.);

/// A server's icon, or its acronym when it has none. Images need their own
/// rounding: a parent's `overflow_hidden` only clips to a rectangle.
fn guild_face(item: &RailItem, selected: bool, radius: Pixels, animate: bool) -> Div {
    let palette = palette();
    let icon = match &item.animated_icon_url {
        Some(animated) if animate => Some(animated.clone()),
        _ => item.icon_url.clone(),
    };
    match icon {
        Some(url) => div().size_full().child(
            img(url)
                .size_full()
                .rounded(radius)
                .object_fit(ObjectFit::Cover),
        ),
        None => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if selected {
                palette.accent
            } else {
                palette.hover
            })
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child(item.acronym.chars().take(4).collect::<String>()),
    }
}

/// How a rail button looks: its shape and the indicators around it.
struct RailState {
    selected: bool,
    radius: Pixels,
    unread: bool,
    mentions: u32,
}

impl RailState {
    const fn new(radius: Pixels) -> Self {
        Self {
            selected: false,
            radius,
            unread: false,
            mentions: 0,
        }
    }
}

/// Folders are a size up from servers: their 40px preview sits in a 4px
/// border.
const FOLDER_SIZE: f32 = 48.;

/// The plain rounded square behind the home, add and discover buttons,
/// turning blurple on hover like Discord's.
fn rail_tile(selected: bool) -> Div {
    let palette = palette();
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .map(|s| {
            if selected {
                s.bg(palette.accent).text_color(white())
            } else {
                s.bg(palette.hover).text_color(palette.text)
            }
        })
        .group_hover(RAIL_GROUP, |s| s.bg(palette.accent).text_color(white()))
}

fn rail_button(
    id: impl Into<ElementId>,
    name: SharedString,
    state: RailState,
    face: Div,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    sized_rail_button(id, name, state, ICON_SIZE, face, on_click)
}

fn sized_rail_button(
    id: impl Into<ElementId>,
    name: SharedString,
    state: RailState,
    size: f32,
    face: Div,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let palette = palette();
    let RailState {
        selected,
        radius,
        unread,
        mentions,
    } = state;
    let pill_height = if selected {
        Some(px(ICON_SIZE))
    } else if unread {
        Some(px(8.))
    } else {
        None
    };
    div()
        .id(id)
        .group(RAIL_GROUP)
        .relative()
        .w(px(72.))
        .flex()
        .justify_center()
        .when_some(pill_height, |this, height| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(size / 2.) - height / 2.)
                    .w(px(4.))
                    .h(height)
                    .rounded_r(px(4.))
                    .bg(palette.unread_pill),
            )
        })
        .child(
            div()
                .relative()
                .size(px(size))
                .child(
                    face.rounded(radius)
                        .overflow_hidden()
                        .cursor_pointer()
                        .text_color(palette.text),
                )
                .when(mentions > 0, |this| {
                    this.child(
                        // A 16px badge in a 2px ring of the rail's colour,
                        // which cuts it out of the icon.
                        div()
                            .absolute()
                            .right(-px(6.))
                            .bottom(-px(6.))
                            .min_w(px(20.))
                            .h(px(20.))
                            .px(px(4.))
                            .rounded_full()
                            .border_2()
                            .border_color(palette.rail)
                            .bg(palette.badge)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .line_height(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(white())
                            .child(if mentions > 99 {
                                "99+".to_owned()
                            } else {
                                mentions.to_string()
                            }),
                    )
                }),
        )
        .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
        .on_click(move |_, window, cx| on_click(window, cx))
}

/// The rail as its own view. The window redraws the rail's last frame unless
/// something it shows changed: new messages elsewhere usually don't move an
/// unread dot or a mention count, so most updates skip it entirely.
pub struct RailView {
    rail: Rail,
    selected: Option<Snowflake>,
    expanded: HashSet<i64>,
    on_select: OnSelectGuild,
    on_toggle_folder: OnToggleFolder,
    on_open_dm: OnOpenDm,
    menu: MenuFor,
    session: Entity<Session>,
    /// The server under the pointer, whose animated icon plays.
    hovered: Option<Snowflake>,
    _subscription: Subscription,
}

impl RailView {
    pub fn new(
        session: Entity<Session>,
        on_select: OnSelectGuild,
        on_toggle_folder: OnToggleFolder,
        on_open_dm: OnOpenDm,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe(&session, |this, session, event: &SessionEvent, cx| {
            // Presence, typing and member updates never change the rail and
            // arrive far more often than anything else.
            if let SessionEvent::Changed(change) = event
                && !matches!(
                    change,
                    Change::Presences
                        | Change::Typing(_)
                        | Change::Members(_)
                        | Change::MemberList(_)
                        | Change::VoiceStates(_)
                )
            {
                let rail = Rail::from_store(&session.read(cx).store);
                if rail != this.rail {
                    this.rail = rail;
                    cx.notify();
                }
            }
        });
        let rail = Rail::from_store(&session.read(cx).store);
        let menu = super::menus::guild_menu(session.clone());
        Self {
            rail,
            selected: None,
            expanded: HashSet::new(),
            on_select,
            on_toggle_folder,
            on_open_dm,
            menu,
            session,
            hovered: None,
            _subscription: subscription,
        }
    }

    fn render_rail(&self, cx: &Context<Self>) -> impl IntoElement {
        let (rail, selected, expanded) = (&self.rail, self.selected, &self.expanded);
        let (on_select, on_toggle_folder, on_open_dm, menu) = (
            self.on_select.clone(),
            self.on_toggle_folder.clone(),
            self.on_open_dm.clone(),
            self.menu.clone(),
        );
        let hovered = self.hovered;
        let palette = palette();
        let home = rail_button(
            "home",
            "Direct Messages".into(),
            RailState {
                selected: selected.is_none(),
                radius: ICON_RADIUS,
                unread: false,
                mentions: rail.home_mentions,
            },
            rail_tile(selected.is_none()).child(
                svg()
                    .path(crate::assets::LOGO)
                    .size_6()
                    .text_color(if selected.is_none() {
                        white()
                    } else {
                        palette.text
                    })
                    .group_hover(RAIL_GROUP, |s| s.text_color(white())),
            ),
            {
                let on_select = on_select.clone();
                move |window, cx| on_select(None, window, cx)
            },
        );

        let guild_button = |item: &RailItem| {
            let id = item.id;
            let on_select = on_select.clone();
            let is_selected = selected == Some(id);
            let radius = ICON_RADIUS;
            rail_button(
                ElementId::Integer(id.0),
                item.name.clone(),
                RailState {
                    selected: is_selected,
                    radius,
                    unread: item.unread,
                    mentions: item.mentions,
                },
                guild_face(item, is_selected, radius, hovered == Some(id)),
                move |window, cx| on_select(Some(id), window, cx),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.hovered = Some(id);
                } else if this.hovered == Some(id) {
                    this.hovered = None;
                } else {
                    return;
                }
                cx.notify();
            }))
            .on_drag(Dragged::Guild(id), dragging::label(item.name.clone()))
            .drag_over::<Dragged>(|style, _, _, _| style.border_t_2().border_color(palette.accent))
            .on_drop({
                let session = self.session.clone();
                move |dragged: &Dragged, _, cx| match *dragged {
                    Dragged::Guild(guild) => {
                        session.update(cx, |s, cx| s.move_guild(guild, id, cx));
                    }
                    Dragged::Folder(folder) => {
                        session.update(cx, |s, cx| s.move_folder(folder, id, cx));
                    }
                    Dragged::Channel(_) => {}
                }
            })
            .context_menu({
                let menu = menu.clone();
                move |popup, window, cx| menu(popup, id, window, cx)
            })
            .into_any_element()
        };

        let mut children: Vec<AnyElement> = Vec::new();
        for entry in &rail.entries {
            match entry {
                RailEntry::Guild(id) => {
                    if let Some(item) = rail.items.get(id) {
                        children.push(guild_button(item));
                    }
                }
                RailEntry::Folder {
                    id,
                    name,
                    color,
                    guilds,
                } => {
                    let items: Vec<&RailItem> =
                        guilds.iter().filter_map(|g| rail.items.get(g)).collect();
                    if items.is_empty() {
                        continue;
                    }
                    let folder_color = color.map_or(palette.accent, hex);
                    // Uncoloured folders get a neutral backing, which reads in
                    // both themes; tinting it with the accent turns pink in light.
                    let (closed_bg, open_bg) = match color {
                        Some(_) => (folder_color.opacity(0.4), folder_color.opacity(0.2)),
                        None => (palette.hover, palette.hover),
                    };
                    let is_expanded = expanded.contains(id);
                    let unread = items.iter().any(|i| i.unread);
                    let mentions = items.iter().map(|i| i.mentions).sum();
                    let contains_selected = items.iter().any(|i| Some(i.id) == selected);
                    let label: SharedString = name
                        .clone()
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| {
                            items
                                .iter()
                                .map(|i| i.name.as_ref())
                                .collect::<Vec<&str>>()
                                .join(", ")
                        })
                        .into();
                    let toggle = on_toggle_folder.clone();
                    let folder_id = *id;
                    let face = if is_expanded {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Folder)
                                    .size(px(18.))
                                    .text_color(folder_color),
                            )
                    } else {
                        // A 2×2 preview of the first four servers.
                        div().size_full().p(px(4.)).bg(closed_bg).child(
                            div().size_full().flex().flex_wrap().gap(px(2.)).children(
                                items.iter().take(4).map(|item| {
                                    guild_face(item, false, px(6.), false)
                                        .size(px(19.))
                                        .rounded(px(6.))
                                        .overflow_hidden()
                                        .text_xs()
                                }),
                            ),
                        )
                    };
                    let label_for_drag = label.clone();
                    // Folders are always rounded squares, like Discord's.
                    let header = sized_rail_button(
                        ElementId::Name(format!("folder-{folder_id}").into()),
                        label,
                        RailState {
                            selected: contains_selected && !is_expanded,
                            radius: px(16.),
                            unread: unread && !is_expanded,
                            mentions: if is_expanded { 0 } else { mentions },
                        },
                        FOLDER_SIZE,
                        face,
                        move |window, cx| toggle(folder_id, window, cx),
                    )
                    .on_drag(Dragged::Folder(folder_id), dragging::label(label_for_drag))
                    .drag_over::<Dragged>(|style, _, _, _| {
                        style.border_t_2().border_color(palette.accent)
                    })
                    .on_drop({
                        // Before the folder is before its first server.
                        let (session, first) = (self.session.clone(), items[0].id);
                        move |dragged: &Dragged, _, cx| match *dragged {
                            Dragged::Guild(guild) => {
                                session.update(cx, |s, cx| {
                                    s.move_guild_before_folder(guild, folder_id, cx);
                                });
                            }
                            Dragged::Folder(folder) => {
                                session.update(cx, |s, cx| s.move_folder(folder, first, cx));
                            }
                            Dragged::Channel(_) => {}
                        }
                    });
                    if is_expanded {
                        children.push(
                            div()
                                .w(px(FOLDER_SIZE))
                                .pb_1()
                                .rounded(px(16.))
                                .bg(open_bg)
                                .flex()
                                .flex_col()
                                .items_center()
                                .child(header)
                                .child(
                                    div()
                                        .pt_1()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap_2()
                                        .children(items.into_iter().map(&guild_button)),
                                )
                                .into_any_element(),
                        );
                    } else {
                        children.push(header.into_any_element());
                    }
                }
            }
        }

        div()
            .id("guild-rail")
            .flex_none()
            .w(px(72.))
            .h_full()
            .bg(palette.rail)
            .overflow_y_scroll()
            .pb_3()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .child(home)
            .children(rail.unread_dms.iter().map(|dm| {
                let channel = dm.channel;
                let on_open_dm = on_open_dm.clone();
                rail_button(
                    ElementId::Name(format!("unread-dm-{channel}").into()),
                    dm.name.clone(),
                    RailState {
                        selected: false,
                        // Direct messages stay round.
                        radius: px(ICON_SIZE / 2.),
                        unread: false,
                        mentions: dm.mentions,
                    },
                    div().size_full().child(
                        img(dm.avatar_url.clone())
                            .size_full()
                            .rounded_full()
                            .object_fit(ObjectFit::Cover),
                    ),
                    move |window, cx| on_open_dm(channel, window, cx),
                )
            }))
            .child(
                div()
                    .flex_none()
                    .w(px(32.))
                    .h(px(1.))
                    .rounded_full()
                    .bg(palette.hover),
            )
            .children(children)
            .child({
                let session = self.session.clone();
                rail_button(
                    "add-server",
                    "Add a Server".into(),
                    RailState::new(ICON_RADIUS),
                    rail_tile(false).child(Icon::new(IconName::CirclePlus).size_5()),
                    move |window, cx| {
                        super::dialogs::add_server::open_add_server(session.clone(), window, cx);
                    },
                )
            })
            .child({
                let session = self.session.clone();
                rail_button(
                    "discover",
                    "Discover".into(),
                    RailState::new(ICON_RADIUS),
                    rail_tile(false).child(Icon::new(IconName::Compass).size_5()),
                    move |window, cx| {
                        super::dialogs::discovery::open_discovery(session.clone(), window, cx);
                    },
                )
            })
    }

    /// Mirrors the workspace's selection and open folders.
    pub fn sync(
        &mut self,
        selected: Option<Snowflake>,
        expanded: &HashSet<i64>,
        cx: &mut Context<Self>,
    ) {
        if self.selected != selected || &self.expanded != expanded {
            self.selected = selected;
            self.expanded.clone_from(expanded);
            cx.notify();
        }
    }
}

impl Render for RailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_rail(cx)
    }
}

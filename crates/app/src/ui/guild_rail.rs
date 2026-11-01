//! The vertical strip of server icons and folders on the far left.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_store::{RailEntry, Store};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::menus::MenuFor;
use crate::theme::{hex, palette};
use gpui_kit::component::menu::ContextMenuExt as _;

const ICON_SIZE: f32 = 48.;

#[derive(Clone)]
pub struct RailItem {
    pub id: Snowflake,
    pub name: SharedString,
    pub icon_url: Option<SharedString>,
    pub acronym: SharedString,
    pub unread: bool,
    pub mentions: u32,
}

pub struct Rail {
    pub entries: Vec<RailEntry>,
    pub items: HashMap<Snowflake, RailItem>,
    pub home_mentions: u32,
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
        Self {
            entries: store.rail_entries(),
            items,
            home_mentions,
        }
    }
}

pub type OnSelectGuild = Rc<dyn Fn(Option<Snowflake>, &mut Window, &mut App)>;
pub type OnToggleFolder = Rc<dyn Fn(i64, &mut Window, &mut App)>;

pub fn render_rail(
    rail: Rail,
    selected: Option<Snowflake>,
    expanded: &HashSet<i64>,
    on_select: OnSelectGuild,
    on_toggle_folder: OnToggleFolder,
    menu: MenuFor,
) -> impl IntoElement {
    let palette = palette();
    let home = rail_button(
        "home",
        "Direct Messages".into(),
        selected.is_none(),
        false,
        rail.home_mentions,
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if selected.is_none() {
                palette.accent
            } else {
                palette.input
            })
            .child(
                Icon::new(IconName::MessageCircle)
                    .size_6()
                    .text_color(palette.text),
            ),
        {
            let on_select = on_select.clone();
            move |window, cx| on_select(None, window, cx)
        },
    );

    let guild_button = |item: &RailItem| {
        let id = item.id;
        let on_select = on_select.clone();
        rail_button(
            ElementId::Integer(id.0),
            item.name.clone(),
            selected == Some(id),
            item.unread,
            item.mentions,
            guild_face(item, selected == Some(id)),
            move |window, cx| on_select(Some(id), window, cx),
        )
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
                let folder_color = color.map(hex).unwrap_or(palette.accent);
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
                            .map(|i| i.name.to_string())
                            .collect::<Vec<_>>()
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
                        .bg(palette.input)
                        .child(
                            Icon::new(IconName::Folder)
                                .size_6()
                                .text_color(folder_color),
                        )
                } else {
                    // A 2×2 preview of the first four servers.
                    div()
                        .size_full()
                        .p(px(6.))
                        .bg(folder_color.opacity(0.3))
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .children(items.iter().take(4).map(|item| {
                            guild_face(item, false)
                                .size(px(16.))
                                .rounded_full()
                                .overflow_hidden()
                                .text_xs()
                        }))
                };
                let header = rail_button(
                    ElementId::Name(format!("folder-{folder_id}").into()),
                    label,
                    contains_selected && !is_expanded,
                    unread && !is_expanded,
                    if is_expanded { 0 } else { mentions },
                    face,
                    move |window, cx| toggle(folder_id, window, cx),
                );
                if is_expanded {
                    children.push(
                        div()
                            .w(px(56.))
                            .py_1()
                            .rounded(px(16.))
                            .bg(folder_color.opacity(0.15))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_2()
                            .child(header)
                            .children(items.into_iter().map(&guild_button))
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
        .py_3()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .child(home)
        .child(
            div()
                .w(px(32.))
                .h(px(2.))
                .rounded_full()
                .bg(palette.divider),
        )
        .children(children)
}

fn guild_face(item: &RailItem, selected: bool) -> Div {
    let palette = palette();
    match item.icon_url.clone() {
        Some(url) => div()
            .size_full()
            .child(img(url).size_full().object_fit(ObjectFit::Cover)),
        None => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if selected {
                palette.accent
            } else {
                palette.input
            })
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child(item.acronym.chars().take(4).collect::<String>()),
    }
}

fn rail_button(
    id: impl Into<ElementId>,
    name: SharedString,
    selected: bool,
    unread: bool,
    mentions: u32,
    face: Div,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let palette = palette();
    let radius = if selected {
        px(16.)
    } else {
        px(ICON_SIZE / 2.)
    };
    let pill_height = if selected {
        Some(px(40.))
    } else if unread {
        Some(px(8.))
    } else {
        None
    };
    div()
        .id(id)
        .relative()
        .w(px(72.))
        .flex()
        .justify_center()
        .when_some(pill_height, |this, height| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(ICON_SIZE / 2.) - height / 2.)
                    .w(px(4.))
                    .h(height)
                    .rounded_r(px(4.))
                    .bg(palette.unread_pill),
            )
        })
        .child(
            div()
                .relative()
                .size(px(ICON_SIZE))
                .child(
                    face.rounded(radius)
                        .overflow_hidden()
                        .cursor_pointer()
                        .text_color(palette.text),
                )
                .when(mentions > 0, |this| {
                    this.child(
                        div()
                            .absolute()
                            .right(-px(4.))
                            .bottom(-px(4.))
                            .min_w(px(20.))
                            .h(px(20.))
                            .px_1()
                            .rounded_full()
                            .border_4()
                            .border_color(palette.rail)
                            .bg(palette.danger)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(gpui_kit::white())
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

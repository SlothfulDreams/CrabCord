//! The vertical strip of server icons on the far left.

use crabcord_api::Snowflake;
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::palette;

const ICON_SIZE: f32 = 48.;

pub struct RailItem {
    pub id: Option<Snowflake>,
    pub name: SharedString,
    pub icon_url: Option<SharedString>,
    pub acronym: SharedString,
    pub unread: bool,
    pub mentions: u32,
}

pub fn rail_items(store: &Store) -> Vec<RailItem> {
    store
        .guilds_in_order()
        .map(|guild| {
            let id = guild.id();
            let muted = store.is_guild_muted(id);
            RailItem {
                id: Some(id),
                name: guild.properties.name.clone().into(),
                icon_url: guild.properties.icon_url(96).map(Into::into),
                acronym: guild.properties.acronym().into(),
                unread: !muted && store.guild_unread(id),
                mentions: store.guild_mentions(id),
            }
        })
        .collect()
}

/// DM mentions are shown as a badge on the home button.
pub fn home_mentions(store: &Store) -> u32 {
    store
        .private_channels
        .iter()
        .map(|id| store.mention_count(*id))
        .sum()
}

pub fn render_rail(
    items: Vec<RailItem>,
    home_mentions: u32,
    selected: Option<Snowflake>,
    on_select: impl Fn(Option<Snowflake>, &mut Window, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let palette = palette();
    let home = rail_button(
        "home",
        "Direct Messages".into(),
        selected.is_none(),
        false,
        home_mentions,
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

    let guilds = items.into_iter().map(|item| {
        let id = item.id;
        let is_selected = selected.is_some() && selected == id;
        let face = match item.icon_url {
            Some(url) => div()
                .size_full()
                .child(img(url).size_full().object_fit(ObjectFit::Cover)),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if is_selected {
                    palette.accent
                } else {
                    palette.input
                })
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(truncate_acronym(&item.acronym)),
        };
        let on_select = on_select.clone();
        rail_button(
            ElementId::Integer(id.map_or(0, |id| id.0)),
            item.name,
            is_selected,
            item.unread,
            item.mentions,
            face,
            move |window, cx| on_select(id, window, cx),
        )
    });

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
        .children(guilds)
}

fn truncate_acronym(acronym: &str) -> String {
    acronym.chars().take(4).collect()
}

fn rail_button(
    id: impl Into<ElementId>,
    name: SharedString,
    selected: bool,
    unread: bool,
    mentions: u32,
    face: Div,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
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
        .w_full()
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

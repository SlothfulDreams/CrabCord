//! The second column: a guild's channels or the DM list, with the user panel
//! at the bottom.

use crabcord_api::Snowflake;
use crabcord_api::models::{Channel, ChannelType, Status};
use crabcord_store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use crate::theme::palette;

pub type SelectChannel = std::rc::Rc<dyn Fn(Snowflake, &mut Window, &mut App)>;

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

pub fn render_guild_sidebar(
    store: &Store,
    guild_id: Snowflake,
    selected: Option<Snowflake>,
    collapsed: &std::collections::HashSet<Snowflake>,
    on_select: SelectChannel,
    on_toggle_category: SelectChannel,
) -> Div {
    let palette = palette();
    let Some(guild) = store.guilds.get(&guild_id) else {
        return div();
    };
    let header = div()
        .flex_none()
        .h(px(48.))
        .px_4()
        .flex()
        .items_center()
        .border_b_1()
        .border_color(palette.rail)
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().truncate().child(guild.properties.name.clone()));

    let mut rows: Vec<AnyElement> = Vec::new();
    for group in store.channel_groups(guild_id) {
        if let Some(category) = group.category {
            let id = category.id;
            let is_collapsed = collapsed.contains(&id);
            let toggle = on_toggle_category.clone();
            rows.push(
                div()
                    .id(ElementId::Integer(id.0))
                    .pt_4()
                    .pb_1()
                    .px_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_faint)
                    .hover(|s| s.text_color(palette.text_muted))
                    .cursor_pointer()
                    .child(
                        Icon::new(if is_collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size_3(),
                    )
                    .child(category.name.clone().unwrap_or_default().to_uppercase())
                    .on_click(move |_, window, cx| toggle(id, window, cx))
                    .into_any_element(),
            );
            if is_collapsed {
                // Collapsed categories still show the selected or unread channels.
                for channel in group
                    .channels
                    .iter()
                    .filter(|c| Some(c.id) == selected || store.is_unread(c.id))
                {
                    rows.push(channel_row(store, channel, selected, &on_select));
                }
                continue;
            }
        }
        for channel in group.channels {
            rows.push(channel_row(store, channel, selected, &on_select));
            for thread in store.threads_of(channel.id) {
                rows.push(channel_row(store, thread, selected, &on_select));
            }
            if channel.kind.is_voice() {
                for state in store.voice_members(channel.id) {
                    rows.push(voice_member_row(store, guild_id, state.user_id));
                }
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

fn channel_row(
    store: &Store,
    channel: &Channel,
    selected: Option<Snowflake>,
    on_select: &SelectChannel,
) -> AnyElement {
    let palette = palette();
    let id = channel.id;
    let is_selected = selected == Some(id);
    let muted = store.is_channel_muted(channel);
    let unread = !muted && !channel.kind.is_voice() && store.is_unread(id);
    let mentions = store.mention_count(id);
    let is_thread = channel.kind.is_thread();
    let text_color = if is_selected || unread {
        palette.text
    } else if muted {
        palette.text_faint
    } else {
        palette.text_muted
    };
    let on_select = on_select.clone();
    div()
        .id(ElementId::Integer(id.0))
        .relative()
        .h(px(32.))
        .when(is_thread, |s| s.ml_6())
        .px_2()
        .my(px(1.))
        .rounded_md()
        .flex()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .text_color(text_color)
        .when(is_selected, |s| s.bg(palette.selected))
        .when(!is_selected, |s| {
            s.hover(|s| s.bg(palette.hover).text_color(palette.text))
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
            Icon::new(channel_icon(channel.kind))
                .size_4()
                .text_color(palette.text_faint),
        )
        .child(
            div()
                .flex_1()
                .truncate()
                .when(unread, |s| s.font_weight(FontWeight::SEMIBOLD))
                .child(channel.name.clone().unwrap_or_default()),
        )
        .when(mentions > 0, |s| s.child(mention_badge(mentions)))
        .on_click(move |_, window, cx| on_select(id, window, cx))
        .into_any_element()
}

fn voice_member_row(store: &Store, guild: Snowflake, user: Snowflake) -> AnyElement {
    let palette = palette();
    let url = store
        .user(user)
        .map(|u| u.avatar_url(64))
        .unwrap_or_default();
    div()
        .ml_8()
        .h(px(28.))
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .text_color(palette.text_muted)
        .child(avatar(url, px(20.), None))
        .child(
            div()
                .truncate()
                .child(store.display_name(Some(guild), user)),
        )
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
        .text_color(gpui_kit::white())
        .child(if count > 99 {
            "99+".to_owned()
        } else {
            count.to_string()
        })
}

pub fn render_dm_sidebar(
    store: &Store,
    selected: Option<Snowflake>,
    friends_selected: bool,
    on_select: SelectChannel,
    on_friends: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let palette = palette();
    let header = div()
        .flex_none()
        .h(px(48.))
        .px_4()
        .flex()
        .items_center()
        .border_b_1()
        .border_color(palette.rail)
        .font_weight(FontWeight::SEMIBOLD)
        .child("Direct Messages");

    let pending = store
        .relationships
        .values()
        .filter(|r| r.kind == crabcord_api::models::RelationshipType::IncomingRequest)
        .count() as u32;
    let friends_row = div()
        .id("friends-entry")
        .h(px(42.))
        .px_2()
        .rounded_md()
        .flex()
        .items_center()
        .gap_3()
        .cursor_pointer()
        .text_color(if friends_selected {
            palette.text
        } else {
            palette.text_muted
        })
        .when(friends_selected, |s| s.bg(palette.selected))
        .when(!friends_selected, |s| {
            s.hover(|s| s.bg(palette.hover).text_color(palette.text))
        })
        .child(Icon::new(IconName::Users).size_5())
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::MEDIUM)
                .child("Friends"),
        )
        .when(pending > 0, |s| s.child(mention_badge(pending)))
        .on_click(move |_, window, cx| on_friends(window, cx));

    let rows = store
        .private_channels
        .iter()
        .filter_map(|id| store.channels.get(id))
        .map(|channel| {
            let id = channel.id;
            let is_selected = !friends_selected && selected == Some(id);
            let unread = store.is_unread(id);
            let mentions = store.mention_count(id);
            let is_group = channel.kind == ChannelType::GroupDm;
            let (url, status) = if is_group {
                (
                    channel
                        .icon_url(64)
                        .unwrap_or_else(|| crabcord_api::cdn::default_avatar(id.0 % 6)),
                    None,
                )
            } else {
                let recipient = channel.recipient_ids.first().copied().unwrap_or_default();
                let url = store
                    .user(recipient)
                    .map(|u| u.avatar_url(64))
                    .unwrap_or_default();
                (url, Some(store.status(recipient)))
            };
            let subtitle = if is_group {
                Some(format!("{} Members", channel.recipient_ids.len() + 1))
            } else {
                None
            };
            let on_select = on_select.clone();
            div()
                .id(ElementId::Integer(id.0))
                .h(px(42.))
                .px_2()
                .my(px(1.))
                .rounded_md()
                .flex()
                .items_center()
                .gap_3()
                .cursor_pointer()
                .text_color(if is_selected || unread {
                    palette.text
                } else {
                    palette.text_muted
                })
                .when(is_selected, |s| s.bg(palette.selected))
                .when(!is_selected, |s| {
                    s.hover(|s| s.bg(palette.hover).text_color(palette.text))
                })
                .child(avatar(url, px(32.), status))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .when(unread, |s| s.font_weight(FontWeight::SEMIBOLD))
                                .child(store.private_channel_name(channel)),
                        )
                        .when_some(subtitle, |s, subtitle| {
                            s.child(
                                div()
                                    .text_xs()
                                    .text_color(palette.text_faint)
                                    .child(subtitle),
                            )
                        }),
                )
                .when(mentions > 0, |s| s.child(mention_badge(mentions)))
                .on_click(move |_, window, cx| on_select(id, window, cx))
        });

    div().size_full().flex().flex_col().child(header).child(
        div()
            .id("dm-list")
            .flex_1()
            .overflow_y_scroll()
            .px_2()
            .py_2()
            .child(friends_row)
            .child(
                div()
                    .pt_4()
                    .pb_1()
                    .px_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_faint)
                    .child("DIRECT MESSAGES"),
            )
            .children(rows),
    )
}

pub fn render_user_panel(
    store: &Store,
    on_logout: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let palette = palette();
    let Some(me) = store.me.as_ref() else {
        return div();
    };
    let user = &me.user;
    let status = match store.status(user.id) {
        Status::Offline => Status::Online,
        status => status,
    };
    div()
        .flex_none()
        .h(px(56.))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .bg(palette.rail.opacity(0.6))
        .child(avatar(user.avatar_url(64), px(32.), Some(status)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(user.display_name().to_owned()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_faint)
                        .truncate()
                        .child(user.tag()),
                ),
        )
        .child(
            div()
                .id("logout")
                .p_1p5()
                .rounded_md()
                .cursor_pointer()
                .text_color(palette.text_muted)
                .hover(|s| s.bg(palette.hover).text_color(palette.text))
                .child(Icon::new(IconName::LogOut).size_4())
                .on_click(move |_, window, cx| on_logout(window, cx)),
        )
}

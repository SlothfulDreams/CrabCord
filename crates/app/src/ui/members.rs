//! The member list on the right of guild channels and group DMs.

use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_api::models::{ActivityType, Status};
use crabcord_store::{Change, MemberListEntry, Store};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use super::menus::{MenuFor, user_menu};
use crate::session::{Session, SessionEvent};
use crate::theme::{hex, palette};
use gpui_kit::component::menu::ContextMenuExt as _;

pub type OnUser = Rc<dyn Fn(Snowflake, &mut Window, &mut App)>;

/// A one-line summary of what the user is doing.
pub fn activity_text(store: &Store, user: Snowflake) -> Option<String> {
    let presence = store.presences.get(&user)?;
    let custom = presence
        .activities
        .iter()
        .find(|a| a.kind == ActivityType::Custom)
        .and_then(|a| a.state.clone());
    if custom.is_some() {
        return custom;
    }
    let activity = presence
        .activities
        .iter()
        .find(|a| a.kind != ActivityType::Custom)?;
    let verb = match activity.kind {
        ActivityType::Playing => "Playing",
        ActivityType::Streaming => "Streaming",
        ActivityType::Listening => "Listening to",
        ActivityType::Watching => "Watching",
        ActivityType::Competing => "Competing in",
        _ => return Some(activity.name.clone()),
    };
    Some(format!("{verb} {}", activity.name))
}

fn group_label(store: &Store, guild: Snowflake, id: &str, count: u32) -> String {
    let name = match id {
        "online" => "Online".to_owned(),
        "offline" => "Offline".to_owned(),
        role => role
            .parse()
            .ok()
            .and_then(|role| store.guilds.get(&guild)?.roles.get(&Snowflake(role)))
            .map(|role| role.name.clone())
            .unwrap_or_else(|| "Members".to_owned()),
    };
    format!("{} — {count}", name.to_uppercase())
}

fn member_row(
    store: &Store,
    guild: Option<Snowflake>,
    user: Snowflake,
    on_user: &OnUser,
    menu: &MenuFor,
) -> AnyElement {
    let palette = palette();
    let status = store.status(user);
    let offline = matches!(status, Status::Offline | Status::Invisible);
    let name_color = guild
        .and_then(|g| store.member_color(g, user))
        .map(hex)
        .unwrap_or(palette.text_muted);
    let url = store
        .user(user)
        .map(|u| u.avatar_url(64))
        .unwrap_or_default();
    let tag = store.user(user).and_then(super::author_tag);
    let activity = activity_text(store, user);
    let on_user = on_user.clone();
    div()
        .id(ElementId::Name(format!("member-{user}").into()))
        .h(px(44.))
        .px_2()
        .mx_2()
        .rounded_md()
        .flex()
        .items_center()
        .gap_3()
        .cursor_pointer()
        .when(offline, |s| s.opacity(0.4))
        .hover(|s| s.bg(palette.hover).opacity(1.))
        .child(avatar(url, px(32.), Some(status)))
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
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(name_color)
                                .child(store.display_name(guild, user)),
                        )
                        .children(tag),
                )
                .when_some(activity.filter(|_| !offline), |s, activity| {
                    s.child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(palette.text_faint)
                            .child(activity),
                    )
                }),
        )
        .on_click(move |_, window, cx| on_user(user, window, cx))
        .context_menu({
            let menu = menu.clone();
            move |popup, window, cx| menu(popup, user, window, cx)
        })
        .into_any_element()
}

fn header(label: String) -> AnyElement {
    let palette = palette();
    div()
        .pt_5()
        .pb_1()
        .px_4()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_faint)
        .child(label)
        .into_any_element()
}

pub fn render_guild_members(
    store: &Store,
    guild: Snowflake,
    on_user: OnUser,
    menu: MenuFor,
) -> AnyElement {
    let rows: Vec<AnyElement> = match store.member_lists.get(&guild) {
        Some(list) => list
            .entries
            .iter()
            .filter_map(|entry| match entry.as_ref()? {
                MemberListEntry::Group { id, count } => {
                    Some(header(group_label(store, guild, id, *count)))
                }
                MemberListEntry::Member(user) => {
                    Some(member_row(store, Some(guild), *user, &on_user, &menu))
                }
            })
            .collect(),
        None => Vec::new(),
    };
    container("guild-members", rows)
}

pub fn render_group_members(
    store: &Store,
    channel: Snowflake,
    on_user: OnUser,
    menu: MenuFor,
) -> AnyElement {
    let Some(channel) = store.channels.get(&channel) else {
        return div().into_any_element();
    };
    let mut users: Vec<Snowflake> = channel.recipient_ids.clone();
    users.push(store.my_id());
    users.sort_by_key(|u| store.display_name(None, *u).to_lowercase());
    let mut rows = vec![header(format!("MEMBERS — {}", users.len()))];
    rows.extend(
        users
            .into_iter()
            .map(|u| member_row(store, None, u, &on_user, &menu)),
    );
    container("group-members", rows)
}

fn container(id: &'static str, rows: Vec<AnyElement>) -> AnyElement {
    let palette = palette();
    div()
        .id(id)
        .flex_none()
        .w(px(240.))
        .h_full()
        .bg(palette.sidebar)
        .overflow_y_scroll()
        .pb_4()
        .children(rows)
        .into_any_element()
}

/// Whose members the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberSource {
    Guild(Snowflake),
    Group(Snowflake),
}

/// The member list as its own view, so the window can reuse the last frame's
/// rows instead of rebuilding a long list on every unrelated update (typing,
/// messages elsewhere). It redraws only when members or presences change.
pub struct MemberListView {
    session: Entity<Session>,
    source: Option<MemberSource>,
    on_user: OnUser,
    on_message: OnUser,
    _subscription: Subscription,
}

impl MemberListView {
    pub fn new(
        session: Entity<Session>,
        on_user: OnUser,
        on_message: OnUser,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe(&session, |this, _, event: &SessionEvent, cx| {
            if let SessionEvent::Changed(change) = event
                && this.affected_by(change)
            {
                cx.notify();
            }
        });
        Self {
            session,
            source: None,
            on_user,
            on_message,
            _subscription: subscription,
        }
    }

    pub fn set_source(&mut self, source: MemberSource, cx: &mut Context<Self>) {
        if self.source != Some(source) {
            self.source = Some(source);
            cx.notify();
        }
    }

    fn affected_by(&self, change: &Change) -> bool {
        let guild = match self.source {
            Some(MemberSource::Guild(guild)) => Some(guild),
            _ => None,
        };
        match change {
            Change::Ready | Change::Guilds | Change::Presences | Change::User => true,
            Change::Guild(g) | Change::Members(g) | Change::MemberList(g) => Some(*g) == guild,
            Change::Channels(_) => matches!(self.source, Some(MemberSource::Group(_))),
            _ => false,
        }
    }
}

impl Render for MemberListView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = &self.session.read(cx).store;
        let guild = match self.source {
            Some(MemberSource::Guild(guild)) => Some(guild),
            _ => None,
        };
        let menu = user_menu(
            self.session.clone(),
            guild,
            self.on_user.clone(),
            self.on_message.clone(),
        );
        match self.source {
            Some(MemberSource::Guild(guild)) => {
                render_guild_members(store, guild, self.on_user.clone(), menu)
            }
            Some(MemberSource::Group(channel)) => {
                render_group_members(store, channel, self.on_user.clone(), menu)
            }
            None => div().into_any_element(),
        }
    }
}

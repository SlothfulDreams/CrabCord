//! The member list on the right of guild channels and group DMs.

use std::ops::Range;
use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_api::models::{ActivityType, Status};
use crabcord_store::{Change, MemberListEntry, Store};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::decorated_avatar;
use super::menus::{MenuFor, user_menu};
use crate::session::{Session, SessionEvent};
use crate::theme::{hex, palette};

pub type OnUser = Rc<dyn Fn(Snowflake, &mut Window, &mut App)>;

/// The user's custom status text, on one line as Discord shows it even
/// when it has several.
pub fn custom_status(store: &Store, user: Snowflake) -> Option<String> {
    store
        .presences
        .get(&user)?
        .activities
        .iter()
        .find(|a| a.kind == ActivityType::Custom)
        .and_then(|a| a.state.as_deref())
        .map(|state| state.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// A one-line summary of what the user is doing.
pub fn activity_text(store: &Store, user: Snowflake) -> Option<String> {
    if let Some(custom) = custom_status(store, user) {
        return Some(custom);
    }
    store
        .presences
        .get(&user)?
        .activities
        .iter()
        .find(|a| a.kind != ActivityType::Custom)
        // Lists name the game alone, as Discord's do.
        .map(|a| match a.kind {
            ActivityType::Playing => a.name.clone(),
            _ => activity_line(a),
        })
}

/// "Playing Minecraft", "Listening to Spotify".
pub fn activity_line(activity: &crabcord_api::models::Activity) -> String {
    let verb = match activity.kind {
        ActivityType::Playing => "Playing",
        ActivityType::Streaming => "Streaming",
        ActivityType::Listening => "Listening to",
        ActivityType::Watching => "Watching",
        ActivityType::Competing => "Competing in",
        _ => return activity.name.clone(),
    };
    format!("{verb} {}", activity.name)
}

fn group_label(store: &Store, guild: Snowflake, id: &str, count: u32) -> String {
    let name = match id {
        "online" => "Online".to_owned(),
        "offline" => "Offline".to_owned(),
        role => role
            .parse()
            .ok()
            .and_then(|role| store.guilds.get(&guild)?.roles.get(&Snowflake(role)))
            .map_or_else(|| "Members".to_owned(), |role| role.name.clone()),
    };
    format!("{name} — {count}")
}

/// The pink Discord draws boosting in.
const BOOST_PINK: Hsla = crate::theme::hex(0xff73fa);

/// What every row of one member list shares.
struct ListContext<'a> {
    store: &'a Store,
    guild: Option<Snowflake>,
    /// A group DM's owner, crowned like a server's.
    group_owner: Option<Snowflake>,
    on_user: &'a OnUser,
    menu: &'a MenuFor,
}

fn member_row(
    list: &ListContext,
    user: Snowflake,
    hovered: bool,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let ListContext {
        store,
        guild,
        group_owner,
        on_user,
        menu,
    } = *list;
    let palette = palette();
    let status = store.status(user);
    let offline = matches!(status, Status::Offline | Status::Invisible);
    let name_color = guild
        .filter(|_| crate::settings::role_colors())
        .and_then(|g| store.member_color(g, user))
        .map_or(palette.text_muted, hex);
    // Animated avatars play while hovered, as in Discord.
    let url = store.user(user).map_or_default(|u| {
        if hovered && crate::settings::animate_avatars() {
            u.animated_avatar_url(80)
        } else {
            u.avatar_url(80)
        }
    });
    let tag = store.user(user).and_then(super::author_tag);
    let guild_tag = store.user(user).and_then(super::guild_tag);
    // Discord's crown for the owner (of a server, or a group DM) and gem
    // for a booster, after the name.
    let crown = match guild {
        Some(guild) => store
            .crowned_owner(guild)
            .filter(|owner| *owner == user)
            .map(|_| "Server Owner"),
        None => group_owner
            .filter(|owner| *owner == user)
            .map(|_| "Group Owner"),
    }
    .map(|tip| {
        div()
            .id(ElementId::Name(format!("crown-{user}").into()))
            .flex_none()
            .ml(px(2.))
            .text_color(palette.idle)
            .child(gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Crown).size(px(14.)))
            .tooltip(super::tip(tip))
    });
    let boosting = guild
        .and_then(|g| store.member(g, user)?.premium_since)
        .map(|since| {
            let since = since
                .with_timezone(&chrono::Local)
                .format("%b %-d, %Y")
                .to_string();
            div()
                .id(ElementId::Name(format!("booster-{user}").into()))
                .flex_none()
                .ml(px(1.))
                .text_color(BOOST_PINK)
                .child(
                    gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Gem).size(px(14.)),
                )
                .tooltip(move |_, cx| super::tip_view(format!("Server boosting since {since}"), cx))
        });
    let activity = activity_text(store, user);
    // Discord marks someone in a game with a controller before the line,
    // the game's name standing in for "Playing …" when there's no status.
    let presence = store.presences.get(&user);
    let game = presence.and_then(|p| {
        p.activities
            .iter()
            .find(|a| a.kind == ActivityType::Playing)
    });
    let custom =
        presence.and_then(|p| p.activities.iter().find(|a| a.kind == ActivityType::Custom));
    let has_status = custom.is_some_and(|c| c.state.is_some());
    let activity = match game {
        Some(game) if !has_status => Some(game.name.clone()),
        _ => activity,
    };
    // Apps don't get the controller.
    let game = game.filter(|_| !store.user(user).is_some_and(|u| u.bot));
    let status_emoji = custom
        .filter(|_| has_status)
        .and_then(|c| c.emoji.as_ref())
        .map(|emoji| match emoji.url(32) {
            Some(url) => super::media::media(url)
                .flex_none()
                .size_4()
                .into_any_element(),
            None => div()
                .flex_none()
                .font_family(crate::theme::EMOJI_FONT)
                .child(emoji.name.clone().unwrap_or_default())
                .into_any_element(),
        });
    let on_user = on_user.clone();
    let row = div()
        .id(ElementId::Name(format!("member-{user}").into()))
        .w_full()
        .h(px(ROW_HEIGHT))
        .px_2()
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap_3()
        .cursor_pointer()
        .relative()
        .when(offline, |s| s.opacity(0.3))
        .hover(|s| s.bg(palette.hover).opacity(1.))
        .children(
            store
                .user(user)
                .and_then(|u| super::nameplate(u, false, px(ROW_HEIGHT))),
        )
        .child(decorated_avatar(
            url,
            px(32.),
            Some(status),
            palette.chat,
            store
                .user(user)
                .and_then(|u| u.avatar_decoration_data.as_ref()),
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
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(name_color)
                                .child(store.display_name(guild, user)),
                        )
                        .children(guild_tag)
                        .children(tag)
                        .children(crown)
                        .children(boosting),
                )
                .when_some(activity.filter(|_| !offline), |s, activity| {
                    s.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .line_height(px(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_faint)
                            .when(game.is_some(), |s| {
                                s.child(
                                    gpui_kit::component::Icon::new(
                                        gpui_kit::assets::IconName::Gamepad2,
                                    )
                                    .size_4()
                                    .flex_none()
                                    .text_color(palette.online),
                                )
                                .when(has_status, |s| s.child("•"))
                            })
                            .children(status_emoji)
                            .child(div().min_w_0().truncate().child(activity)),
                    )
                }),
        )
        .on_hover(on_hover)
        .on_click(move |_, window, cx| on_user(user, window, cx))
        .context_menu({
            let menu = menu.clone();
            move |popup, window, cx| menu(popup, user, window, cx)
        });
    // The row spans the list, so its hover and nameplate reach the edge
    // as Discord's do.
    div().w_full().px_2().child(row).into_any_element()
}

fn header(label: String) -> AnyElement {
    let palette = palette();
    // As tall as a member row, which the virtualised list relies on.
    div()
        .h(px(ROW_HEIGHT))
        .flex()
        .items_end()
        .pb_1()
        .px_4()
        .text_sm()
        .line_height(px(18.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_faint)
        .child(label)
        .into_any_element()
}

/// Each row of the member list is this tall, headers included.
const ROW_HEIGHT: f32 = 44.;

enum MemberRow {
    Header(String),
    Member(Snowflake),
}

fn guild_rows(store: &Store, guild: Snowflake) -> Vec<MemberRow> {
    let Some(list) = store.member_lists.get(&guild) else {
        return Vec::new();
    };
    list.entries
        .iter()
        .filter_map(|entry| match entry.as_ref()? {
            MemberListEntry::Group { id, count } => {
                Some(MemberRow::Header(group_label(store, guild, id, *count)))
            }
            MemberListEntry::Member(user) => Some(MemberRow::Member(*user)),
        })
        .collect()
}

fn group_rows(store: &Store, channel: Snowflake) -> Vec<MemberRow> {
    let Some(channel) = store.channels.get(&channel) else {
        return Vec::new();
    };
    let mut users: Vec<Snowflake> = channel.recipient_ids.clone();
    users.push(store.my_id());
    users.sort_by_key(|u| store.display_name(None, *u).to_lowercase());
    let mut rows = vec![MemberRow::Header(format!("Members — {}", users.len()))];
    rows.extend(users.into_iter().map(MemberRow::Member));
    rows
}

/// Whose members the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberSource {
    Guild(Snowflake),
    Group(Snowflake),
}

/// Discord's member list width.
pub const MEMBER_LIST_WIDTH: Pixels = px(264.);

/// The member list as its own view, so the window can reuse the last frame's
/// rows instead of rebuilding a long list on every unrelated update (typing,
/// messages elsewhere). It redraws only when members or presences change.
pub struct MemberListView {
    session: Entity<Session>,
    source: Option<MemberSource>,
    /// Built on each render; only the visible ones are drawn.
    rows: Vec<MemberRow>,
    hovered: Option<Snowflake>,
    /// See [`Self::shown_presences`].
    presences: Vec<(Status, Option<String>)>,
    scroll: UniformListScrollHandle,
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
        let subscription = cx.subscribe(&session, |this, session, event: &SessionEvent, cx| {
            let SessionEvent::Changed(change) = event else {
                return;
            };
            // Presence updates arrive for every server; redraw only when a
            // listed member's status or activity changed.
            let affected = if matches!(change, Change::Presences) {
                let shown = this.shown_presences(&session.read(cx).store);
                let changed = shown != this.presences;
                this.presences = shown;
                changed
            } else {
                this.affected_by(change)
            };
            if affected {
                cx.notify();
            }
        });
        Self {
            session,
            source: None,
            rows: Vec::new(),
            hovered: None,
            presences: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            on_user,
            on_message,
            _subscription: subscription,
        }
    }

    pub fn set_source(&mut self, source: MemberSource, cx: &mut Context<Self>) {
        if self.source != Some(source) {
            self.source = Some(source);
            self.scroll = UniformListScrollHandle::new();
            cx.notify();
        }
    }

    /// The status and activity of each listed member, as last drawn.
    fn shown_presences(&self, store: &Store) -> Vec<(Status, Option<String>)> {
        self.rows
            .iter()
            .filter_map(|row| match row {
                MemberRow::Member(user) => Some((store.status(*user), activity_text(store, *user))),
                MemberRow::Header(_) => None,
            })
            .collect()
    }

    fn affected_by(&self, change: &Change) -> bool {
        let guild = match self.source {
            Some(MemberSource::Guild(guild)) => Some(guild),
            _ => None,
        };
        match change {
            Change::Ready | Change::Guilds | Change::User => true,
            Change::Guild(g) | Change::Members(g) | Change::MemberList(g) => Some(*g) == guild,
            Change::Channels(_) => matches!(self.source, Some(MemberSource::Group(_))),
            _ => false,
        }
    }
}

impl Render for MemberListView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        self.rows = match self.source {
            Some(MemberSource::Guild(guild)) => guild_rows(store, guild),
            Some(MemberSource::Group(channel)) => group_rows(store, channel),
            None => Vec::new(),
        };
        self.presences = self.shown_presences(store);
        let list = uniform_list(
            "members",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, _, cx| {
                let store = &this.session.read(cx).store;
                let guild = match this.source {
                    Some(MemberSource::Guild(guild)) => Some(guild),
                    _ => None,
                };
                let group_owner = match this.source {
                    Some(MemberSource::Group(channel)) => {
                        store.channels.get(&channel).and_then(|c| c.owner_id)
                    }
                    _ => None,
                };
                let menu = user_menu(
                    this.session.clone(),
                    guild,
                    this.on_user.clone(),
                    this.on_message.clone(),
                );
                let list = ListContext {
                    store,
                    guild,
                    group_owner,
                    on_user: &this.on_user,
                    menu: &menu,
                };
                this.rows[range]
                    .iter()
                    .map(|row| match row {
                        MemberRow::Header(label) => header(label.clone()),
                        MemberRow::Member(user) => {
                            let user = *user;
                            let on_hover = cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    this.hovered = Some(user);
                                } else if this.hovered == Some(user) {
                                    this.hovered = None;
                                } else {
                                    return;
                                }
                                cx.notify();
                            });
                            member_row(&list, user, this.hovered == Some(user), on_hover)
                        }
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .pb_4();
        div()
            .flex_none()
            .w(MEMBER_LIST_WIDTH)
            .h_full()
            .bg(palette.chat_bg)
            .child(list)
    }
}

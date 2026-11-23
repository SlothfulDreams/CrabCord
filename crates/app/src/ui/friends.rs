//! The Friends page in the DM home: online, all, pending, blocked and
//! sending new requests.

use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_api::models::{RelationshipType, Status};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar_on;
use super::members::activity_text;
use super::tip;
use crate::session::{RelationshipAction, Session};
use crate::theme::palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Online,
    All,
    Pending,
    Blocked,
    Add,
}

pub enum FriendsEvent {
    OpenDm(Snowflake),
    OpenProfile(Snowflake),
}

pub struct FriendsView {
    session: Entity<Session>,
    tab: Tab,
    username: Entity<InputState>,
    /// Filters the list by name.
    search: Entity<InputState>,
    request_result: Option<Result<String, String>>,
    sending: bool,
    /// Each friend's right-click menu.
    menu: super::menus::MenuFor,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FriendsEvent> for FriendsView {}

impl FriendsView {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let username = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("You can add friends with their Discord username.")
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subscriptions = vec![
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&username, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.send_request(cx),
                // The send button enables once there's a name.
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
        ];
        let this = cx.weak_entity();
        let on_profile: super::members::OnUser = Rc::new({
            let this = this.clone();
            move |user, _, cx| {
                this.update(cx, |_, cx| cx.emit(FriendsEvent::OpenProfile(user)))
                    .ok();
            }
        });
        let on_message: super::members::OnUser = Rc::new(move |user, _, cx| {
            this.update(cx, |_, cx| cx.emit(FriendsEvent::OpenDm(user)))
                .ok();
        });
        let menu = super::menus::user_menu(session.clone(), None, on_profile, on_message);
        Self {
            session,
            menu,
            tab: Tab::Online,
            username,
            search,
            request_result: None,
            sending: false,
            _subscriptions: subscriptions,
        }
    }

    fn send_request(&mut self, cx: &mut Context<Self>) {
        let username = self.username.read(cx).value().trim().to_owned();
        if username.is_empty() || self.sending {
            return;
        }
        self.sending = true;
        let this = cx.weak_entity();
        let name = username.clone();
        self.session.update(cx, |session, cx| {
            session.send_friend_request(username, cx, move |result, cx| {
                this.update(cx, |this, cx| {
                    this.sending = false;
                    this.request_result = Some(
                        result
                            .map(|()| format!("Success! Your friend request to {name} was sent.")),
                    );
                    cx.notify();
                })
                .ok();
            });
        });
        cx.notify();
    }

    fn action(&mut self, action: RelationshipAction, cx: &mut Context<Self>) {
        self.session
            .update(cx, |session, cx| session.relationship_action(action, cx));
    }

    /// Asks before an action that's awkward to undo.
    fn confirm(
        &mut self,
        title: String,
        description: String,
        ok: &'static str,
        action: RelationshipAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        super::confirm_danger(
            title,
            description,
            ok,
            move |cx| session.update(cx, |session, cx| session.relationship_action(action, cx)),
            window,
            cx,
        );
    }

    fn render_tab(
        &self,
        tab: Tab,
        label: &'static str,
        badge: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let selected = self.tab == tab;
        let is_add = tab == Tab::Add;
        div()
            .id(label)
            .h_8()
            .mx_2()
            .px_3()
            .rounded(px(8.))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_1()
            .font_weight(FontWeight::MEDIUM)
            .text_color(if selected {
                palette.strong
            } else {
                palette.text_muted
            })
            .when(!is_add, |s| {
                s.when(selected, |s| s.bg(palette.chip_strong))
                    .hover(|s| s.bg(palette.chip).text_color(palette.strong))
            })
            .when(is_add, |s| {
                s.bg(if selected {
                    transparent_black()
                } else {
                    palette.accent
                })
                .text_color(if selected {
                    palette.mention_text
                } else {
                    white()
                })
            })
            .child(label)
            .when(badge > 0, |s| {
                s.child(super::sidebar::mention_badge(badge as u32))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tab = tab;
                cx.notify();
            }))
    }

    fn render_row(
        &self,
        user: Snowflake,
        kind: RelationshipType,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let status = store.status(user);
        let subtitle = match kind {
            RelationshipType::IncomingRequest => "Incoming Friend Request".to_owned(),
            RelationshipType::OutgoingRequest => "Outgoing Friend Request".to_owned(),
            RelationshipType::Blocked => "Blocked".to_owned(),
            _ => activity_text(store, user).unwrap_or_else(|| status_label(status).to_owned()),
        };
        let profile = store.user(user);
        let tag = profile.map_or_default(|u| u.username.clone());
        let name = store.display_name(None, user);
        let url = profile.map_or_default(|u| u.avatar_url(80));

        let action = |name: &'static str, tooltip: &'static str, icon: IconName, danger: bool| {
            div()
                .id(ElementId::Name(format!("{name}-{user}").into()))
                .tooltip(tip(tooltip))
                // Keep the row underneath from also opening the profile.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .size(px(36.))
                .rounded_full()
                .bg(palette.chat)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(palette.text_muted)
                .hover(move |s| s.text_color(if danger { palette.danger } else { palette.text }))
                .child(Icon::new(icon).size_5())
        };

        let actions = match kind {
            RelationshipType::Friend => vec![
                action("message", "Message", IconName::MessageCircle, false)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(FriendsEvent::OpenDm(user))))
                    .into_any_element(),
                // Discord keeps removing and blocking behind a "More" menu.
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .rounded_full()
                    .bg(palette.chat)
                    .child(
                        Button::new(SharedString::from(format!("more-{user}")))
                            .text()
                            .size(px(36.))
                            .child(
                                Icon::new(IconName::EllipsisVertical)
                                    .size_5()
                                    .flex_none()
                                    .text_color(palette.text_subtle),
                            )
                            .tooltip("More")
                            .dropdown_menu({
                                let this = cx.weak_entity();
                                move |menu, _, _| {
                                    let (remove, block, name) =
                                        (this.clone(), this.clone(), name.clone());
                                    let block_name = name.clone();
                                    menu.item(PopupMenuItem::new("Remove Friend").on_click(
                                        move |_, window, cx| {
                                            let name = name.clone();
                                            remove
                                                .update(cx, |this, cx| {
                                                    this.confirm(
                                                        format!("Remove '{name}'"),
                                                        format!(
                                                            "Are you sure you want to remove \
                                                             {name} from your friends?"
                                                        ),
                                                        "Remove Friend",
                                                        RelationshipAction::Remove(user),
                                                        window,
                                                        cx,
                                                    );
                                                })
                                                .ok();
                                        },
                                    ))
                                    .item(
                                        PopupMenuItem::new("Block").on_click(
                                            move |_, window, cx| {
                                                let name = block_name.clone();
                                                block
                                                    .update(cx, |this, cx| {
                                                        this.confirm(
                                                            format!("Block '{name}'"),
                                                            format!(
                                                                "You won't see {name}'s messages, \
                                                             and blocking removes them from \
                                                             your friends."
                                                            ),
                                                            "Block",
                                                            RelationshipAction::Block(user),
                                                            window,
                                                            cx,
                                                        );
                                                    })
                                                    .ok();
                                            },
                                        ),
                                    )
                                }
                            }),
                    )
                    .into_any_element(),
            ],
            RelationshipType::IncomingRequest => vec![
                action("accept", "Accept", IconName::Check, false)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.action(RelationshipAction::Accept(user), cx);
                    }))
                    .into_any_element(),
                action("ignore", "Ignore", IconName::X, true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.action(RelationshipAction::Remove(user), cx);
                    }))
                    .into_any_element(),
            ],
            _ => vec![
                action("cancel", "Cancel", IconName::X, true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.action(RelationshipAction::Remove(user), cx);
                    }))
                    .into_any_element(),
            ],
        };

        let group = SharedString::from(format!("friend-{user}"));
        div()
            .id(ElementId::Name(group.clone()))
            .group(group.clone())
            .h(px(61.))
            .ml(px(14.))
            .mr(px(10.))
            .px(px(10.))
            .border_t_1()
            .border_color(palette.divider)
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap_3()
            .cursor_pointer()
            .hover(|s| s.bg(palette.chip).border_color(transparent_black()))
            .child(avatar_on(url, px(32.), Some(status), palette.chat))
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
                            .line_height(px(20.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.strong)
                                    .child(store.display_name(None, user)),
                            )
                            .children(profile.and_then(super::guild_tag))
                            // The username only shows on hover, as in Discord.
                            .child(
                                div()
                                    .ml(px(1.))
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text)
                                    .invisible()
                                    .group_hover(group, |s| s.visible())
                                    .child(tag),
                            ),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .text_color(palette.text_muted)
                            .child(subtitle),
                    ),
            )
            .child(div().flex().gap_2().children(actions))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(FriendsEvent::OpenProfile(user))))
            .context_menu({
                let menu = self.menu.clone();
                move |popup, window, cx| menu(popup, user, window, cx)
            })
    }

    fn render_add(&self, cx: &Context<Self>) -> impl IntoElement {
        let empty = self.username.read(cx).value().trim().is_empty();
        let palette = palette();
        div()
            .p_6()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_weight(FontWeight::BOLD).child("ADD FRIEND"))
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("You can add friends with their Discord username."),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.username)))
                    .child(
                        Button::new("send-request")
                            .primary()
                            .label("Send Friend Request")
                            .loading(self.sending)
                            .disabled(self.sending || empty)
                            .on_click(cx.listener(|this, _, _, cx| this.send_request(cx))),
                    ),
            )
            .children(self.request_result.as_ref().map(|result| {
                let (color, message) = match result {
                    Ok(message) => (palette.online, message),
                    Err(message) => (palette.danger, message),
                };
                div().text_sm().text_color(color).child(message.clone())
            }))
    }
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Online => "Online",
        Status::Idle => "Idle",
        Status::Dnd => "Do Not Disturb",
        _ => "Offline",
    }
}

impl Render for FriendsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut rows: Vec<(Snowflake, RelationshipType, String)> = store
            .relationships
            .values()
            .filter_map(|r| {
                let user = r.user_id.unwrap_or(r.id);
                let include = match self.tab {
                    Tab::Online => {
                        r.kind == RelationshipType::Friend && store.status(user) != Status::Offline
                    }
                    Tab::All => r.kind == RelationshipType::Friend,
                    Tab::Pending => matches!(
                        r.kind,
                        RelationshipType::IncomingRequest | RelationshipType::OutgoingRequest
                    ),
                    Tab::Blocked => r.kind == RelationshipType::Blocked,
                    Tab::Add => false,
                };
                include.then(|| (user, r.kind, store.display_name(None, user).to_lowercase()))
            })
            .filter(|(user, _, name)| {
                query.is_empty()
                    || name.contains(&query)
                    || store
                        .user(*user)
                        .is_some_and(|u| u.username.to_lowercase().contains(&query))
            })
            .collect();
        rows.sort_by(|a, b| a.2.cmp(&b.2));
        let count = |kinds: &[RelationshipType]| {
            store
                .relationships
                .values()
                .filter(|r| kinds.contains(&r.kind))
                .count()
        };
        let pending = count(&[RelationshipType::IncomingRequest]);
        // Like Discord, the Pending and Blocked tabs only show when there's
        // something on them (or you're on one).
        let any_pending = count(&[
            RelationshipType::IncomingRequest,
            RelationshipType::OutgoingRequest,
        ]) > 0
            || self.tab == Tab::Pending;
        let any_blocked = count(&[RelationshipType::Blocked]) > 0 || self.tab == Tab::Blocked;

        let heading = match self.tab {
            Tab::Online => format!("Online — {}", rows.len()),
            Tab::All => format!("All friends — {}", rows.len()),
            Tab::Pending => format!("Pending — {}", rows.len()),
            Tab::Blocked => format!("Blocked — {}", rows.len()),
            Tab::Add => String::new(),
        };

        let header = div()
            .flex_none()
            .h(px(49.))
            .pl_4()
            .pr_2()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(palette.divider)
            .child(
                div().size_8().flex().items_center().justify_center().child(
                    Icon::new(IconName::Users)
                        .size_5()
                        .text_color(palette.text_faint),
                ),
            )
            .child(
                div()
                    .ml_1()
                    .mr_2()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.strong)
                    .child("Friends"),
            )
            .child(div().mx_1().size_1().rounded_full().bg(palette.chip_strong))
            .child(self.render_tab(Tab::Online, "Online", 0, cx))
            .child(self.render_tab(Tab::All, "All", 0, cx))
            .when(any_pending, |s| {
                s.child(self.render_tab(Tab::Pending, "Pending", pending, cx))
            })
            .when(any_blocked, |s| {
                s.child(self.render_tab(Tab::Blocked, "Blocked", 0, cx))
            })
            .child(self.render_tab(Tab::Add, "Add Friend", 0, cx));

        let empty = match self.tab {
            Tab::Online => "No one's around right now.",
            Tab::All => "You don't have any friends yet.",
            Tab::Pending => "There are no pending friend requests.",
            Tab::Blocked => "You haven't blocked anyone.",
            Tab::Add => "",
        };
        let search = div()
            .flex_none()
            .mt_4()
            .ml_6()
            .mr_5()
            .h_10()
            .px_2()
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(black().opacity(0.08))
            .border_1()
            .border_color(palette.text_faint.opacity(0.2))
            .child(
                Input::new(&self.search).appearance(false).large().prefix(
                    Icon::new(IconName::Search)
                        .size_5()
                        .text_color(palette.text_subtle),
                ),
            );
        let body = if self.tab == Tab::Add {
            self.render_add(cx).into_any_element()
        } else if rows.is_empty() && query.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(palette.text_muted)
                .child(empty)
                .into_any_element()
        } else {
            div()
                .id("friends-list")
                .flex_1()
                .overflow_y_scroll()
                .child(
                    div()
                        .ml_6()
                        .mr_5()
                        .my_4()
                        .text_sm()
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text)
                        .child(heading),
                )
                .children(
                    rows.into_iter()
                        .map(|(user, kind, _)| self.render_row(user, kind, cx)),
                )
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.chat)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .when(self.tab != Tab::Add, |s| s.child(search))
                            .child(body),
                    )
                    .child(self.render_active_now(cx)),
            )
    }
}

/// What a friend is up to, for Active Now: in a voice channel, or doing
/// something other than just a custom status.
struct Doing {
    user: Snowflake,
    name: String,
    avatar: String,
    what: String,
    detail: Option<String>,
    since: Option<u64>,
}

fn friends_doing(store: &crabcord_store::Store) -> Vec<Doing> {
    let mut doing: Vec<Doing> = store
        .relationships
        .values()
        .filter(|r| r.kind == RelationshipType::Friend)
        .filter_map(|r| {
            let user = r.user_id.unwrap_or(r.id);
            let voice = store.guilds.values().find_map(|guild| {
                let channel = guild.voice_states.get(&user)?.channel_id?;
                let name = store.channels.get(&channel)?.name.clone()?;
                Some((format!("In {name}"), guild.properties.name.clone()))
            });
            let activity = store.presences.get(&user).and_then(|p| {
                p.activities
                    .iter()
                    .find(|a| a.kind != crabcord_api::models::ActivityType::Custom)
            });
            let (what, detail, since) = match (voice, activity) {
                (Some((what, server)), _) => (what, Some(server), None),
                (None, Some(activity)) => (
                    super::members::activity_line(activity),
                    activity.details.clone().or_else(|| activity.state.clone()),
                    activity.timestamps.as_ref().and_then(|t| t.start),
                ),
                (None, None) => return None,
            };
            Some(Doing {
                user,
                name: store.display_name(None, user),
                avatar: store.user(user).map_or_default(|u| u.avatar_url(80)),
                what,
                detail,
                since,
            })
        })
        .collect();
    doing.sort_by_key(|d| d.name.to_lowercase());
    doing
}

impl FriendsView {
    /// The column of friends who are playing something or in a call.
    fn render_active_now(&self, cx: &Context<Self>) -> impl IntoElement {
        let palette = palette();
        let doing = friends_doing(&self.session.read(cx).store);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        div()
            .id("active-now")
            .w(px(360.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(palette.rail)
            .pt(px(14.))
            .pl(px(16.))
            .pr_4()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .mb(px(1.))
                    .text_xl()
                    .line_height(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.strong)
                    .child("Active Now"),
            )
            .when(doing.is_empty(), |s| {
                s.child(
                    div()
                        .p_4()
                        .rounded(px(8.))
                        .bg(palette.panel)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .text_center()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.strong)
                                .child("It's quiet for now..."),
                        )
                        .child(div().text_sm().text_color(palette.text_subtle).child(
                            "When a friend starts an activity—like playing a game or hanging \
                             out on voice—we'll show it here!",
                        )),
                )
            })
            .children(doing.into_iter().map(|d| {
                let user = d.user;
                let elapsed = d.since.filter(|s| *s <= now).map(|since| {
                    let minutes = (now - since) / 60_000;
                    if minutes >= 60 {
                        format!("for {}h {}m", minutes / 60, minutes % 60)
                    } else {
                        format!("for {minutes}m")
                    }
                });
                div()
                    .id(ElementId::Name(format!("active-{user}").into()))
                    .p_3()
                    .rounded_lg()
                    .bg(palette.panel)
                    .border_1()
                    .border_color(palette.divider)
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.hover))
                    .on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(FriendsEvent::OpenProfile(user))),
                    )
                    .context_menu({
                        let menu = self.menu.clone();
                        move |popup, window, cx| menu(popup, user, window, cx)
                    })
                    .flex()
                    .gap_3()
                    .child(img(d.avatar).size(px(40.)).rounded_full().flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(d.name),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(d.what),
                            )
                            .children(d.detail.map(|detail| {
                                div()
                                    .text_xs()
                                    .text_color(palette.text_faint)
                                    .truncate()
                                    .child(detail)
                            }))
                            .children(elapsed.map(|elapsed| {
                                div()
                                    .text_xs()
                                    .text_color(palette.text_faint)
                                    .child(elapsed)
                            })),
                    )
            }))
    }
}

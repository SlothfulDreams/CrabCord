//! Discord's "Add to DM" dialog: picking friends to add to a group DM,
//! or to start one from a one-to-one DM with the people in it.

use std::collections::BTreeSet;

use crabcord_api::Snowflake;
use crabcord_api::models::{Channel, ChannelType};
use crabcord_gateway::Event;
use crabcord_store::Change;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::palette;
use crate::ui::avatar::avatar;

/// Discord's "Leave 'name'" dialog for a group DM, with its choice to
/// leave without the "left the group" message.
pub fn open_leave(session: Entity<Session>, channel: Snowflake, window: &mut Window, cx: &mut App) {
    let name = session
        .read(cx)
        .store
        .channels
        .get(&channel)
        .map_or_default(|c| session.read(cx).store.private_channel_name(c));
    let silent = std::rc::Rc::new(std::cell::Cell::new(false));
    window.open_dialog(cx, move |dialog, _, _| {
        let (session, silent, name) = (session.clone(), silent.clone(), name.clone());
        dialog
            .w(px(440.))
            .title(format!("Leave '{name}'"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .child("Are you sure you want to leave ")
                            .child(div().font_weight(FontWeight::BOLD).child(name))
                            .child(
                                "? You won't be able to rejoin this group unless you are re-invited.",
                            )
                            .flex()
                            .flex_wrap(),
                    )
                    .child(
                        Checkbox::new("leave-silently")
                            .label("Leave without notifying other members")
                            .checked(silent.get())
                            .on_click({
                                let silent = silent.clone();
                                move |checked, window, _| {
                                    silent.set(*checked);
                                    window.refresh();
                                }
                            }),
                    ),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("leave-group-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("leave-group")
                            .danger()
                            .label("Leave Group")
                            .on_click(move |_, window, cx| {
                                let silent = silent.get();
                                session.update(cx, |s, cx| s.leave_group_dm(channel, silent, cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

/// Discord's limit on a group DM, you included.
const GROUP_LIMIT: usize = 10;

/// Opens the dialog for the DM or group DM `channel`.
pub fn open(session: Entity<Session>, channel: Snowflake, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| SelectFriends::new(session, channel, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(480.)).title("Add to DM").child(view.clone())
    });
}

struct SelectFriends {
    session: Entity<Session>,
    channel: Snowflake,
    search: Entity<InputState>,
    picked: BTreeSet<Snowflake>,
    sending: bool,
    _search: Subscription,
}

impl SelectFriends {
    fn new(
        session: Entity<Session>,
        channel: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subscription = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            session,
            channel,
            search,
            picked: BTreeSet::new(),
            sending: false,
            _search: subscription,
        }
    }

    fn channel<'a>(&self, cx: &'a App) -> Option<&'a Channel> {
        self.session.read(cx).store.channels.get(&self.channel)
    }

    /// Adds the picked friends, or starts a group with them and whoever's
    /// in the one-to-one DM, then opens it.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.channel(cx) else {
            return;
        };
        let group = channel.kind == ChannelType::GroupDm;
        let existing = channel.recipient_ids.clone();
        let picked: Vec<Snowflake> = self.picked.iter().copied().collect();
        let id = self.channel;
        let client = self.session.read(cx).client.clone();
        self.sending = true;
        cx.notify();
        let session = self.session.clone();
        let window_handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let opened = on_tokio(async move {
                if group {
                    for user in picked {
                        client.add_to_group_dm(id, user).await?;
                    }
                    Ok(None)
                } else {
                    let recipients: Vec<_> = existing.into_iter().chain(picked).collect();
                    client.create_group_dm(&recipients).await.map(Some)
                }
            })
            .await;
            window_handle
                .update(cx, |_, window, cx| {
                    window.close_dialog(cx);
                    session.update(cx, |s, cx| match opened {
                        Ok(Some(channel)) => {
                            let id = channel.id;
                            s.store.apply(Event::ChannelCreate(Box::new(channel)));
                            cx.emit(SessionEvent::Changed(Change::Channels(None)));
                            cx.emit(SessionEvent::OpenChannel(id));
                        }
                        Ok(None) => {}
                        Err(err) => cx.emit(SessionEvent::Error(err.to_string().into())),
                    });
                })
                .ok();
        })
        .detach();
    }
}

impl Render for SelectFriends {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let Some(channel) = store.channels.get(&self.channel) else {
            return div();
        };
        let group = channel.kind == ChannelType::GroupDm;
        let members = channel.recipient_ids.len() + 1;
        let room = GROUP_LIMIT.saturating_sub(members + self.picked.len());
        let query = self.search.read(cx).value().to_lowercase();
        // Friends to pick, then who's already in it, ticked for good.
        let rows: Vec<_> = store
            .friends()
            .filter_map(|f| store.user(f.user_id.unwrap_or(f.id)))
            .filter(|u| !channel.recipient_ids.contains(&u.id))
            .chain(
                channel
                    .recipient_ids
                    .iter()
                    .filter_map(|id| store.user(*id)),
            )
            .filter(|u| {
                query.is_empty()
                    || u.username.to_lowercase().contains(&query)
                    || u.display_name().to_lowercase().contains(&query)
            })
            .map(|user| {
                let id = user.id;
                let member = channel.recipient_ids.contains(&id);
                let picked = member || self.picked.contains(&id);
                let full = room == 0 && !picked;
                div()
                    .id(ElementId::Integer(id.0))
                    .h_12()
                    .flex_none()
                    .px_2()
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .when(full, |s| s.opacity(0.5))
                    .hover(|s| s.bg(palette.hover))
                    .child(avatar(user.avatar_url(64), px(32.), Some(store.status(id))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.strong)
                                    .child(user.display_name().to_owned()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(user.username.clone()),
                            ),
                    )
                    .child(
                        div()
                            .size_5()
                            .flex_none()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if picked {
                                palette.accent
                            } else {
                                palette.text_muted
                            })
                            .when(picked, |s| s.bg(palette.accent))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(white())
                            .when(picked, |s| s.child(Icon::new(IconName::Check).size_3())),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if member {
                            return;
                        }
                        if !this.picked.remove(&id) && !full {
                            this.picked.insert(id);
                        }
                        cx.notify();
                    }))
            })
            .collect();
        let empty = rows.is_empty();
        let ready = !self.picked.is_empty() && !self.sending;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child(if room == 1 {
                        "You can add 1 more person.".to_owned()
                    } else {
                        format!("You can add {room} more people.")
                    }),
            )
            .child(
                div()
                    .h(px(40.))
                    .px_2()
                    .rounded(px(8.))
                    .bg(palette.rail)
                    .border_1()
                    .border_color(palette.chip)
                    .flex()
                    .items_center()
                    .child(Input::new(&self.search).appearance(false)),
            )
            .child(
                div()
                    .mt(-px(4.))
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("Add friends to group DMs."),
            )
            .child(
                div()
                    .id("select-friends")
                    .h(px(400.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .when(empty, |s| {
                        s.child(
                            div()
                                .pt_8()
                                .text_center()
                                .text_color(palette.text_muted)
                                .child("No friends found that are not already in this DM."),
                        )
                    })
                    .children(rows),
            )
            .child(
                Button::new("select-friends-confirm")
                    .primary()
                    .w_full()
                    .h_10()
                    .label(if group {
                        "Add to Group"
                    } else {
                        "Create Group Message"
                    })
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
            )
    }
}

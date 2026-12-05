//! Discord's "Invite friends to …" dialog: your DMs and friends, each with
//! an Invite button that sends them the server's link, and the link itself
//! to copy.

use std::collections::HashSet;

use crabcord_api::models::ChannelType;
use crabcord_api::{CreateMessage, Snowflake};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, on_tokio};
use crate::theme::palette;
use crate::ui::avatar::avatar;
use crate::ui::sidebar::private_channel_avatar;

/// Opens the dialog for inviting people to `channel`'s server.
pub fn open(session: Entity<Session>, channel: Snowflake, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| InviteFriends::new(session, channel, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(480.))
            .p_0()
            .close_button(false)
            .child(view.clone())
    });
}

/// What Discord shows when you can't invite people to a server.
pub fn open_denied(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, |dialog, _, _| {
        let palette = palette();
        dialog
            .w(px(400.))
            .title("Invite permission required")
            .child(
            div()
                .flex()
                .flex_col()
                .gap_6()
                .child(div().text_color(palette.text_muted).child(
                    "To add a friend to this server, ask someone with invite permissions for help.",
                ))
                .child(
                    Button::new("invite-denied-ok")
                        .primary()
                        .w_full()
                        .h_10()
                        .label("Got It")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
        )
    });
}

/// Someone to invite: a DM or group DM, or a friend you have no DM with.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Recipient {
    Channel(Snowflake),
    Friend(Snowflake),
}

struct InviteFriends {
    session: Entity<Session>,
    channel: Snowflake,
    search: Entity<InputState>,
    /// The link, once made; the server's vanity link if it has one.
    link: Option<Result<String, String>>,
    sent: HashSet<Recipient>,
    copied: bool,
    _search: Subscription,
    _link: Task<()>,
}

impl InviteFriends {
    fn new(
        session: Entity<Session>,
        channel: Snowflake,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search for friends"));
        let subscription = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let store = &session.read(cx).store;
        let vanity = store
            .channels
            .get(&channel)
            .and_then(|c| c.guild_id)
            .and_then(|g| store.guilds.get(&g))
            .and_then(|g| g.properties.vanity_url_code.clone());
        let client = session.read(cx).client.clone();
        let link = cx.spawn(async move |this, cx| {
            let link = match vanity {
                Some(code) => Ok(code),
                None => on_tokio(async move { client.create_invite(channel).await })
                    .await
                    .map(|invite| invite.code)
                    .map_err(|err| err.to_string()),
            };
            this.update(cx, |this, cx| {
                this.link = Some(link.map(|code| format!("https://discord.gg/{code}")));
                cx.notify();
            })
            .ok();
        });
        Self {
            session,
            channel,
            search,
            link: None,
            sent: HashSet::new(),
            copied: false,
            _search: subscription,
            _link: link,
        }
    }

    /// Who's listed, in Discord's order: the people you DM by recency,
    /// then the friends you have no DM with. (recipient, avatar, name, username)
    fn recipients(&self, cx: &App) -> Vec<(Recipient, String, String, String)> {
        let store = &self.session.read(cx).store;
        let query = self.search.read(cx).value().to_lowercase();
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for id in &store.private_channels {
            let Some(channel) = store.channels.get(id) else {
                continue;
            };
            // People only: no group DMs, bots or Discord's own account.
            if channel.kind != ChannelType::Dm {
                continue;
            }
            let recipient = channel.recipient_ids.first().copied().unwrap_or_default();
            let Some(user) = store.user(recipient).filter(|u| !u.bot && !u.system) else {
                continue;
            };
            seen.insert(recipient);
            let (icon, _) = private_channel_avatar(store, channel);
            rows.push((
                Recipient::Channel(*id),
                icon,
                store.private_channel_name(channel),
                user.username.clone(),
            ));
        }
        for friend in store.friends() {
            let id = friend.user_id.unwrap_or(friend.id);
            if seen.contains(&id) {
                continue;
            }
            let Some(user) = store.user(id).filter(|u| !u.bot) else {
                continue;
            };
            rows.push((
                Recipient::Friend(id),
                user.avatar_url(64),
                user.display_name().to_owned(),
                user.username.clone(),
            ));
        }
        rows.retain(|(_, _, name, username)| {
            query.is_empty()
                || name.to_lowercase().contains(&query)
                || username.to_lowercase().contains(&query)
        });
        rows
    }

    fn invite(&mut self, recipient: Recipient, cx: &mut Context<Self>) {
        let Some(Ok(link)) = self.link.clone() else {
            return;
        };
        self.sent.insert(recipient);
        cx.notify();
        let session = self.session.clone();
        self.session.update(cx, |s, cx| match recipient {
            Recipient::Channel(channel) => {
                s.send_message(channel, CreateMessage::text(link), cx);
            }
            // Sent once the DM exists.
            Recipient::Friend(user) => s.open_dm(user, cx, move |dm, cx| {
                session.update(cx, |s, cx| {
                    s.send_message(dm, CreateMessage::text(link), cx);
                });
            }),
        });
    }
}

impl Render for InviteFriends {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let channel = store.channels.get(&self.channel);
        let server = channel
            .and_then(|c| c.guild_id)
            .and_then(|g| store.guilds.get(&g))
            .map_or_default(|g| g.properties.name.clone());
        let channel_name = channel.and_then(|c| c.name.clone()).unwrap_or_default();
        let ready = matches!(self.link, Some(Ok(_)));
        let rows = self
            .recipients(cx)
            .into_iter()
            .map(|(recipient, icon, name, username)| {
                let sent = self.sent.contains(&recipient);
                let id = match recipient {
                    Recipient::Channel(id) | Recipient::Friend(id) => id,
                };
                div()
                    .h_12()
                    .flex_none()
                    .px_2()
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .hover(|s| s.bg(palette.hover))
                    .child(avatar(icon, px(32.), None))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.strong)
                                    .line_height(px(20.))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(username),
                            ),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("invite-{}", id.0).into()))
                            .small()
                            .h_8()
                            .map(|b| if sent { b.ghost() } else { b.secondary() })
                            .label(if sent { "Sent" } else { "Invite" })
                            .disabled(sent || !ready)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.invite(recipient, cx)),
                            ),
                    )
            });
        let rows: Vec<_> = rows.collect();
        let empty = rows.is_empty();

        let link_box = match &self.link {
            None => div()
                .text_sm()
                .text_color(palette.text_muted)
                .child("Making a link…"),
            Some(Err(err)) => div()
                .text_sm()
                .text_color(palette.danger)
                .child(format!("Couldn't make an invite: {err}")),
            Some(Ok(link)) => {
                let link = link.clone();
                let hidden = crate::settings::AppSettings::get(cx).hide_invite_links();
                div()
                    .h(px(40.))
                    .pl_3()
                    .pr_1()
                    .rounded(px(8.))
                    .bg(palette.rail)
                    .border_1()
                    .border_color(palette.chip)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .truncate()
                            .text_color(palette.text)
                            // Streamer mode keeps the code off the screen.
                            .child(if hidden {
                                "https://discord.gg/••••••••".to_owned()
                            } else {
                                link.clone()
                            }),
                    )
                    .child(
                        Button::new("invite-copy")
                            .small()
                            .h_8()
                            .w(px(75.))
                            .map(|b| {
                                if self.copied {
                                    b.success()
                                } else {
                                    b.primary()
                                }
                            })
                            .label(if self.copied { "Copied" } else { "Copy" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                                this.copied = true;
                                cx.notify();
                            })),
                    )
            }
        };
        let vanity = self
            .link
            .as_ref()
            .and_then(|l| l.as_ref().ok())
            .is_some_and(|l| {
                store
                    .guilds
                    .values()
                    .filter_map(|g| g.properties.vanity_url_code.as_deref())
                    .any(|code| l.ends_with(code))
            });

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .p_6()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .pr_8()
                            .text_xl()
                            .line_height(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.strong)
                            .truncate()
                            .child(format!("Invite friends to {server}")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(palette.text_muted)
                            .child("Recipients will land in")
                            .child(Icon::new(IconName::Hash).size_4())
                            .child(channel_name),
                    )
                    .child(
                        div()
                            .id("invite-close")
                            .absolute()
                            .top_4()
                            .right_4()
                            .size_10()
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(palette.text_subtle)
                            .hover(|s| s.bg(palette.hover).text_color(palette.strong))
                            .child(Icon::new(IconName::Close).size_5())
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        div()
                            .mt_5()
                            .h(px(40.))
                            .px_3()
                            .rounded(px(8.))
                            .bg(palette.rail)
                            .border_1()
                            .border_color(palette.chip)
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(palette.text_muted)
                            .child(Icon::new(IconName::Search).size_4())
                            .child(
                                div()
                                    .flex_1()
                                    .child(Input::new(&self.search).appearance(false)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("invite-recipients")
                    .h(px(420.))
                    .px_4()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .when(empty, |s| {
                        s.child(
                            div()
                                .pt_8()
                                .text_center()
                                .text_color(palette.text_muted)
                                .child("No results found"),
                        )
                    })
                    .children(rows),
            )
            .child(
                div()
                    .p_6()
                    .pt_4()
                    .border_t_1()
                    .border_color(palette.divider)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.strong)
                            .child("Or, send a server invite link to a friend"),
                    )
                    .child(link_box)
                    .when(ready && !vanity, |s| {
                        s.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("Your invite link expires in 7 days."),
                        )
                    }),
            )
    }
}

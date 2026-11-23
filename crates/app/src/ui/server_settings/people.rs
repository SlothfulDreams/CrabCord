//! Server Settings → Members, Invites and Bans.

use crabcord_api::Snowflake;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ServerSettingsView, status};
use crate::session::on_tokio;
use crate::settings::AppSettings;
use crate::theme::palette;

impl ServerSettingsView {
    pub(super) fn load_invites(&mut self, cx: &mut Context<Self>) {
        self.invites = Some(Loaded::Loading);
        let (client, guild) = (self.session.read(cx).client.clone(), self.guild);
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.guild_invites(guild).await }).await;
            this.update(cx, |this, cx| {
                this.invites = Some(match result {
                    Ok(invites) => Loaded::Ready(invites),
                    Err(err) => Loaded::Failed(err.to_string()),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn load_bans(&mut self, cx: &mut Context<Self>) {
        self.bans = Some(Loaded::Loading);
        let (client, guild) = (self.session.read(cx).client.clone(), self.guild);
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.guild_bans(guild).await }).await;
            this.update(cx, |this, cx| {
                this.bans = Some(match result {
                    Ok(bans) => Loaded::Ready(bans),
                    Err(err) => Loaded::Failed(err.to_string()),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_invites(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let invites = match &self.invites {
            None | Some(Loaded::Loading) => return status("Loading invites…"),
            Some(Loaded::Failed(err)) => return status(err.clone()),
            Some(Loaded::Ready(invites)) if invites.is_empty() => {
                return status("No invites yet.");
            }
            Some(Loaded::Ready(invites)) => invites,
        };
        let hidden = AppSettings::get(cx).hide_invite_links();
        div()
            .flex()
            .flex_col()
            .children(invites.iter().map(|invite| {
                let code = invite.code.clone();
                let shown = if hidden {
                    "••••••••".into()
                } else {
                    code.clone()
                };
                let inviter = invite
                    .inviter
                    .as_ref()
                    .map_or_default(|u| u.display_name().to_owned());
                let uses = match invite.max_uses.filter(|m| *m > 0) {
                    Some(max) => format!("{}/{max} uses", invite.uses.unwrap_or(0)),
                    None => format!("{} uses", invite.uses.unwrap_or(0)),
                };
                let channel = invite
                    .channel
                    .as_ref()
                    .and_then(|c| c.name.as_deref())
                    .map_or_default(|n| format!("#{n}"));
                div()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_4()
                    .border_b_1()
                    .border_color(palette.divider)
                    .child(div().w(px(140.)).child(shown))
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child(format!("{inviter} · {channel} · {uses}")),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("revoke-{code}").into()))
                            .danger()
                            .small()
                            .label("Revoke")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let code = code.clone();
                                this.change(cx, move |client| async move {
                                    client.revoke_invite(&code).await
                                });
                            })),
                    )
            }))
            .into_any_element()
    }

    pub(super) fn render_bans(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        let bans = match &self.bans {
            None | Some(Loaded::Loading) => return status("Loading bans…"),
            Some(Loaded::Failed(err)) => return status(err.clone()),
            Some(Loaded::Ready(bans)) if bans.is_empty() => return status("Nobody is banned."),
            Some(Loaded::Ready(bans)) => bans,
        };
        div()
            .flex()
            .flex_col()
            .children(bans.iter().map(|ban| {
                let user = ban.user.id;
                div()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(palette.divider)
                    .child(crate::ui::avatar::avatar(
                        ban.user.avatar_url(64),
                        px(32.),
                        None,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(ban.user.display_name().to_owned())
                            .children(ban.reason.clone().map(|reason| {
                                div().text_sm().text_color(palette.text_muted).child(reason)
                            })),
                    )
                    .child(
                        Button::new(ElementId::Name(format!("unban-{user}").into()))
                            .secondary()
                            .small()
                            .label("Revoke Ban")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(cx, move |client| async move {
                                    client.unban(guild, user).await
                                });
                            })),
                    )
            }))
            .into_any_element()
    }

    /// The server's members you've seen, searchable, each with the menu
    /// the member list gives them.
    pub(super) fn render_members(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = self.guild;
        let query = self.member_search.read(cx).value().to_lowercase();
        let mut members: Vec<(Snowflake, String, String)> =
            store.guilds.get(&guild).map_or_default(|g| {
                g.members
                    .keys()
                    .map(|id| {
                        let name = store.display_name(Some(guild), *id);
                        let username = store.user(*id).map_or_default(|u| u.username.clone());
                        (*id, name, username)
                    })
                    .collect()
            });
        members.retain(|(_, name, username)| {
            query.is_empty()
                || name.to_lowercase().contains(&query)
                || username.to_lowercase().contains(&query)
        });
        members.sort_by_cached_key(|(_, name, _)| name.to_lowercase());
        let total = members.len();
        let session = self.session.clone();
        let rows = members.into_iter().take(200).map(|(id, name, username)| {
            let menu = super::super::menus::user_menu(
                session.clone(),
                Some(guild),
                std::rc::Rc::new(|_, _, _| {}),
                std::rc::Rc::new(|_, _, _| {}),
            );
            let avatar = store.user(id).map_or_default(|u| u.avatar_url(64));
            div()
                .py_2()
                .flex()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(palette.divider)
                .child(super::super::avatar::avatar(avatar, px(32.), None))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(name))
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.text_faint)
                                .child(username),
                        ),
                )
                .child(
                    Button::new(SharedString::from(format!("member-{id}")))
                        .ghost()
                        .small()
                        .label("Manage")
                        .dropdown_menu(move |popup, window, cx| menu(popup, id, window, cx)),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("Members the app has seen so far; scroll the member list to load more."),
            )
            .child(Input::new(&self.member_search))
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_faint)
                    .child(format!("{total} shown")),
            )
            .children(rows)
            .into_any_element()
    }
}

/// A list fetched when its page opens.
pub(super) enum Loaded<T> {
    Loading,
    Ready(Vec<T>),
    Failed(String),
}

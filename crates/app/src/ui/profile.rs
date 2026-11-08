//! The user profile card shown when clicking a name, avatar or mention.

use std::rc::Rc;

use crabcord_api::Snowflake;
use crabcord_api::models::UserProfile;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::avatar::avatar;
use super::image_cache::with_image_cache;
use super::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::session::{Session, on_tokio};
use crate::theme::{hex, palette};

pub struct ProfileCard {
    session: Entity<Session>,
    user: Snowflake,
    guild: Option<Snowflake>,
    profile: Option<UserProfile>,
    _fetch: Task<()>,
}

impl ProfileCard {
    fn new(
        session: Entity<Session>,
        user: Snowflake,
        guild: Option<Snowflake>,
        cx: &mut Context<Self>,
    ) -> Self {
        let cached = session.read(cx).cached_profile(user, guild);
        let fetch = match cached {
            Some(_) => Task::ready(()),
            None => {
                let client = session.read(cx).client.clone();
                cx.spawn(async move |this, cx| {
                    let result =
                        on_tokio(async move { client.user_profile(user, guild).await }).await;
                    match result {
                        Ok(profile) => {
                            this.update(cx, |this, cx| {
                                this.session.update(cx, |session, _| {
                                    session.remember_profile(user, guild, profile.clone())
                                });
                                this.profile = Some(profile);
                                cx.notify();
                            })
                            .ok();
                        }
                        Err(err) => tracing::debug!("profile fetch failed: {err}"),
                    }
                })
            }
        };
        Self {
            session,
            user,
            guild,
            profile: cached,
            _fetch: fetch,
        }
    }
}

pub fn open_profile(
    session: Entity<Session>,
    user: Snowflake,
    guild: Option<Snowflake>,
    window: &mut Window,
    cx: &mut App,
) {
    let card = cx.new(|cx| ProfileCard::new(session, user, guild, cx));
    window.open_dialog(cx, move |dialog, _, cx| {
        dialog
            .w(px(360.))
            .close_button(false)
            .p_0()
            .child(with_image_cache(card.clone(), cx))
    });
}

impl Render for ProfileCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        // The fetched profile carries fields the cached user lacks (banner).
        let user = self
            .profile
            .as_ref()
            .map(|p| p.user.clone())
            .or_else(|| store.user(self.user).cloned())
            .unwrap_or_default();
        let display_name = store.display_name(self.guild, self.user);
        let status = store.status(self.user);
        let bio = self
            .profile
            .as_ref()
            .and_then(|p| {
                p.guild_member_profile
                    .as_ref()
                    .and_then(|g| g.bio.clone())
                    .filter(|b| !b.is_empty())
            })
            .or_else(|| {
                self.profile
                    .as_ref()
                    .and_then(|p| p.user_profile.as_ref()?.bio.clone())
                    .filter(|b| !b.is_empty())
            });
        let pronouns = self
            .profile
            .as_ref()
            .and_then(|p| p.user_profile.as_ref()?.pronouns.clone())
            .filter(|p| !p.is_empty());
        let banner_color = user.accent_color.map_or(palette.accent, hex);
        let banner_url = user
            .banner
            .as_deref()
            .map(|hash| crabcord_api::cdn::user_banner(user.id, hash, 600, true));

        let roles: Vec<_> = self
            .guild
            .and_then(|g| {
                let guild = store.guilds.get(&g)?;
                let member = guild.members.get(&self.user)?;
                let mut roles: Vec<_> = member
                    .roles
                    .iter()
                    .filter_map(|r| guild.roles.get(r))
                    .collect();
                roles.sort_by_key(|r| std::cmp::Reverse(r.position));
                Some(
                    roles
                        .into_iter()
                        .map(|r| (r.name.clone(), r.primary_color()))
                        .collect(),
                )
            })
            .unwrap_or_default();

        // When they joined Discord (from their ID) and this server.
        let date = |at: chrono::DateTime<chrono::Utc>| {
            at.with_timezone(&chrono::Local)
                .format("%b %-d, %Y")
                .to_string()
        };
        let mut member_since = vec![format!("Discord: {}", date(self.user.created_at()))];
        if let Some(guild) = self.guild.and_then(|g| store.guilds.get(&g))
            && let Some(joined) = guild.members.get(&self.user).and_then(|m| m.joined_at)
        {
            member_since.push(format!("{}: {}", guild.properties.name, date(joined)));
        }
        let markdown = MarkdownContext {
            store,
            guild: self.guild,
            id: format!("profile-{}", self.user).into(),
            spoilers_revealed: false,
            on_link: Rc::new(|target, window, cx| match target {
                LinkTarget::Url(url) => cx.open_url(&url),
                LinkTarget::MaskedUrl(url) => super::links::open_masked(url, window, cx),
                _ => {}
            }),
        };

        let section = |title: &'static str| {
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_muted)
                .child(title)
        };

        div()
            .w_full()
            .rounded_lg()
            .overflow_hidden()
            .bg(palette.sidebar)
            .child(
                div()
                    .h(px(100.))
                    .w_full()
                    .bg(banner_color)
                    .when_some(banner_url, |s, url| {
                        s.child(img(url).size_full().object_fit(ObjectFit::Cover))
                    }),
            )
            .child(
                div()
                    .relative()
                    .px_4()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .mt(-px(40.))
                            .size(px(88.))
                            .rounded_full()
                            .border_4()
                            .border_color(palette.sidebar)
                            .child(avatar(user.animated_avatar_url(160), px(80.), Some(status))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(display_name),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(palette.text_muted)
                                    .child(user.tag()),
                            )
                            .when_some(pronouns, |s, pronouns| {
                                s.child(
                                    div()
                                        .text_sm()
                                        .text_color(palette.text_muted)
                                        .child(pronouns),
                                )
                            }),
                    )
                    .when_some(bio, |s, bio| {
                        s.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(section("ABOUT ME"))
                                .child(div().text_sm().child(render_markdown(&bio, &markdown, cx))),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(section("MEMBER SINCE"))
                            .children(member_since.into_iter().map(|line| {
                                div().text_sm().text_color(palette.text_muted).child(line)
                            })),
                    )
                    .when(!roles.is_empty(), |s| {
                        s.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(section("ROLES"))
                                .child(div().flex().flex_wrap().gap_1().children(
                                    roles.into_iter().map(|(name, color)| {
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_md()
                                            .bg(palette.input)
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_xs()
                                            .child(
                                                div()
                                                    .size(px(10.))
                                                    .rounded_full()
                                                    .bg(color.map_or(palette.text_faint, hex)),
                                            )
                                            .child(name)
                                    }),
                                )),
                        )
                    }),
            )
    }
}

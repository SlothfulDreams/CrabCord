//! The small profile Discord pops out beside a name or avatar: banner,
//! avatar, names, badges, mutual servers, bio, and a box to message them.

use std::rc::Rc;

use crabcord_api::models::RelationshipType;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{POPOUT_WIDTH, ProfileCard, ProfileEvent};
use crate::session::RelationshipAction;
use crate::theme::palette;
use crate::ui::avatar::decorated_avatar;
use crate::ui::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::ui::menus::menu_item;

/// The banner's height; the avatar overlaps its bottom edge.
const BANNER_HEIGHT: f32 = 105.;

impl ProfileCard {
    /// The box at the bottom for messaging them, made on first draw.
    fn message_box(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = &self.message {
            return input.clone();
        }
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(format!("Message @{name}")));
        self._message_events = Some(cx.subscribe(&input, |_, input, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = input.read(cx).value().trim().to_owned();
                if !text.is_empty() {
                    cx.emit(ProfileEvent::Message(text));
                }
            }
        }));
        self.message = Some(input.clone());
        input
    }

    pub(super) fn render_popout(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme_colors();
        let palette = theme.map_or(*palette(), |(primary, _)| super::themed_palette(primary));
        let store = &self.session.read(cx).store;
        let me = store.my_id() == self.user;
        let user = self
            .profile
            .as_ref()
            .map(|p| p.user.clone())
            .or_else(|| store.user(self.user).cloned())
            .unwrap_or_default();
        let display_name = store.display_name(self.guild, self.user);
        let status = store.status(self.user);
        let friend = store
            .relationships
            .values()
            .any(|r| r.user_id.unwrap_or(r.id) == self.user && r.kind == RelationshipType::Friend);
        let bio = self.profile.as_ref().and_then(|p| {
            [&p.guild_member_profile, &p.user_profile]
                .into_iter()
                .filter_map(|meta| meta.as_ref()?.bio.clone())
                .find(|bio| !bio.is_empty())
        });
        let pronouns = self
            .profile
            .as_ref()
            .and_then(|p| p.user_profile.as_ref()?.pronouns.clone())
            .filter(|p| !p.is_empty());
        let badges: Vec<(String, String)> = self.profile.as_ref().map_or_default(|p| {
            p.badges
                .iter()
                .map(|b| {
                    (
                        crabcord_api::cdn::badge_icon(&b.icon),
                        b.description.clone(),
                    )
                })
                .collect()
        });
        let mutual_guilds = self.profile.as_ref().and_then(|p| p.mutual_guilds.as_ref());
        let mutual_servers = mutual_guilds.map_or(0, Vec::len);
        // The first mutual server's icon leads the line, as in Discord.
        let mutual_icon = mutual_guilds
            .and_then(|guilds| guilds.first())
            .and_then(|g| store.guilds.get(&g.id))
            .and_then(|g| g.properties.icon_url(32));
        let mutual_friends = self
            .profile
            .as_ref()
            .and_then(|p| p.mutual_friends_count)
            .unwrap_or(0);
        let mutuals = [
            (mutual_friends as usize, "Mutual Friend"),
            (mutual_servers, "Mutual Server"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, label)| format!("{n} {label}{}", if n == 1 { "" } else { "s" }))
        .collect::<Vec<_>>();
        let banner_color = self.banner_color(&user);
        let banner_url = user
            .banner
            .as_deref()
            .map(|hash| crabcord_api::cdn::user_banner(user.id, hash, 600, true));
        let guild_tag = user
            .primary_guild
            .as_ref()
            .and_then(|g| g.shown())
            .map(|(tag, badge)| {
                div()
                    .flex_none()
                    .h_6()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .rounded(px(8.))
                    .bg(palette.chip)
                    .border_1()
                    .border_color(palette.chip.opacity(0.33))
                    .text_xs()
                    .text_color(palette.text)
                    .children(badge.map(|url| crate::ui::media::media(url).size(px(14.))))
                    .child(tag.to_owned())
            });
        let markdown = MarkdownContext {
            store,
            guild: self.guild,
            id: format!("popout-{}", self.user).into(),
            spoilers_revealed: false,
            on_link: Rc::new(|target, window, cx| match target {
                LinkTarget::Url(url) => cx.open_url(&url),
                LinkTarget::MaskedUrl(url) => crate::ui::links::open_masked(url, window, cx),
                _ => {}
            }),
        };
        let bio = bio.map(|bio| render_markdown(&bio, &markdown, cx));
        let username = user.tag();
        let panel = self.panel;
        let message = (!me && !panel).then(|| self.message_box(&display_name, window, cx));
        let member_since = self
            .user
            .created_at()
            .with_timezone(&chrono::Local)
            .format("%b %-d, %Y")
            .to_string();

        let round_button = |id: &'static str, icon: IconName| {
            div()
                .id(id)
                .size_8()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(black().opacity(0.56))
                .border_1()
                .border_color(white().opacity(0.08))
                .cursor_pointer()
                .text_color(white())
                .child(Icon::new(icon).size_4())
        };
        let user_id = self.user;
        let session = self.session.clone();
        let spotify = self.spotify_card(&palette, cx);

        let card = div()
            .id("profile-popout")
            .relative()
            .map(|s| {
                if panel {
                    s.size_full().rounded(px(8.)).bg(palette.input)
                } else {
                    s.w(px(POPOUT_WIDTH))
                        .rounded(px(8.))
                        .bg(palette.input)
                        .shadow_lg()
                }
            })
            .when_some(theme, |s, (primary, accent)| {
                s.bg(super::theme_gradient(primary, accent, panel))
                    .p(px(2.))
                    .child(super::theme_wash(6.))
            })
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .h(px(140.))
                    .child(
                        div()
                            .h(px(BANNER_HEIGHT))
                            .rounded_t(px(if theme.is_some() { 6. } else { 8. }))
                            .overflow_hidden()
                            .bg(banner_color)
                            .when_some(banner_url, |s, url| {
                                s.child(img(url).size_full().object_fit(ObjectFit::Cover))
                            }),
                    )
                    .child(
                        div()
                            .id("popout-avatar")
                            .absolute()
                            .top(px(BANNER_HEIGHT - 50.))
                            .left(px(10.))
                            .p(px(6.))
                            .rounded_full()
                            .bg(palette.input)
                            .cursor_pointer()
                            .child(decorated_avatar(
                                if crate::settings::animate_avatars() {
                                    user.animated_avatar_url(160)
                                } else {
                                    user.avatar_url(160)
                                },
                                px(80.),
                                Some(status),
                                palette.input,
                                user.avatar_decoration_data.as_ref(),
                            ))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::OpenFull))),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_2()
                            .right_3()
                            .flex()
                            .gap_2()
                            .when(!me && !friend, |s| {
                                s.child(
                                    round_button("popout-add-friend", IconName::UserPlus)
                                        .tooltip(crate::ui::tip("Add Friend"))
                                        .on_click(move |_, _, cx| {
                                            session.update(cx, |s, cx| {
                                                s.relationship_action(
                                                    RelationshipAction::Accept(user_id),
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new("popout-more")
                                    .text()
                                    .size_8()
                                    .child(
                                        round_button("popout-more-face", IconName::Ellipsis)
                                            .flex_none(),
                                    )
                                    .dropdown_menu({
                                        let this = cx.weak_entity();
                                        move |menu, _, _| {
                                            let this = this.clone();
                                            menu.item(menu_item("View Full Profile").on_click(
                                                move |_, _, cx| {
                                                    this.update(cx, |_, cx| {
                                                        cx.emit(ProfileEvent::OpenFull);
                                                    })
                                                    .ok();
                                                },
                                            ))
                                        }
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .pt_1()
                    .pl_4()
                    .pr_2()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("popout-name")
                                    .text_xl()
                                    .line_height(px(24.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text)
                                    .cursor_pointer()
                                    .child(display_name)
                                    .on_click(
                                        cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::OpenFull)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_x(px(6.))
                                    .gap_y(px(2.))
                                    .text_sm()
                                    .line_height(px(24.))
                                    .text_color(palette.strong)
                                    .child(username)
                                    .when_some(pronouns, |s, pronouns| {
                                        s.child(div().size_1().rounded_full().bg(palette.text))
                                            .child(pronouns)
                                    })
                                    .children(guild_tag),
                            )
                            .when(!badges.is_empty(), |s| {
                                s.child(div().mt_1().flex().flex_wrap().gap(px(2.)).children(
                                    badges.into_iter().enumerate().map(
                                        |(index, (url, description))| {
                                            div()
                                                .id(ElementId::Name(
                                                    format!("badge-{index}").into(),
                                                ))
                                                .size_5()
                                                .child(img(url).size_5())
                                                .tooltip(move |_, cx| {
                                                    crate::ui::tip_view(description.clone(), cx)
                                                })
                                        },
                                    ),
                                ))
                            }),
                    )
                    .when(!mutuals.is_empty(), |s| {
                        s.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_sm()
                                .line_height(px(18.))
                                .text_color(palette.text_subtle)
                                .children(
                                    mutual_icon
                                        .map(|url| img(url).size_4().rounded(px(4.)).flex_none()),
                                )
                                .child(mutuals.join(" • ")),
                        )
                    })
                    .when_some(bio, |s, bio| {
                        s.child(div().text_sm().text_color(palette.strong).child(bio))
                    })
                    .when(panel, |s| {
                        s.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.strong)
                                        .child("Member Since"),
                                )
                                .child(
                                    div().text_sm().text_color(palette.text).child(member_since),
                                ),
                        )
                    })
                    .children(spotify),
            )
            .when(panel, |s| {
                s.child(div().flex_1()).child(
                    div().p_4().child(
                        Button::new("view-full-profile")
                            .secondary()
                            .w_full()
                            .h_10()
                            .label("View Full Profile")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ProfileEvent::OpenFull))),
                    ),
                )
            })
            .when_some(message, |s, input| {
                s.child(
                    div().px_4().pb_3().child(
                        div()
                            .h(px(46.))
                            .px_1()
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .bg(black().opacity(0.08))
                            .border_1()
                            .border_color(palette.chip)
                            .text_sm()
                            .child(Input::new(&input).appearance(false).small()),
                    ),
                )
            });
        // Beside a DM it's a card in the column, as in Discord.
        if panel {
            div()
                .size_full()
                .p_2()
                .bg(crate::theme::palette().panel)
                .child(card)
                .into_any_element()
        } else {
            card.into_any_element()
        }
    }
}

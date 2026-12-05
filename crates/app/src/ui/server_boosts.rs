//! A server's Server Boosts page, opened from its Boost Goal bar: its levels
//! and what each unlocks, the perks bought with boosts outside the levels,
//! and how to boost it. Boosting itself happens on the web.

use crabcord_api::Snowflake;
use crabcord_store::Guild;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::theme::{hex, hexa, palette};
use crate::ui::avatar::avatar;

const PINK: u32 = 0xff73fa;

/// A level: its name, its perks as Discord lists them, and the boosts it
/// takes with tierless boosting and before it.
type Level = (&'static str, [(IconName, &'static str); 4], u32, u32);

const LEVELS: [Level; 3] = [
    (
        "Level 1",
        [
            (IconName::FaceSlightlySmilingPlus, "100 Emoji Slots"),
            (IconName::Volume2, "24 Soundboard Slots"),
            (IconName::Image, "Animated Server Icon"),
            (IconName::Headphones, "Better Quality Audio"),
        ],
        2,
        2,
    ),
    (
        "Level 2",
        [
            (IconName::Monitor, "HD Streaming"),
            (IconName::ArrowUp, "50MB File Uploads"),
            (IconName::CircleUser, "Custom Role Icons"),
            (IconName::Image, "Server Banner"),
        ],
        5,
        7,
    ),
    (
        "Level 3",
        [
            (IconName::Link, "Custom Server Invite Link"),
            (IconName::ArrowUp, "100MB File Uploads"),
            (IconName::Headphones, "Highest Quality Audio"),
            (IconName::Image, "Animated Server Banner"),
        ],
        7,
        14,
    ),
];

/// Perks bought with boosts outside the levels: name, what it does, its
/// price, and the server feature it turns on.
const PERKS: [(&str, &str, u32, &str); 3] = [
    (
        "Server Tag",
        "Let your members represent your server everywhere on Discord.",
        3,
        "GUILD_TAGS",
    ),
    (
        "Server Tag Badge Packs",
        "Stand out with special, themed badge packs for your Server Tag.",
        8,
        "GUILD_TAGS_BADGE_PACK_FLEX",
    ),
    (
        "Enhanced Role Styles",
        "Make certain roles stand out with animated, vibrant gradients.",
        3,
        "ENHANCED_ROLE_COLORS",
    ),
];

pub struct ServerBoosts {
    session: Entity<Session>,
    guild: Snowflake,
}

impl ServerBoosts {
    pub fn new(session: Entity<Session>, guild: Snowflake) -> Self {
        Self { session, guild }
    }

    pub fn guild(&self) -> Snowflake {
        self.guild
    }
}

fn has(guild: &Guild, feature: &str) -> bool {
    guild.properties.features.iter().any(|f| f == feature)
}

/// "N Boosts" with the gem, and whether it's unlocked.
fn price(boosts: u32, enabled: bool) -> Div {
    let palette = palette();
    div()
        .flex()
        .items_center()
        .justify_between()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_color(palette.text)
                .child(Icon::new(IconName::Gem).size_4().text_color(hex(PINK)))
                .child(format!("{boosts} Boosts")),
        )
        .when(enabled, |s| {
            s.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(palette.online)
                    .child(Icon::new(IconName::CircleCheck).size_4())
                    .child("Enabled"),
            )
        })
}

fn card(enabled: bool) -> Div {
    let palette = palette();
    div()
        .rounded(px(12.))
        .border_1()
        .border_color(if enabled {
            hexa(0x3d9e60, 0.5)
        } else {
            palette.chip
        })
        .bg(palette.input)
}

impl Render for ServerBoosts {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let Some(guild) = store.guilds.get(&self.guild) else {
            return div().size_full().bg(palette.chat_bg);
        };
        let tierless = has(guild, "TIERLESS_BOOSTING");
        let tier = u32::from(guild.properties.premium_tier);
        let me = store.me.as_ref().map_or_default(|me| me.user.clone());
        let my_name = store.display_name(Some(self.guild), me.id);
        let guild_id = self.guild;

        let heading = |title: &'static str, subtitle: &'static str| {
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.strong)
                        .child(title),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(subtitle),
                )
        };
        let levels = LEVELS
            .iter()
            .enumerate()
            .map(|(index, (name, perks, now, before))| {
                let level = index as u32 + 1;
                let enabled = tier >= level;
                card(enabled)
                    .flex_none()
                    .w(px(224.))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .size_8()
                                    .flex_none()
                                    .rounded_full()
                                    .bg(hex(PINK))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Icon::new(IconName::Gem).size_4().text_color(white())),
                            )
                            .child(div().flex_1().h_1().rounded_full().bg(if enabled {
                                hex(PINK)
                            } else {
                                palette.chip
                            })),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.strong)
                            .child(*name),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .text_sm()
                            .text_color(palette.text)
                            .children(perks.iter().map(|(icon, perk)| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(Icon::new(*icon).size_4())
                                    .child(*perk)
                            }))
                            .child(div().text_color(palette.text_muted).child("...and more!")),
                    )
                    .child(div().flex_1())
                    .child(price(if tierless { *now } else { *before }, enabled))
            });
        let perks = PERKS.iter().map(|(name, about, cost, feature)| {
            let enabled = has(guild, feature);
            card(enabled)
                .w(px(262.))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.strong)
                        .child(*name),
                )
                .child(div().text_sm().text_color(palette.text_muted).child(*about))
                .child(price(*cost, enabled))
        });

        let booster = card(false)
            .p_4()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.strong)
                    .child("Become a Server Booster"),
            )
            .child(
                div()
                    .text_sm()
                    .text_center()
                    .text_color(palette.text)
                    .child("Boosting will unlock new perks for you and everyone in this server!"),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(palette.chip)
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(avatar(me.avatar_url(64), px(40.), None))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hex(PINK))
                                    .child(my_name)
                                    .child(Icon::new(IconName::Gem).size_3()),
                            )
                            .child(
                                div()
                                    .text_color(palette.strong)
                                    .child("wow this looks so cool"),
                            ),
                    ),
            )
            .child(
                Button::new("boost-this-server")
                    .primary()
                    .w_full()
                    .h_10()
                    .icon(IconName::Gem)
                    .label("Boost This Server")
                    // Buying boosts only happens on the web.
                    .on_click(move |_, _, cx| {
                        cx.open_url(&format!("https://discord.com/channels/{guild_id}"));
                    }),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.chat_bg)
            .child(
                div()
                    .flex_none()
                    .h(px(48.))
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(palette.divider)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.strong)
                    .child(Icon::new(IconName::Gem).size_5().text_color(palette.text_subtle))
                    .child("Server Boosts"),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .id("server-boosts")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .p_6()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(heading(
                                "Levels",
                                "Your server will automatically “level up” once it has enough available Boosts.",
                            ))
                            .child(
                                div()
                                    .id("boost-levels")
                                    .overflow_x_scroll()
                                    .flex()
                                    .gap_4()
                                    .pb_2()
                                    .children(levels),
                            )
                            .child(div().mt_6().child(heading(
                                "Additional Perks",
                                "Individual perks that can be unlocked using available Boosts. No level required.",
                            )))
                            .child(div().flex().flex_wrap().gap_4().children(perks)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(360.))
                            .p_4()
                            .border_l_1()
                            .border_color(palette.divider)
                            .child(booster),
                    ),
            )
    }
}

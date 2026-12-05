//! What Discord shows above a server's channels: its badge beside the name,
//! its banner, an event under way, the Boost Goal bar, and rows for events,
//! the server shop and Channels & Roles. Sizes are from Discord's web client
//! (measured 2026-12-04).

use crabcord_api::Snowflake;
use crabcord_store::{Guild, LiveEvent};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::OnClick;
use crate::theme::{hex, hexa, palette};

/// The banner's height at the top of the channel list.
pub const BANNER_HEIGHT: f32 = 130.;

fn has(guild: &Guild, feature: &str) -> bool {
    guild.properties.features.iter().any(|f| f == feature)
}

/// The badge before the server's name: verified, partnered or discoverable.
pub fn badge(guild: &Guild) -> Option<AnyElement> {
    let (inner, label) = if has(guild, "VERIFIED") {
        (IconName::Check, "Verified")
    } else if has(guild, "PARTNERED") {
        (IconName::Infinity, "Partnered Server")
    } else if has(guild, "DISCOVERABLE") {
        (IconName::Globe, "Discoverable Server")
    } else {
        return None;
    };
    Some(
        div()
            .id("guild-badge")
            .relative()
            .flex_none()
            .size(px(18.))
            .child(Icon::new(IconName::Badge).size(px(18.)).text_color(white()))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(inner).size(px(11.)).text_color(black())),
            )
            .tooltip(crate::ui::tip(label))
            .into_any_element(),
    )
}

/// The banner shown behind the header, for servers with one, unless an
/// event under way takes its place.
pub fn banner_url(guild: &Guild) -> Option<String> {
    if guild.live_event.is_some() || !has(guild, "BANNER") {
        return None;
    }
    let hash = guild.properties.banner.as_deref()?;
    Some(crabcord_api::cdn::guild_banner(
        guild.id(),
        hash,
        480,
        crate::settings::animate_avatars() && has(guild, "ANIMATED_BANNER"),
    ))
}

/// Darkens the top of the banner, so the name over it reads.
pub fn banner_shade() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(72.))
        .bg(linear_gradient(
            180.,
            linear_color_stop(black().opacity(0.52), 0.),
            linear_color_stop(black().opacity(0.), 1.),
        ))
}

/// The card for an event that has started: "Happening Now", its name and
/// place, and a button to its details.
pub fn live_event(event: &LiveEvent, on_details: OnClick, on_dismiss: OnClick) -> AnyElement {
    let palette = palette();
    let green = hex(0x3d9e60);
    div()
        .px_2()
        .pt_2()
        .pb_4()
        .flex()
        .flex_col()
        .gap_1()
        .border_b_1()
        .border_color(palette.chip)
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().size_2().rounded_full().bg(green))
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(0x4fbf7f))
                        .child("Happening Now"),
                )
                .child(
                    div()
                        .id("dismiss-live-event")
                        .cursor_pointer()
                        .text_color(palette.text_subtle)
                        .hover(|s| s.text_color(palette.strong))
                        .child(Icon::new(IconName::X).size_4())
                        .on_click(move |_, window, cx| on_dismiss(window, cx)),
                ),
        )
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(22.))
                .line_clamp(2)
                .text_color(palette.strong)
                .child(event.name.clone()),
        )
        .children(event.location.clone().map(|place| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(palette.text_subtle)
                .child(Icon::new(IconName::MapPin).size_4())
                .child(place)
        }))
        .child(
            div()
                .id("live-event-details")
                .mt_2()
                .h_8()
                .rounded(px(8.))
                .bg(hex(0x006c37))
                .hover(|s| s.bg(hex(0x00592d)))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(white())
                .child("Event Details")
                .on_click(move |_, window, cx| on_details(window, cx)),
        )
        .into_any_element()
}

/// Boosts that fill the bar: the third level's 14, plus what each boost
/// perk outside the levels costs (Discord's own prices).
fn boost_goal_total(guild: &Guild) -> u32 {
    let levels = if has(guild, "PREMIUM_TIER_3_OVERRIDE") {
        0
    } else {
        14
    };
    // Server tags, role colours and the four badge packs.
    levels + 3 + 3 + 3 + 5 + 3 + 2
}

/// The Boost Goal bar, for servers that show it.
pub fn boost_goal(guild: &Guild, on_click: OnClick) -> Option<AnyElement> {
    if !guild.properties.premium_progress_bar_enabled {
        return None;
    }
    let palette = palette();
    let boosts = guild.premium_subscription_count;
    let total = boost_goal_total(guild);
    let reached = boosts >= total;
    let fraction = (boosts as f32 / total as f32).min(1.);
    let pink = |alpha| hexa(0xff4cd2, alpha);
    let label = |text: String| {
        div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.text)
            .child(text)
    };
    Some(
        div()
            .id("boost-goal")
            .mx_1()
            .mt(px(18.))
            .mb_2()
            .relative()
            .h(px(26.))
            .rounded_full()
            .bg(palette.hover)
            .cursor_pointer()
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .bottom(px(2.))
                    .left(px(2.))
                    .w(relative(fraction))
                    .max_w(relative(1.))
                    .rounded_full()
                    .bg(linear_gradient(
                        270.,
                        linear_color_stop(pink(0.4), 0.),
                        linear_color_stop(pink(0.1), 1.),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .gap_0p5()
                            .child(label("Boost Goal".into()))
                            .when(reached, |s| s.child(label("🎉".into()))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .child(label(if reached {
                                format!("{boosts} Boosts")
                            } else {
                                format!("{boosts}/{total} Boosts")
                            }))
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size_3()
                                    .text_color(palette.text),
                            ),
                    ),
            )
            .on_click(move |_, window, cx| on_click(window, cx))
            .into_any_element(),
    )
}

/// A row like a channel's for one of the server's pages, with an optional
/// count at its end.
pub fn page_row(
    id: &'static str,
    icon: IconName,
    label: String,
    count: Option<usize>,
    on_click: OnClick,
) -> AnyElement {
    let palette = palette();
    div()
        .id(id)
        .h(px(32.))
        .mt(px(2.))
        .px_2()
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .text_color(palette.text_faint)
        .hover(|s| s.bg(palette.hover).text_color(palette.text))
        .child(Icon::new(icon).size_5().flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        )
        .children(count.map(|count| {
            div()
                .min_w_4()
                .h_4()
                .px_1()
                .rounded_full()
                .bg(hexa(0x97979f, 0.16))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(white())
                .child(count.to_string())
        }))
        .on_click(move |_, window, cx| on_click(window, cx))
        .into_any_element()
}

/// Whether the server sells role subscriptions or products: its Server Shop.
pub fn has_shop(guild: &Guild) -> bool {
    has(guild, "ROLE_SUBSCRIPTIONS_AVAILABLE_FOR_PURCHASE")
        || has(guild, "PRODUCTS_AVAILABLE_FOR_PURCHASE")
}

/// Whether the server's Channels & Roles page (its onboarding) is set up.
pub fn has_onboarding(guild: &Guild) -> bool {
    has(guild, "GUILD_ONBOARDING")
}

/// The Server Shop is only on the web; it opens there.
pub fn shop_url(guild: Snowflake) -> String {
    format!("https://discord.com/channels/{guild}/shop")
}

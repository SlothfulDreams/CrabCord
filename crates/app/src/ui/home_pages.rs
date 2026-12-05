//! Home → Nitro, Shop and Quests, drawn from Discord's own endpoints.
//! Buying and subscribing still happen on the web, as Discord's desktop app
//! hands them to its checkout.

use chrono::{DateTime, Utc};
use crabcord_api::Snowflake;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use crate::session::{Session, on_tokio};
use crate::theme::{hex, palette};
use crate::ui::{Loading, loaded};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HomePage {
    Nitro,
    Shop,
    Quests,
}

impl HomePage {
    pub fn title(self) -> &'static str {
        match self {
            Self::Nitro => "Nitro",
            Self::Shop => "Shop",
            Self::Quests => "Quests",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Nitro => IconName::Gem,
            Self::Shop => IconName::ShoppingBag,
            Self::Quests => IconName::Trophy,
        }
    }

    /// The page's view.
    pub fn view(self, session: Entity<Session>, cx: &mut App) -> AnyView {
        match self {
            Self::Nitro => cx.new(|_| NitroPage).into(),
            Self::Shop => cx.new(|cx| ShopPage::new(session, cx)).into(),
            Self::Quests => cx.new(|cx| QuestsPage::new(session, cx)).into(),
        }
    }
}

/// The bar across the top: the page's icon and its tabs.
fn header(page: HomePage, tabs: &[(&'static str, bool)]) -> Div {
    let palette = palette();
    div()
        .flex_none()
        .h(px(48.))
        .px_4()
        .flex()
        .items_center()
        .gap_6()
        .border_b_1()
        .border_color(palette.divider)
        .child(
            Icon::new(page.icon())
                .size_5()
                .text_color(palette.text_subtle),
        )
        .children(tabs.iter().map(|(label, selected)| {
            div()
                .h_full()
                .flex()
                .items_center()
                .border_b_2()
                .border_color(if *selected {
                    palette.strong
                } else {
                    transparent_black()
                })
                .font_weight(FontWeight::MEDIUM)
                .text_color(if *selected {
                    palette.strong
                } else {
                    palette.text_subtle
                })
                .child(*label)
        }))
}

fn page(content: impl IntoElement, header: Div) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(palette().chat_bg)
        .child(header)
        .child(div().flex_1().min_h_0().child(content))
}

/// Discord's Nitro page: what Nitro gives, and the way to subscribe.
pub struct NitroPage;

/// What Nitro includes, as Discord lists it.
const NITRO_PERKS: [(IconName, &str, &str); 6] = [
    (
        IconName::FaceSlightlySmilingPlus,
        "Custom emoji anywhere",
        "Use your favorite emoji and stickers in any server.",
    ),
    (
        IconName::Monitor,
        "HD video streaming",
        "Stream your games and screen in HD.",
    ),
    (
        IconName::Paperclip,
        "Bigger uploads",
        "Share files up to 500MB.",
    ),
    (
        IconName::CircleUser,
        "Profile themes and effects",
        "Style your profile with colors, banners and animated avatars.",
    ),
    (
        IconName::Rocket,
        "Server Boosts",
        "Two Boosts to help a server you love level up.",
    ),
    (
        IconName::Sparkles,
        "Colour themes",
        "Change how Discord looks with gradient themes.",
    ),
];

impl Render for NitroPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let hero = div()
            .h(px(320.))
            .flex_none()
            .bg(linear_gradient(
                180.,
                linear_color_stop(hex(0xb845c1), 0.),
                linear_color_stop(hex(0x2b1a48), 1.),
            ))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_5()
            .child(
                div()
                    .text_size(px(48.))
                    .line_height(px(48.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .italic()
                    .text_center()
                    .text_color(white())
                    .child("UNLOCK A WORLD OF\nPERKS WITH NITRO"),
            )
            .child(
                Button::new("nitro-subscribe")
                    .h_10()
                    .px_8()
                    .bg(white())
                    .text_color(black())
                    .icon(IconName::Gem)
                    .label("Get Nitro")
                    .on_click(|_, _, cx| cx.open_url("https://discord.com/nitro")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(white().opacity(0.7))
                    .child("Nitro is a recurring subscription. Cancel anytime in your settings."),
            );
        let perks = NITRO_PERKS.iter().map(|(icon, title, about)| {
            div()
                .w(px(280.))
                .p_5()
                .rounded(px(12.))
                .bg(palette.input)
                .flex()
                .flex_col()
                .gap_2()
                .child(Icon::new(*icon).size_6().text_color(hex(0xff73fa)))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.strong)
                        .child(*title),
                )
                .child(div().text_sm().text_color(palette.text_muted).child(*about))
        });
        page(
            div()
                .id("nitro-page")
                .size_full()
                .overflow_y_scroll()
                .child(hero)
                .child(
                    div()
                        .p_8()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_6()
                        .child(
                            div()
                                .text_3xl()
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .italic()
                                .text_color(palette.strong)
                                .child("WHAT'S INCLUDED"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_center()
                                .gap_4()
                                .children(perks),
                        ),
                ),
            header(HomePage::Nitro, &[("Home", true)]),
        )
    }
}

/// `amount` in its currency's smallest unit, as Discord prices things.
fn price(prices: &Value) -> Option<String> {
    let price = &prices["0"]["country_prices"]["prices"][0];
    let amount = price["amount"].as_u64()?;
    let exponent = price["exponent"].as_u64().unwrap_or(2) as u32;
    let unit = 10u64.pow(exponent);
    let currency = price["currency"].as_str().unwrap_or("usd");
    let symbol = if currency == "usd" { "$" } else { "" };
    Some(format!("{symbol}{}.{:02}", amount / unit, amount % unit))
}

/// What a shop item looks like: its picture on the CDN.
fn item_image(product: &Value) -> Option<String> {
    let item = &product["items"][0];
    let asset = item["asset"].as_str()?;
    match item["type"].as_u64()? {
        0 => Some(crabcord_api::cdn::avatar_decoration(asset, 160)),
        2 => Some(format!(
            "https://cdn.discordapp.com/assets/collectibles/{asset}static.png"
        )),
        _ => None,
    }
}

fn kind_label(product: &Value) -> &'static str {
    match product["type"].as_u64() {
        Some(0) => "Avatar Decoration",
        Some(1) => "Profile Effect",
        Some(2) => "Nameplate",
        Some(1000) => "Bundle",
        _ => "Item",
    }
}

/// Discord's Shop: each category's banner and what it sells.
pub struct ShopPage {
    categories: Loading<Vec<Value>>,
    _load: Task<()>,
}

impl ShopPage {
    fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let client = session.read(cx).client.clone();
        let load = cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.shop_categories().await }).await;
            this.update(cx, |this, cx| {
                this.categories = Some(
                    result
                        .map(|v| v.as_array().cloned().unwrap_or_default())
                        .map_err(|e| e.to_string()),
                );
                cx.notify();
            })
            .ok();
        });
        Self {
            categories: None,
            _load: load,
        }
    }
}

impl Render for ShopPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let body = match loaded(&self.categories) {
            Err(waiting) => div().p_8().child(waiting).into_any_element(),
            Ok(categories) => div()
                .id("shop")
                .size_full()
                .overflow_y_scroll()
                .p_6()
                .flex()
                .flex_col()
                .gap_8()
                .children(categories.iter().take(12).map(|category| {
                    let colors = &category["styles"]["background_colors"];
                    let from = colors[0].as_u64().map_or(palette.input, |c| hex(c as u32));
                    let to = colors[1].as_u64().map_or(palette.input, |c| hex(c as u32));
                    let products = category["products"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(8)
                        .map(|product| {
                            let sku = product["sku_id"].as_str().unwrap_or_default().to_owned();
                            div()
                                .id(SharedString::from(format!("shop-{sku}")))
                                .w(px(200.))
                                .rounded(px(12.))
                                .overflow_hidden()
                                .bg(palette.input)
                                .cursor_pointer()
                                .hover(|s| s.bg(palette.card))
                                .child(
                                    div()
                                        .h(px(160.))
                                        .bg(linear_gradient(
                                            180.,
                                            linear_color_stop(from, 0.),
                                            linear_color_stop(to, 1.),
                                        ))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .children(item_image(product).map(|url| {
                                            img(url)
                                                .w(px(176.))
                                                .h(px(128.))
                                                .object_fit(ObjectFit::Contain)
                                        })),
                                )
                                .child(
                                    div()
                                        .p_3()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .truncate()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(palette.strong)
                                                .child(
                                                    product["name"]
                                                        .as_str()
                                                        .unwrap_or_default()
                                                        .to_owned(),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.text_muted)
                                                .child(kind_label(product)),
                                        )
                                        .children(price(&product["prices"]).map(|p| {
                                            div()
                                                .mt_1()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(palette.text)
                                                .child(p)
                                        })),
                                )
                                // Checkout is only on the web.
                                .on_click(move |_, _, cx| {
                                    cx.open_url(&format!(
                                        "https://discord.com/shop#itemSkuId={sku}"
                                    ));
                                })
                        });
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .h(px(96.))
                                .px_6()
                                .rounded(px(12.))
                                .bg(linear_gradient(
                                    90.,
                                    linear_color_stop(from, 0.),
                                    linear_color_stop(to, 1.),
                                ))
                                .flex()
                                .flex_col()
                                .justify_center()
                                .child(
                                    div()
                                        .text_2xl()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .text_color(white())
                                        .child(
                                            category["name"]
                                                .as_str()
                                                .unwrap_or_default()
                                                .to_owned(),
                                        ),
                                )
                                .child(
                                    div().text_sm().text_color(white().opacity(0.8)).child(
                                        category["summary"]
                                            .as_str()
                                            .unwrap_or_default()
                                            .trim()
                                            .to_owned(),
                                    ),
                                ),
                        )
                        .child(div().flex().flex_wrap().gap_4().children(products))
                }))
                .into_any_element(),
        };
        page(body, header(HomePage::Shop, &[("Featured", true)]))
    }
}

/// Discord's Quests: what's on offer, its reward and time left, and the
/// button to accept it.
pub struct QuestsPage {
    session: Entity<Session>,
    quests: Loading<Vec<Value>>,
    claimed_tab: bool,
    _load: Task<()>,
}

impl QuestsPage {
    fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let client = session.read(cx).client.clone();
        let load = cx.spawn(async move |this, cx| {
            let result = on_tokio(async move { client.quests().await }).await;
            this.update(cx, |this, cx| {
                this.quests = Some(
                    result
                        .map(|v| v["quests"].as_array().cloned().unwrap_or_default())
                        .map_err(|e| e.to_string()),
                );
                cx.notify();
            })
            .ok();
        });
        Self {
            session,
            quests: None,
            claimed_tab: false,
            _load: load,
        }
    }

    /// Accepts the quest; a video quest's clip then plays, as Start Video
    /// Quest does in Discord.
    fn enroll(
        &mut self,
        quest: Snowflake,
        clip: Option<crate::ui::dialogs::quest_video::QuestClip>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.session.read(cx).client.clone();
        let window_handle = window.window_handle();
        let session = self.session.clone();
        cx.spawn(async move |this, cx| {
            let status = on_tokio(async move { client.enroll_quest(quest).await }).await;
            if status.is_ok()
                && let Some(clip) = clip
            {
                window_handle
                    .update(cx, |_, window, cx| {
                        crate::ui::dialogs::quest_video::open(session, clip, window, cx);
                    })
                    .ok();
            }
            this.update(cx, |this, cx| {
                if let (Ok(status), Some(Ok(quests))) = (status, this.quests.as_mut()) {
                    for q in quests.iter_mut() {
                        if q["id"].as_str() == Some(quest.0.to_string().as_str()) {
                            q["user_status"] = status.clone();
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn asset(path: &str) -> String {
    if path.starts_with("https://") {
        return path.to_owned();
    }
    format!("https://cdn.discordapp.com/{path}")
}

/// A video quest's clip, how long Discord wants it watched, and how much
/// already counts. None for other kinds of quest.
fn quest_clip(quest: &Value, id: Snowflake) -> Option<crate::ui::dialogs::quest_video::QuestClip> {
    let task = &quest["config"]["task_config_v2"]["tasks"]["WATCH_VIDEO"];
    let assets = &task["assets"];
    let video = [&assets["video_low_res"], &assets["video"]]
        .into_iter()
        .find(|v| v["url"].as_str().is_some_and(|u| u.ends_with(".mp4")))?;
    let target = task["target"].as_f64()?;
    let watched = quest["user_status"]["progress"]["WATCH_VIDEO"]["value"]
        .as_f64()
        .unwrap_or(0.);
    let dimension = |key: &str| video[key].as_u64().and_then(|n| u32::try_from(n).ok());
    Some(crate::ui::dialogs::quest_video::QuestClip {
        quest: id,
        name: quest["config"]["messages"]["quest_name"]
            .as_str()
            .unwrap_or("Video Quest")
            .to_owned(),
        url: asset(video["url"].as_str()?),
        size: (
            dimension("width").unwrap_or(1280),
            dimension("height").unwrap_or(720),
        ),
        target,
        watched,
    })
}

/// The clip of the loaded quest `id`, read again when its button is
/// pressed so the progress is current.
fn quest_clip_again(
    quests: &Loading<Vec<Value>>,
    id: Snowflake,
) -> Option<crate::ui::dialogs::quest_video::QuestClip> {
    let quests = quests.as_ref()?.as_ref().ok()?;
    let id_text = id.0.to_string();
    let quest = quests
        .iter()
        .find(|q| q["id"].as_str() == Some(id_text.as_str()))?;
    quest_clip(quest, id)
}

/// "27D 0H", the time left as Discord writes it on a quest.
fn time_left(expires: &str) -> Option<String> {
    let expires: DateTime<Utc> = expires.parse().ok()?;
    let left = expires - Utc::now();
    if left.num_seconds() <= 0 {
        return None;
    }
    Some(format!("{}D {}H", left.num_days(), left.num_hours() % 24))
}

fn reward_label(quest: &Value) -> &'static str {
    match quest["config"]["rewards_config"]["rewards"][0]["type"].as_u64() {
        Some(3) => "AVATAR DECORATION",
        Some(4) => "ORBS",
        Some(1) => "REWARD CODE",
        Some(2) => "IN-GAME REWARD",
        _ => "REWARD",
    }
}

impl Render for QuestsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let claimed_tab = self.claimed_tab;
        let body = match loaded(&self.quests) {
            Err(waiting) => div().p_8().child(waiting).into_any_element(),
            Ok(quests) => {
                let shown: Vec<&Value> = quests
                    .iter()
                    .filter(|q| {
                        let claimed = !q["user_status"]["claimed_at"].is_null();
                        let live = q["config"]["expires_at"]
                            .as_str()
                            .and_then(time_left)
                            .is_some();
                        if claimed_tab {
                            claimed
                        } else {
                            live && !claimed
                        }
                    })
                    .collect();
                let cards = shown.into_iter().map(|quest| {
                    let config = &quest["config"];
                    let id = quest["id"]
                        .as_str()
                        .and_then(|id| id.parse().ok())
                        .map_or_default(Snowflake);
                    let enrolled = !quest["user_status"]["enrolled_at"].is_null();
                    let completed = !quest["user_status"]["completed_at"].is_null();
                    let clip = quest_clip(quest, id);
                    let hero = config["assets"]["hero"]
                        .as_str()
                        .or(config["assets"]["quest_bar_hero"].as_str())
                        .map(asset);
                    let tile = config["assets"]["game_tile_dark"].as_str().map(asset);
                    let left = config["expires_at"].as_str().and_then(time_left);
                    let reward = config["rewards_config"]["rewards"][0]["messages"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let game = config["messages"]["game_title"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let publisher = config["messages"]["game_publisher"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let tag = |text: String| {
                        div()
                            .px_1p5()
                            .h_5()
                            .rounded(px(4.))
                            .bg(black().opacity(0.6))
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(white())
                            .child(text)
                    };
                    div()
                        .w(px(300.))
                        .rounded(px(12.))
                        .overflow_hidden()
                        .bg(palette.input)
                        .border_1()
                        .border_color(palette.chip)
                        .child(
                            div()
                                .relative()
                                .h(px(150.))
                                .bg(palette.card)
                                .children(
                                    hero.map(|url| {
                                        img(url).size_full().object_fit(ObjectFit::Cover)
                                    }),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .top_2()
                                        .left_2()
                                        .flex()
                                        .gap_1()
                                        .child(tag(reward_label(quest).to_owned()))
                                        .children(left.map(tag)),
                                ),
                        )
                        .child(
                            div()
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .children(tile.map(|url| {
                                            img(url).size(px(40.)).rounded(px(8.)).flex_none()
                                        }))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(palette.strong)
                                                        .child(game),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_xs()
                                                        .text_color(palette.text_muted)
                                                        .child(publisher),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(palette.text)
                                        .child(format!("Claim {reward}")),
                                )
                                .child({
                                    // A video quest plays here: Discord's
                                    // Start Video Quest, then Resume Video.
                                    let label = match (&clip, enrolled) {
                                        (Some(_), _) if completed => "Quest Completed",
                                        (Some(clip), true) if clip.watched > 0. => "Resume Video",
                                        (Some(_), _) => "Start Video Quest",
                                        (None, true) => "Quest Accepted",
                                        (None, false) => "Accept Quest",
                                    };
                                    let playable = clip.is_some() && !completed;
                                    let session = self.session.clone();
                                    Button::new(SharedString::from(format!("quest-{}", id.0)))
                                        .map(|b| {
                                            if enrolled && !playable {
                                                b.secondary()
                                            } else {
                                                b.primary()
                                            }
                                        })
                                        .w_full()
                                        .h_9()
                                        .label(label)
                                        .disabled((enrolled && !playable) || claimed_tab)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let clip = quest_clip_again(&this.quests, id);
                                            if enrolled && let Some(clip) = clip {
                                                crate::ui::dialogs::quest_video::open(
                                                    session.clone(),
                                                    clip,
                                                    window,
                                                    cx,
                                                );
                                            } else {
                                                this.enroll(id, clip, window, cx);
                                            }
                                        }))
                                }),
                        )
                });
                div()
                    .id("quests")
                    .size_full()
                    .overflow_y_scroll()
                    .p_6()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .children(cards)
                    .into_any_element()
            }
        };
        let tab = |label: &'static str, claimed: bool, cx: &mut Context<Self>| {
            div()
                .id(label)
                .h_full()
                .flex()
                .items_center()
                .cursor_pointer()
                .border_b_2()
                .border_color(if claimed == claimed_tab {
                    palette.strong
                } else {
                    transparent_black()
                })
                .font_weight(FontWeight::MEDIUM)
                .text_color(if claimed == claimed_tab {
                    palette.strong
                } else {
                    palette.text_subtle
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.claimed_tab = claimed;
                    cx.notify();
                }))
        };
        let header = header(HomePage::Quests, &[])
            .child(tab("All Quests", false, cx))
            .child(tab("Claimed Quests", true, cx));
        page(body, header)
    }
}

#[cfg(test)]
mod tests {
    use super::{price, time_left};

    #[test]
    fn writes_prices_and_time_left() {
        let prices = serde_json::json!({"0": {"country_prices": {"prices": [
            {"amount": 599, "currency": "usd", "exponent": 2}
        ]}}});
        assert_eq!(price(&prices).as_deref(), Some("$5.99"));
        let later = (chrono::Utc::now() + chrono::Duration::hours(27 * 24 + 5)).to_rfc3339();
        assert_eq!(time_left(&later).as_deref(), Some("27D 4H"));
        assert_eq!(time_left("2020-01-01T00:00:00+00:00"), None);
    }
}

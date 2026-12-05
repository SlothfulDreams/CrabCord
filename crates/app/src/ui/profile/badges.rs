//! Badges on profiles as Discord shows them: a row of six and a count of
//! the rest, a tooltip with the badge's picture, tier and progress line, and
//! the "<name>'s badges" dialog with every tier and when each was reached.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::ProfileCard;
use crate::session::on_tokio;
use crate::theme::palette;

/// How many badges the popout and DM profile show before "+N".
const SHOWN: usize = 6;

/// A badge as listed on the profile, with its detail once fetched.
#[derive(Clone)]
pub struct Badge {
    pub icon: String,
    pub description: String,
    pub detail: Option<Rc<Value>>,
}

impl ProfileCard {
    /// Fetches the details behind the user's badges.
    pub(super) fn load_badges(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        let user = self.user;
        self._badges = Some(cx.spawn(async move |this, cx| {
            let badges = on_tokio(async move { client.user_badges(user).await }).await;
            if let Ok(badges) = badges {
                this.update(cx, |this, cx| {
                    this.badge_details = badges.into_iter().map(Rc::new).collect();
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    /// The profile's badges, each with its detail: matched by position, as
    /// both lists come in the profile's order, or else by name.
    pub(super) fn badges(&self) -> Vec<Badge> {
        let Some(profile) = &self.profile else {
            return Vec::new();
        };
        let same_order = profile.badges.len() == self.badge_details.len();
        profile
            .badges
            .iter()
            .enumerate()
            .map(|(index, badge)| {
                let detail = if same_order {
                    self.badge_details.get(index).cloned()
                } else {
                    self.badge_details
                        .iter()
                        .find(|d| d["name"].as_str() == Some(badge.description.as_str()))
                        .cloned()
                };
                Badge {
                    icon: crabcord_api::cdn::badge_icon(&badge.icon),
                    description: badge.description.clone(),
                    detail,
                }
            })
            .collect()
    }
}

/// The tier a badge has reached: its name ("Sequoia"), if it has tiers.
fn tier_name(detail: &Value) -> Option<&str> {
    let current = detail["current_tier"].as_str()?;
    detail["tiers"]
        .as_array()?
        .iter()
        .find(|t| t["key"].as_str() == Some(current))?["name"]
        .as_str()
}

fn picture(detail: &Value) -> Option<String> {
    [
        "complex_icon_static_url",
        "simple_icon_raster_url",
        "simple_icon_url",
    ]
    .iter()
    .find_map(|key| detail[*key].as_str())
    .map(str::to_owned)
}

struct BadgeTip(Badge);

impl Render for BadgeTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let tip = div()
            .max_w(px(220.))
            .px_4()
            .py_3()
            .rounded(px(8.))
            .bg(palette.input)
            .border_1()
            .border_color(palette.chip)
            .shadow_lg()
            .flex()
            .flex_col()
            .items_center()
            .text_center();
        let Some(detail) = &self.0.detail else {
            return crate::ui::pop_in(
                "badge-tip",
                tip.text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text)
                    .child(self.0.description.clone()),
            );
        };
        let name = detail["name"].as_str().unwrap_or_default().to_owned();
        let info = detail["info_label"].as_str().unwrap_or_default().to_owned();
        crate::ui::pop_in(
            "badge-tip",
            tip.gap_1()
                .children(picture(detail).map(|url| img(url).size(px(72.))))
                .child(div().text_sm().text_color(palette.text_muted).child(name))
                .children(tier_name(detail).map(|tier| {
                    div()
                        .text_lg()
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .text_color(palette.strong)
                        .child(tier.to_uppercase())
                }))
                .child(div().text_sm().text_color(palette.text).child(info)),
        )
    }
}

/// The badge row: the first six, then "+N", each with Discord's tooltip and
/// the badges dialog on a click.
pub fn badge_row(badges: Vec<Badge>, owner: String, collapse: bool) -> Option<Div> {
    if badges.is_empty() {
        return None;
    }
    let palette = palette();
    let all = Rc::new(badges);
    let shown = if collapse {
        SHOWN.min(all.len())
    } else {
        all.len()
    };
    let hidden = all.len() - shown;
    // In a row of its own, so the strip is only as wide as its badges.
    Some(
        div().flex().child(
            div()
                .mt_1()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(2.))
                .p_0p5()
                .rounded(px(6.))
                .when(collapse, |s| s.bg(palette.chip))
                .children(all.iter().take(shown).enumerate().map(|(index, badge)| {
                    let tip = badge.clone();
                    let (all, owner) = (all.clone(), owner.clone());
                    div()
                        .id(ElementId::Name(format!("badge-{index}").into()))
                        .size_5()
                        .cursor_pointer()
                        .child(img(badge.icon.clone()).size_5())
                        .tooltip(move |_, cx| cx.new(|_| BadgeTip(tip.clone())).into())
                        .on_click(move |_, window, cx| {
                            open_badges(owner.clone(), all.clone(), index, window, cx);
                        })
                }))
                .when(hidden > 0, |s| {
                    let (all, owner) = (all.clone(), owner.clone());
                    s.child(
                        div()
                            .id("more-badges")
                            .px_1()
                            .cursor_pointer()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text)
                            .child(format!("+{hidden}"))
                            .on_click(move |_, window, cx| {
                                open_badges(owner.clone(), all.clone(), shown, window, cx);
                            }),
                    )
                }),
        ),
    )
}

/// Discord's "<name>'s badges" dialog, on badge `selected`.
fn open_badges(
    owner: String,
    badges: Rc<Vec<Badge>>,
    selected: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|_| BadgesDialog {
        owner,
        badges,
        selected,
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(680.)).p_0().child(view.clone())
    });
}

struct BadgesDialog {
    owner: String,
    badges: Rc<Vec<Badge>>,
    selected: usize,
}

impl Render for BadgesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let grid = self.badges.iter().enumerate().map(|(index, badge)| {
            let selected = index == self.selected;
            div()
                .id(ElementId::Integer(index as u64))
                .size(px(48.))
                .rounded(px(8.))
                .bg(palette.chip)
                .border_1()
                .border_color(if selected {
                    palette.accent
                } else {
                    transparent_black()
                })
                .cursor_pointer()
                .hover(|s| s.bg(palette.chip_strong))
                .flex()
                .items_center()
                .justify_center()
                .child(img(badge.icon.clone()).size_6())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = index;
                    cx.notify();
                }))
        });
        let badge = self.badges.get(self.selected);
        let detail = badge.and_then(|b| b.detail.clone());
        let heading = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .text_center()
            .children(
                detail
                    .as_deref()
                    .and_then(picture)
                    .or_else(|| badge.map(|b| b.icon.clone()))
                    .map(|url| img(url).size(px(120.))),
            )
            .child(div().text_sm().text_color(palette.text_muted).child(
                detail.as_deref().map_or_else(
                    || badge.map_or_default(|b| b.description.clone()),
                    |d| d["name"].as_str().unwrap_or_default().to_owned(),
                ),
            ))
            .children(detail.as_deref().and_then(tier_name).map(|tier| {
                div()
                    .text_2xl()
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_color(palette.strong)
                    .child(tier.to_uppercase())
            }))
            .children(
                detail
                    .as_deref()
                    .and_then(|d| d["info_label"].as_str())
                    .map(|info| {
                        div()
                            .text_sm()
                            .text_color(palette.text)
                            .child(info.to_owned())
                    }),
            );
        let about = detail
            .as_deref()
            .and_then(|d| d["description"].as_str())
            .map(|text| {
                div()
                    .p_4()
                    .rounded(px(8.))
                    .bg(palette.chip)
                    .text_sm()
                    .text_color(palette.text)
                    .child(text.to_owned())
            });
        let tiers = detail
            .as_deref()
            .and_then(|d| d["tiers"].as_array().cloned())
            .unwrap_or_default();
        let progress = (!tiers.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.strong)
                        .child(format!("{}'s Progress", self.owner)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_y_4()
                        .children(tiers.iter().map(|tier| {
                            let owned = tier["owned"].as_bool().unwrap_or(false);
                            div()
                                .w(px(72.))
                                .flex()
                                .flex_col()
                                .items_center()
                                .text_center()
                                .when(!owned, |s| s.opacity(0.5))
                                .children(
                                    tier["simple_icon_raster_url"]
                                        .as_str()
                                        .map(|url| img(url.to_owned()).size_8()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.strong)
                                        .child(
                                            tier["name"].as_str().unwrap_or_default().to_owned(),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_0p5()
                                        .text_xs()
                                        .text_color(palette.text_muted)
                                        .when(!owned, |s| {
                                            s.child(Icon::new(IconName::Lock).size_3())
                                        })
                                        .child(
                                            tier["milestone_text"]
                                                .as_str()
                                                .unwrap_or_default()
                                                .to_owned(),
                                        ),
                                )
                        })),
                )
        });
        div()
            .h(px(560.))
            .flex()
            .rounded(px(8.))
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .w(px(264.))
                    .p_6()
                    .bg(palette.sidebar)
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.strong)
                            .child(format!("{}'s badges", self.owner)),
                    )
                    .child(div().flex().flex_wrap().gap_2().children(grid)),
            )
            .child(
                div()
                    .id("badge-detail")
                    .flex_1()
                    .min_w_0()
                    .p_6()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(heading)
                    .children(about)
                    .children(progress),
            )
    }
}

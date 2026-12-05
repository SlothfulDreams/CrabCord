//! The card Discord pops out from a server tag beside someone's name: the
//! server's banner, icon, name, tag and member counts, with a button to adopt
//! the tag (if you're in the server) or to look at the server.

use crabcord_api::Snowflake;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use crate::session::{Session, SessionEvent, on_tokio};
use crate::theme::{hex, palette};
use crate::ui::{Loading, format_count, loaded};

/// What a click on a server tag does, set by the window that shows them.
pub struct TagClick(pub super::sidebar::SelectChannel);

impl Global for TagClick {}

/// Hands a click on `guild`'s tag to the window.
pub fn clicked(guild: Snowflake, window: &mut Window, cx: &mut App) {
    if let Some(TagClick(on_click)) = cx.try_global::<TagClick>() {
        let on_click = on_click.clone();
        on_click(guild, window, cx);
    }
}

pub const CARD_WIDTH: f32 = 300.;

pub struct GuildTagCard {
    session: Entity<Session>,
    guild: Snowflake,
    profile: Loading<Value>,
    adopting: bool,
    _load: Task<()>,
}

impl GuildTagCard {
    pub fn new(session: Entity<Session>, guild: Snowflake, cx: &mut Context<Self>) -> Self {
        let client = session.read(cx).client.clone();
        let load = cx.spawn(async move |this, cx| {
            let profile = on_tokio(async move { client.guild_profile(guild).await }).await;
            this.update(cx, |this, cx| {
                this.profile = Some(profile.map_err(|e| e.to_string()));
                cx.notify();
            })
            .ok();
        });
        Self {
            session,
            guild,
            profile: None,
            adopting: false,
            _load: load,
        }
    }

    fn adopt(&mut self, cx: &mut Context<Self>) {
        let client = self.session.read(cx).client.clone();
        let guild = self.guild;
        let session = self.session.clone();
        self.adopting = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result =
                on_tokio(async move { client.set_guild_identity(Some(guild), true).await }).await;
            this.update(cx, |this, cx| {
                this.adopting = false;
                let message = match result {
                    Ok(()) => SessionEvent::Notice("Tag adopted".into()),
                    Err(err) => SessionEvent::Error(err.to_string().into()),
                };
                session.update(cx, |_, cx| cx.emit(message));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for GuildTagCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let card = div()
            .w(px(CARD_WIDTH))
            .rounded(px(8.))
            .overflow_hidden()
            .bg(palette.input)
            .border_1()
            .border_color(palette.chip)
            .shadow_lg();
        let profile = match loaded(&self.profile) {
            Ok(profile) => profile,
            Err(waiting) => return card.p_4().child(waiting),
        };
        let guild = self.guild;
        let text = |key: &str| profile[key].as_str().unwrap_or_default().to_owned();
        let banner = profile["custom_banner_hash"]
            .as_str()
            .map(|hash| crabcord_api::cdn::guild_profile_banner(guild, hash, 512));
        let icon = profile["icon_hash"]
            .as_str()
            .map(|hash| crabcord_api::cdn::guild_icon(guild, hash, 128, false));
        let badge = profile["badge_hash"]
            .as_str()
            .map(|hash| crabcord_api::cdn::clan_badge(guild, hash, 16));
        let count = |key: &str| profile[key].as_u64().unwrap_or_default();
        let established = guild.created_at().format("Est. %b %Y").to_string();
        let store = &self.session.read(cx).store;
        let member = store.guilds.contains_key(&guild);
        let adopted = store.me.as_ref().is_some_and(|me| {
            me.user.primary_guild.as_ref().is_some_and(|p| {
                p.identity_guild_id == Some(guild) && p.identity_enabled == Some(true)
            })
        });
        let session = self.session.clone();
        let button = if member {
            Button::new("adopt-tag")
                .primary()
                .w_full()
                .h_8()
                .label(if adopted { "Tag Adopted" } else { "Adopt Tag" })
                .disabled(adopted || self.adopting)
                .on_click(cx.listener(|this, _, _, cx| this.adopt(cx)))
        } else {
            Button::new("join-tag-server")
                .success()
                .w_full()
                .h_8()
                .label("Join")
                // Opens a preview, with its own Join button, as Discovery does.
                .on_click(move |_, _, cx| {
                    session.update(cx, |s, cx| s.preview_guild(guild, cx));
                })
        };
        let dot = |color: Hsla| div().size_2().rounded_full().bg(color);
        card.child(
            div()
                .h(px(120.))
                .bg(palette.rail)
                .children(banner.map(|url| img(url).size_full().object_fit(ObjectFit::Cover))),
        )
        .child(
            div()
                .relative()
                .px_4()
                .pb_4()
                .pt(px(44.))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .absolute()
                        .top(-px(36.))
                        .left_4()
                        .size(px(72.))
                        .p_1()
                        .rounded(px(20.))
                        .bg(palette.input)
                        .child(match icon {
                            Some(url) => img(url).size_full().rounded(px(16.)).into_any_element(),
                            None => div()
                                .size_full()
                                .rounded(px(16.))
                                .bg(palette.accent)
                                .into_any_element(),
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.strong)
                                .child(text("name")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .h_5()
                                .px_1()
                                .rounded(px(4.))
                                .bg(palette.chip_strong)
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text)
                                .children(badge.map(|url| img(url).size(px(14.))))
                                .child(text("tag")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(dot(hex(0x3d9e60)))
                        .child(format!("{} Online", format_count(count("online_count"))))
                        .child(div().ml_1().child(dot(palette.text_muted)))
                        .child(format!("{} Members", format_count(count("member_count")))),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.text_muted)
                        .child(established),
                )
                .child(div().mt_3().child(button)),
        )
    }
}

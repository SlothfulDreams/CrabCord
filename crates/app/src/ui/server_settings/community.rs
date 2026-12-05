//! Server Settings → Onboarding, Safety Setup, Server Boost and Vanity URL.

use crabcord_api::Permissions;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::{ServerSettingsView, status};
use crate::theme::palette;
use crate::ui::field_label;

/// The levels Discord offers for who may chat before being trusted.
const VERIFICATION: [(&str, &str); 5] = [
    ("None", "Unrestricted"),
    ("Low", "Must have a verified email"),
    ("Medium", "Registered on Discord for longer than 5 minutes"),
    ("High", "A member of the server for longer than 10 minutes"),
    ("Highest", "Must have a verified phone number"),
];

/// Whose media Discord scans for explicit content.
const CONTENT_FILTER: [&str; 3] = [
    "Don't scan any media",
    "Scan media from members without a role",
    "Scan media from all members",
];

impl ServerSettingsView {
    pub(super) fn render_onboarding(&self, page: &Value, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        let enabled = page["enabled"].as_bool().unwrap_or(false);
        let prompts = page["prompts"].as_array().map_or(&[][..], Vec::as_slice);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().child("Ask new members questions when they join"))
                    .child(Switch::new("onboarding-enabled").checked(enabled).on_click(
                        cx.listener(move |this, value: &bool, _, cx| {
                            let on = *value;
                            this.change(cx, move |client| async move {
                                client.set_onboarding_enabled(guild, on).await
                            });
                        }),
                    )),
            )
            .child(field_label("QUESTIONS"))
            .children(prompts.iter().map(|prompt| {
                let options = prompt["options"].as_array().map_or_default(|o| {
                    o.iter()
                        .filter_map(|o| o["title"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                });
                div()
                    .py_2()
                    .border_b_1()
                    .border_color(palette.divider)
                    .child(div().child(prompt["title"].as_str().unwrap_or_default().to_owned()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_faint)
                            .child(options),
                    )
            }))
            .child(
                Button::new("edit-onboarding")
                    .secondary()
                    .label("Edit the questions on discord.com")
                    .on_click(move |_, _, cx| {
                        cx.open_url(&format!("https://discord.com/channels/{guild}/onboarding"));
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_safety(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        let (verification_level, explicit_content_filter) = self
            .session
            .read(cx)
            .store
            .guilds
            .get(&guild)
            .map_or_default(|g| {
                (
                    g.properties.verification_level,
                    g.properties.explicit_content_filter,
                )
            });
        let set = |field: &'static str, value: u8| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                this.change(cx, move |client| async move {
                    client
                        .update_guild(guild, serde_json::json!({ field: value }))
                        .await
                });
            })
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(field_label("VERIFICATION LEVEL"))
            .children(
                VERIFICATION
                    .iter()
                    .enumerate()
                    .map(|(level, (name, about))| {
                        let level = level as u8;
                        Button::new(SharedString::from(format!("verification-{level}")))
                            .map(|b| {
                                if verification_level == level {
                                    b.primary()
                                } else {
                                    b.ghost()
                                }
                            })
                            .w_full()
                            .label(format!("{name} — {about}"))
                            .on_click(set("verification_level", level))
                    }),
            )
            .child(field_label("EXPLICIT IMAGE FILTER"))
            .children(CONTENT_FILTER.iter().enumerate().map(|(level, about)| {
                let level = level as u8;
                Button::new(SharedString::from(format!("content-filter-{level}")))
                    .map(|b| {
                        if explicit_content_filter == level {
                            b.primary()
                        } else {
                            b.ghost()
                        }
                    })
                    .w_full()
                    .label(*about)
                    .on_click(set("explicit_content_filter", level))
            }))
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("Raid protection and DM spam filters are set on discord.com."),
            )
            .into_any_element()
    }

    pub(super) fn render_boost(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        let store = &self.session.read(cx).store;
        let Some(server) = store.guilds.get(&guild) else {
            return status("This server isn't loaded.");
        };
        let (tier, boosts) = (
            server.properties.premium_tier,
            server.premium_subscription_count,
        );
        // Boosts each level needs.
        let next = [2, 7, 14].into_iter().find(|needed| boosts < *needed);
        let progress = server.properties.premium_progress_bar_enabled;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .child(format!("Level {tier} · {boosts} boosts")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child(match next {
                        Some(needed) => format!("{} more for the next level.", needed - boosts),
                        None => "The highest level.".to_owned(),
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().child("Show the boost progress bar under the server name"))
                    .child(
                        Switch::new("boost-progress")
                            .checked(progress)
                            .on_click(cx.listener(move |this, value: &bool, _, cx| {
                                let on = *value;
                                this.change(cx, move |client| async move {
                                    client
                                    .update_guild(
                                        guild,
                                        serde_json::json!({ "premium_progress_bar_enabled": on }),
                                    )
                                    .await
                                });
                            })),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("Boosting a server needs Nitro, which is bought on discord.com."),
            )
            .into_any_element()
    }

    pub(super) fn render_vanity(
        &mut self,
        page: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        if !self.vanity_filled {
            self.vanity_filled = true;
            let code = page["code"].as_str().unwrap_or_default().to_owned();
            self.vanity_code
                .update(cx, |input, cx| input.set_value(code, window, cx));
        }
        let uses = page["uses"].as_u64().unwrap_or(0);
        let can = self
            .session
            .read(cx)
            .store
            .guild_permissions(guild)
            .contains(Permissions::MANAGE_GUILD);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(field_label("INVITE LINK"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(palette.text_muted).child("discord.gg/"))
                    .child(div().w(px(240.)).child(Input::new(&self.vanity_code)))
                    .when(can, |s| {
                        s.child(Button::new("save-vanity").primary().label("Save").on_click(
                            cx.listener(move |this, _, window, cx| {
                                let code = this.vanity_code.read(cx).value().trim().to_owned();
                                if code.is_empty() {
                                    window.push_notification("The link needs a name", cx);
                                    return;
                                }
                                this.change(cx, move |client| async move {
                                    client.set_vanity_url(guild, &code).await
                                });
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_faint)
                    .child(format!("Used {uses} times")),
            )
            .into_any_element()
    }

    /// Server Settings → Server Tag: the few letters members can wear beside
    /// their names, and its badge's colours, with a preview.
    pub(super) fn render_server_tag(
        &mut self,
        page: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        if !self.tag_filled {
            self.tag_filled = true;
            for (input, key) in self.tag.clone().into_iter().zip([
                "tag",
                "badge_color_primary",
                "badge_color_secondary",
            ]) {
                let value = page[key].as_str().unwrap_or_default().to_owned();
                input.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        let [tag, primary, secondary] = self.tag.clone();
        let badge = page["badge_hash"]
            .as_str()
            .map(|hash| crabcord_api::cdn::clan_badge(guild, hash, 16));
        let colour = |input: &Entity<InputState>| {
            let text = input.read(cx).value().trim_start_matches('#').to_owned();
            u32::from_str_radix(&text, 16).ok().map(crate::theme::hex)
        };
        let swatch = |input: &Entity<InputState>| {
            div()
                .size_6()
                .rounded(px(4.))
                .border_1()
                .border_color(palette.chip)
                .bg(colour(input).unwrap_or(palette.input))
        };
        let field = |label: &'static str, input: &Entity<InputState>, with_swatch: bool| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(field_label(label))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(160.)).child(Input::new(input)))
                        .when(with_swatch, |s| s.child(swatch(input))),
                )
        };
        let preview = div()
            .flex()
            .items_center()
            .gap_2()
            .p_4()
            .rounded(px(8.))
            .bg(palette.rail)
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.strong)
                    .child(
                        self.session
                            .read(cx)
                            .store
                            .me
                            .as_ref()
                            .map_or_default(|me| me.user.display_name().to_owned()),
                    ),
            )
            .child(
                div()
                    .h_4()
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
                    .child(tag.read(cx).value().to_string()),
            );
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(div().text_sm().text_color(palette.text_muted).child(
                "Members can wear your server's tag beside their names everywhere on Discord.",
            ))
            .child(field("TAG", &tag, false))
            .child(
                div()
                    .flex()
                    .gap_6()
                    .child(field("BADGE COLOUR", &primary, true))
                    .child(field("SECOND COLOUR", &secondary, true)),
            )
            .child(field_label("PREVIEW"))
            .child(preview)
            .child(
                div().child(
                    Button::new("save-server-tag")
                        .primary()
                        .label("Save Changes")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let [tag, primary, secondary] = this
                                .tag
                                .clone()
                                .map(|i| i.read(cx).value().trim().to_owned());
                            // Discord's limit on a tag: four characters.
                            if tag.is_empty() || tag.chars().count() > 4 {
                                window.push_notification("A tag has one to four characters", cx);
                                return;
                            }
                            this.change(cx, move |client| async move {
                                client
                                    .set_guild_tag(guild, &tag, &primary, &secondary)
                                    .await
                            });
                        })),
                ),
            )
            .into_any_element()
    }
}

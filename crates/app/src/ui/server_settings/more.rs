//! Server Settings pages for members, stickers, the soundboard,
//! onboarding, safety, boosts and the vanity URL.

use crabcord_api::{Permissions, Snowflake};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::{ServerSettingsView, field_label, status};
use crate::theme::palette;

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
    /// The server's members you've seen, searchable, each with the menu
    /// the member list gives them.
    pub(super) fn render_members(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = self.guild;
        let query = self.member_search.read(cx).value().to_lowercase();
        let mut members: Vec<(Snowflake, String, String)> = store
            .guilds
            .get(&guild)
            .map(|g| {
                g.members
                    .keys()
                    .map(|id| {
                        let name = store.display_name(Some(guild), *id);
                        let username = store
                            .user(*id)
                            .map(|u| u.username.clone())
                            .unwrap_or_default();
                        (*id, name, username)
                    })
                    .collect()
            })
            .unwrap_or_default();
        members.retain(|(_, name, username)| {
            query.is_empty()
                || name.to_lowercase().contains(&query)
                || username.to_lowercase().contains(&query)
        });
        members.sort_by_key(|(_, name, _)| name.to_lowercase());
        let total = members.len();
        let session = self.session.clone();
        let rows = members.into_iter().take(200).map(|(id, name, username)| {
            let menu = super::super::menus::user_menu(
                session.clone(),
                Some(guild),
                std::rc::Rc::new(|_, _, _| {}),
                std::rc::Rc::new(|_, _, _| {}),
            );
            let avatar = store.user(id).map(|u| u.avatar_url(64)).unwrap_or_default();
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

    pub(super) fn render_stickers(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        let stickers = self
            .session
            .read(cx)
            .store
            .guilds
            .get(&guild)
            .map(|g| g.stickers.clone())
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child("PNG, APNG or GIF, at most 512 KB and 320×320."),
                    )
                    .child(
                        Button::new("upload-sticker")
                            .primary()
                            .label("Upload Sticker")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let picked = super::super::pick_file("Choose a sticker", cx);
                                cx.spawn(async move |this, cx| {
                                    let Some((bytes, filename)) = picked.await else {
                                        return;
                                    };
                                    let name: String = filename
                                        .rsplit_once('.')
                                        .map_or(filename.as_str(), |(stem, _)| stem)
                                        .chars()
                                        .take(30)
                                        .collect();
                                    this.update(cx, |this, cx| {
                                        this.change(cx, move |client| async move {
                                            // Tags are the emoji it's like; a smile does.
                                            client
                                                .create_sticker(
                                                    guild,
                                                    &name,
                                                    "slight_smile",
                                                    bytes,
                                                    &filename,
                                                )
                                                .await
                                        });
                                    })
                                    .ok();
                                })
                                .detach();
                            })),
                    ),
            )
            .children(stickers.into_iter().map(|sticker| {
                let id = sticker.id;
                div()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(palette.divider)
                    .child(
                        img(crabcord_api::cdn::sticker(id, sticker.format_type, 96)).size(px(48.)),
                    )
                    .child(div().flex_1().child(sticker.name))
                    .child(
                        Button::new(SharedString::from(format!("delete-sticker-{id}")))
                            .ghost()
                            .small()
                            .label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(cx, move |client| async move {
                                    client.delete_sticker(guild, id).await
                                });
                            })),
                    )
            }))
            .into_any_element()
    }

    pub(super) fn render_soundboard(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        let sounds = self.session.read(cx).guild_sounds(guild).to_vec();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(palette.text_muted)
                            .child("MP3 or Ogg, at most 5 seconds and 512 KB."),
                    )
                    .child(
                        Button::new("upload-sound")
                            .primary()
                            .label("Upload Sound")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let picked = super::super::pick_file("Choose a sound", cx);
                                cx.spawn(async move |this, cx| {
                                    let Some((bytes, filename)) = picked.await else {
                                        return;
                                    };
                                    let mime = if filename.to_lowercase().ends_with(".ogg") {
                                        "audio/ogg"
                                    } else {
                                        "audio/mpeg"
                                    };
                                    let sound = crabcord_api::cdn::data_uri(mime, &bytes);
                                    let name: String = filename
                                        .rsplit_once('.')
                                        .map_or(filename.as_str(), |(stem, _)| stem)
                                        .chars()
                                        .take(32)
                                        .collect();
                                    this.update(cx, |this, cx| {
                                        this.change(cx, move |client| async move {
                                            client.create_guild_sound(guild, &name, &sound).await
                                        });
                                    })
                                    .ok();
                                })
                                .detach();
                            })),
                    ),
            )
            .children(sounds.into_iter().map(|sound| {
                let id = sound.sound_id;
                div()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(palette.divider)
                    .child(
                        div()
                            .w(px(24.))
                            .child(sound.emoji_name.clone().unwrap_or_default()),
                    )
                    .child(div().flex_1().child(sound.name))
                    .child(
                        Button::new(SharedString::from(format!("delete-sound-{id}")))
                            .ghost()
                            .small()
                            .label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(cx, move |client| async move {
                                    client.delete_guild_sound(guild, id).await
                                });
                            })),
                    )
            }))
            .into_any_element()
    }

    pub(super) fn render_onboarding(&self, page: &Value, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        let enabled = page["enabled"].as_bool().unwrap_or(false);
        let prompts = page["prompts"].as_array().cloned().unwrap_or_default();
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
                            this.load_page(super::Section::Onboarding, cx);
                        }),
                    )),
            )
            .child(field_label("QUESTIONS"))
            .children(prompts.iter().map(|prompt| {
                let options = prompt["options"]
                    .as_array()
                    .map(|o| {
                        o.iter()
                            .filter_map(|o| o["title"].as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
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
        let properties = self
            .session
            .read(cx)
            .store
            .guilds
            .get(&guild)
            .map(|g| g.properties.clone())
            .unwrap_or_default();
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
                                if properties.verification_level == level {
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
                        if properties.explicit_content_filter == level {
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
}

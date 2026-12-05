//! Server Settings → Community Overview, Server Insights and Server
//! Template.

use crabcord_api::Snowflake;
use crabcord_api::models::ChannelType;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::ServerSettingsView;
use crate::theme::palette;
use crate::ui::field_label;
use crate::ui::menus::menu_item;

impl ServerSettingsView {
    /// A dropdown of the server's text channels that sets `field` (one of
    /// the guild's channel ids) to the one picked.
    fn channel_choice(
        &self,
        id: &'static str,
        field: &'static str,
        current: Option<Snowflake>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let store = &self.session.read(cx).store;
        let guild = self.guild;
        let channels: Vec<(Snowflake, String)> = store
            .channel_groups(guild)
            .into_iter()
            .flat_map(|g| g.channels)
            .filter(|c| c.kind == ChannelType::GuildText)
            .map(|c| (c.id, c.name.clone().unwrap_or_default()))
            .collect();
        let label = current
            .and_then(|id| channels.iter().find(|(c, _)| *c == id))
            .map_or_else(|| "No channel".to_owned(), |(_, name)| format!("#{name}"));
        let this = cx.weak_entity();
        Button::new(id)
            .secondary()
            .w(px(320.))
            .justify_start()
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                for (channel, name) in &channels {
                    let (this, channel) = (this.clone(), *channel);
                    menu = menu.item(menu_item(format!("#{name}")).on_click(move |_, _, cx| {
                        this.update(cx, |this, cx| {
                            let guild = this.guild;
                            this.change(cx, move |client| async move {
                                client
                                    .update_guild(guild, serde_json::json!({ field: channel }))
                                    .await
                            });
                        })
                        .ok();
                    }));
                }
                menu
            })
    }

    /// The channels a Community server must name, as Discord asks for them.
    pub(super) fn render_community_overview(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let Some(guild) = store.guilds.get(&self.guild) else {
            return div().into_any_element();
        };
        let props = &guild.properties;
        let row = |label: &'static str, about: &'static str, choice: AnyElement| {
            div()
                .py_4()
                .border_b_1()
                .border_color(palette.divider)
                .flex()
                .flex_col()
                .gap_2()
                .child(field_label(label))
                .child(div().text_sm().text_color(palette.text_muted).child(about))
                .child(choice)
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("Community servers have rules and a channel for updates from Discord."),
            )
            .child(row(
                "RULES OR GUIDELINES CHANNEL",
                "Members see this channel's rules before they can talk.",
                self.channel_choice(
                    "rules-channel",
                    "rules_channel_id",
                    props.rules_channel_id,
                    cx,
                )
                .into_any_element(),
            ))
            .child(row(
                "COMMUNITY UPDATES CHANNEL",
                "Discord sends updates for moderators and admins here.",
                self.channel_choice(
                    "updates-channel",
                    "public_updates_channel_id",
                    props.public_updates_channel_id,
                    cx,
                )
                .into_any_element(),
            ))
            .child(row(
                "SAFETY NOTIFICATIONS CHANNEL",
                "Discord sends warnings about raids and spam here.",
                self.channel_choice(
                    "safety-channel",
                    "safety_alerts_channel_id",
                    props.safety_alerts_channel_id,
                    cx,
                )
                .into_any_element(),
            ))
            .into_any_element()
    }

    /// Discord keeps a Community server's insights on its developer site.
    pub(super) fn render_insights(&self, _: &Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("See how your server grows: who joins, who stays, and which channels people talk in."),
            )
            .child(
                div().child(
                    Button::new("open-insights")
                        .primary()
                        .label("Open Server Insights")
                        .on_click(move |_, _, cx| {
                            cx.open_url(&format!("https://discord.com/developers/servers/{guild}/"));
                        }),
                ),
            )
            .into_any_element()
    }

    /// The server's template, with its link, or the form to make one.
    pub(super) fn render_template(&mut self, page: &Value, cx: &mut Context<Self>) -> AnyElement {
        let palette = palette();
        let guild = self.guild;
        if let Some(template) = page.as_array().and_then(|t| t.first()) {
            let code = template["code"].as_str().unwrap_or_default().to_owned();
            let link = format!("https://discord.new/{code}");
            let dirty = template["is_dirty"].as_bool().unwrap_or(false);
            let (sync, delete) = (code.clone(), code);
            return div()
                .flex()
                .flex_col()
                .gap_3()
                .child(field_label("TEMPLATE LINK"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().text_color(palette.link).child(link.clone()))
                        .child(
                            Button::new("copy-template")
                                .secondary()
                                .label("Copy")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                                }),
                        ),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.strong)
                        .child(template["name"].as_str().unwrap_or_default().to_owned()),
                )
                .child(
                    div().text_sm().text_color(palette.text_muted).child(
                        template["description"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("sync-template")
                                .primary()
                                .label(if dirty {
                                    "Sync Template"
                                } else {
                                    "Template Up to Date"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let code = sync.clone();
                                    this.change(cx, move |client| async move {
                                        client.sync_guild_template(guild, &code).await
                                    });
                                })),
                        )
                        .child(
                            Button::new("delete-template")
                                .danger()
                                .label("Delete Template")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let code = delete.clone();
                                    this.change(cx, move |client| async move {
                                        client.delete_guild_template(guild, &code).await
                                    });
                                })),
                        ),
                )
                .into_any_element();
        }
        let [title, description] = self.template.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("A template copies the server's channels, roles and settings, not its messages or members, so others can start a server like it."),
            )
            .child(field_label("TEMPLATE TITLE"))
            .child(div().w(px(400.)).child(Input::new(&title)))
            .child(field_label("TEMPLATE DESCRIPTION"))
            .child(div().w(px(400.)).child(Input::new(&description)))
            .child(div().child(Button::new("generate-template").primary().label("Generate Template").on_click(
                cx.listener(move |this, _, window, cx| {
                    let [name, about] = this.template.clone().map(|i| i.read(cx).value().trim().to_owned());
                    if name.is_empty() {
                        window.push_notification("The template needs a title", cx);
                        return;
                    }
                    this.change(cx, move |client| async move {
                        client.create_guild_template(guild, &name, &about).await
                    });
                }),
            )))
            .into_any_element()
    }
}

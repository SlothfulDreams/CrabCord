//! Server Settings → Emoji, Stickers and Soundboard.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ServerSettingsView;
use crate::theme::palette;

impl ServerSettingsView {
    pub(super) fn render_emoji(&self, cx: &Context<Self>) -> AnyElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = self.guild;
        let emojis = store.guilds.get(&guild).map_or(&[][..], |g| &g.emojis);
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
                            .child(format!("{} emoji", emojis.len())),
                    )
                    .child(
                        Button::new("upload-emoji")
                            .primary()
                            .label("Upload Emoji")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pick_image(cx, move |this, image, name, cx| {
                                    let name: String = name
                                        .chars()
                                        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                                        .take(32)
                                        .collect();
                                    let name = if name.len() < 2 {
                                        "emoji".to_owned()
                                    } else {
                                        name
                                    };
                                    this.change(cx, move |client| async move {
                                        client.create_emoji(guild, &name, &image).await
                                    });
                                });
                            })),
                    ),
            )
            .children(emojis.iter().filter_map(|emoji| {
                let id = emoji.id?;
                let name = emoji.name.as_deref().unwrap_or_default();
                Some(
                    div()
                        .py_2()
                        .flex()
                        .items_center()
                        .gap_3()
                        .border_b_1()
                        .border_color(palette.divider)
                        .child(img(crabcord_api::cdn::emoji(id, emoji.animated, 64)).size(px(32.)))
                        .child(div().flex_1().child(format!(":{name}:")))
                        .child(
                            Button::new(ElementId::Name(format!("delete-emoji-{id}").into()))
                                .ghost()
                                .small()
                                .label("Remove")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change(cx, move |client| async move {
                                        client.delete_emoji(guild, id).await
                                    });
                                })),
                        ),
                )
            }))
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
            .map_or(&[][..], |g| &g.stickers);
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
            .children(stickers.iter().map(|sticker| {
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
                    .child(div().flex_1().child(sticker.name.clone()))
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
        let sounds = self.session.read(cx).guild_sounds(guild);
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
            .children(sounds.iter().map(|sound| {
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
                    .child(div().flex_1().child(sound.name.clone()))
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
}

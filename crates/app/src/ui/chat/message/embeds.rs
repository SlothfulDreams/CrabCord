//! Rich embeds, link previews and image embeds.

use crabcord_api::models::{Embed, EmbedField, EmbedMedia};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{hex, palette};
use crate::ui::chat::{fit, proxied_image};
use crate::ui::markdown::{LinkTarget, MarkdownContext, render_markdown};

pub fn render_embed(embed: &Embed, index: usize, cx: &MarkdownContext, app: &App) -> AnyElement {
    let kind = embed.kind.as_deref().unwrap_or("rich");
    let has_text = embed.title.is_some() || embed.description.is_some() || embed.author.is_some();
    // A YouTube, Twitch or Spotify link plays from its picture.
    let player = super::players::player_for(embed);
    let playable = |media: AnyElement| -> AnyElement {
        match player.clone() {
            Some(player) => div()
                .relative()
                .child(media)
                .child(super::players::play_button(
                    ElementId::Name(format!("{}-embed-{index}-play", cx.id).into()),
                    player,
                    embed.title.clone().unwrap_or_else(|| "Player".to_owned()),
                ))
                .into_any_element(),
            None => media,
        }
    };
    // Bare image, GIF and video embeds show just the media.
    if matches!(kind, "image" | "gifv") || (kind == "video" && !has_text) {
        let media = embed.thumbnail.as_ref().or(embed.image.as_ref());
        return media.map_or_else(
            || div().into_any_element(),
            |media| playable(render_media(media, 400, 300).into_any_element()),
        );
    }

    let palette = palette();
    let accent = embed.color.map_or(palette.chip, hex);
    // Video and article thumbnails are wide, so they go below the text
    // instead of beside it.
    let wide_thumbnail = matches!(kind, "video" | "article");
    let on_link = cx.on_link.clone();
    let link = move |url: String| {
        let on_link = on_link.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            on_link(LinkTarget::Url(url.clone()), window, cx);
        }
    };
    let id = |part: &str| ElementId::Name(format!("{}-embed-{index}-{part}", cx.id).into());

    let mut body = div().flex_1().min_w_0().flex().flex_col().gap_2();

    if let Some(provider) = embed.provider.as_ref().and_then(|p| p.name.clone()) {
        body = body.child(
            div()
                .text_xs()
                .line_height(px(16.))
                .text_color(palette.text)
                .child(provider),
        );
    }
    if let Some(author) = &embed.author {
        let mut row = div()
            .id(id("author"))
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD);
        if let Some(icon) = author
            .proxy_icon_url
            .clone()
            .or_else(|| author.icon_url.clone())
        {
            row = row.child(img(icon).size(px(24.)).rounded_full());
        }
        row = row.child(author.name.clone());
        if let Some(url) = author.url.clone() {
            row = row.cursor_pointer().on_click(link(url));
        }
        body = body.child(row);
    }
    if let Some(title) = &embed.title {
        let mut title_el = div()
            .id(id("title"))
            .line_height(px(22.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.strong)
            .child(render_markdown(title, cx, app));
        if let Some(url) = embed.url.clone() {
            title_el = title_el
                .text_color(palette.link)
                .cursor_pointer()
                .on_click(link(url));
        }
        body = body.child(title_el);
    }
    if let Some(description) = &embed.description {
        body = body.child(
            div()
                .text_sm()
                .line_height(px(18.))
                .text_color(palette.text)
                .child(render_markdown(description, cx, app)),
        );
    }
    if !embed.fields.is_empty() {
        // Inline fields sit up to three to a row.
        let mut rows: Vec<Vec<&EmbedField>> = Vec::new();
        for field in &embed.fields {
            match rows.last_mut() {
                Some(row) if field.inline && row.len() < 3 && row.iter().all(|f| f.inline) => {
                    row.push(field);
                }
                _ => rows.push(vec![field]),
            }
        }
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .mt_1()
                .children(rows.into_iter().map(|row| {
                    div().flex().gap_4().children(row.into_iter().map(|field| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .text_sm()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(render_markdown(&field.name, cx, app)),
                            )
                            .child(render_markdown(&field.value, cx, app))
                    }))
                })),
        );
    }
    if let Some(image) = &embed.image {
        body = body.child(div().mt_2().child(render_media(image, 400, 300)));
    } else if let Some(thumbnail) = embed.thumbnail.as_ref().filter(|_| wide_thumbnail) {
        body = body.child(div().mt_2().child(playable(
            render_media(thumbnail, 400, 225).into_any_element(),
        )));
    }
    let footer_text = embed.footer.as_ref().map(|f| f.text.clone());
    let timestamp = embed.timestamp.map(crate::ui::chat::format_timestamp);
    if footer_text.is_some() || timestamp.is_some() {
        let mut footer = div()
            .flex()
            .items_center()
            .gap_2()
            .mt_1()
            .text_xs()
            .text_color(palette.text_muted);
        if let Some(icon) = embed
            .footer
            .as_ref()
            .and_then(|f| f.proxy_icon_url.clone().or_else(|| f.icon_url.clone()))
        {
            footer = footer.child(img(icon).size(px(20.)).rounded_full());
        }
        let text = [footer_text, timestamp]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" • ");
        footer = footer.child(text);
        body = body.child(footer);
    }

    let side_thumbnail = embed
        .thumbnail
        .as_ref()
        .filter(|_| embed.image.is_none() && !wide_thumbnail)
        .map(|thumbnail| playable(render_media(thumbnail, 80, 80).into_any_element()));

    // Discord's embed: a card with a 4px bar of the embed's colour at the
    // left, edged in its faint outline.
    div()
        .max_w(px(432.))
        .flex()
        .rounded(px(4.))
        .overflow_hidden()
        .bg(palette.input)
        .child(div().flex_none().w(px(4.)).bg(accent))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .rounded_r(px(4.))
                .border_t_1()
                .border_r_1()
                .border_b_1()
                .border_color(palette.chip)
                .pt(px(10.))
                .pr_4()
                .pb_4()
                .pl_3()
                .flex()
                .gap_4()
                .child(body)
                .children(side_thumbnail),
        )
        .into_any_element()
}

pub fn render_media(media: &EmbedMedia, max_w: u32, max_h: u32) -> impl IntoElement {
    let palette = palette();
    let original = (media.width.unwrap_or(max_w), media.height.unwrap_or(max_h));
    let (w, h) = fit(original.0, original.1, max_w, max_h);
    let url = media.proxy_url.as_deref().map_or_else(
        || media.url.clone(),
        |proxy| proxied_image(proxy, (w, h), original),
    );
    // The placeholder shows while loading only: embeds often point at
    // images that are gone, which then leave no box.
    crate::ui::media::media(url)
        .w(px(w as f32))
        .h(px(h as f32))
        .rounded_md()
        .object_fit(ObjectFit::Cover)
        .placeholder(palette.input)
}

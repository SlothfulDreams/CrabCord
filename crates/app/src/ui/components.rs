//! Message components: bot buttons and menus, and the "components v2"
//! layout (text, containers, sections, galleries) newer bots build messages
//! from instead of `content`.
//!
//! Link buttons open their URL. Buttons and menus that would send an
//! interaction to the bot are drawn but disabled: the endpoint a user client
//! calls for them isn't documented, and guessing its payload risks sending
//! Discord malformed requests.

use crabcord_api::cdn;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::theme::{hex, palette};

const NOT_SUPPORTED: &str = "Interacting with apps isn't supported yet";

mod kind {
    pub const ACTION_ROW: u64 = 1;
    pub const BUTTON: u64 = 2;
    pub const STRING_SELECT: u64 = 3;
    pub const USER_SELECT: u64 = 5;
    pub const ROLE_SELECT: u64 = 6;
    pub const MENTIONABLE_SELECT: u64 = 7;
    pub const CHANNEL_SELECT: u64 = 8;
    pub const SECTION: u64 = 9;
    pub const TEXT_DISPLAY: u64 = 10;
    pub const THUMBNAIL: u64 = 11;
    pub const MEDIA_GALLERY: u64 = 12;
    pub const FILE: u64 = 13;
    pub const SEPARATOR: u64 = 14;
    pub const CONTAINER: u64 = 17;
}

mod style {
    pub const PRIMARY: u64 = 1;
    pub const SUCCESS: u64 = 3;
    pub const DANGER: u64 = 4;
    pub const LINK: u64 = 5;
    pub const PREMIUM: u64 = 6;
}

/// Renders a message's components; unknown kinds are skipped.
pub fn render_components(
    components: &[Value],
    markdown: &MarkdownContext,
    cx: &App,
) -> Vec<AnyElement> {
    components
        .iter()
        .enumerate()
        .filter_map(|(index, component)| {
            render_component(
                component,
                &format!("{}-c{index}", markdown.id),
                markdown,
                cx,
            )
        })
        .collect()
}

fn render_component(
    component: &Value,
    id: &str,
    markdown: &MarkdownContext,
    cx: &App,
) -> Option<AnyElement> {
    let palette = palette();
    let children = |component: &Value| -> Vec<AnyElement> {
        component["components"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(index, child)| {
                render_component(child, &format!("{id}-{index}"), markdown, cx)
            })
            .collect()
    };
    // Spoiler-marked media, files and containers stay covered until the
    // message's spoilers are revealed.
    let hidden =
        |value: &Value| value["spoiler"].as_bool() == Some(true) && !markdown.spoilers_revealed;
    let cover = |id: String, width: f32, height: f32| {
        spoiler_cover(id, width, height, markdown.on_link.clone())
    };
    let element = match component["type"].as_u64()? {
        kind::ACTION_ROW => div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(children(component))
            .into_any_element(),
        kind::BUTTON => render_button(component, id)?,
        kind::STRING_SELECT
        | kind::USER_SELECT
        | kind::ROLE_SELECT
        | kind::MENTIONABLE_SELECT
        | kind::CHANNEL_SELECT => render_select(component),
        kind::TEXT_DISPLAY => render_markdown(component["content"].as_str()?, markdown, cx),
        kind::SECTION => div()
            .flex()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(children(component)),
            )
            .children(render_component(
                &component["accessory"],
                &format!("{id}-accessory"),
                markdown,
                cx,
            ))
            .into_any_element(),
        kind::THUMBNAIL if hidden(component) => cover(id.to_owned(), 85., 85.),
        kind::THUMBNAIL => media_image(&component["media"], 85, 85)?,
        kind::MEDIA_GALLERY => div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(
                component["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        if hidden(item) {
                            Some(cover(format!("{id}-{index}"), 200., 200.))
                        } else {
                            media_image(&item["media"], 200, 200)
                        }
                    }),
            )
            .into_any_element(),
        kind::FILE if hidden(component) => cover(id.to_owned(), 240., 40.),
        kind::FILE => div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(palette.sidebar)
            .flex()
            .items_center()
            .gap_2()
            .child(Icon::new(IconName::File).size_5())
            .child(file_name(&component["file"])?)
            .into_any_element(),
        kind::SEPARATOR => {
            let large = component["spacing"].as_u64() == Some(2);
            let space = if large { px(16.) } else { px(8.) };
            div()
                .py(space)
                .when(component["divider"].as_bool() != Some(false), |s| {
                    s.child(div().h(px(1.)).bg(palette.divider))
                })
                .into_any_element()
        }
        kind::CONTAINER if hidden(component) => cover(id.to_owned(), 520., 80.),
        kind::CONTAINER => {
            let accent = component["accent_color"].as_u64().map(|c| hex(c as u32));
            div()
                .max_w(px(520.))
                .flex()
                .rounded_md()
                .overflow_hidden()
                .bg(palette.sidebar)
                .when_some(accent, |s, accent| s.child(div().w(px(4.)).bg(accent)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(children(component)),
                )
                .into_any_element()
        }
        _ => return None,
    };
    Some(element)
}

/// A covered spoiler of about the hidden content's size; clicking reveals
/// the message's spoilers.
fn spoiler_cover(
    id: String,
    width: f32,
    height: f32,
    on_link: super::markdown::OnLink,
) -> AnyElement {
    let palette = palette();
    div()
        .id(SharedString::from(format!("{id}-spoiler")))
        .w(px(width))
        .max_w_full()
        .h(px(height))
        .rounded_md()
        .bg(palette.rail)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(palette.text)
        .child("SPOILER")
        .on_click(move |_, window, cx| on_link(LinkTarget::RevealSpoilers, window, cx))
        .into_any_element()
}

fn render_button(button: &Value, id: &str) -> Option<AnyElement> {
    let style = button["style"].as_u64()?;
    if style == style::PREMIUM {
        return None;
    }
    let mut element = Button::new(SharedString::from(id.to_owned()));
    if let Some(label) = button["label"].as_str() {
        element = element.label(label.to_owned());
    }
    if let Some(emoji) = button_emoji(&button["emoji"]) {
        element = element.child(emoji);
    }
    let disabled = button["disabled"].as_bool().unwrap_or(false);
    let element = match (style, button["url"].as_str()) {
        (style::LINK, Some(url)) => {
            let url = url.to_owned();
            element
                .with_variant(ButtonVariant::Secondary)
                .icon(Icon::new(IconName::ExternalLink))
                .tooltip(url.clone())
                .disabled(disabled)
                .on_click(move |_, _, cx| cx.open_url(&url))
        }
        _ => element
            .with_variant(match style {
                style::PRIMARY => ButtonVariant::Primary,
                style::SUCCESS => ButtonVariant::Success,
                style::DANGER => ButtonVariant::Danger,
                _ => ButtonVariant::Secondary,
            })
            .tooltip(NOT_SUPPORTED)
            .disabled(true),
    };
    Some(element.into_any_element())
}

fn button_emoji(emoji: &Value) -> Option<AnyElement> {
    if let Some(id) = emoji["id"].as_str().and_then(|id| id.parse().ok()) {
        let animated = emoji["animated"].as_bool().unwrap_or(false);
        return Some(
            img(cdn::emoji(crabcord_api::Snowflake(id), animated, 48))
                .size(px(20.))
                .into_any_element(),
        );
    }
    let name = emoji["name"].as_str()?;
    Some(
        div()
            .font_family(crate::theme::EMOJI_FONT)
            .child(name.to_owned())
            .into_any_element(),
    )
}

/// A select menu, shown with its placeholder but not openable.
fn render_select(select: &Value) -> AnyElement {
    let palette = palette();
    let placeholder = select["placeholder"]
        .as_str()
        .unwrap_or("Make a selection")
        .to_owned();
    div()
        .w(px(400.))
        .max_w_full()
        .h(px(40.))
        .px_3()
        .rounded_md()
        .bg(palette.sidebar)
        .border_1()
        .border_color(palette.divider)
        .flex()
        .items_center()
        .gap_2()
        .opacity(0.6)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(palette.text_muted)
                .child(placeholder),
        )
        .child(Icon::new(IconName::ChevronDown).size_4())
        .into_any_element()
}

/// An image from an unfurled media item, fitted within `max_w`×`max_h`.
fn media_image(media: &Value, max_w: u32, max_h: u32) -> Option<AnyElement> {
    let width = media["width"].as_u64().unwrap_or(u64::from(max_w)) as u32;
    let height = media["height"].as_u64().unwrap_or(u64::from(max_h)) as u32;
    let (w, h) = super::chat::fit(width, height, max_w, max_h);
    let url = match media["proxy_url"].as_str() {
        Some(proxy) => super::chat::proxied_image(proxy, (w, h), (width, height)),
        None => media["url"].as_str()?.to_owned(),
    };
    Some(
        img(url)
            .w(px(w as f32))
            .h(px(h as f32))
            .rounded_md()
            .object_fit(ObjectFit::Cover)
            .with_fallback(|| div().into_any_element())
            .into_any_element(),
    )
}

/// File components point at `attachment://<name>`.
fn file_name(file: &Value) -> Option<String> {
    let url = file["url"].as_str()?;
    Some(url.strip_prefix("attachment://").unwrap_or(url).to_owned())
}

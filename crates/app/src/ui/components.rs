//! Message components: bot buttons and menus, and the "components v2"
//! layout (text, containers, sections, galleries) newer bots build messages
//! from instead of `content`.
//!
//! Link buttons open their URL; other buttons and menus send an
//! interaction to the message's app, as the web client does.

use std::collections::HashMap;
use std::rc::Rc;

use crabcord_api::interactions::ComponentUse;
use crabcord_api::{Snowflake, cdn};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::markdown::{LinkTarget, MarkdownContext, render_markdown};
use crate::session::Session;
use crate::theme::{hex, palette};

/// Lets a chat's components be used. Forwarded copies and the pins and
/// search panels draw them without it, inert.
#[derive(Clone)]
pub struct ComponentActions {
    pub session: Entity<Session>,
    pub channel: Snowflake,
    pub message: Snowflake,
    /// Options ticked so far in menus that take several, by custom ID.
    pub picks: Rc<HashMap<String, Vec<String>>>,
    /// Records the options ticked in a multi-choice menu.
    pub on_pick: OnMenuPick,
}

pub type OnMenuPick = Rc<dyn Fn(String, Vec<String>, &mut Window, &mut App)>;

impl ComponentActions {
    fn send(&self, used: ComponentUse, cx: &mut App) {
        let (channel, message) = (self.channel, self.message);
        self.session
            .update(cx, |s, cx| s.use_component(channel, message, used, cx));
    }
}

const NOT_SUPPORTED: &str = "This can only be used in Discord's own apps";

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
    actions: Option<&ComponentActions>,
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
                actions,
                cx,
            )
        })
        .collect()
}

fn render_component(
    component: &Value,
    id: &str,
    markdown: &MarkdownContext,
    actions: Option<&ComponentActions>,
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
                render_component(child, &format!("{id}-{index}"), markdown, actions, cx)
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
        kind::BUTTON => render_button(component, id, actions, cx)?,
        kind::STRING_SELECT
        | kind::USER_SELECT
        | kind::ROLE_SELECT
        | kind::MENTIONABLE_SELECT
        | kind::CHANNEL_SELECT => render_select(component, id, markdown, actions),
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
                actions,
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

fn render_button(
    button: &Value,
    id: &str,
    actions: Option<&ComponentActions>,
    cx: &App,
) -> Option<AnyElement> {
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
        _ => {
            let element = element.with_variant(match style {
                style::PRIMARY => ButtonVariant::Primary,
                style::SUCCESS => ButtonVariant::Success,
                style::DANGER => ButtonVariant::Danger,
                _ => ButtonVariant::Secondary,
            });
            let custom_id = button["custom_id"].as_str();
            match (actions, custom_id) {
                (Some(actions), Some(custom_id)) => {
                    let pending = actions
                        .session
                        .read(cx)
                        .component_pending(actions.message, custom_id);
                    let actions = actions.clone();
                    let used = ComponentUse {
                        component_type: kind::BUTTON,
                        custom_id: custom_id.to_owned(),
                        values: None,
                    };
                    element
                        .loading(pending)
                        .disabled(disabled || pending)
                        .on_click(move |_, _, cx| actions.send(used.clone(), cx))
                }
                // Premium-style and forwarded buttons, which can't be used.
                _ => element.tooltip(NOT_SUPPORTED).disabled(true),
            }
        }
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
/// A select menu. Choosing an option sends it straight away; menus that
/// take several options tick them first and send on Submit.
fn render_select(
    select: &Value,
    id: &str,
    markdown: &MarkdownContext,
    actions: Option<&ComponentActions>,
) -> AnyElement {
    let palette = palette();
    let custom_id = select["custom_id"].as_str().unwrap_or_default().to_owned();
    let component_type = select["type"].as_u64().unwrap_or(kind::STRING_SELECT);
    let options = select_options(select, markdown);
    let min = select["min_values"].as_u64().unwrap_or(1) as usize;
    let max = select["max_values"].as_u64().unwrap_or(1).max(1) as usize;
    let picked: Vec<String> = actions
        .and_then(|a| a.picks.get(&custom_id).cloned())
        .unwrap_or_default();
    let shown = if picked.is_empty() {
        select["placeholder"]
            .as_str()
            .unwrap_or("Make a selection")
            .to_owned()
    } else {
        options
            .iter()
            .filter(|o| picked.contains(&o.value))
            .map(|o| o.label.clone())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let usable = actions.is_some() && select["disabled"].as_bool() != Some(true);
    let trigger = Button::new(SharedString::from(format!("{id}-select")))
        .secondary()
        .w(px(400.))
        .max_w_full()
        .h(px(40.))
        .disabled(!usable)
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if picked.is_empty() {
                            palette.text_muted
                        } else {
                            palette.text
                        })
                        .child(shown),
                )
                .child(Icon::new(IconName::ChevronDown).size_4()),
        );
    let Some(actions) = actions.filter(|_| usable).cloned() else {
        return trigger.into_any_element();
    };
    trigger
        .dropdown_menu(move |menu, _, _| {
            select_menu(
                menu,
                &options,
                &actions,
                &custom_id,
                component_type,
                &picked,
                (min, max),
            )
        })
        .into_any_element()
}

/// One choice in a select menu.
#[derive(Clone)]
struct SelectOption {
    label: String,
    value: String,
}

/// The menu's options: the app's own, or the server's roles, channels or
/// members for those kinds of menu.
fn select_options(select: &Value, markdown: &MarkdownContext) -> Vec<SelectOption> {
    let store = markdown.store;
    let guild = markdown.guild.and_then(|g| store.guilds.get(&g));
    let roles = || {
        let mut roles: Vec<_> = guild
            .into_iter()
            .flat_map(|g| g.roles.values())
            .filter(|r| Some(r.id) != markdown.guild)
            .collect();
        roles.sort_by_key(|r| std::cmp::Reverse(r.position));
        roles
            .into_iter()
            .map(|r| SelectOption {
                label: format!("@{}", r.name),
                value: r.id.to_string(),
            })
            .collect::<Vec<_>>()
    };
    let members = || {
        let mut members: Vec<SelectOption> = guild
            .into_iter()
            .flat_map(|g| g.members.keys())
            .map(|user| SelectOption {
                label: store.display_name(markdown.guild, *user),
                value: user.to_string(),
            })
            .collect();
        members.sort_by_key(|m| m.label.to_lowercase());
        members.truncate(MAX_LISTED);
        members
    };
    match select["type"].as_u64() {
        Some(kind::ROLE_SELECT) => roles(),
        Some(kind::USER_SELECT) => members(),
        Some(kind::MENTIONABLE_SELECT) => roles().into_iter().chain(members()).collect(),
        Some(kind::CHANNEL_SELECT) => {
            let types: Vec<u64> = select["channel_types"]
                .as_array()
                .map(|t| t.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            store
                .channel_groups(markdown.guild.unwrap_or_default())
                .iter()
                .flat_map(|group| group.channels.iter())
                .filter(|c| types.is_empty() || types.contains(&u64::from(u8::from(c.kind))))
                .map(|c| SelectOption {
                    label: format!("#{}", c.name.clone().unwrap_or_default()),
                    value: c.id.to_string(),
                })
                .collect()
        }
        _ => select["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                let label = option["label"].as_str()?;
                let label = match option["emoji"]["name"].as_str() {
                    Some(emoji) if option["emoji"]["id"].is_null() => format!("{emoji} {label}"),
                    _ => label.to_owned(),
                };
                Some(SelectOption {
                    label,
                    value: option["value"].as_str()?.to_owned(),
                })
            })
            .collect(),
    }
}

/// Member menus list this many people, alphabetically.
const MAX_LISTED: usize = 25;

fn select_menu(
    mut menu: PopupMenu,
    options: &[SelectOption],
    actions: &ComponentActions,
    custom_id: &str,
    component_type: u64,
    picked: &[String],
    (min, max): (usize, usize),
) -> PopupMenu {
    let send = {
        let actions = actions.clone();
        let custom_id = custom_id.to_owned();
        move |values: Vec<String>, cx: &mut App| {
            actions.send(
                ComponentUse {
                    component_type,
                    custom_id: custom_id.clone(),
                    values: Some(values),
                },
                cx,
            )
        }
    };
    for option in options {
        let value = option.value.clone();
        let item = PopupMenuItem::new(option.label.clone()).checked(picked.contains(&value));
        let item = if max == 1 {
            let send = send.clone();
            item.on_click(move |_, _, cx| send(vec![value.clone()], cx))
        } else {
            let on_pick = actions.on_pick.clone();
            let custom_id = custom_id.to_owned();
            let base = picked.to_vec();
            item.on_click(move |_, window, cx| {
                let mut ticked = base.clone();
                if let Some(index) = ticked.iter().position(|v| *v == value) {
                    ticked.remove(index);
                } else if ticked.len() < max {
                    ticked.push(value.clone());
                }
                on_pick(custom_id.clone(), ticked.clone(), window, cx)
            })
        };
        menu = menu.item(item);
    }
    if max > 1 {
        let values = picked.to_vec();
        let ready = values.len() >= min;
        menu = menu.separator().item(
            PopupMenuItem::new("Submit")
                .disabled(!ready)
                .on_click(move |_, _, cx| send(values.clone(), cx)),
        );
    }
    menu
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

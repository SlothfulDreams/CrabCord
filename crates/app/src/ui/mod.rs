//! The user interface. The window and its screens are in the modules below;
//! the helpers here are the ones most of them share.

mod app;
mod avatar;
mod call;
mod chat;
mod dialogs;
mod dragging;
mod forum;
mod friends;
mod guild_rail;
pub mod guild_tag;
mod highlight;
mod home_pages;
pub(crate) mod image_cache;
mod links;
mod login;
mod markdown;
mod media;
mod members;
mod menus;
mod panel;
mod profile;
mod server_boosts;
mod server_settings;
mod sidebar;
mod switcher;
mod user_panel;
mod user_settings;
mod workspace;

use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::palette;

pub use app::{apply_font_fallbacks, closing_main_window, open_main_window};

/// A tooltip builder for `.tooltip()`, naming an icon-only button.
/// The user's nameplate behind a list row: its picture at the row's
/// height on the right, faded as Discord fades it (less on the selected
/// row). The row must be `relative` and `height` tall.
pub fn nameplate(user: &crabcord_api::models::User, selected: bool, height: Pixels) -> Option<Div> {
    let plate = user.collectibles.as_ref()?.nameplate.as_ref()?;
    Some(
        div()
            .absolute()
            .inset_0()
            .rounded(px(8.))
            .overflow_hidden()
            .flex()
            .justify_end()
            // Nameplates are 448 by 84, drawn at the row's height.
            .child(
                img(plate.static_url())
                    .flex_none()
                    .h(height)
                    .w(height * (448. / 84.))
                    .opacity(if selected { 0.9 } else { 0.6 }),
            ),
    )
}

pub fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| tip_view(text, cx)
}

/// A tooltip drawn as Discord's: a raised card with 14px medium text.
pub fn tip_view(text: impl Into<SharedString>, cx: &mut App) -> AnyView {
    let text = text.into();
    cx.new(|_| Tip(text, false)).into()
}

/// The larger tooltip naming a server in the rail.
pub fn rail_tip_view(text: impl Into<SharedString>, cx: &mut App) -> AnyView {
    let text = text.into();
    cx.new(|_| Tip(text, true)).into()
}

/// A tooltip's text, and whether it's the rail's larger kind.
/// Discord's motion for something that pops up: a quick fade in as it
/// settles the last few pixels into place. Nothing moves with Reduced Motion
/// on.
pub fn pop_in(id: impl Into<ElementId>, child: impl IntoElement) -> AnyElement {
    let content = div().child(child);
    if !crate::settings::animate_avatars() {
        return content.into_any_element();
    }
    content
        .with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(160)).with_easing(ease_out_quint()),
            |content, progress| content.opacity(progress).mt(px(6. * (1. - progress))),
        )
        .into_any_element()
}

struct Tip(SharedString, bool);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let tip = div()
            .max_w(px(190.))
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(palette.input)
            .border_1()
            .border_color(palette.chip)
            .shadow_lg()
            .map(|s| {
                if self.1 {
                    s.max_w(px(240.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                } else {
                    s.text_sm()
                        .line_height(px(16.))
                        .font_weight(FontWeight::MEDIUM)
                }
            })
            .text_color(palette.text)
            .child(self.0.clone());
        pop_in("tip", tip)
    }
}

/// The tag after a bot's name ("APP") or Discord's own account
/// ("OFFICIAL").
fn author_tag(user: &crabcord_api::models::User) -> Option<Div> {
    /// Discord's verified-app flag, which puts a tick in the tag.
    const VERIFIED_BOT: u64 = 1 << 16;
    let (label, verified) = if user.system {
        ("OFFICIAL", true)
    } else if user.bot {
        ("APP", user.public_flags & VERIFIED_BOT != 0)
    } else {
        return None;
    };
    Some(
        div()
            .flex_none()
            .h_4()
            .px_1()
            .flex()
            .items_center()
            .rounded(px(4.))
            .bg(palette().accent)
            .text_xs()
            .line_height(px(16.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(white())
            .when(verified, |s| {
                s.child(
                    gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Check)
                        .size_4()
                        .ml(-px(2.)),
                )
            })
            .child(label),
    )
}

/// The server tag a user wears beside their name: its badge and a few
/// letters on a grey chip.
pub fn guild_tag(user: &crabcord_api::models::User) -> Option<Stateful<Div>> {
    let primary = user.primary_guild.as_ref()?;
    let (tag, badge) = primary.shown()?;
    let guild = primary.identity_guild_id;
    let palette = palette();
    Some(
        div()
            .id("guild-tag")
            .flex_none()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                if let Some(guild) = guild {
                    guild_tag::clicked(guild, window, cx);
                }
            })
            .h_4()
            .px_1()
            .flex()
            .items_center()
            .gap(px(2.))
            .rounded(px(4.))
            .bg(palette.chip_strong)
            .text_xs()
            .line_height(px(16.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.text)
            .children(badge.map(|url| media::media(url).flex_none().size(px(14.))))
            .child(tag.to_owned()),
    )
}

/// The small capitals above a field or section.
pub fn field_label(text: impl Into<SharedString>) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(palette().text_muted)
        .child(text.into())
}

/// Something loaded in the background: None while it loads.
pub type Loading<T> = Option<Result<T, String>>;

/// What has loaded, or the line to show instead: "Loading…" or the error.
pub fn loaded<T>(loading: &Loading<T>) -> Result<&T, AnyElement> {
    match loading {
        Some(Ok(value)) => Ok(value),
        None => Err(div().text_sm().child("Loading…").into_any_element()),
        Some(Err(err)) => Err(div()
            .text_sm()
            .text_color(palette().danger)
            .child(format!("Couldn't load it: {err}"))
            .into_any_element()),
    }
}

/// Asks before doing something that can't be undone, `ok` labelling the
/// red button that runs `on_ok`.
pub fn confirm_danger(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    ok: &'static str,
    on_ok: impl Fn(&mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, description) = (title.into(), description.into());
    let on_ok = std::rc::Rc::new(on_ok);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let on_ok = on_ok.clone();
        dialog
            .title(title.clone())
            .description(description.clone())
            .ok_text(ok)
            .ok_variant(component::button::ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                on_ok(cx);
                true
            })
    });
}

/// Groups thousands like Discord: 1,234,567.
pub fn format_count(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Asks for a file; resolves to its bytes and file name, or None if none
/// was picked.
pub fn pick_file(
    prompt: &'static str,
    cx: &mut App,
) -> impl Future<Output = Option<(Vec<u8>, String)>> + use<> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    async move {
        let path = paths.await.ok()?.ok()??.into_iter().next()?;
        let bytes = std::fs::read(&path)
            .inspect_err(|err| tracing::warn!("couldn't read {}: {err}", path.display()))
            .ok()?;
        let name = path.file_name()?.to_str()?.to_owned();
        Some((bytes, name))
    }
}

/// Asks for an image file; resolves to it as a data URI, with the file's
/// name, or None if none was picked.
pub fn pick_image(cx: &mut App) -> impl Future<Output = Option<(String, String)>> + use<> {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Choose an image".into()),
    });
    async move {
        let path = paths.await.ok()?.ok()??.into_iter().next()?;
        let bytes = std::fs::read(&path)
            .inspect_err(|err| tracing::warn!("couldn't read {}: {err}", path.display()))
            .ok()?;
        let mime = match path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_lowercase)
        {
            Some(ext) if ext == "gif" => "image/gif",
            Some(ext) if ext == "jpg" || ext == "jpeg" => "image/jpeg",
            Some(ext) if ext == "webp" => "image/webp",
            _ => "image/png",
        };
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("image")
            .to_owned();
        Some((crabcord_api::cdn::data_uri(mime, &bytes), name))
    }
}

#[cfg(test)]
mod tests {
    use super::format_count;

    #[test]
    fn groups_thousands() {
        assert_eq!(format_count(7), "7");
        assert_eq!(format_count(1234), "1,234");
        assert_eq!(format_count(1234567), "1,234,567");
    }
}

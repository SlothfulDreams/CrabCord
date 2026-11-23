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
pub(crate) mod image_cache;
mod links;
mod login;
mod markdown;
mod media;
mod members;
mod menus;
mod panel;
mod profile;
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

pub use app::{closing_main_window, open_main_window};

/// A tooltip builder for `.tooltip()`, naming an icon-only button.
pub fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| component::tooltip::Tooltip::new(text).build(window, cx)
}

/// The tag after a bot's name ("APP") or Discord's own account
/// ("OFFICIAL").
fn author_tag(user: &crabcord_api::models::User) -> Option<Div> {
    let (label, bg) = if user.system {
        ("OFFICIAL", crate::theme::hex(0x5865f2))
    } else if user.bot {
        ("APP", palette().accent)
    } else {
        return None;
    };
    Some(
        div()
            .px_1()
            .rounded_sm()
            .bg(bg)
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(white())
            .child(label),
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

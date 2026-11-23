//! Files queued in the composer before sending, and the image viewer.

use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::palette;
use crate::ui::image_cache::with_image_cache;

/// Discord's per-file limit without Nitro.
pub const FREE_UPLOAD_LIMIT: u64 = 10 * 1024 * 1024;

#[derive(Clone)]
pub struct Upload {
    pub name: String,
    pub data: Vec<u8>,
    pub spoiler: bool,
    /// Alt text, sent with pictures.
    pub description: String,
}

impl Upload {
    pub fn from_path(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            name: path
                .file_name()
                .map_or_else(|| "file".to_owned(), |n| n.to_string_lossy().into_owned()),
            data: std::fs::read(path)?,
            spoiler: false,
            description: String::new(),
        })
    }

    pub fn from_clipboard_image(image: &Image) -> Self {
        let extension = match image.format {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Webp => "webp",
            ImageFormat::Gif => "gif",
            ImageFormat::Svg => "svg",
            ImageFormat::Bmp => "bmp",
            ImageFormat::Tiff => "tiff",
            _ => "png",
        };
        Self {
            name: format!("image.{extension}"),
            data: image.bytes.clone(),
            spoiler: false,
            description: String::new(),
        }
    }
}

pub fn upload_chip(
    index: usize,
    upload: &Upload,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_toggle_spoiler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_describe: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let palette = palette();
    let lowercase_name = upload.name.to_lowercase();
    let is_image = ["png", "jpg", "jpeg", "gif", "webp"]
        .iter()
        .any(|ext| lowercase_name.ends_with(ext));
    div()
        .w(px(180.))
        .p_2()
        .rounded_md()
        .bg(palette.sidebar)
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .h(px(64.))
                .rounded_sm()
                .bg(palette.rail)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(if is_image {
                        IconName::Image
                    } else {
                        IconName::File
                    })
                    .size_8()
                    .text_color(palette.text_faint),
                ),
        )
        .child(div().text_xs().truncate().child(upload.name.clone()))
        .child(
            div()
                .flex()
                .justify_between()
                .text_xs()
                .child(
                    div()
                        .id(ElementId::Name(format!("upload-spoiler-{index}").into()))
                        .cursor_pointer()
                        .text_color(if upload.spoiler {
                            palette.accent
                        } else {
                            palette.text_faint
                        })
                        .hover(|s| s.text_color(palette.text))
                        .child(if upload.spoiler {
                            "Spoiler ✓"
                        } else {
                            "Spoiler"
                        })
                        .on_click(on_toggle_spoiler),
                )
                .when(is_image, |s| {
                    s.child(
                        div()
                            .id(ElementId::Name(format!("upload-alt-{index}").into()))
                            .cursor_pointer()
                            .text_color(if upload.description.is_empty() {
                                palette.text_faint
                            } else {
                                palette.accent
                            })
                            .hover(|s| s.text_color(palette.text))
                            .child(if upload.description.is_empty() {
                                "Alt"
                            } else {
                                "Alt ✓"
                            })
                            .on_click(on_describe),
                    )
                })
                .child(
                    div()
                        .id(ElementId::Name(format!("upload-remove-{index}").into()))
                        .cursor_pointer()
                        .text_color(palette.danger)
                        .child(Icon::new(IconName::Trash).size_4())
                        .on_click(on_remove),
                ),
        )
}

/// Shows an image at up to the window's size, with a link to the original.
pub fn open_image_viewer(
    url: String,
    original: String,
    width: u32,
    height: u32,
    window: &mut Window,
    cx: &mut App,
) {
    let viewport = window.viewport_size();
    let max_w = (f32::from(viewport.width) * 0.8) as u32;
    let max_h = (f32::from(viewport.height) * 0.75) as u32;
    let (w, h) = crate::ui::chat::fit(width, height, max_w, max_h);
    window.open_dialog(cx, move |dialog, _, cx| {
        let original = original.clone();
        // Dialogs render outside the window's image cache scope.
        dialog
            .w(px(w as f32 + 32.))
            .close_button(true)
            .child(with_image_cache(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        img(url.clone())
                            .w(px(w as f32))
                            .h(px(h as f32))
                            .object_fit(ObjectFit::Contain),
                    )
                    .child(
                        div()
                            .id("open-original")
                            .text_sm()
                            .text_color(palette().link)
                            .cursor_pointer()
                            .child("Open original")
                            .on_click(move |_, _, cx| cx.open_url(&original)),
                    ),
                cx,
            ))
    });
}

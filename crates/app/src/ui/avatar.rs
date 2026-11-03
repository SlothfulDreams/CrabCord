use crabcord_api::models::Status;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::{Palette, palette};

pub fn status_color(palette: &Palette, status: Status) -> Hsla {
    match status {
        Status::Online => palette.online,
        Status::Idle => palette.idle,
        Status::Dnd => palette.dnd,
        _ => palette.offline,
    }
}

/// A round avatar image, optionally with a presence dot, on the sidebar
/// background.
pub fn avatar(url: impl Into<SharedString>, size: Pixels, status: Option<Status>) -> Div {
    avatar_on(url, size, status, palette().sidebar)
}

/// Like [`avatar`], with the presence dot's cutout ring in `background`.
pub fn avatar_on(
    url: impl Into<SharedString>,
    size: Pixels,
    status: Option<Status>,
    background: Hsla,
) -> Div {
    let palette = palette();
    let url: SharedString = url.into();
    let dot = size * 0.32;
    div()
        .relative()
        .flex_none()
        .size(size)
        .child(
            super::media::media(url)
                .size(size)
                .rounded_full()
                .bg(palette.input)
                .object_fit(ObjectFit::Cover),
        )
        .when_some(status, |this, status| {
            this.child(
                div()
                    .absolute()
                    .right(-px(2.))
                    .bottom(-px(2.))
                    .size(dot + px(4.))
                    .rounded_full()
                    .bg(background)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(dot)
                            .rounded_full()
                            .bg(status_color(palette, status)),
                    ),
            )
        })
}

use crabcord_api::models::{AvatarDecorationData, Status};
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
    decorated_avatar(url, size, status, background, None)
}

/// Like [`avatar_on`], with the user's avatar decoration around it: a fifth
/// larger than the avatar, centred on it, under the presence dot.
pub fn decorated_avatar(
    url: impl Into<SharedString>,
    size: Pixels,
    status: Option<Status>,
    background: Hsla,
    decoration: Option<&AvatarDecorationData>,
) -> Div {
    let palette = palette();
    let decoration = decoration.map(|d| {
        let pixels = (f32::from(size) * 1.2 * 2.0).round() as u32;
        super::media::media(crabcord_api::cdn::avatar_decoration(&d.asset, pixels))
            .absolute()
            .top(-size * 0.1)
            .left(-size * 0.1)
            .size(size * 1.2)
    });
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
        .children(decoration)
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

//! A call's video in a window of its own, to keep watching a stream or
//! someone's camera while doing something else in the main window.

use std::sync::Arc;

use crabcord_api::Snowflake;
use gpui_kit::component::TitleBar;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::Session;
use crate::theme::palette;

/// Which video the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// `owner`'s stream: one you watch, or your own while you're live.
    Stream(Snowflake),
    /// Someone's camera, yours included.
    Camera(Snowflake),
}

pub struct VideoPopout {
    session: Entity<Session>,
    shown: Shown,
    _session: Subscription,
}

/// Opens `shown` in its own window.
pub fn open(session: Entity<Session>, shown: Shown, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(960.), px(572.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(320.), px(212.))),
        app_id: Some("io.github.slothfuldreams.crabcord".into()),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    let opened = open_window(options, cx, |_, cx| {
        cx.new(|cx| VideoPopout {
            _session: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            shown,
        })
    });
    if let Err(err) = opened {
        tracing::warn!("couldn't open the video window: {err:#}");
    }
}

impl VideoPopout {
    /// The title, and the newest frame if there's video.
    fn showing(&self, cx: &App) -> (String, Option<Arc<RenderImage>>) {
        let session = self.session.read(cx);
        let store = &session.store;
        let guild = session.voice.as_ref().and_then(|c| c.guild_id);
        match self.shown {
            Shown::Stream(owner) => {
                let mine = owner == store.my_id();
                let stream = if mine {
                    session.streaming.as_ref()
                } else {
                    session.watching.iter().find(|s| s.owner == owner)
                };
                match stream {
                    Some(stream) if mine => ("Your stream".into(), stream.frame.clone()),
                    Some(stream) => (
                        format!("{}'s stream", store.display_name(guild, owner)),
                        stream.frame.clone(),
                    ),
                    None => ("Stream ended".into(), None),
                }
            }
            Shown::Camera(user) => (
                store.display_name(guild, user),
                session
                    .voice
                    .as_ref()
                    .and_then(|call| call.videos.get(&user).cloned()),
            ),
        }
    }
}

impl Render for VideoPopout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let (title, frame) = self.showing(cx);
        window.set_window_title(&title);
        let ended = match self.shown {
            Shown::Stream(_) => "The stream has ended.",
            Shown::Camera(_) => "Their camera is off.",
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(black())
            .text_color(palette.text)
            .child(
                TitleBar::new().h(px(32.)).child(
                    div()
                        .flex_1()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(title),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match frame {
                        Some(frame) => img(frame)
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element(),
                        None => div()
                            .text_sm()
                            .text_color(white().opacity(0.6))
                            .child(ended)
                            .into_any_element(),
                    }),
            )
    }
}

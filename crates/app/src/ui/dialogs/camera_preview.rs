//! Discord's camera preview ("Always preview video"): your picture before
//! anyone else sees it, with Turn On Camera and Cancel.

use std::sync::Arc;

use crabcord_voice::VideoSource;
use crabcord_voice::capture::Capture;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, to_render_image};
use crate::settings::AppSettings;
use crate::theme::palette;

/// Frames queued between the camera and the dialog; older ones are dropped.
const QUEUE: usize = 2;

/// Turns the camera on, through the preview first when "Always preview
/// video" is on. Screens skip it, as in Discord.
pub fn turn_on(session: Entity<Session>, source: VideoSource, window: &mut Window, cx: &mut App) {
    if !matches!(source, VideoSource::Camera(_)) || !AppSettings::get(cx).always_preview_video {
        session.update(cx, |s, cx| s.set_video(Some(source), cx));
        return;
    }
    let view = cx.new(|cx| CameraPreview::new(&session, source.clone(), cx));
    window.open_dialog(cx, move |dialog, _, cx| {
        let (view, session, source) = (view.clone(), session.clone(), source.clone());
        let ready = view.read(cx).error.is_none();
        dialog
            .w(px(480.))
            .title("Camera Preview")
            .child(view.clone())
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("camera-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("camera-turn-on")
                            .primary()
                            .label("Turn On Camera")
                            .disabled(!ready)
                            .on_click(move |_, window, cx| {
                                // The preview lets go of the camera first.
                                view.update(cx, |view, _| view.capture = None);
                                let source = source.clone();
                                session.update(cx, |s, cx| s.set_video(Some(source), cx));
                                window.close_dialog(cx);
                            }),
                    ),
            )
    });
}

struct CameraPreview {
    frame: Option<Arc<RenderImage>>,
    error: Option<String>,
    /// The camera, open only while the preview shows; dropping it stops it.
    capture: Option<Capture>,
    _frames: Task<()>,
}

impl CameraPreview {
    fn new(session: &Entity<Session>, source: VideoSource, cx: &mut Context<Self>) -> Self {
        let control = session.read(cx).voice_settings.control.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(QUEUE);
        let frames = cx.spawn(async move |this, cx| {
            let opened = cx
                .background_executor()
                .spawn(async move {
                    crabcord_voice::capture::start(
                        source,
                        crabcord_voice::VideoQuality::default(),
                        control,
                        tx,
                    )
                })
                .await;
            let opened = this.update(cx, |this, cx| {
                match opened {
                    Ok(capture) => this.capture = Some(capture),
                    Err(err) => this.error = Some(format!("Couldn't open your camera: {err}")),
                }
                cx.notify();
                this.capture.is_some()
            });
            if !matches!(opened, Ok(true)) {
                return;
            }
            while let Some(frame) = rx.recv().await {
                let image = to_render_image(frame.into());
                let shown = this.update(cx, |this, cx| {
                    this.frame = image;
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        });
        Self {
            frame: None,
            error: None,
            capture: None,
            _frames: frames,
        }
    }
}

impl Render for CameraPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let picture: AnyElement = match (&self.frame, &self.error) {
            (Some(frame), _) => img(frame.clone())
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            (None, Some(error)) => div()
                .px_4()
                .text_center()
                .child(error.clone())
                .into_any_element(),
            (None, None) => div().child("Starting your camera…").into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(palette.text_muted)
                    .child("This is what others in the call will see."),
            )
            .child(
                div()
                    .w_full()
                    .h(px(243.))
                    .rounded(px(8.))
                    .overflow_hidden()
                    .bg(black())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(white().opacity(0.6))
                    .child(picture),
            )
    }
}

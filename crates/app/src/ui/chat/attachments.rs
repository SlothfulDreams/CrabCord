//! What's attached to a message: pictures, videos, audio and voice messages,
//! stickers and files.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crabcord_api::Snowflake;
use crabcord_api::models::{Attachment, Message, StickerItem};
use crabcord_voice::clip::ClipPlayer;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{ChatEvent, ChatView};
use crate::session::on_tokio;
use crate::settings::AppSettings;
use crate::theme::palette;
use crate::ui::tip;
use crate::ui::uploads::open_image_viewer;
use crate::ui::voice_message::{ClipView, render_audio_file, render_voice_message};

impl ChatView {
    /// How far a clip has played, and whether it's playing or loading.
    fn clip_view(&self, attachment: Snowflake) -> (ClipView, usize) {
        let state = self.clips.get(&attachment);
        let total = state
            .and_then(|s| s.samples.as_ref())
            .map_or(0, |s| s.len());
        let playing = self.clip.as_ref().filter(|c| c.attachment == attachment);
        let position = playing.map_or(state.map_or(0, |s| s.position), |c| c.player.position());
        let view = ClipView {
            progress: if total == 0 {
                0.0
            } else {
                position as f32 / total as f32
            },
            playing: playing.is_some(),
            loading: state.is_some_and(|s| s.loading),
        };
        (view, total)
    }

    /// A video attachment: playing in place once clicked.
    pub(super) fn video_player(&self, attachment: &Attachment, cx: &Context<Self>) -> AnyElement {
        if let Some(video) = self.videos.get(&attachment.id) {
            let playing = video.read(cx);
            if !playing.is_expanded() {
                return video.clone().into_any_element();
            }
            // It's shown over the whole window; this keeps its place.
            let (width, height) = playing.size();
            return div()
                .w(px(width as f32))
                .h(px(height as f32))
                .rounded_md()
                .bg(black())
                .into_any_element();
        }
        let Some(poster) = video_poster(attachment) else {
            return div().into_any_element();
        };
        let attachment = attachment.clone();
        poster
            .id(ElementId::Name(format!("video-{}", attachment.id).into()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.play_video(&attachment, window, cx);
            }))
            .into_any_element()
    }

    fn play_video(&mut self, attachment: &Attachment, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(w), Some(h)) = (attachment.width, attachment.height) else {
            return;
        };
        let size = fit(w, h, 400, 300);
        let poster = proxied_image(&attachment.proxy_url, size, (w, h));
        let url = attachment.url.clone();
        let length = attachment.size;
        let video = cx.new(|cx| {
            crate::ui::inline_video::InlineVideo::new(url, poster, size, length, window, cx)
        });
        // Going full screen moves it out of its row, and back.
        cx.subscribe(
            &video,
            |this, _, _: &crate::ui::inline_video::Resized, cx| {
                this.invalidate_rows(cx);
                cx.notify();
            },
        )
        .detach();
        // Videos that have played out go back to their posters, rather
        // than each keeping its whole file in memory.
        self.videos.retain(|_, video| !video.read(cx).has_ended());
        self.videos.insert(attachment.id, video);
        self.invalidate_rows(cx);
    }

    /// The video that's playing full screen, laid over the whole window.
    pub(super) fn expanded_video(&self, window: &Window, cx: &App) -> Option<Deferred> {
        let video = self
            .videos
            .values()
            .find(|video| video.read(cx).is_expanded())?;
        let viewport = window.viewport_size();
        Some(
            deferred(
                anchored().position(Point::default()).child(
                    div()
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .child(video.clone()),
                ),
            )
            .with_priority(3),
        )
    }

    /// A player for an audio file attached to a message.
    pub(super) fn audio_player(&self, attachment: Attachment, cx: &Context<Self>) -> AnyElement {
        let (view, total) = self.clip_view(attachment.id);
        let length = (total > 0).then(|| total as f64 / 48_000.0);
        let this = cx.weak_entity();
        let (id, name, size) = (
            attachment.id,
            attachment.filename.clone(),
            format_size(attachment.size),
        );
        render_audio_file(id, &name, &size, length, view, move |_, cx| {
            this.update(cx, |this, cx| this.toggle_clip(&attachment, cx))
                .ok();
        })
        .into_any_element()
    }

    /// A voice message's player, for messages that are one.
    pub(super) fn voice_message(
        &self,
        message: &Message,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if message.flags & Message::FLAG_IS_VOICE_MESSAGE == 0 {
            return None;
        }
        let attachment = message.attachments.first()?.clone();
        let id = attachment.id;
        let (view, _) = self.clip_view(id);
        let this = cx.weak_entity();
        Some(
            render_voice_message(
                id,
                &attachment.waveform_levels(),
                attachment.duration_secs.unwrap_or(0.0),
                view,
                move |_, cx| {
                    this.update(cx, |this, cx| this.toggle_clip(&attachment, cx))
                        .ok();
                },
            )
            .into_any_element(),
        )
    }

    /// Plays or pauses a voice message; playing one stops any other.
    fn toggle_clip(&mut self, attachment: &Attachment, cx: &mut Context<Self>) {
        let id = attachment.id;
        if let Some(playing) = self.clip.take() {
            let position = playing.player.position();
            self.clips.entry(playing.attachment).or_default().position = position;
            if playing.attachment == id {
                self.wanted_clip = None;
                self.invalidate_rows(cx);
                return;
            }
        }
        self.wanted_clip = Some(id);
        let state = self.clips.entry(id).or_default();
        if state.loading {
            return;
        }
        if let Some(samples) = state.samples.clone() {
            let from = state.position;
            self.start_clip(id, samples, from, cx);
            return;
        }
        state.loading = true;
        let url = attachment.url.clone();
        cx.spawn(async move |this, cx| {
            let decoded = on_tokio(async move {
                let bytes = crabcord_api::http::fetch_media(&url).await?;
                let decoding =
                    tokio::task::spawn_blocking(move || crabcord_voice::clip::decode_any(bytes));
                anyhow::Ok(decoding.await??)
            })
            .await;
            this.update(cx, |this, cx| {
                let state = this.clips.entry(id).or_default();
                state.loading = false;
                match decoded {
                    Ok(samples) if this.wanted_clip == Some(id) => {
                        this.start_clip(id, samples.into(), 0, cx);
                    }
                    // You moved on while it downloaded.
                    Ok(_) => this.invalidate_rows(cx),
                    Err(err) => {
                        cx.emit(ChatEvent::Notify(
                            format!("Couldn't play the voice message: {err}").into(),
                        ));
                        this.invalidate_rows(cx);
                    }
                }
            })
            .ok();
        })
        .detach();
        self.invalidate_rows(cx);
    }

    /// Starts playing decoded samples and keeps the progress bar moving.
    fn start_clip(
        &mut self,
        id: Snowflake,
        samples: Arc<[f32]>,
        from: usize,
        cx: &mut Context<Self>,
    ) {
        // Only the clip playing keeps its audio; others decode again.
        for (other, state) in &mut self.clips {
            if *other != id {
                state.samples = None;
            }
        }
        self.clips.entry(id).or_default().samples = Some(samples.clone());
        let settings = AppSettings::get(cx);
        let (output, volume) = (settings.output_device.clone(), settings.output_volume);
        // Restart from the top once a clip has played through.
        let from = if from >= samples.len() { 0 } else { from };
        self._clip_timer = Some(cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { ClipPlayer::start(samples, from, output, volume) })
                .await;
            let started = this.update(cx, |this, cx| match started {
                Ok(player) => {
                    this.clip = Some(PlayingClip {
                        attachment: id,
                        player,
                    });
                    this.invalidate_rows(cx);
                    true
                }
                Err(err) => {
                    cx.emit(ChatEvent::Notify(
                        format!("Couldn't play the voice message: {err}").into(),
                    ));
                    false
                }
            });
            if !started.unwrap_or(false) {
                return;
            }
            loop {
                cx.background_executor().timer(CLIP_TICK).await;
                let more = this.update(cx, |this, cx| {
                    let Some(clip) = this.clip.as_ref().filter(|c| c.attachment == id) else {
                        return false;
                    };
                    if clip.player.finished() {
                        this.clip = None;
                        this.clips.entry(id).or_default().position = 0;
                    }
                    this.invalidate_rows(cx);
                    this.clip.is_some()
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        }));
    }
}

/// A voice message on the speakers.
pub(super) struct PlayingClip {
    attachment: Snowflake,
    player: ClipPlayer,
}

/// A voice message that has been played: its samples once decoded, and
/// where it stopped.
#[derive(Default)]
pub(super) struct ClipState {
    samples: Option<Arc<[f32]>>,
    position: usize,
    loading: bool,
}

/// How often a playing voice message's progress redraws.
const CLIP_TICK: Duration = Duration::from_millis(100);

/// Several pictures in one message share a grid, like Discord's mosaic;
/// everything else is listed on its own.
pub(super) fn render_attachments<'a>(
    attachments: impl Iterator<Item = &'a Attachment> + Clone,
) -> Vec<AnyElement> {
    let is_tile =
        |a: &&Attachment| a.is_image() && !a.is_spoiler() && crate::settings::inline_media();
    let tiles: Vec<&Attachment> = attachments.clone().filter(is_tile).collect();
    if tiles.len() < 2 {
        return attachments.map(render_attachment).collect();
    }
    // Two pictures side by side, three or more in rows of three.
    let columns = if tiles.len() == 2 { 2 } else { 3 };
    let gap = 4;
    let cell = (400 - gap * (columns - 1)) / columns;
    let grid = div()
        .w(px(400.))
        .flex()
        .flex_wrap()
        .gap(px(gap as f32))
        .children(tiles.iter().map(|a| image_tile(a, (cell, cell), true)))
        .into_any_element();
    std::iter::once(grid)
        .chain(attachments.filter(|a| !is_tile(a)).map(render_attachment))
        .collect()
}

/// A clickable picture that opens the image viewer. `cover` crops it to fill
/// `size` (grid cells); otherwise `size` already matches its shape.
pub(crate) fn image_tile(
    attachment: &Attachment,
    (width, height): (u32, u32),
    cover: bool,
) -> AnyElement {
    let palette = palette();
    let original = (
        attachment.width.unwrap_or(width),
        attachment.height.unwrap_or(height),
    );
    let preview = crate::ui::media::media(proxied_image(
        &attachment.proxy_url,
        (width, height),
        original,
    ))
    .w(px(width as f32))
    .h(px(height as f32))
    .rounded_md()
    .bg(palette.input)
    .when(cover, |s| s.object_fit(ObjectFit::Cover));

    let url = attachment.proxy_url.clone();
    let full = attachment.url.clone();
    let full_width = attachment.width.unwrap_or(800);
    let full_height = attachment.height.unwrap_or(600);
    let (menu_url, filename) = (attachment.url.clone(), attachment.filename.clone());
    let alt = attachment.description.clone().filter(|d| !d.is_empty());
    div()
        .id(ElementId::Name(
            format!("attachment-{}", attachment.id).into(),
        ))
        .cursor_pointer()
        .child(preview)
        .on_click(move |_, window, cx| {
            // A search result around the picture would jump otherwise.
            cx.stop_propagation();
            open_image_viewer(
                url.clone(),
                full.clone(),
                full_width,
                full_height,
                window,
                cx,
            );
        })
        .when_some(alt, |s, alt| {
            s.tooltip(move |window, cx| {
                component::tooltip::Tooltip::new(alt.clone()).build(window, cx)
            })
        })
        .context_menu(move |menu, _, _| crate::ui::media::image_menu(menu, &menu_url, &filename))
        .into_any_element()
}

/// A video's poster frame (rendered by Discord's media proxy) with a play
/// button, sized for chat; None if its size isn't known.
pub(super) fn video_poster(attachment: &Attachment) -> Option<Div> {
    if !attachment.is_video() || attachment.is_spoiler() {
        return None;
    }
    let (w, h) = (attachment.width?, attachment.height?);
    let (width, height) = fit(w, h, 400, 300);
    Some(
        div()
            .relative()
            .w(px(width as f32))
            .h(px(height as f32))
            .rounded_md()
            .overflow_hidden()
            .bg(palette().input)
            .cursor_pointer()
            .child(
                img(proxied_image(
                    &attachment.proxy_url,
                    (width, height),
                    (w, h),
                ))
                .size_full()
                .rounded_md(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(48.))
                            .rounded_full()
                            .bg(black().opacity(0.6))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(white())
                            .child(Icon::new(IconName::Play).size_6()),
                    ),
            ),
    )
}

/// Images show inline and open the viewer on click; everything else is a
/// file card.
fn render_attachment(attachment: &Attachment) -> AnyElement {
    let palette = palette();
    let inline = crate::settings::inline_media();
    if inline && attachment.is_image() && !attachment.is_spoiler() {
        let size = fit(
            attachment.width.unwrap_or(400),
            attachment.height.unwrap_or(300),
            400,
            300,
        );
        return image_tile(attachment, size, false);
    }
    let url = attachment.url.clone();
    let id = ElementId::Name(format!("attachment-{}", attachment.id).into());
    if let Some(poster) = video_poster(attachment).filter(|_| inline) {
        return poster
            .id(id)
            .tooltip(tip("Open video"))
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element();
    }
    div()
        .id(id)
        .max_w(px(420.))
        .p_3()
        .rounded_md()
        .bg(palette.sidebar)
        .border_1()
        .border_color(palette.divider)
        .flex()
        .items_center()
        .gap_3()
        .cursor_pointer()
        .child(
            Icon::new(IconName::File)
                .size_8()
                .text_color(palette.text_muted),
        )
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_color(palette.link)
                        .truncate()
                        .child(attachment.filename.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_faint)
                        .child(format_size(attachment.size)),
                ),
        )
        .on_click(move |_, _, cx| cx.open_url(&url))
        .into_any_element()
}

/// Stickers render as images; Lottie stickers (vector animations) are
/// drawn on the CPU at the window's scale, then played like a GIF.
pub(super) fn render_sticker(sticker: &StickerItem) -> AnyElement {
    if sticker.format_type == StickerItem::FORMAT_LOTTIE {
        let scaled_size = (STICKER_SIZE * IMAGE_SCALE.load(Ordering::Relaxed)) as u16;
        return crate::ui::media::lottie(sticker.url(STICKER_SIZE), scaled_size)
            .size(px(STICKER_SIZE as f32))
            .into_any_element();
    }
    crate::ui::media::media(sticker.url(320))
        .size(px(160.))
        .into_any_element()
}

/// Stickers are drawn this many points square.
const STICKER_SIZE: u32 = 160;

/// Scales `(w, h)` down to fit within `(max_w, max_h)`.
pub fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let scale = (max_w as f32 / w.max(1) as f32)
        .min(max_h as f32 / h.max(1) as f32)
        .min(1.0);
    (
        ((w as f32) * scale).max(1.0) as u32,
        ((h as f32) * scale).max(1.0) as u32,
    )
}

/// The window's scale factor, rounded up, which proxied images are fetched
/// at so they're sharp without decoding more pixels than the screen shows.
static IMAGE_SCALE: AtomicU32 = AtomicU32::new(2);

pub fn set_image_scale(scale: f32) {
    IMAGE_SCALE.store(scale.ceil().clamp(1., 4.) as u32, Ordering::Relaxed);
}

/// The media proxy URL for an image shown at `(w, h)` logical pixels, in
/// device pixels but never more than the original.
pub fn proxied_image(
    proxy_url: &str,
    (w, h): (u32, u32),
    (original_w, original_h): (u32, u32),
) -> String {
    let scale = IMAGE_SCALE.load(Ordering::Relaxed);
    let (w, h) = fit(w * scale, h * scale, original_w, original_h);
    crabcord_api::cdn::resized(proxy_url, w, h)
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.2} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::{fit, format_size};

    #[test]
    fn fits_media() {
        assert_eq!(fit(800, 600, 400, 300), (400, 300));
        assert_eq!(fit(100, 50, 400, 300), (100, 50));
        assert_eq!(fit(1000, 100, 400, 300), (400, 40));
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(12), "12 B");
        assert_eq!(format_size(2048), "2.00 KB");
    }
}

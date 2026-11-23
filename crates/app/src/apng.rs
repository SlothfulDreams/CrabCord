//! Animated PNGs (profile effects), decoded into frames GPUI plays like a
//! GIF. GPUI itself shows only a PNG's first frame.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use gpui_kit::{App, Asset, Global, ImageCacheError, RenderImage, Window};
use image::AnimationDecoder as _;
use image::codecs::png::PngDecoder;

/// Frames per second kept; the rest are dropped to save memory, since
/// profile effects are large.
const MAX_FPS: u32 = 12;
/// Animations kept decoded at once, and how long one goes undrawn before
/// it can be freed. A profile effect is a few of them.
const KEEP: usize = 6;
const IDLE: Duration = Duration::from_secs(10);

/// An animated PNG's URL, the pixel size to draw it at, and how long it
/// rests (shows nothing) between plays, in milliseconds.
pub type Source = (String, (u32, u32), u32);

pub struct AnimatedPng;

#[derive(Default)]
struct Drawn(HashMap<Source, Instant>);

impl Global for Drawn {}

/// The animation's frames, loading them if needed; ones not drawn lately
/// are freed once more than [`KEEP`] are held.
pub fn use_apng(
    source: &Source,
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
    let image = window.use_asset::<AnimatedPng>(source, cx);
    let now = Instant::now();
    let drawn = &mut cx.default_global::<Drawn>().0;
    match drawn.get_mut(source) {
        Some(at) => *at = now,
        None => {
            drawn.insert(source.clone(), now);
        }
    }
    if drawn.len() > KEEP {
        let idle: Vec<_> = drawn
            .iter()
            .filter(|(_, at)| now.duration_since(**at) > IDLE)
            .map(|(source, _)| source.clone())
            .collect();
        for source in idle {
            cx.default_global::<Drawn>().0.remove(&source);
            if let Some(Ok(frames)) = cx.fetch_asset::<AnimatedPng>(&source) {
                cx.drop_image(frames, Some(window));
            }
            cx.remove_asset::<AnimatedPng>(&source);
        }
    }
    image
}

impl Asset for AnimatedPng {
    type Source = Source;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        (url, size, rest): Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let decoded = crate::session::on_tokio(async move {
            let bytes = crabcord_api::http::fetch_media(&url).await?;
            tokio::task::spawn_blocking(move || decode(&bytes, size, rest)).await?
        });
        async move {
            decoded
                .await
                .map(Arc::new)
                .map_err(|err| ImageCacheError::Other(Arc::new(err)))
        }
    }
}

/// Decodes an animated (or still) PNG into BGRA frames of `size`, at no
/// more than [`MAX_FPS`], then a blank frame for `rest` milliseconds.
pub fn decode(bytes: &[u8], (width, height): (u32, u32), rest: u32) -> anyhow::Result<RenderImage> {
    anyhow::ensure!(width > 0 && height > 0, "empty size");
    let decoder = PngDecoder::new(Cursor::new(bytes))?;
    let frames: Vec<image::Frame> = if decoder.is_apng()? {
        decoder.apng()?.into_frames().collect::<Result<_, _>>()?
    } else {
        let still = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
        vec![image::Frame::new(still)]
    };
    let slot = Duration::from_millis(u64::from(1000 / MAX_FPS));
    let mut kept = Vec::new();
    // Frames are merged until each lasts at least a slot; the latest
    // picture is shown for the whole time.
    let mut shown = Duration::ZERO;
    let mut unfinished = None;
    for frame in frames {
        shown += Duration::from(frame.delay());
        let picture = frame.into_buffer();
        if shown >= slot {
            kept.push(finish(&picture, (width, height), shown)?);
            shown = Duration::ZERO;
            unfinished = None;
        } else {
            unfinished = Some(picture);
        }
    }
    if let Some(picture) = unfinished {
        kept.push(finish(&picture, (width, height), shown.max(slot))?);
    }
    anyhow::ensure!(!kept.is_empty(), "no frames");
    if rest > 0 {
        kept.push(image::Frame::from_parts(
            image::RgbaImage::new(width, height),
            0,
            0,
            image::Delay::from_numer_denom_ms(rest, 1),
        ));
    }
    Ok(RenderImage::new(kept))
}

fn finish(
    picture: &image::RgbaImage,
    (width, height): (u32, u32),
    shown: Duration,
) -> anyhow::Result<image::Frame> {
    let mut scaled = image::imageops::resize(
        picture,
        width,
        height,
        image::imageops::FilterType::Triangle,
    );
    // GPUI's images are BGRA.
    for pixel in scaled.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let ms = u32::try_from(shown.as_millis()).context("frame too long")?;
    Ok(image::Frame::from_parts(
        scaled,
        0,
        0,
        image::Delay::from_numer_denom_ms(ms, 1),
    ))
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decodes_a_still_png_as_one_frame() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 2, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encodes");
        let frames = decode(&png, (8, 4), 0).expect("decodes");
        assert_eq!(frames.frame_count(), 1);
        // A rest between plays is a blank frame at the end.
        assert_eq!(decode(&png, (8, 4), 500).expect("decodes").frame_count(), 2);
        assert_eq!(frames.size(0).width.0, 8);
    }
}

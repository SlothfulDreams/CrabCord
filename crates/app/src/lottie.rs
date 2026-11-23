//! Lottie stickers: JSON animations drawn on the CPU (Velato's model,
//! Vello CPU's rasterizer) into frames GPUI plays like a GIF.

use std::collections::HashMap;
use std::str::FromStr as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use gpui_kit::{App, Asset, Global, ImageCacheError, RenderImage, Window};
use velato::{Composition, RenderSink, Renderer, model};
use vello_cpu::kurbo::{Affine, BezPath, Shape};
use vello_cpu::peniko::{BlendMode, Brush, ImageAlphaType};
use vello_cpu::{PaintType, Pixmap, RenderContext, Resources};

/// Frames per second stickers are drawn at; Discord's run at 60.
const MAX_FPS: f64 = 30.0;

/// Path flattening accuracy, in pixels.
const TOLERANCE: f64 = 0.1;

/// Lottie stickers kept drawn at once. Each is tens of megabytes of
/// frames, and GPUI keeps an asset until it's removed.
const KEEP: usize = 8;

/// How long a sticker goes undrawn before it can be freed. Stickers on
/// screen redraw with every frame of their animation.
const IDLE: Duration = Duration::from_secs(10);

/// A Lottie sticker at a size in pixels, as an animated image.
pub struct LottieSticker;

/// When each loaded sticker was last drawn.
#[derive(Default)]
struct Drawn(HashMap<(String, u16), Instant>);

impl Global for Drawn {}

/// The sticker's frames, loading them if needed. Once more than [`KEEP`]
/// are held, those not drawn for [`IDLE`] are freed.
pub fn use_sticker(
    source: &(String, u16),
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
    let image = window.use_asset::<LottieSticker>(source, cx);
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
            if let Some(Ok(frames)) = cx.fetch_asset::<LottieSticker>(&source) {
                cx.drop_image(frames, Some(window));
            }
            cx.remove_asset::<LottieSticker>(&source);
        }
    }
    image
}

impl Asset for LottieSticker {
    /// The JSON's URL and the side length to draw at.
    type Source = (String, u16);
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        (url, size): Self::Source,
        _: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let rendered = crate::session::on_tokio(async move {
            let bytes = crabcord_api::http::fetch_media(&url).await?;
            tokio::task::spawn_blocking(move || render(&bytes, size)).await?
        });
        async move {
            rendered
                .await
                .map(Arc::new)
                .map_err(|err| ImageCacheError::Other(Arc::new(err)))
        }
    }
}

/// Draws every frame of the animation in `json` into a `size`×`size` image.
pub fn render(json: &[u8], size: u16) -> anyhow::Result<RenderImage> {
    let composition = Composition::from_str(std::str::from_utf8(json)?)?;
    let (width, height) = (composition.width as f64, composition.height as f64);
    anyhow::ensure!(width > 0.0 && height > 0.0 && size > 0, "empty animation");
    // Fit the animation in the square, centred.
    let scale = f64::from(size) / width.max(height);
    let transform = Affine::translate((
        (f64::from(size) - width * scale) / 2.0,
        (f64::from(size) - height * scale) / 2.0,
    )) * Affine::scale(scale);
    let fps = composition.frame_rate.max(1.0);
    let step = (fps / MAX_FPS).ceil().max(1.0);
    let delay_ms = (1000.0 * step / fps).round() as u32;

    let mut renderer = Renderer::new();
    let mut resources = Resources::new();
    let mut sink = CpuSink {
        context: RenderContext::new(size, size),
    };
    let mut frames = Vec::new();
    let mut frame = composition.frames.start;
    while frame < composition.frames.end {
        sink.context.reset();
        renderer.append(&composition, frame, transform, 1.0, &mut sink);
        sink.context.flush();
        let mut pixmap = Pixmap::new(size, size);
        sink.context.render(&mut pixmap, &mut resources);
        let mut bgra = pixmap.take_rgba8(ImageAlphaType::Alpha);
        // GPUI's images are BGRA.
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let buffer = image::RgbaImage::from_raw(u32::from(size), u32::from(size), bgra)
            .context("frame size mismatch")?;
        let delay = image::Delay::from_numer_denom_ms(delay_ms, 1);
        frames.push(image::Frame::from_parts(buffer, 0, 0, delay));
        frame += step;
    }
    Ok(RenderImage::new(frames))
}

/// Velato's drawing calls, made on a Vello CPU context.
struct CpuSink {
    context: RenderContext,
}

fn to_path(shape: &impl Shape) -> BezPath {
    shape.path_elements(TOLERANCE).collect()
}

impl RenderSink for CpuSink {
    fn push_layer(
        &mut self,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        shape: &impl Shape,
    ) {
        self.context.set_transform(transform);
        self.context.push_layer(
            Some(&to_path(shape)),
            Some(blend.into()),
            Some(alpha),
            None,
            None,
        );
    }

    fn push_clip_layer(&mut self, transform: Affine, shape: &impl Shape) {
        self.context.set_transform(transform);
        self.context.push_clip_layer(&to_path(shape));
    }

    fn pop_layer(&mut self) {
        self.context.pop_layer();
    }

    fn draw(
        &mut self,
        stroke: Option<&model::fixed::Stroke>,
        transform: Affine,
        brush: &model::fixed::Brush,
        shape: &impl Shape,
    ) {
        let paint: PaintType = match brush {
            Brush::Solid(color) => PaintType::Solid(*color),
            Brush::Gradient(gradient) => PaintType::Gradient(gradient.clone()),
            // Stickers don't embed images.
            Brush::Image(_) => return,
        };
        self.context.set_transform(transform);
        self.context.set_paint(paint);
        let path = to_path(shape);
        match stroke {
            Some(stroke) => {
                self.context.set_stroke(stroke.clone());
                self.context.stroke_path(&path);
            }
            None => self.context.fill_path(&path),
        }
    }

    fn draw_image(&mut self, _: &model::ImageAsset, _: Affine, _: f64) {}
}

#[cfg(test)]
mod tests {
    /// One 10×10 red square on a 20×20 canvas, for two frames.
    const SQUARE: &str = r#"{"v":"5.6.2","fr":30,"ip":0,"op":2,"w":20,"h":20,"layers":[
        {"ty":4,"ind":1,"ip":0,"op":2,"st":0,"ks":{
            "o":{"a":0,"k":100},"r":{"a":0,"k":0},"p":{"a":0,"k":[0,0,0]},
            "a":{"a":0,"k":[0,0,0]},"s":{"a":0,"k":[100,100,100]}
        },"shapes":[
            {"ty":"rc","p":{"a":0,"k":[10,10]},"s":{"a":0,"k":[10,10]},"r":{"a":0,"k":0}},
            {"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}}
        ]}
    ]}"#;

    #[test]
    fn renders_each_frame_at_the_requested_size() {
        let image = super::render(SQUARE.as_bytes(), 20).unwrap();
        // The centre is red (BGRA), the corner empty.
        let frame = image.as_bytes(0).unwrap();
        let pixel = |x: usize, y: usize| &frame[(y * 20 + x) * 4..][..4];
        assert_eq!(
            (image.frame_count(), pixel(10, 10), pixel(0, 0)),
            (2, &[0, 0, 255, 255][..], &[0, 0, 0, 0][..])
        );
    }
}

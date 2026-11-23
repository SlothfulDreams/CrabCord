//! Images that may be animated (GIFs, animated emoji and stickers,
//! avatars), drawn a frame at a time.
//!
//! GPUI's `img` only animates with an element ID, and then asks for a
//! redraw on every display refresh. A redraw marks every view up to the
//! window dirty, so one animated emoji redrew the whole chat 60 to 144
//! times a second, even though GIF frames change every 40 to 100 ms.
//! [`Media`] draws the frame due now and asks for the next redraw only when
//! the following frame is due, at most [`MAX_FPS`] times a second, and not
//! while the window is in the background. Still images are drawn once.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::image_cache::SharedImageCache;

/// The most frames per second an animation is redrawn at.
const MAX_FPS: u32 = 15;

/// GIF frames shorter than this play at [`SLOW_FRAME`] instead, as
/// browsers do: such delays are usually unset rather than meant.
const SHORTEST_FRAME: Duration = Duration::from_millis(20);
const SLOW_FRAME: Duration = Duration::from_millis(100);

/// Every animation's clock, so copies of one image play in step.
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

thread_local! {
    /// When each view's next animation redraw is due, so many animated
    /// images in one view share one timer.
    static DUE: RefCell<HashMap<EntityId, Instant>> = RefCell::new(HashMap::new());
}

/// Where a [`Media`] gets its picture.
#[derive(Clone)]
enum Source {
    /// An image fetched through the shared image cache.
    Uri(SharedUri),
    /// A Lottie sticker's URL and the pixel size to draw it at.
    Lottie((String, u16)),
    /// An animated PNG's URL and the pixel size to draw it at.
    Apng(crate::apng::Source),
}

/// A possibly animated image, styled like a `div`: give it a size, and
/// rounding and a background as needed.
pub struct Media {
    div: Div,
    source: Source,
    fit: ObjectFit,
    /// Filled in while loading only, so a broken image leaves no box.
    placeholder: Option<Hsla>,
}

/// An image from `url`, animated if it is.
pub fn media(url: impl Into<SharedUri>) -> Media {
    Media {
        div: div(),
        source: Source::Uri(url.into()),
        fit: ObjectFit::Contain,
        placeholder: None,
    }
}

/// A Lottie sticker from `url`, drawn `size` pixels square.
pub fn lottie(url: String, size: u16) -> Media {
    Media {
        div: div(),
        source: Source::Lottie((url, size)),
        fit: ObjectFit::Contain,
        placeholder: None,
    }
}

/// An animated PNG from `url`, decoded at `size` pixels, resting `rest`
/// milliseconds between plays.
pub fn apng(url: String, size: (u32, u32), rest: u32) -> Media {
    Media {
        div: div(),
        source: Source::Apng((url, size, rest)),
        fit: ObjectFit::Fill,
        placeholder: None,
    }
}

impl Media {
    pub fn object_fit(mut self, fit: ObjectFit) -> Self {
        self.fit = fit;
        self
    }

    pub fn placeholder(mut self, color: Hsla) -> Self {
        self.placeholder = Some(color);
        self
    }
}

impl Styled for Media {
    fn style(&mut self) -> &mut StyleRefinement {
        self.div.style()
    }
}

impl IntoElement for Media {
    type Element = Div;

    fn into_element(mut self) -> Self::Element {
        let mut style = Style::default();
        style.refine(self.div.style());
        let radii = style.corner_radii;
        let looks = Looks {
            fit: self.fit,
            radii,
            placeholder: self.placeholder,
        };
        let source = self.source;
        self.div.child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, cx| paint(&source, &looks, bounds, window, cx),
            )
            .size_full(),
        )
    }
}

/// How a [`Media`] draws its picture.
struct Looks {
    fit: ObjectFit,
    radii: Corners<AbsoluteLength>,
    placeholder: Option<Hsla>,
}

fn paint(
    source: &Source,
    looks: &Looks,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let radii = looks.radii.to_pixels(window.rem_size());
    // Both notify the view drawing this once a load finishes.
    let image = match source {
        Source::Uri(uri) => {
            let Some(cache) = cx.try_global::<SharedImageCache>().map(|c| c.0.clone()) else {
                return;
            };
            let resource = Resource::Uri(uri.clone());
            cache.update(cx, |cache, cx| cache.load(&resource, window, cx))
        }
        Source::Lottie(sticker) => crate::lottie::use_sticker(sticker, window, cx),
        Source::Apng(source) => crate::apng::use_apng(source, window, cx),
    };
    let image = match image {
        Some(Ok(image)) => image,
        None => {
            if let Some(color) = looks.placeholder {
                window.paint_quad(fill(bounds, color).corner_radii(radii));
            }
            return;
        }
        Some(Err(_)) => return,
    };
    if image.frame_count() == 0 {
        return;
    }
    let (frame, next) = frame_at(&image, EPOCH.elapsed());
    let image_bounds = looks.fit.get_bounds(bounds, image.size(frame));
    if let Err(err) = window.paint_image(bounds, image_bounds, radii, image, frame, false) {
        tracing::debug!("couldn't draw an image: {err}");
    }
    if let Some(next) = next
        && window.is_window_active()
    {
        redraw_after(window.current_view(), next, cx);
    }
}

/// How long a frame shows, with unset delays played slowly.
fn frame_length(image: &RenderImage, frame: usize) -> Duration {
    let delay = Duration::from(image.delay(frame));
    if delay < SHORTEST_FRAME {
        SLOW_FRAME
    } else {
        delay
    }
}

/// The frame to show `elapsed` into the animation, and how long until the
/// next one; None for still images.
fn frame_at(image: &RenderImage, elapsed: Duration) -> (usize, Option<Duration>) {
    let frames = image.frame_count();
    if frames <= 1 {
        return (0, None);
    }
    // Lengths are worked out twice rather than collected, as this runs for
    // every animated image on every redraw.
    let total: Duration = (0..frames).map(|f| frame_length(image, f)).sum();
    let mut into = Duration::from_nanos((elapsed.as_nanos() % total.as_nanos().max(1)) as u64);
    for frame in 0..frames {
        let length = frame_length(image, frame);
        if into < length {
            return (frame, Some(length - into));
        }
        into -= length;
    }
    (0, Some(Duration::ZERO))
}

/// Redraws `view` in `wait`, or sooner if another image there is due first.
/// Never more than [`MAX_FPS`] times a second.
fn redraw_after(view: EntityId, wait: Duration, cx: &mut App) {
    let wait = wait.max(Duration::from_secs(1) / MAX_FPS);
    let at = Instant::now() + wait;
    let sooner = DUE.with_borrow_mut(|due| {
        if due.get(&view).is_some_and(|&due| due <= at) {
            return false;
        }
        due.insert(view, at);
        true
    });
    if !sooner {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        let current = DUE.with_borrow_mut(|due| {
            let current = due.get(&view) == Some(&at);
            if current {
                due.remove(&view);
            }
            current
        });
        // A sooner redraw replaced this one; it will schedule the next.
        if current {
            cx.update(|cx| cx.notify(view));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::RenderImage;

    use super::frame_at;

    /// A three-frame animation lasting 50, 100 and 10 (played as 100) ms.
    fn animation() -> RenderImage {
        let frame = |ms| {
            image::Frame::from_parts(
                image::RgbaImage::new(1, 1),
                0,
                0,
                image::Delay::from_numer_denom_ms(ms, 1),
            )
        };
        RenderImage::new(vec![frame(50), frame(100), frame(10)])
    }

    #[test]
    fn frames_follow_the_clock_and_loop() {
        let image = animation();
        let at = |ms| frame_at(&image, Duration::from_millis(ms));
        assert_eq!(
            [at(0), at(60), at(200), at(260)],
            [
                (0, Some(Duration::from_millis(50))),
                (1, Some(Duration::from_millis(90))),
                (2, Some(Duration::from_millis(50))),
                (0, Some(Duration::from_millis(40))),
            ]
        );
    }
}

/// Save, copy and open for a picture at `url`, named `filename`.
pub fn image_menu(
    menu: component::menu::PopupMenu,
    url: &str,
    filename: &str,
) -> component::menu::PopupMenu {
    use gpui_kit::component::menu::PopupMenuItem;
    let (save_url, copy_url, link, open) = (
        url.to_owned(),
        url.to_owned(),
        url.to_owned(),
        url.to_owned(),
    );
    let filename = filename.to_owned();
    menu.item(PopupMenuItem::new("Save Image").on_click(move |_, _, cx| {
        save_image(save_url.clone(), filename.clone(), cx);
    }))
    .item(PopupMenuItem::new("Copy Image").on_click(move |_, _, cx| {
        copy_image(copy_url.clone(), cx);
    }))
    .separator()
    .item(super::menus::copy_item("Copy Link", link))
    .item(PopupMenuItem::new("Open Link").on_click(move |_, _, cx| cx.open_url(&open)))
}

/// Downloads a picture and asks where to keep it.
fn save_image(url: String, filename: String, cx: &mut App) {
    let directory = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
    let chosen = cx.prompt_for_new_path(&directory, Some(&filename));
    cx.spawn(async move |_| {
        let Ok(Ok(Some(path))) = chosen.await else {
            return;
        };
        let fetched =
            crate::session::on_tokio(async move { crabcord_api::http::fetch_media(&url).await })
                .await;
        let saved = fetched
            .map_err(|err| err.to_string())
            .and_then(|bytes| std::fs::write(&path, bytes).map_err(|err| err.to_string()));
        if let Err(err) = saved {
            tracing::warn!("couldn't save the picture: {err}");
        }
    })
    .detach();
}

/// Downloads a picture onto the clipboard.
fn copy_image(url: String, cx: &mut App) {
    cx.spawn(async move |cx| {
        let fetched =
            crate::session::on_tokio(async move { crabcord_api::http::fetch_media(&url).await })
                .await;
        let bytes = match fetched {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!("couldn't copy the picture: {err}");
                return;
            }
        };
        let Some(format) = image_format(&bytes) else {
            tracing::warn!("couldn't copy the picture: its format isn't known");
            return;
        };
        let image = Image::from_bytes(format, bytes);
        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_image(&image)));
    })
    .detach();
}

/// What kind of picture `bytes` hold, from their first few bytes.
fn image_format(bytes: &[u8]) -> Option<ImageFormat> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xFF, 0xD8, 0xFF, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', ..] => ImageFormat::Gif,
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => ImageFormat::Webp,
        _ => return None,
    })
}

#[cfg(test)]
mod format_tests {
    use super::{ImageFormat, image_format};

    #[test]
    fn a_picture_is_known_by_its_first_bytes() {
        assert_eq!(image_format(b"\x89PNG\r\n"), Some(ImageFormat::Png));
        assert_eq!(
            image_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(image_format(b"GIF89a"), Some(ImageFormat::Gif));
        assert_eq!(
            image_format(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageFormat::Webp)
        );
        assert_eq!(image_format(b"hello"), None);
    }
}

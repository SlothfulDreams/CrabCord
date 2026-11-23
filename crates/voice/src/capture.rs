//! Video sources: webcams and screens, delivered as RGBA frames.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::VoiceError;
use crate::audio::AudioControl;
use crate::blur::BackgroundBlur;
use crate::simulcast::VideoQuality;
use crate::video::VideoFrame;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoSource {
    Camera(u32),
    Screen(u32),
}

#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub source: VideoSource,
    pub name: String,
}

pub fn cameras() -> Vec<SourceInfo> {
    let backend = nokhwa::native_api_backend().unwrap_or(nokhwa::utils::ApiBackend::Auto);
    nokhwa::query(backend)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|info| match info.index() {
            nokhwa::utils::CameraIndex::Index(index) => Some(SourceInfo {
                source: VideoSource::Camera(*index),
                name: info.human_name(),
            }),
            nokhwa::utils::CameraIndex::String(_) => None,
        })
        .collect()
}

pub fn screens() -> Vec<SourceInfo> {
    xcap::Monitor::all()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|monitor| {
            let id = monitor.id().ok()?;
            let name = monitor
                .friendly_name()
                .or_else(|_| monitor.name())
                .unwrap_or_else(|_| format!("Screen {id}"));
            Some(SourceInfo {
                source: VideoSource::Screen(id),
                name,
            })
        })
        .collect()
}

/// A running capture; dropping it stops the source.
pub struct Capture {
    stop: Arc<AtomicBool>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn start(
    source: VideoSource,
    quality: VideoQuality,
    control: Arc<AudioControl>,
    frames: mpsc::Sender<VideoFrame>,
) -> Result<Capture, VoiceError> {
    let stop = Arc::new(AtomicBool::new(false));
    let pace = Pace {
        interval: Duration::from_secs_f64(1.0 / f64::from(quality.fps.max(1))),
        max: (quality.max_width, quality.max_height),
    };
    let thread_stop = stop.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("crabcord-capture".into())
        .spawn(move || match source {
            VideoSource::Camera(index) => {
                camera_loop(index, pace, &control, &thread_stop, &frames, ready_tx);
            }
            VideoSource::Screen(id) => screen_loop(id, pace, &thread_stop, &frames, ready_tx),
        })
        .map_err(VoiceError::Thread)?;
    ready_rx.recv().map_err(|_| VoiceError::ThreadGone)??;
    Ok(Capture { stop })
}

/// Hands a frame to the encoder, dropping it if the encoder is still busy
/// with earlier ones. Returns false once the call has stopped listening.
fn offer(frames: &mpsc::Sender<VideoFrame>, frame: VideoFrame) -> bool {
    !matches!(
        frames.try_send(frame),
        Err(mpsc::error::TrySendError::Closed(_))
    )
}

/// How often frames are taken, and the largest size they're sent at.
#[derive(Clone, Copy)]
struct Pace {
    interval: Duration,
    max: (u32, u32),
}

fn camera_loop(
    index: u32,
    pace: Pace,
    control: &AudioControl,
    stop: &AtomicBool,
    frames: &mpsc::Sender<VideoFrame>,
    ready: std::sync::mpsc::Sender<Result<(), VoiceError>>,
) {
    use nokhwa::pixel_format::RgbFormat;

    let mut camera = match open_camera(index) {
        Ok(camera) => camera,
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    let mut next = Instant::now();
    // Made when blur is first switched on; None after it failed to load.
    let mut blur: Option<Option<BackgroundBlur>> = None;
    while !stop.load(Ordering::Relaxed) {
        let Ok(buffer) = camera.frame() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        if Instant::now() < next {
            continue;
        }
        next = Instant::now() + pace.interval;
        let Ok(image) = buffer.decode_image::<RgbFormat>() else {
            continue;
        };
        let (width, height) = (image.width(), image.height());
        let rgba: Vec<u8> = image
            .into_raw()
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|[r, g, b]| [*r, *g, *b, 255])
            .collect();
        let mut frame = downscale(
            VideoFrame {
                width,
                height,
                rgba,
            },
            pace.max,
        );
        if control.background_blur() {
            let blur = blur.get_or_insert_with(|| {
                BackgroundBlur::new()
                    .inspect_err(|err| tracing::warn!("{err}"))
                    .ok()
            });
            if let Some(blur) = blur {
                blur.apply(&mut frame);
            }
        } else {
            blur = None;
        }
        if !offer(frames, frame) {
            break;
        }
    }
    let _ = camera.stop_stream();
}

fn open_camera(index: u32) -> Result<nokhwa::Camera, VoiceError> {
    use nokhwa::pixel_format::RgbFormat;
    use nokhwa::utils::{CameraIndex, RequestedFormat, RequestedFormatType};

    let requested =
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
    let mut camera = nokhwa::Camera::new(CameraIndex::Index(index), requested)
        .map_err(|err| VoiceError::Capture(format!("could not open camera: {err}")))?;
    camera
        .open_stream()
        .map_err(|err| VoiceError::Capture(format!("could not start camera: {err}")))?;
    Ok(camera)
}

fn screen_loop(
    id: u32,
    pace: Pace,
    stop: &AtomicBool,
    frames: &mpsc::Sender<VideoFrame>,
    ready: std::sync::mpsc::Sender<Result<(), VoiceError>>,
) {
    let (recorder, receiver) = match start_screen_recorder(id) {
        Ok(pair) => pair,
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let Ok(frame) = receiver.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        if Instant::now() < next {
            continue;
        }
        next = Instant::now() + pace.interval;
        let frame = VideoFrame {
            width: frame.width,
            height: frame.height,
            rgba: frame.raw,
        };
        if !offer(frames, downscale(frame, pace.max)) {
            break;
        }
    }
    let _ = recorder.stop();
}

fn start_screen_recorder(
    id: u32,
) -> Result<(xcap::VideoRecorder, std::sync::mpsc::Receiver<xcap::Frame>), VoiceError> {
    let monitor = xcap::Monitor::all()
        .ok()
        .and_then(|monitors| monitors.into_iter().find(|m| m.id().ok() == Some(id)))
        .ok_or_else(|| VoiceError::Capture("screen not found".to_owned()))?;
    let (recorder, receiver) = monitor
        .video_recorder()
        .map_err(|err| VoiceError::Capture(format!("screen capture unavailable: {err}")))?;
    recorder
        .start()
        .map_err(|err| VoiceError::Capture(format!("screen capture failed: {err}")))?;
    Ok((recorder, receiver))
}

/// Nearest-neighbour downscale to fit within `max`, keeping the shape and
/// even sizes.
pub fn downscale(frame: VideoFrame, max: (u32, u32)) -> VideoFrame {
    if frame.width <= max.0 && frame.height <= max.1 {
        return frame;
    }
    let scale =
        (f64::from(max.0) / f64::from(frame.width)).min(f64::from(max.1) / f64::from(frame.height));
    let width = ((f64::from(frame.width) * scale) as u32).max(2) & !1;
    let height = ((f64::from(frame.height) * scale) as u32).max(2) & !1;
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let source_y = ((f64::from(y) / scale) as u32).min(frame.height - 1);
        for x in 0..width {
            let source_x = ((f64::from(x) / scale) as u32).min(frame.width - 1);
            let offset = ((source_y * frame.width + source_x) * 4) as usize;
            rgba.extend_from_slice(&frame.rgba[offset..offset + 4]);
        }
    }
    VideoFrame {
        width,
        height,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscales_wide_frames() {
        let frame = VideoFrame {
            width: 2560,
            height: 1440,
            rgba: vec![9; 2560 * 1440 * 4],
        };
        let small = downscale(frame, (1280, 720));
        assert_eq!((small.width, small.height), (1280, 720));
        assert_eq!(small.rgba.len(), 1280 * 720 * 4);

        let tiny = VideoFrame {
            width: 640,
            height: 480,
            rgba: vec![0; 640 * 480 * 4],
        };
        assert_eq!(downscale(tiny, (1280, 720)).width, 640);

        let tall = VideoFrame {
            width: 1080,
            height: 1920,
            rgba: vec![0; 1080 * 1920 * 4],
        };
        let fitted = downscale(tall, (1280, 720));
        assert_eq!((fitted.width, fitted.height), (404, 720));
    }
}

//! Videos and sound OpenH264 and Symphonia can't read (WebM, VP8, VP9,
//! AV1, HEVC, Opus in Matroska), decoded through FFmpeg.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use ffmpeg_next::format::{Pixel, Sample, input, sample};
use ffmpeg_next::media::Type;
use ffmpeg_next::software::scaling;
use ffmpeg_next::{ChannelLayout, codec, decoder, frame};

use crate::VoiceError;
use crate::video::VideoFrame;

/// Frames wider than this are shrunk; chat shows videos at most 400 wide.
const MAX_WIDTH: u32 = 800;

/// FFmpeg reads from a file, so the download is written to a temporary
/// one, removed when done.
struct TempFile(PathBuf);

impl TempFile {
    fn new(bytes: &[u8]) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "crabcord-video-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::File::create(&path)?.write_all(bytes)?;
        Ok(Self(path))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn failed(err: impl std::fmt::Display) -> VoiceError {
    VoiceError::Capture(format!("can't play this video: {err}"))
}

pub struct FfmpegMovie {
    input: ffmpeg_next::format::context::Input,
    stream: usize,
    decoder: decoder::Video,
    scaler: Option<(scaling::Context, (u32, u32))>,
    finished: bool,
    pub frame_time: Duration,
    pub duration: Duration,
    _file: TempFile,
}

impl FfmpegMovie {
    pub fn open(bytes: &[u8]) -> Result<Self, VoiceError> {
        ffmpeg_next::init().map_err(failed)?;
        let file = TempFile::new(bytes).map_err(failed)?;
        let input = input(&file.0).map_err(failed)?;
        let stream = input
            .streams()
            .best(Type::Video)
            .ok_or_else(|| failed("it has no video"))?;
        let index = stream.index();
        let rate = stream.avg_frame_rate();
        let frame_time = if rate.numerator() > 0 && rate.denominator() > 0 {
            Duration::from_secs_f64(f64::from(rate.denominator()) / f64::from(rate.numerator()))
        } else {
            Duration::from_millis(33)
        };
        let decoder = codec::context::Context::from_parameters(stream.parameters())
            .and_then(|c| c.decoder().video())
            .map_err(failed)?;
        // FFmpeg's own AV1 decoder only works on a GPU. In software it
        // needs libdav1d, which a bundled FFmpeg is built without.
        if decoder.codec().is_some_and(|codec| codec.name() == "av1") {
            return Err(failed("this build can't decode AV1"));
        }
        let duration = Duration::from_micros(input.duration().max(0) as u64);
        Ok(Self {
            input,
            stream: index,
            decoder,
            scaler: None,
            finished: false,
            frame_time,
            duration,
            _file: file,
        })
    }

    /// The next frame, or None at the end.
    pub fn next_frame(&mut self) -> Option<VideoFrame> {
        loop {
            let mut decoded = frame::Video::empty();
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                return self.convert(&decoded);
            }
            if self.finished {
                return None;
            }
            match self.next_packet() {
                Some(packet) => {
                    // A damaged packet is skipped; the next key frame recovers.
                    let _ = self.decoder.send_packet(&packet);
                }
                None => {
                    self.finished = true;
                    let _ = self.decoder.send_eof();
                }
            }
        }
    }

    fn next_packet(&mut self) -> Option<ffmpeg_next::Packet> {
        loop {
            let (stream, packet) = self.input.packets().next()?;
            if stream.index() == self.stream {
                return Some(packet);
            }
        }
    }

    /// Converts a decoded frame to RGBA, shrunk to [`MAX_WIDTH`].
    fn convert(&mut self, decoded: &frame::Video) -> Option<VideoFrame> {
        let (width, height) = (decoded.width(), decoded.height());
        if width == 0 || height == 0 {
            return None;
        }
        let out_width = width.min(MAX_WIDTH) & !1;
        let out_height =
            ((u64::from(height) * u64::from(out_width) / u64::from(width)) as u32).max(2) & !1;
        let stale = self
            .scaler
            .as_ref()
            .is_none_or(|(_, size)| *size != (width, height));
        if stale {
            let scaler = scaling::Context::get(
                decoded.format(),
                width,
                height,
                Pixel::RGBA,
                out_width,
                out_height,
                scaling::Flags::BILINEAR,
            )
            .ok()?;
            self.scaler = Some((scaler, (width, height)));
        }
        let (scaler, _) = self.scaler.as_mut()?;
        let mut rgba = frame::Video::empty();
        scaler.run(decoded, &mut rgba).ok()?;
        let stride = rgba.stride(0);
        let row = out_width as usize * 4;
        let data = rgba.data(0);
        let mut pixels = Vec::with_capacity(row * out_height as usize);
        for y in 0..out_height as usize {
            pixels.extend_from_slice(data.get(y * stride..y * stride + row)?);
        }
        Some(VideoFrame {
            width: out_width,
            height: out_height,
            rgba: pixels,
        })
    }
}

/// A file's sound as mono 48 kHz samples.
pub fn sound(bytes: &[u8]) -> Option<Vec<f32>> {
    ffmpeg_next::init().ok()?;
    let file = TempFile::new(bytes).ok()?;
    let mut input = input(&file.0).ok()?;
    let stream = input.streams().best(Type::Audio)?;
    let index = stream.index();
    let mut decoder = codec::context::Context::from_parameters(stream.parameters())
        .and_then(|c| c.decoder().audio())
        .ok()?;
    let mut resampler = None;
    let mut samples = Vec::new();
    let mut take = |decoder: &mut decoder::Audio, samples: &mut Vec<f32>| {
        let mut decoded = frame::Audio::empty();
        while decoder.receive_frame(&mut decoded).is_ok() {
            if resampler.is_none() {
                resampler = decoded
                    .resampler(
                        Sample::F32(sample::Type::Packed),
                        ChannelLayout::MONO,
                        48_000,
                    )
                    .ok();
            }
            let Some(resampler) = resampler.as_mut() else {
                return;
            };
            let mut mono = frame::Audio::empty();
            if resampler.run(&decoded, &mut mono).is_ok() {
                samples.extend_from_slice(&mono.plane::<f32>(0)[..mono.samples()]);
            }
        }
    };
    for (stream, packet) in input.packets() {
        if stream.index() == index && decoder.send_packet(&packet).is_ok() {
            take(&mut decoder, &mut samples);
        }
    }
    let _ = decoder.send_eof();
    take(&mut decoder, &mut samples);
    (!samples.is_empty()).then_some(samples)
}

//! Videos and sound OpenH264 and Symphonia can't read (WebM, VP8, VP9,
//! AV1, HEVC, Opus in Matroska), decoded through FFmpeg.

use std::io::Cursor;
use std::time::Duration;

use ffmpeg_next::format::context::{Input, StreamIo};
use ffmpeg_next::format::{self, Pixel, Sample, sample};
use ffmpeg_next::media::Type;
use ffmpeg_next::software::scaling;
use ffmpeg_next::{ChannelLayout, codec, decoder, frame};

use crate::VoiceError;
use crate::movie::Bytes;
use crate::video::VideoFrame;

/// Frames wider than this are shrunk; chat shows videos at most 400 wide.
const MAX_WIDTH: u32 = 800;

/// Opens a video where it sits in memory.
fn open_input(bytes: &Bytes) -> Result<Input, ffmpeg_next::Error> {
    let stream = StreamIo::from_read_seek(Cursor::new(bytes.clone()))?;
    format::input_from_stream(stream, None, None)
}

fn failed(err: impl std::fmt::Display) -> VoiceError {
    VoiceError::Capture(format!("can't play this video: {err}"))
}

pub struct FfmpegMovie {
    input: Input,
    stream: usize,
    decoder: decoder::Video,
    scaler: Option<(scaling::Context, (u32, u32))>,
    finished: bool,
    pub frame_time: Duration,
    pub duration: Duration,
}

impl FfmpegMovie {
    pub fn open(bytes: &Bytes) -> Result<Self, VoiceError> {
        ffmpeg_next::init().map_err(failed)?;
        let input = open_input(bytes).map_err(failed)?;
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
pub fn sound(bytes: &Bytes) -> Option<Vec<f32>> {
    ffmpeg_next::init().ok()?;
    let mut input = open_input(bytes).ok()?;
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    // Each is one second of a 64×48 test pattern at five frames a second,
    // with a tone.
    const VP9_OPUS: &[u8] = include_bytes!("../testdata/vp9-opus.webm");
    const VP8_VORBIS: &[u8] = include_bytes!("../testdata/vp8-vorbis.webm");
    /// Its index comes after the pictures, so reading it has to seek.
    const HEVC_AAC: &[u8] = include_bytes!("../testdata/hevc-aac.mp4");

    fn bytes(file: &[u8]) -> Bytes {
        Bytes(Arc::new(file.to_vec()))
    }

    /// The size of every frame in a video.
    fn frame_sizes(file: &[u8]) -> Vec<(u32, u32, usize)> {
        let mut movie = FfmpegMovie::open(&bytes(file)).unwrap();
        std::iter::from_fn(|| movie.next_frame())
            .map(|frame| (frame.width, frame.height, frame.rgba.len()))
            .collect()
    }

    #[test]
    fn a_vp9_webm_decodes_every_frame() {
        assert_eq!(frame_sizes(VP9_OPUS), [(64, 48, 64 * 48 * 4); 5]);
    }

    #[test]
    fn a_vp8_webm_decodes_every_frame() {
        assert_eq!(frame_sizes(VP8_VORBIS), [(64, 48, 64 * 48 * 4); 5]);
    }

    #[test]
    fn an_hevc_mp4_decodes_every_frame() {
        assert_eq!(frame_sizes(HEVC_AAC), [(64, 48, 64 * 48 * 4); 5]);
    }

    #[test]
    fn a_video_reports_its_length() {
        let movie = FfmpegMovie::open(&bytes(VP9_OPUS)).unwrap();
        assert_eq!(movie.frame_time, Duration::from_millis(200));
        assert!(movie.duration.abs_diff(Duration::from_secs(1)) < Duration::from_millis(100));
    }

    #[test]
    fn sound_decodes_to_48_khz_mono() {
        for (name, file) in [
            ("opus", VP9_OPUS),
            ("vorbis", VP8_VORBIS),
            ("aac", HEVC_AAC),
        ] {
            let samples = sound(&bytes(file)).unwrap().len();
            assert!(samples.abs_diff(48_000) < 4_800, "{name}: {samples}");
        }
    }

    #[test]
    fn what_isnt_a_video_fails_to_open() {
        assert!(FfmpegMovie::open(&bytes(b"not a video")).is_err());
    }
}

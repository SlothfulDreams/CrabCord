//! Videos, and the sound Symphonia can't read (Opus in Matroska, say),
//! decoded through FFmpeg.

use std::time::Duration;

use ffmpeg_next::format::context::{Input, StreamIo};
use ffmpeg_next::format::{self, Pixel, Sample, sample};
use ffmpeg_next::media::Type;
use ffmpeg_next::software::scaling;
use ffmpeg_next::{ChannelLayout, codec, decoder, frame};

use crate::VoiceError;
use crate::clip::SoundTrack;
use crate::download::Download;
use crate::video::VideoFrame;

/// Readies FFmpeg, and has it log only errors: it warns about things
/// ordinary files do.
fn init() -> Result<(), ffmpeg_next::Error> {
    ffmpeg_next::init()?;
    ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Error);
    Ok(())
}

/// Opens a file from memory, as it downloads.
fn open_input(download: &Download) -> Result<Input, ffmpeg_next::Error> {
    let stream = StreamIo::from_read_seek(download.reader())?;
    format::input_from_stream(stream, None, None)
}

fn failed(err: impl std::fmt::Display) -> VoiceError {
    VoiceError::Capture(format!("can't play this video: {err}"))
}

pub struct FfmpegMovie {
    input: Input,
    stream: usize,
    /// The video stream's first timestamp, and how many seconds one of its
    /// timestamp units lasts.
    start: i64,
    time_base: f64,
    decoder: decoder::Video,
    /// The scaler, with the sizes it turns frames from and into.
    scaler: Option<(scaling::Context, [(u32, u32); 2])>,
    /// Frames larger than this are shrunk to fit in it: there's no use in
    /// more pixels than they're shown at.
    pub fit: (u32, u32),
    finished: bool,
    /// After a jump, frames that end before this are decoded but not shown.
    skip_until: Option<Duration>,
    /// When the frame last returned is shown, from the start of the video.
    position: Duration,
    /// How long each frame shows, on average.
    pub frame_time: Duration,
    pub duration: Duration,
}

impl FfmpegMovie {
    pub fn open(download: &Download) -> Result<Self, VoiceError> {
        init().map_err(failed)?;
        let input = open_input(download).map_err(failed)?;
        let stream = input
            .streams()
            .best(Type::Video)
            .ok_or_else(|| failed("it has no video"))?;
        let index = stream.index();
        // A stream that doesn't say where it starts has `i64::MIN` here.
        let start = stream.start_time().max(0);
        let time_base = f64::from(stream.time_base());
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
            start,
            time_base,
            decoder,
            scaler: None,
            fit: (u32::MAX, u32::MAX),
            finished: false,
            skip_until: None,
            position: Duration::ZERO,
            frame_time,
            duration,
        })
    }

    /// When the frame last returned is shown, from the start of the video.
    pub fn position(&self) -> Duration {
        self.position
    }

    /// Jumps to the frame shown at `to`. A video that can't be searched
    /// carries on from where it is.
    pub fn seek(&mut self, to: Duration) {
        // FFmpeg's own times count from the stream's first timestamp.
        let offset = (self.start as f64 * self.time_base * 1e6) as i64;
        let target = i64::try_from(to.as_micros())
            .unwrap_or(i64::MAX)
            .saturating_add(offset);
        // This lands on the key frame before; the frames from there up to
        // `to` are decoded and dropped by `next_frame`.
        if self.input.seek(target, ..target).is_ok() {
            self.decoder.flush();
            self.finished = false;
            self.skip_until = Some(to);
        }
    }

    /// The next frame, or None at the end.
    pub fn next_frame(&mut self) -> Option<VideoFrame> {
        loop {
            let mut decoded = frame::Video::empty();
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                let time = self.time_of(&decoded);
                if self
                    .skip_until
                    .is_some_and(|until| time + self.frame_time <= until)
                {
                    continue;
                }
                self.skip_until = None;
                self.position = time;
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

    /// When a decoded frame is shown: by its timestamp, or one frame after
    /// the last if it has none.
    fn time_of(&self, decoded: &frame::Video) -> Duration {
        let Some(timestamp) = decoded.timestamp() else {
            return self.position + self.frame_time;
        };
        let seconds = timestamp.saturating_sub(self.start) as f64 * self.time_base;
        Duration::try_from_secs_f64(seconds).unwrap_or(Duration::ZERO)
    }

    fn next_packet(&mut self) -> Option<ffmpeg_next::Packet> {
        loop {
            let (stream, packet) = self.input.packets().next()?;
            if stream.index() == self.stream {
                return Some(packet);
            }
        }
    }

    /// Converts a decoded frame to RGBA, shrunk to fit in [`Self::fit`].
    fn convert(&mut self, decoded: &frame::Video) -> Option<VideoFrame> {
        let (width, height) = (decoded.width(), decoded.height());
        if width == 0 || height == 0 {
            return None;
        }
        let (out_width, out_height) = fitted((width, height), self.fit);
        let sizes = [(width, height), (out_width, out_height)];
        let stale = self
            .scaler
            .as_ref()
            .is_none_or(|(_, scales)| *scales != sizes);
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
            self.scaler = Some((scaler, sizes));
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

/// The size a frame of `size` is shrunk to so it fits in `fit`, keeping
/// its shape. Both sides come out even, as the scaler needs, and a frame
/// that fits already keeps its size.
fn fitted(size: (u32, u32), fit: (u32, u32)) -> (u32, u32) {
    let (width, height) = (u64::from(size.0), u64::from(size.1));
    let (fit_width, fit_height) = (u64::from(fit.0), u64::from(fit.1));
    // Whichever side is the tighter fit decides.
    let (numerator, denominator) = if fit_width * height <= fit_height * width {
        (fit_width.min(width), width)
    } else {
        (fit_height.min(height), height)
    };
    let side = |side: u64| ((side * numerator / denominator) as u32).max(2) & !1;
    (side(width), side(height))
}

/// Decodes a file's sound into `track` as mono 48 kHz samples, as far as
/// the file has downloaded, until its end.
pub fn decode_sound(download: &Download, track: &SoundTrack) {
    let opened = init()
        .and_then(|()| open_input(download))
        .ok()
        .and_then(|input| {
            let stream = input.streams().best(Type::Audio)?;
            let index = stream.index();
            let decoder = codec::context::Context::from_parameters(stream.parameters())
                .and_then(|c| c.decoder().audio())
                .ok()?;
            Some((input, index, decoder))
        });
    track.set_audible(opened.is_some());
    if let Some((mut input, index, mut decoder)) = opened {
        let mut resampler = None;
        let mut take = |decoder: &mut decoder::Audio| {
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
                    track.push(&mono.plane::<f32>(0)[..mono.samples()]);
                }
            }
        };
        for (stream, packet) in input.packets() {
            if stream.index() == index && decoder.send_packet(&packet).is_ok() {
                take(&mut decoder);
            }
        }
        let _ = decoder.send_eof();
        take(&mut decoder);
    }
    track.finish();
}

/// Sample videos for tests: each is one second of a 64×48 test pattern at
/// five frames a second, with a tone.
#[cfg(test)]
pub(crate) mod samples {
    use crate::download::Download;

    pub(crate) const VP9_OPUS: &[u8] = include_bytes!("../testdata/vp9-opus.webm");
    pub(crate) const VP8_VORBIS: &[u8] = include_bytes!("../testdata/vp8-vorbis.webm");
    /// Its index comes after the pictures, so reading it has to seek.
    pub(crate) const HEVC_AAC: &[u8] = include_bytes!("../testdata/hevc-aac.mp4");
    /// Its frames are stored out of the order they're shown in.
    pub(crate) const H264_AAC: &[u8] = include_bytes!("../testdata/h264-aac.mp4");

    pub(crate) fn bytes(file: &[u8]) -> Download {
        Download::complete(file.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::samples::{H264_AAC, HEVC_AAC, VP8_VORBIS, VP9_OPUS, bytes};
    use super::*;

    /// When each frame from the current position on is shown, in
    /// milliseconds.
    fn frame_times(movie: &mut FfmpegMovie) -> Vec<u128> {
        std::iter::from_fn(|| movie.next_frame().map(|_| movie.position().as_millis())).collect()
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
    fn an_h264_mp4_decodes_every_frame() {
        assert_eq!(frame_sizes(H264_AAC), [(64, 48, 64 * 48 * 4); 5]);
    }

    #[test]
    fn frames_are_shrunk_to_fit_where_theyre_shown() {
        let mut movie = FfmpegMovie::open(&bytes(VP9_OPUS)).unwrap();
        movie.fit = (32, 32);
        let frame = movie.next_frame().unwrap();
        assert_eq!((frame.width, frame.height), (32, 24));
        // The size can change while it plays, as it does going full screen.
        movie.fit = (1920, 1080);
        let frame = movie.next_frame().unwrap();
        assert_eq!((frame.width, frame.height), (64, 48));
    }

    #[test]
    fn a_frame_fits_by_its_tighter_side() {
        assert_eq!(fitted((1920, 1080), (400, 300)), (400, 224));
        assert_eq!(fitted((1080, 1920), (400, 300)), (168, 300));
        assert_eq!(fitted((640, 480), (1920, 1080)), (640, 480));
        assert_eq!(fitted((1920, 1080), (0, 0)), (2, 2));
        assert_eq!(fitted((641, 481), (u32::MAX, u32::MAX)), (640, 480));
    }

    #[test]
    fn frames_come_in_the_order_theyre_shown() {
        for (name, file) in [("vp9", VP9_OPUS), ("h264", H264_AAC), ("hevc", HEVC_AAC)] {
            let mut movie = FfmpegMovie::open(&bytes(file)).unwrap();
            assert_eq!(frame_times(&mut movie), [0, 200, 400, 600, 800], "{name}");
        }
    }

    #[test]
    fn a_jump_lands_on_the_frame_shown_then() {
        for (name, file) in [("vp9", VP9_OPUS), ("h264", H264_AAC), ("hevc", HEVC_AAC)] {
            let mut movie = FfmpegMovie::open(&bytes(file)).unwrap();
            movie.seek(Duration::from_millis(650));
            assert_eq!(frame_times(&mut movie), [600, 800], "{name}");
        }
    }

    #[test]
    fn a_jump_back_plays_from_there_again() {
        let mut movie = FfmpegMovie::open(&bytes(VP9_OPUS)).unwrap();
        while movie.next_frame().is_some() {}
        movie.seek(Duration::from_millis(400));
        assert_eq!(frame_times(&mut movie), [400, 600, 800]);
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
            let track = SoundTrack::default();
            decode_sound(&bytes(file), &track);
            let (samples, finished) = track.decoded();
            assert!(finished, "{name}");
            assert!(samples.abs_diff(48_000) < 4_800, "{name}: {samples}");
        }
    }

    #[test]
    fn what_isnt_a_video_fails_to_open() {
        assert!(FfmpegMovie::open(&bytes(b"not a video")).is_err());
    }
}

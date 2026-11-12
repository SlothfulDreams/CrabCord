//! Videos, and the sound Symphonia can't read (Opus in Matroska, say),
//! decoded through FFmpeg.

use std::time::Duration;

use ffmpeg_next::format::context::{Input, StreamIo};
use ffmpeg_next::format::{self, Pixel, Sample, sample};
use ffmpeg_next::media::Type;
use ffmpeg_next::software::{resampling, scaling};
use ffmpeg_next::{ChannelLayout, codec, decoder, frame};

use crate::VoiceError;
use crate::clip::{Frame, SoundFeed, Wanted};
use crate::download::{Download, ReadAhead};
use crate::video::VideoFrame;

/// Samples in a second of the sound handed on.
const SOUND_RATE: f64 = 48_000.0;

/// Readies FFmpeg, and has it log only errors: it warns about things
/// ordinary files do.
fn init() -> Result<(), ffmpeg_next::Error> {
    ffmpeg_next::init()?;
    ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Error);
    Ok(())
}

/// Opens a file as it downloads, with what tells how much of it has
/// arrived ahead of where it's being read.
fn open_input(download: &Download) -> Result<(Input, ReadAhead), ffmpeg_next::Error> {
    let reader = download.reader();
    let ahead = reader.watch();
    let stream = StreamIo::from_read_seek(reader)?;
    Ok((format::input_from_stream(stream, None, None)?, ahead))
}

fn failed(err: impl std::fmt::Display) -> VoiceError {
    VoiceError::Capture(format!("can't play this video: {err}"))
}

pub struct FfmpegMovie {
    input: Input,
    ahead: ReadAhead,
    /// How many bytes of the file a second of it takes, on average.
    bytes_per_second: f64,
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
        let (input, ahead) = open_input(download).map_err(failed)?;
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
        // FFmpeg's own AV1 decoder only works on a GPU; in software AV1
        // needs an FFmpeg built with libdav1d, which is picked over it.
        if decoder.codec().is_some_and(|codec| codec.name() == "av1") {
            return Err(failed("this build can't decode AV1"));
        }
        let duration = Duration::from_micros(input.duration().max(0) as u64);
        Ok(Self {
            bytes_per_second: download.size() as f64 / duration.as_secs_f64().max(1.0),
            input,
            ahead,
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

    /// Whether enough of the file has arrived ahead of where it's being
    /// read to play on for `time` without waiting.
    pub fn has_ahead(&self, time: Duration) -> bool {
        self.ahead.arrived() as f64 >= self.bytes_per_second * time.as_secs_f64()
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
        // A frame shown on its side has to fit once it's turned.
        let turns = quarter_turns(decoded);
        let fit = if turns % 2 == 1 {
            (self.fit.1, self.fit.0)
        } else {
            self.fit
        };
        let (out_width, out_height) = fitted((width, height), fit);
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
        let frame = VideoFrame {
            width: out_width,
            height: out_height,
            rgba: pixels,
        };
        Some(turned(frame, turns))
    }
}

/// How many quarter turns anticlockwise a frame is to be shown with: a
/// phone held upright records its video on its side and says so.
fn quarter_turns(decoded: &frame::Video) -> u8 {
    let Some(matrix) = decoded.side_data(frame::side_data::Type::DisplayMatrix) else {
        return 0;
    };
    // Nine 32-bit numbers, of which the first two of the first two rows
    // hold the turn.
    let entry = |index: usize| {
        let bytes = matrix.data().get(index * 4..index * 4 + 4)?;
        Some(f64::from(i32::from_ne_bytes(bytes.try_into().ok()?)))
    };
    let (Some(a), Some(b), Some(c), Some(d)) = (entry(0), entry(1), entry(3), entry(4)) else {
        return 0;
    };
    let (across, down) = (a.hypot(c), b.hypot(d));
    if across == 0.0 || down == 0.0 {
        return 0;
    }
    let anticlockwise = -(b / down).atan2(a / across).to_degrees();
    (anticlockwise / 90.0).round().rem_euclid(4.0) as u8
}

/// A frame turned anticlockwise by quarter turns.
fn turned(frame: VideoFrame, turns: u8) -> VideoFrame {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let pixels = frame.rgba.as_chunks::<4>().0;
    let pixel = |x: usize, y: usize| pixels[y * width + x];
    let (out_width, out_height, rgba): (u32, u32, Vec<u8>) = match turns % 4 {
        0 => return frame,
        // Each column, from the right, becomes a row.
        1 => (
            frame.height,
            frame.width,
            (0..width)
                .rev()
                .flat_map(|x| (0..height).map(move |y| (x, y)))
                .flat_map(|(x, y)| pixel(x, y))
                .collect(),
        ),
        2 => (
            frame.width,
            frame.height,
            pixels.iter().rev().flatten().copied().collect(),
        ),
        // Each column, from the left, becomes a row read upwards.
        _ => (
            frame.height,
            frame.width,
            (0..width)
                .flat_map(|x| (0..height).rev().map(move |y| (x, y)))
                .flat_map(|(x, y)| pixel(x, y))
                .collect(),
        ),
    };
    VideoFrame {
        width: out_width,
        height: out_height,
        rgba,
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

/// Decodes a file's sound for `feed` as stereo at 48 kHz: from wherever
/// it's wanted, as far as the file has downloaded, until nobody plays it
/// any more.
pub fn decode_sound(download: &Download, feed: &SoundFeed) {
    let opened = init()
        .and_then(|()| open_input(download))
        .map(|(input, _)| input)
        .ok()
        .and_then(SoundDecoder::new);
    feed.set_audible(opened.is_some());
    let Some(mut sound) = opened else {
        return;
    };
    while let Some(wanted) = feed.wanted() {
        if let Wanted::From(sample) = wanted {
            sound.seek(sample);
        }
        if !sound.decode_next(feed) {
            feed.finish();
        }
    }
}

/// A file's sound stream, and what decodes it.
struct SoundDecoder {
    input: Input,
    stream: usize,
    /// The stream's first timestamp, and how many seconds one of its
    /// timestamp units lasts.
    start: i64,
    time_base: f64,
    decoder: decoder::Audio,
    resampler: Option<resampling::Context>,
    /// Where in the sound the next frames decoded go, in samples.
    position: usize,
}

impl SoundDecoder {
    fn new(input: Input) -> Option<Self> {
        let stream = input.streams().best(Type::Audio)?;
        let decoder = codec::context::Context::from_parameters(stream.parameters())
            .and_then(|c| c.decoder().audio())
            .ok()?;
        Some(Self {
            stream: stream.index(),
            start: stream.start_time().max(0),
            time_base: f64::from(stream.time_base()),
            input,
            decoder,
            resampler: None,
            position: 0,
        })
    }

    /// Carries on from the sound at `sample`, or a little before. A file
    /// that can't be searched carries on from where it is.
    fn seek(&mut self, sample: usize) {
        let offset = (self.start as f64 * self.time_base * 1e6) as i64;
        let target = (sample as f64 / SOUND_RATE * 1e6) as i64 + offset;
        if self.input.seek(target, ..target).is_ok() {
            self.decoder.flush();
            // What it still held belongs to where it was.
            self.resampler = None;
        }
    }

    /// Decodes the stream's next packet and hands `feed` its frames.
    /// False at the end of the file, once what's left has been handed on.
    fn decode_next(&mut self, feed: &SoundFeed) -> bool {
        let packet = loop {
            match self.input.packets().next() {
                Some((stream, packet)) if stream.index() == self.stream => break Some(packet),
                Some(_) => {}
                None => break None,
            }
        };
        let more = match &packet {
            // A damaged packet is skipped.
            Some(packet) => {
                let _ = self.decoder.send_packet(packet);
                true
            }
            None => {
                let _ = self.decoder.send_eof();
                false
            }
        };
        let mut decoded = frame::Audio::empty();
        while self.decoder.receive_frame(&mut decoded).is_ok() {
            if let Some(timestamp) = decoded.timestamp() {
                let seconds = timestamp.saturating_sub(self.start) as f64 * self.time_base;
                self.position = (seconds.max(0.0) * SOUND_RATE) as usize;
            }
            if self.resampler.is_none() {
                self.resampler = decoded
                    .resampler(
                        Sample::F32(sample::Type::Packed),
                        ChannelLayout::STEREO,
                        SOUND_RATE as u32,
                    )
                    .ok();
            }
            let Some(resampler) = self.resampler.as_mut() else {
                continue;
            };
            let mut stereo = frame::Audio::empty();
            if resampler.run(&decoded, &mut stereo).is_ok() {
                let frames: &[(f32, f32)] = stereo.plane(0);
                let frames: Vec<Frame> = frames.iter().map(|&(l, r)| [l, r]).collect();
                feed.push(self.position, &frames);
                self.position += frames.len();
            }
        }
        more
    }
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
    pub(crate) const AV1_OPUS: &[u8] = include_bytes!("../testdata/av1-opus.webm");
    /// Its frames are stored out of the order they're shown in, and its
    /// index comes before them.
    pub(crate) const H264_AAC: &[u8] = include_bytes!("../testdata/h264-aac.mp4");

    /// The H.264 sample, marked as to be shown a quarter turn
    /// anticlockwise.
    pub(crate) const H264_ROTATED: &[u8] = include_bytes!("../testdata/h264-rotated.mp4");

    pub(crate) fn bytes(file: &[u8]) -> Download {
        Download::complete(file.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::samples::{AV1_OPUS, H264_AAC, HEVC_AAC, VP8_VORBIS, VP9_OPUS, bytes};
    use super::*;
    use crate::clip::SoundTrack;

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
    fn an_av1_webm_decodes_every_frame() {
        assert_eq!(frame_sizes(AV1_OPUS), [(64, 48, 64 * 48 * 4); 5]);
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
    fn a_frame_turns_by_quarter_turns() {
        // Two across and one down: red, then green.
        let frame = || VideoFrame {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 255, 0, 255],
        };
        let (red, green) = ([255, 0, 0, 255], [0, 255, 0, 255]);
        let pixels = |turns| {
            let turned = turned(frame(), turns);
            let pixels = turned.rgba.as_chunks::<4>().0.to_vec();
            ((turned.width, turned.height), pixels)
        };
        assert_eq!(pixels(0), ((2, 1), vec![red, green]));
        // Anticlockwise, the right-hand end comes out on top.
        assert_eq!(pixels(1), ((1, 2), vec![green, red]));
        assert_eq!(pixels(2), ((2, 1), vec![green, red]));
        assert_eq!(pixels(3), ((1, 2), vec![red, green]));
    }

    #[test]
    fn a_video_recorded_on_its_side_is_shown_upright() {
        let upright = FfmpegMovie::open(&bytes(H264_AAC))
            .unwrap()
            .next_frame()
            .unwrap();
        let mut movie = FfmpegMovie::open(&bytes(samples::H264_ROTATED)).unwrap();
        let frame = movie.next_frame().unwrap();
        assert_eq!((frame.width, frame.height), (48, 64));
        assert_eq!(frame, turned(upright, 1));

        // It's fitted as it's shown: 48 by 64, not 64 by 48.
        movie.fit = (24, 64);
        let frame = movie.next_frame().unwrap();
        assert_eq!((frame.width, frame.height), (24, 32));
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

    /// A sample's sound decoded from `from` to its end: where the first
    /// frames were put, and how many frames there were.
    fn sound_from(file: &[u8], from: usize) -> (usize, usize) {
        let track = SoundTrack::default();
        let feed = track.feed();
        let mut sound = SoundDecoder::new(open_input(&bytes(file)).unwrap().0).unwrap();
        if from > 0 {
            track.seek(from);
            assert_eq!(feed.wanted(), Some(Wanted::From(from)));
            sound.seek(from);
        }
        while sound.decode_next(&feed) {}
        let start = (0..96_000).find(|&at| track.has(at)).unwrap();
        let end = (start..96_000).find(|&at| !track.has(at)).unwrap();
        (start, end - start)
    }

    #[test]
    fn sound_decodes_to_48_khz() {
        for (name, file) in [
            ("opus", VP9_OPUS),
            ("vorbis", VP8_VORBIS),
            ("aac", HEVC_AAC),
        ] {
            let (start, frames) = sound_from(file, 0);
            assert!(start < 2_400, "{name}: {start}");
            assert!(frames.abs_diff(48_000) < 4_800, "{name}: {frames}");
        }
    }

    #[test]
    fn sound_decodes_from_where_its_wanted() {
        for (name, file) in [
            ("opus", VP9_OPUS),
            ("vorbis", VP8_VORBIS),
            ("aac", HEVC_AAC),
        ] {
            let (start, frames) = sound_from(file, 24_000);
            // Vorbis needs a packet before it has any sound to give.
            assert!((24_000..24_480).contains(&start), "{name}: {start}");
            assert!(frames.abs_diff(24_000) < 4_800, "{name}: {frames}");
        }
    }

    #[test]
    fn a_file_without_sound_says_so() {
        let track = SoundTrack::default();
        decode_sound(&bytes(b"not a video"), &track.feed());
        assert_eq!(track.audible(), Some(false));
    }

    #[test]
    fn what_isnt_a_video_fails_to_open() {
        assert!(FfmpegMovie::open(&bytes(b"not a video")).is_err());
    }
}

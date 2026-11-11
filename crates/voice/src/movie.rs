//! Video attachments played in chat, decoded a frame at a time. MP4 and
//! MOV files with H.264 video use OpenH264; with the `ffmpeg` feature,
//! FFmpeg plays everything else (WebM, VP8, VP9, AV1, HEVC). Their sound is
//! decoded whole by [`sound`] and played alongside.

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mp4::{MediaType, Mp4Reader};
use openh264::OpenH264API;
use openh264::decoder::{Decoder, DecoderConfig, Flush};
use openh264::formats::YUVSource as _;
use tokio::sync::mpsc;

use crate::VoiceError;
use crate::video::{BgraFrame, VideoFrame};

/// A downloaded video file, shared rather than copied.
#[derive(Clone)]
pub struct Bytes(pub Arc<Vec<u8>>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// A video being played.
pub struct Movie {
    backend: Backend,
    /// How long each frame shows, on average.
    pub frame_time: Duration,
    pub duration: Duration,
}

enum Backend {
    H264(Box<H264Movie>),
    #[cfg(feature = "ffmpeg")]
    Ffmpeg(crate::movie_ffmpeg::FfmpegMovie),
}

impl Movie {
    pub fn open(bytes: Bytes) -> Result<Self, VoiceError> {
        #[cfg(feature = "ffmpeg")]
        let fallback = bytes.clone();
        match H264Movie::open(bytes) {
            Ok(movie) => Ok(Self {
                frame_time: movie.frame_time,
                duration: movie.duration,
                backend: Backend::H264(Box::new(movie)),
            }),
            #[cfg(feature = "ffmpeg")]
            Err(_) => {
                let movie = crate::movie_ffmpeg::FfmpegMovie::open(&fallback.0)?;
                Ok(Self {
                    frame_time: movie.frame_time,
                    duration: movie.duration,
                    backend: Backend::Ffmpeg(movie),
                })
            }
            #[cfg(not(feature = "ffmpeg"))]
            Err(err) => Err(err),
        }
    }

    /// The next frame in display order, or None at the end.
    pub fn next_frame(&mut self) -> Option<VideoFrame> {
        match &mut self.backend {
            Backend::H264(movie) => movie.next_frame(),
            #[cfg(feature = "ffmpeg")]
            Backend::Ffmpeg(movie) => movie.next_frame(),
        }
    }
}

/// Whether videos other than H.264 in MP4 can be played.
pub const PLAYS_ALL_FORMATS: bool = cfg!(feature = "ffmpeg");

/// A video's sound as mono 48 kHz samples, if it has any that can be read.
pub fn sound(bytes: &[u8]) -> Option<Vec<f32>> {
    if let Ok(samples) = crate::clip::decode_any(bytes.to_vec()) {
        return Some(samples);
    }
    #[cfg(feature = "ffmpeg")]
    {
        crate::movie_ffmpeg::sound(bytes)
    }
    #[cfg(not(feature = "ffmpeg"))]
    None
}

/// An H.264 video track in MP4, read sample by sample.
struct H264Movie {
    reader: Mp4Reader<Cursor<Bytes>>,
    track: u32,
    samples: u32,
    next: u32,
    /// The parameter sets, sent before each key frame.
    parameters: Vec<u8>,
    /// Bytes in each NAL unit's length prefix.
    length_size: usize,
    /// How long each frame shows, on average.
    pub frame_time: Duration,
    pub duration: Duration,
    decoder: Decoder,
    /// Frames decoded but not yet handed out; B-frames come out late.
    ready: std::collections::VecDeque<VideoFrame>,
}

impl H264Movie {
    fn open(bytes: Bytes) -> Result<Self, VoiceError> {
        let unreadable = |err: &dyn std::fmt::Display| {
            VoiceError::Capture(format!("can't play this video: {err}"))
        };
        let size = bytes.0.len() as u64;
        let reader =
            Mp4Reader::read_header(Cursor::new(bytes), size).map_err(|e| unreadable(&e))?;
        let (&track, video) = reader
            .tracks()
            .iter()
            .find(|(_, t)| matches!(t.media_type(), Ok(MediaType::H264)))
            .ok_or_else(|| unreadable(&"it isn't H.264"))?;
        let mut parameters = Vec::new();
        for set in [
            video.sequence_parameter_set(),
            video.picture_parameter_set(),
        ] {
            parameters.extend_from_slice(&[0, 0, 0, 1]);
            parameters.extend_from_slice(set.map_err(|e| unreadable(&e))?);
        }
        let length_size = video
            .trak
            .mdia
            .minf
            .stbl
            .stsd
            .avc1
            .as_ref()
            .map_or(4, |avc| usize::from(avc.avcc.length_size_minus_one & 3) + 1);
        let samples = video.sample_count();
        let duration = video.duration();
        let frame_time = duration
            .checked_div(samples.max(1))
            .filter(|t| !t.is_zero())
            .unwrap_or(Duration::from_millis(33));
        Ok(Self {
            reader,
            track,
            samples,
            next: 1,
            parameters,
            length_size,
            frame_time,
            duration,
            // Flushing after every frame breaks B-frame reordering; the
            // held-back frames are flushed at the end instead.
            decoder: Decoder::with_api_config(
                OpenH264API::from_source(),
                DecoderConfig::new().flush_after_decode(Flush::NoFlush),
            )?,
            ready: Default::default(),
        })
    }

    fn next_frame(&mut self) -> Option<VideoFrame> {
        while self.ready.is_empty() {
            if self.next > self.samples {
                // Out of samples: whatever the decoder held back comes last.
                let rest = self.decoder.flush_remaining().ok()?;
                self.ready.extend(rest.iter().map(to_frame));
                return self.ready.pop_front();
            }
            let sample = self.reader.read_sample(self.track, self.next).ok()??;
            self.next += 1;
            let mut unit = Vec::with_capacity(sample.bytes.len() + self.parameters.len());
            if sample.is_sync {
                unit.extend_from_slice(&self.parameters);
            }
            annex_b(&sample.bytes, self.length_size, &mut unit);
            if let Ok(Some(yuv)) = self.decoder.decode(&unit) {
                self.ready.push_back(to_frame(&yuv));
            }
        }
        self.ready.pop_front()
    }
}

fn to_frame(yuv: &openh264::decoder::DecodedYUV<'_>) -> VideoFrame {
    let (width, height) = yuv.dimensions();
    let mut rgba = vec![0u8; width * height * 4];
    yuv.write_rgba8(&mut rgba);
    VideoFrame {
        width: width as u32,
        height: height as u32,
        rgba,
    }
}

/// Rewrites length-prefixed NAL units (as MP4 stores them) with start codes.
fn annex_b(mut data: &[u8], length_size: usize, out: &mut Vec<u8>) {
    while data.len() > length_size {
        let length = data[..length_size]
            .iter()
            .fold(0usize, |n, &b| (n << 8) | usize::from(b));
        let Some(nal) = data.get(length_size..length_size + length) else {
            break;
        };
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        data = &data[length_size + length..];
    }
}

/// Plays a movie's frames on time on a thread of its own. Dropping it
/// stops playback.
pub struct MoviePlayer {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl MoviePlayer {
    /// Opens the video and starts showing it, sending each frame when it's
    /// due. The receiver closes after the last one. The video is opened on
    /// the player's own thread, since FFmpeg's state stays on one thread.
    pub fn start(bytes: Bytes) -> Result<(Self, mpsc::Receiver<BgraFrame>), VoiceError> {
        let (frames, receiver) = mpsc::channel(2);
        let paused = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_paused, thread_stop) = (paused.clone(), stop.clone());
        let (opened_tx, opened) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("crabcord-movie".into())
            .spawn(move || {
                let mut movie = match Movie::open(bytes) {
                    Ok(movie) => {
                        let _ = opened_tx.send(Ok(()));
                        movie
                    }
                    Err(err) => {
                        let _ = opened_tx.send(Err(err));
                        return;
                    }
                };
                let frame_time = movie.frame_time;
                let mut due = Instant::now();
                while !thread_stop.load(Ordering::Relaxed) {
                    if thread_paused.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(20));
                        due = Instant::now();
                        continue;
                    }
                    let Some(frame) = movie.next_frame() else {
                        break;
                    };
                    if let Some(wait) = due.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    }
                    due += frame_time;
                    // If the view is behind, this frame is skipped.
                    if let Err(mpsc::error::TrySendError::Closed(_)) =
                        frames.try_send(BgraFrame::from(frame))
                    {
                        break;
                    }
                }
            })
            .map_err(VoiceError::Thread)?;
        opened.recv().map_err(|_| VoiceError::ThreadGone)??;
        Ok((Self { paused, stop }, receiver))
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }
}

impl Drop for MoviePlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::annex_b;

    #[test]
    fn length_prefixes_become_start_codes() {
        let mut out = Vec::new();
        annex_b(&[0, 0, 0, 2, 0x65, 1, 0, 0, 0, 1, 0x41], 4, &mut out);
        assert_eq!(out, [0, 0, 0, 1, 0x65, 1, 0, 0, 0, 1, 0x41]);
        out.clear();
        // A truncated unit is dropped rather than read past the end.
        annex_b(&[0, 9, 0x65], 2, &mut out);
        assert!(out.is_empty());
    }
}

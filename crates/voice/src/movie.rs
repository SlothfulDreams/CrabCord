//! Video attachments played in chat: MP4 or MOV files with H.264 video,
//! decoded a frame at a time with OpenH264. Their sound is decoded whole by
//! [`crate::clip::decode_any`] and played alongside.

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

/// An H.264 video track, read sample by sample.
pub struct Movie {
    reader: Mp4Reader<Cursor<Vec<u8>>>,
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

impl Movie {
    pub fn open(bytes: Vec<u8>) -> Result<Self, VoiceError> {
        let unreadable = |err: &dyn std::fmt::Display| {
            VoiceError::Capture(format!("can't play this video: {err}"))
        };
        let size = bytes.len() as u64;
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

    /// The next frame in display order, or None at the end.
    pub fn next_frame(&mut self) -> Option<VideoFrame> {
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
    /// Starts showing `movie`, sending each frame when it's due. The
    /// receiver closes after the last one.
    pub fn start(mut movie: Movie) -> (Self, mpsc::Receiver<BgraFrame>) {
        let (frames, receiver) = mpsc::channel(2);
        let paused = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_paused, thread_stop) = (paused.clone(), stop.clone());
        let spawned = std::thread::Builder::new()
            .name("crabcord-movie".into())
            .spawn(move || {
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
            });
        if let Err(err) = spawned {
            tracing::warn!("couldn't start the video: {err}");
        }
        (Self { paused, stop }, receiver)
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

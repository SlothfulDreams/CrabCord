//! Video attachments played in chat: FFmpeg decodes them a frame at a
//! time, and [`MoviePlayer`] shows each frame when it's due. Their sound is
//! decoded whole by [`sound`] and played alongside.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::VoiceError;
use crate::movie_ffmpeg::FfmpegMovie;
use crate::video::BgraFrame;

/// A downloaded video file, shared rather than copied.
#[derive(Clone)]
pub struct Bytes(pub Arc<Vec<u8>>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// A video's sound as mono 48 kHz samples, if it has any that can be read.
pub fn sound(bytes: &Bytes) -> Option<Vec<f32>> {
    crate::clip::decode_any(bytes.clone())
        .ok()
        .or_else(|| crate::movie_ffmpeg::sound(bytes))
}

/// No jump has been asked for.
const NO_SEEK: u64 = u64::MAX;

/// How long a paused player sleeps between looks at what's asked of it.
const PAUSED_POLL: Duration = Duration::from_millis(20);

/// Plays a movie's frames on time on a thread of its own. Dropping it
/// stops playback.
pub struct MoviePlayer {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    /// Where to jump to, in microseconds, or [`NO_SEEK`].
    seek: Arc<AtomicU64>,
    /// When the frame last sent is shown, in microseconds from the start.
    position: Arc<AtomicU64>,
    pub duration: Duration,
}

impl MoviePlayer {
    /// Opens the video and starts showing it from `from`, sending each
    /// frame when it's due. The receiver closes after the last one. The
    /// video is opened on the player's own thread, since FFmpeg's state
    /// stays on one thread.
    pub fn start(
        bytes: Bytes,
        from: Duration,
    ) -> Result<(Self, mpsc::Receiver<BgraFrame>), VoiceError> {
        let (frames, receiver) = mpsc::channel(2);
        let paused = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let seek = Arc::new(AtomicU64::new(NO_SEEK));
        let position = Arc::new(AtomicU64::new(micros(from)));
        let shared = Shared {
            paused: paused.clone(),
            stop: stop.clone(),
            seek: seek.clone(),
            position: position.clone(),
        };
        let (opened_tx, opened) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("crabcord-movie".into())
            .spawn(move || {
                let mut movie = match FfmpegMovie::open(&bytes) {
                    Ok(movie) => {
                        let _ = opened_tx.send(Ok(movie.duration));
                        movie
                    }
                    Err(err) => {
                        let _ = opened_tx.send(Err(err));
                        return;
                    }
                };
                if !from.is_zero() {
                    movie.seek(from);
                }
                shared.play(&mut movie, &frames);
            })
            .map_err(VoiceError::Thread)?;
        let duration = opened.recv().map_err(|_| VoiceError::ThreadGone)??;
        let player = Self {
            paused,
            stop,
            seek,
            position,
            duration,
        };
        Ok((player, receiver))
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// Jumps to `to`. A paused player shows the frame there and stays
    /// paused.
    pub fn seek(&self, to: Duration) {
        self.seek
            .store(micros(to).min(NO_SEEK - 1), Ordering::Relaxed);
    }

    /// When the frame on screen is shown, from the start of the video.
    pub fn position(&self) -> Duration {
        Duration::from_micros(self.position.load(Ordering::Relaxed))
    }
}

impl Drop for MoviePlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn micros(time: Duration) -> u64 {
    u64::try_from(time.as_micros()).unwrap_or(u64::MAX)
}

/// What the player's thread shares with its [`MoviePlayer`].
struct Shared {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    seek: Arc<AtomicU64>,
    position: Arc<AtomicU64>,
}

impl Shared {
    /// Sends the movie's frames as they fall due, until it ends, the
    /// player is dropped or nobody is listening.
    fn play(&self, movie: &mut FfmpegMovie, frames: &mpsc::Sender<BgraFrame>) {
        // The clock: when a frame was sent, and its time in the video.
        // Pausing and jumping restart it.
        let mut clock: Option<(Instant, Duration)> = None;
        // After a jump one frame is shown at once, even if paused.
        let mut jumped = false;
        while !self.stop.load(Ordering::Relaxed) {
            let wanted = self.seek.swap(NO_SEEK, Ordering::Relaxed);
            if wanted != NO_SEEK {
                movie.seek(Duration::from_micros(wanted));
                clock = None;
                jumped = true;
            }
            if self.paused.load(Ordering::Relaxed) && !jumped {
                std::thread::sleep(PAUSED_POLL);
                clock = None;
                continue;
            }
            let Some(frame) = movie.next_frame() else {
                break;
            };
            let time = movie.position();
            let (began, first) = *clock.get_or_insert_with(|| (Instant::now(), time));
            let due = began + time.saturating_sub(first);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            self.position.store(micros(time), Ordering::Relaxed);
            let frame = BgraFrame::from(frame);
            let sent = if std::mem::take(&mut jumped) {
                frames.blocking_send(frame).is_ok()
            } else {
                // If the view is behind, this frame is skipped.
                !matches!(
                    frames.try_send(frame),
                    Err(mpsc::error::TrySendError::Closed(_))
                )
            };
            if !sent {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::movie_ffmpeg::samples;

    /// Every frame a player sends before it finishes.
    fn frames_from(from: Duration) -> (MoviePlayer, usize) {
        let (player, mut frames) =
            MoviePlayer::start(samples::bytes(samples::VP9_OPUS), from).expect("the sample opens");
        let count = std::iter::from_fn(|| frames.blocking_recv()).count();
        (player, count)
    }

    #[test]
    fn a_player_shows_every_frame_and_ends_at_the_last() {
        let (player, count) = frames_from(Duration::ZERO);
        assert_eq!(count, 5);
        assert_eq!(player.position(), Duration::from_millis(800));
    }

    #[test]
    fn a_player_started_part_way_shows_the_rest() {
        let (_player, count) = frames_from(Duration::from_millis(600));
        assert_eq!(count, 2);
    }

    #[test]
    fn a_player_knows_how_long_the_video_is() {
        let (player, _frames) =
            MoviePlayer::start(samples::bytes(samples::VP9_OPUS), Duration::ZERO)
                .expect("the sample opens");
        assert!(player.duration.abs_diff(Duration::from_secs(1)) < Duration::from_millis(100));
    }

    #[test]
    fn a_paused_player_shows_the_frame_it_jumps_to() {
        let (player, mut frames) =
            MoviePlayer::start(samples::bytes(samples::VP9_OPUS), Duration::ZERO)
                .expect("the sample opens");
        frames.blocking_recv().expect("the first frame");
        player.set_paused(true);
        // Whatever was already on its way when the pause landed.
        std::thread::sleep(Duration::from_millis(300));
        while frames.try_recv().is_ok() {}

        player.seek(Duration::from_millis(600));
        frames.blocking_recv().expect("the frame jumped to");
        assert_eq!(player.position(), Duration::from_millis(600));
    }
}

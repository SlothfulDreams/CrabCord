//! Video attachments played in chat, while they download: FFmpeg decodes
//! them a frame at a time, and [`MoviePlayer`] shows each frame when it's
//! due. Their sound is decoded alongside by [`sound_track`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::VoiceError;
use crate::clip::SoundTrack;
use crate::download::Download;
use crate::movie_ffmpeg::FfmpegMovie;
use crate::video::BgraFrame;

/// Starts decoding a video's sound on a thread of its own, as the file
/// downloads and wherever it's played from. The track says whether
/// there's any once the file opens; dropping it stops the decoding.
pub fn sound_track(download: Download) -> Result<SoundTrack, VoiceError> {
    let track = SoundTrack::default();
    let feed = track.feed();
    std::thread::Builder::new()
        .name("crabcord-sound".into())
        .spawn(move || crate::movie_ffmpeg::decode_sound(&download, &feed))
        .map_err(VoiceError::Thread)?;
    Ok(track)
}

/// A frame this far behind its time means playback stalled (the download
/// fell behind, say), and the clock starts again rather than racing to
/// catch up.
const STALLED: Duration = Duration::from_millis(250);

/// A frame this long coming means the download has fallen behind...
const DOWNLOAD_BEHIND: Duration = Duration::from_millis(300);

/// ...and playback waits for this much of the video to arrive before it
/// carries on, rather than stuttering along with the download.
const BUFFER_AHEAD: Duration = Duration::from_secs(3);

/// How often a player waiting for its download looks again.
const BUFFER_POLL: Duration = Duration::from_millis(50);

/// No jump has been asked for.
const NO_SEEK: u64 = u64::MAX;

/// The player isn't fetching a frame.
const NOT_FETCHING: u64 = u64::MAX;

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
    /// The size frames are shrunk to fit in: the width, then the height.
    fit: Arc<AtomicU64>,
    /// Cleared by a jump until the frame it lands on has been sent.
    settled: Arc<AtomicBool>,
    /// When the frame being fetched was asked for, in microseconds since
    /// `began`, or [`NOT_FETCHING`].
    fetching: Arc<AtomicU64>,
    began: Instant,
    pub duration: Duration,
}

impl MoviePlayer {
    /// Opens the video and starts showing it from `from`, sending each
    /// frame when it's due, shrunk to fit in `fit` pixels. The receiver
    /// closes after the last one. The video is opened on the player's own
    /// thread, since FFmpeg's state stays on one thread.
    pub fn start(
        download: Download,
        from: Duration,
        fit: (u32, u32),
    ) -> Result<(Self, mpsc::Receiver<BgraFrame>), VoiceError> {
        let (frames, receiver) = mpsc::channel(2);
        let paused = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let seek = Arc::new(AtomicU64::new(NO_SEEK));
        let position = Arc::new(AtomicU64::new(micros(from)));
        let fit = Arc::new(AtomicU64::new(pack(fit)));
        let settled = Arc::new(AtomicBool::new(true));
        let fetching = Arc::new(AtomicU64::new(NOT_FETCHING));
        let began = Instant::now();
        let shared = Shared {
            paused: paused.clone(),
            stop: stop.clone(),
            seek: seek.clone(),
            position: position.clone(),
            fit: fit.clone(),
            settled: settled.clone(),
            fetching: fetching.clone(),
            began,
        };
        let (opened_tx, opened) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("crabcord-movie".into())
            .spawn(move || {
                let mut movie = match FfmpegMovie::open(&download) {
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
            fit,
            settled,
            fetching,
            began,
            duration,
        };
        Ok((player, receiver))
    }

    /// Whether the picture is where it was last told to jump to. False
    /// from a jump until the frame there has been sent.
    pub fn settled(&self) -> bool {
        self.settled.load(Ordering::Relaxed)
    }

    /// How long the player has been waiting for its next frame: no time
    /// to speak of, unless the download has fallen behind or it's finding
    /// its way after a jump.
    pub fn waiting(&self) -> Duration {
        match self.fetching.load(Ordering::Relaxed) {
            NOT_FETCHING => Duration::ZERO,
            since => self
                .began
                .elapsed()
                .saturating_sub(Duration::from_micros(since)),
        }
    }

    /// Has the frames from here on shrunk to fit in `fit` pixels instead.
    pub fn set_fit(&self, fit: (u32, u32)) {
        self.fit.store(pack(fit), Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// Jumps to `to`. A paused player shows the frame there and stays
    /// paused.
    pub fn seek(&self, to: Duration) {
        self.settled.store(false, Ordering::Relaxed);
        self.seek
            .store(micros(to).min(NO_SEEK - 1), Ordering::Relaxed);
        // That's where it is from now on, though the frame there may be
        // a while coming.
        self.position.store(micros(to), Ordering::Relaxed);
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

/// A width and height in one number, to share between threads.
fn pack((width, height): (u32, u32)) -> u64 {
    u64::from(width) << 32 | u64::from(height)
}

fn unpack(size: u64) -> (u32, u32) {
    ((size >> 32) as u32, size as u32)
}

/// What the player's thread shares with its [`MoviePlayer`].
struct Shared {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    seek: Arc<AtomicU64>,
    position: Arc<AtomicU64>,
    fit: Arc<AtomicU64>,
    settled: Arc<AtomicBool>,
    fetching: Arc<AtomicU64>,
    began: Instant,
}

impl Shared {
    /// Waits for [`BUFFER_AHEAD`] of the video to have arrived, unless
    /// it's stopped or moved meanwhile.
    fn buffer(&self, movie: &FfmpegMovie) {
        while !movie.has_ahead(BUFFER_AHEAD)
            && !self.stop.load(Ordering::Relaxed)
            && self.seek.load(Ordering::Relaxed) == NO_SEEK
        {
            std::thread::sleep(BUFFER_POLL);
        }
    }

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
            movie.fit = unpack(self.fit.load(Ordering::Relaxed));
            self.fetching
                .store(micros(self.began.elapsed()), Ordering::Relaxed);
            let asked = Instant::now();
            let frame = movie.next_frame();
            if asked.elapsed() > DOWNLOAD_BEHIND {
                self.buffer(movie);
                clock = None;
            }
            self.fetching.store(NOT_FETCHING, Ordering::Relaxed);
            let Some(frame) = frame else {
                break;
            };
            let time = movie.position();
            let now = Instant::now();
            let (began, first) = *clock.get_or_insert((now, time));
            let due = began + time.saturating_sub(first);
            if let Some(wait) = due.checked_duration_since(now) {
                std::thread::sleep(wait);
            } else if now.duration_since(due) > STALLED {
                clock = Some((now, time));
            }
            // A jump was asked for while this frame was on its way; it
            // belongs to where playback was.
            if self.seek.load(Ordering::Relaxed) != NO_SEEK {
                continue;
            }
            self.position.store(micros(time), Ordering::Relaxed);
            let frame = BgraFrame::from(frame);
            let sent = if std::mem::take(&mut jumped) {
                self.settled.store(true, Ordering::Relaxed);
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
    use crate::download::tests::served;
    use crate::movie_ffmpeg::samples;

    /// Large enough that the samples play at their own size.
    const WHOLE: (u32, u32) = (1920, 1080);

    /// Every frame a player sends before it finishes.
    fn frames_from(from: Duration) -> (MoviePlayer, usize) {
        let (player, mut frames) =
            MoviePlayer::start(samples::bytes(samples::VP9_OPUS), from, WHOLE)
                .expect("the sample opens");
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
    fn a_video_plays_while_it_downloads() {
        // The MP4's index follows its pictures; a file this small is read
        // straight through to it rather than skipped ahead in.
        for (name, file) in [("webm", samples::VP9_OPUS), ("mp4", samples::HEVC_AAC)] {
            let download = served(file, 256);
            let (_player, mut frames) =
                MoviePlayer::start(download, Duration::ZERO, WHOLE).expect("the sample opens");
            let shown = std::iter::from_fn(|| frames.blocking_recv()).count();
            assert_eq!(shown, 5, "{name}");
        }
    }

    #[test]
    fn a_videos_sound_is_decoded_as_it_downloads() {
        let download = served(samples::VP9_OPUS, 256);
        let track = sound_track(download).expect("the thread starts");
        let ready = Instant::now() + Duration::from_secs(5);
        while !track.has(40_000) && Instant::now() < ready {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(track.audible(), Some(true));
        assert!(track.has(40_000));
    }

    #[test]
    fn a_player_knows_how_long_the_video_is() {
        let (player, _frames) =
            MoviePlayer::start(samples::bytes(samples::VP9_OPUS), Duration::ZERO, WHOLE)
                .expect("the sample opens");
        assert!(player.duration.abs_diff(Duration::from_secs(1)) < Duration::from_millis(100));
    }

    #[test]
    fn a_paused_player_shows_the_frame_it_jumps_to() {
        let (player, mut frames) =
            MoviePlayer::start(samples::bytes(samples::VP9_OPUS), Duration::ZERO, WHOLE)
                .expect("the sample opens");
        frames.blocking_recv().expect("the first frame");
        player.set_paused(true);
        // Whatever was already on its way when the pause landed.
        std::thread::sleep(Duration::from_millis(300));
        while frames.try_recv().is_ok() {}

        assert!(player.settled());
        player.seek(Duration::from_millis(600));
        assert!(!player.settled(), "the frame there is still to come");
        frames.blocking_recv().expect("the frame jumped to");
        assert_eq!(player.position(), Duration::from_millis(600));
        assert!(player.settled());
    }

    #[test]
    fn a_player_says_how_long_it_has_waited_for_the_download() {
        // Its index comes first, so it opens and plays with what follows
        // still on its way.
        let file = samples::H264_AAC;
        // The download stops short of the end, until it's told to carry on.
        let (carry_on, held) = std::sync::mpsc::channel::<()>();
        let (front, fed) = std::sync::mpsc::channel();
        let download = Download::start(file.len() as u64, move |feed| {
            let _ = front.send(feed);
        });
        let feed = fed.recv().unwrap();
        let (most, rest) = file.split_at(file.len() - 64);
        feed.push(most);
        let arriving = std::thread::spawn(move || {
            if held.recv().is_ok() {
                feed.push(rest);
            }
        });
        let (player, mut frames) =
            MoviePlayer::start(download, Duration::ZERO, WHOLE).expect("the sample opens");
        frames.blocking_recv().expect("the first frame");
        assert!(player.waiting() < Duration::from_millis(250));

        let stalled = Instant::now();
        while player.waiting() < Duration::from_millis(100) {
            assert!(
                stalled.elapsed() < Duration::from_secs(5),
                "it never stalls"
            );
            std::thread::sleep(Duration::from_millis(10));
            while frames.try_recv().is_ok() {}
        }
        carry_on.send(()).unwrap();
        while frames.blocking_recv().is_some() {}
        assert_eq!(player.waiting(), Duration::ZERO);
        arriving.join().unwrap();
    }

    #[test]
    fn frames_fit_the_size_theyre_shown_at() {
        let (player, mut frames) =
            MoviePlayer::start(samples::bytes(samples::VP9_OPUS), Duration::ZERO, (32, 32))
                .expect("the sample opens");
        let small = frames.blocking_recv().expect("the first frame");
        assert_eq!((small.width, small.height), (32, 24));

        // Shown larger from here on, as when going full screen.
        player.set_paused(true);
        std::thread::sleep(Duration::from_millis(300));
        while frames.try_recv().is_ok() {}
        player.set_fit(WHOLE);
        player.seek(Duration::from_millis(600));
        let large = frames.blocking_recv().expect("the frame jumped to");
        assert_eq!((large.width, large.height), (64, 48));
    }
}

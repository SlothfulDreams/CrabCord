//! A video attachment playing in chat. It starts downloading on the first
//! click and plays in place as it arrives, with its sound, and a bar along
//! the bottom to pause it, move through it and change its volume.

use std::sync::Arc;
use std::time::Duration;

use crabcord_voice::clip::{ClipPlayer, SoundTrack};
use crabcord_voice::download::Download;
use crabcord_voice::movie::{self, MoviePlayer};
use crabcord_voice::video::BgraFrame;
use futures_util::StreamExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use tokio::sync::mpsc;

use super::voice_message::clock;
use crate::settings::AppSettings;
use crate::theme::palette;

/// Hover group for the video and the bar that shows over it.
const GROUP: &str = "inline-video";

/// Videos narrower than this have no room for a volume slider beside the
/// seek bar; they keep the mute button.
const VOLUME_SLIDER_MIN_WIDTH: u32 = 320;

/// Samples in a second of decoded sound.
const SOUND_RATE: f64 = 48_000.0;

/// How far the sound may run from the picture before it's started again
/// in step; a stall in the download can leave them apart.
const DRIFT: Duration = Duration::from_millis(300);

enum State {
    Loading,
    Playing,
    Paused,
    Ended,
    Failed(String),
}

pub struct InlineVideo {
    url: String,
    /// Shown before the first frame, and if the video can't be played.
    poster: String,
    size: (u32, u32),
    /// The file's size in bytes.
    length: u64,
    state: State,
    download: Option<Download>,
    frame: Option<Arc<RenderImage>>,
    player: Option<MoviePlayer>,
    /// The sound, decoded as the file arrives.
    sound: Option<SoundTrack>,
    audio: Option<ClipPlayer>,
    /// Counts the times the sound was started or stopped, so speakers that
    /// open late for an earlier start are dropped.
    audio_starts: u64,
    /// How long the video is, once it has opened.
    duration: Duration,
    /// Where playback is; kept while paused and after the end.
    position: Duration,
    /// From 0 to 1, on top of the app's output volume.
    volume: f32,
    muted: bool,
    /// Where playback is, from 0 to 1.
    seek_bar: Entity<SliderState>,
    /// The volume, in percent.
    volume_bar: Entity<SliderState>,
    /// The seek bar is being dragged, so playback mustn't move it.
    scrubbing: bool,
    _frames: Option<Task<()>>,
    _bars: [Subscription; 2],
}

impl InlineVideo {
    /// Starts downloading and playing `url`, a file `length` bytes long,
    /// shown at `size`.
    pub fn new(
        url: String,
        poster: String,
        size: (u32, u32),
        length: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let seek_bar = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.001));
        let volume_bar = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(100.)
        });
        let bars = [
            cx.subscribe_in(&seek_bar, window, Self::on_seek_bar),
            cx.subscribe_in(&volume_bar, window, Self::on_volume_bar),
        ];
        let mut this = Self {
            url,
            poster,
            size,
            length,
            state: State::Loading,
            download: None,
            frame: None,
            player: None,
            sound: None,
            audio: None,
            audio_starts: 0,
            duration: Duration::ZERO,
            position: Duration::ZERO,
            volume: 1.0,
            muted: false,
            seek_bar,
            volume_bar,
            scrubbing: false,
            _frames: None,
            _bars: bars,
        };
        this.load(window, cx);
        cx.on_release_in(window, |this, window, cx| {
            if let Some(frame) = this.frame.take() {
                cx.drop_image(frame, Some(window));
            }
            // Whatever is still downloading or decoding it stops.
            if let Some(download) = &this.download {
                download.fail("the video was closed");
            }
        })
        .detach();
        this
    }

    /// Starts the download, and playback with it.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (download, tails) = Download::new(self.length);
        crate::session::runtime().spawn(fetch(self.url.clone(), download.clone(), tails));
        match movie::sound_track(download.clone()) {
            Ok(track) => self.sound = Some(track),
            // It still plays, silently.
            Err(err) => tracing::warn!("a video's sound couldn't be decoded: {err}"),
        }
        self.download = Some(download);
        self.play_from(Duration::ZERO, window, cx);
    }

    /// Plays from `from`, opening the video again.
    fn play_from(&mut self, from: Duration, window: &mut Window, cx: &mut Context<Self>) {
        let Some(download) = self.download.clone() else {
            return;
        };
        self.state = State::Loading;
        self.position = from;
        self._frames = Some(cx.spawn_in(window, async move |this, cx| {
            // This waits for enough of the file to arrive to open it.
            let started = cx
                .background_executor()
                .spawn(async move { MoviePlayer::start(download, from) })
                .await;
            let mut frames = match started {
                Ok((player, frames)) => {
                    let started = this.update(cx, |this, cx| {
                        this.duration = player.duration;
                        this.player = Some(player);
                        this.state = State::Playing;
                        this.start_sound(cx);
                        cx.notify();
                    });
                    if started.is_err() {
                        return;
                    }
                    frames
                }
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.state = State::Failed(err.to_string());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            while let Some(frame) = frames.recv().await {
                let shown = this.update_in(cx, |this, window, cx| this.show(frame, window, cx));
                if shown.is_err() {
                    return;
                }
            }
            this.update_in(cx, |this, window, cx| this.finish(window, cx))
                .ok();
        }));
        cx.notify();
    }

    /// Puts a frame on screen.
    fn show(&mut self, frame: BgraFrame, window: &mut Window, cx: &mut Context<Self>) {
        // The window has to be named: while it's being updated, as it is
        // here, it isn't among the windows `drop_image` searches, and the
        // frame's texture would stay on the GPU for good.
        if let Some(old) = self.frame.take() {
            cx.drop_image(old, Some(window));
        }
        self.frame = crate::voice::to_render_image(frame);
        if let Some(player) = &self.player
            && !self.scrubbing
        {
            self.position = player.position();
            self.move_seek_bar(window, cx);
            self.keep_sound_in_step(cx);
        }
        cx.notify();
    }

    /// Starts the sound again from where the picture is, if it has run
    /// away from it and that part of it has been decoded.
    fn keep_sound_in_step(&mut self, cx: &mut Context<Self>) {
        let (Some(audio), Some(track)) = (&self.audio, &self.sound) else {
            return;
        };
        let heard = Duration::from_secs_f64(audio.position() as f64 / SOUND_RATE);
        let decoded = Duration::from_secs_f64(track.decoded().0 as f64 / SOUND_RATE);
        if heard.abs_diff(self.position) > DRIFT && decoded > self.position {
            self.stop_sound();
            self.start_sound(cx);
        }
    }

    /// The last frame has been shown.
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::Ended;
        self.player = None;
        self.stop_sound();
        if !self.scrubbing {
            self.position = self.duration;
            self.move_seek_bar(window, cx);
        }
        cx.notify();
    }

    /// Moves the seek bar's thumb to where playback is.
    fn move_seek_bar(&self, window: &mut Window, cx: &mut Context<Self>) {
        let at = fraction(self.position, self.duration);
        self.seek_bar
            .update(cx, |bar, cx| bar.set_value(at, window, cx));
    }

    fn on_seek_bar(
        &mut self,
        _: &Entity<SliderState>,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // The time follows the thumb; the picture catches up on release.
            SliderEvent::Change(value) => {
                self.scrubbing = true;
                self.position = self.duration.mul_f32(value.start().clamp(0., 1.));
                cx.notify();
            }
            SliderEvent::Release(value) => {
                self.scrubbing = false;
                let to = self.duration.mul_f32(value.start().clamp(0., 1.));
                self.seek(to, window, cx);
            }
        }
    }

    fn on_volume_bar(
        &mut self,
        _: &Entity<SliderState>,
        event: &SliderEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
        self.volume = (value.start() / 100.).clamp(0., 1.);
        self.muted = false;
        self.apply_volume(cx);
        cx.notify();
    }

    /// Jumps to `to`: playing carries on from there, and a paused video
    /// shows the frame there.
    fn seek(&mut self, to: Duration, window: &mut Window, cx: &mut Context<Self>) {
        match self.state {
            State::Playing | State::Paused => {
                self.position = to;
                if let Some(player) = &self.player {
                    player.seek(to);
                }
                self.stop_sound();
                if matches!(self.state, State::Playing) {
                    self.start_sound(cx);
                }
            }
            State::Ended => self.play_from(to, window, cx),
            State::Loading | State::Failed(_) => {}
        }
        cx.notify();
    }

    /// How loud the sound plays: the video's volume on top of the app's.
    fn loudness(&self, cx: &App) -> f32 {
        if self.muted {
            0.
        } else {
            self.volume * AppSettings::get(cx).output_volume
        }
    }

    fn apply_volume(&self, cx: &App) {
        if let Some(audio) = &self.audio {
            audio.set_volume(self.loudness(cx));
        }
    }

    /// Whether the file is known to have sound.
    fn has_sound(&self) -> bool {
        self.sound
            .as_ref()
            .is_some_and(|track| track.audible() == Some(true))
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        self.apply_volume(cx);
        cx.notify();
    }

    fn stop_sound(&mut self) {
        self.audio = None;
        self.audio_starts += 1;
    }

    /// Plays the sound from where the picture is.
    fn start_sound(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.sound.clone() else {
            return;
        };
        self.audio_starts += 1;
        let start = self.audio_starts;
        let from = (self.position.as_secs_f64() * SOUND_RATE) as usize;
        let output = AppSettings::get(cx).output_device.clone();
        let volume = self.loudness(cx);
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { ClipPlayer::start_track(track, from, output, volume) })
                .await;
            this.update(cx, |this, cx| match started {
                // Paused, stopped or moved while the speakers opened.
                Ok(audio) if this.audio_starts == start => {
                    audio.set_volume(this.loudness(cx));
                    this.audio = Some(audio);
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("couldn't play the video's sound: {err}"),
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.state {
            State::Playing => {
                if let Some(player) = &self.player {
                    player.set_paused(true);
                    self.position = player.position();
                }
                self.stop_sound();
                self.state = State::Paused;
            }
            State::Paused => {
                if let Some(player) = &self.player {
                    player.set_paused(false);
                }
                self.state = State::Playing;
                self.start_sound(cx);
            }
            State::Ended => self.play_from(Duration::ZERO, window, cx),
            State::Loading | State::Failed(_) => cx.open_url(&self.url),
        }
        cx.notify();
    }

    /// The bar along the bottom: play or pause, the time, the seek bar and
    /// the volume.
    fn controls(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let playing = matches!(self.state, State::Playing);
        let button = |id: &'static str, icon: IconName| {
            div()
                .id(id)
                .flex_none()
                .cursor_pointer()
                .child(Icon::new(icon).size_4())
        };
        let (play_icon, volume_icon) = (
            match self.state {
                State::Playing => IconName::Pause,
                State::Ended => IconName::RotateCcw,
                _ => IconName::Play,
            },
            if self.muted || self.volume == 0. {
                IconName::VolumeX
            } else {
                IconName::Volume2
            },
        );
        div()
            .id("video-controls")
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(32.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .bg(gpui_kit::black().opacity(0.6))
            .text_color(gpui_kit::white())
            .text_xs()
            // While playing, the bar only shows with the pointer over the video.
            .when(playing, |s| {
                s.opacity(0.).group_hover(GROUP, |s| s.opacity(1.))
            })
            // A press on the bar is the bar's, not the picture's.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                button("video-play", play_icon)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx))),
            )
            .child(div().flex_none().child(format!(
                "{} / {}",
                clock(self.position.as_secs_f64()),
                clock(self.duration.as_secs_f64())
            )))
            .child(div().flex_1().child(Slider::new(&self.seek_bar)))
            .when(self.has_sound(), |s| {
                s.child(
                    button("video-mute", volume_icon)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                )
                .when(self.size.0 >= VOLUME_SLIDER_MIN_WIDTH, |s| {
                    s.child(
                        div()
                            .flex_none()
                            .w(px(56.))
                            .child(Slider::new(&self.volume_bar)),
                    )
                })
            })
    }
}

/// Downloads `url` into `download` from the front, and its end out of
/// turn if a reader asks for it.
async fn fetch(url: String, download: Download, mut tails: mpsc::UnboundedReceiver<u64>) {
    let front = fetch_from(&url, 0, |bytes| download.push(bytes));
    tokio::pin!(front);
    let mut tail_asked = false;
    let finished = loop {
        tokio::select! {
            finished = &mut front => break finished,
            Some(from) = tails.recv(), if !tail_asked => {
                tail_asked = true;
                tokio::spawn(fetch_tail(url.clone(), from, download.clone()));
            }
        }
    };
    match finished {
        Ok(true) => {}
        Ok(false) => download.fail("the download ended early"),
        Err(err) => download.fail(format!("the download failed: {err}")),
    }
}

/// Downloads the end of the file, from `from`, ahead of the rest.
async fn fetch_tail(url: String, from: u64, download: Download) {
    let fetched = fetch_from(&url, from, |bytes| download.push_tail(bytes)).await;
    if !matches!(fetched, Ok(true)) {
        tracing::debug!("couldn't fetch the end of a video ahead of the rest");
        download.drop_tail();
    }
}

/// Downloads `url` from byte `from`, handing `push` each piece until it
/// says it wants no more. Whether it got all it wanted.
async fn fetch_from(
    url: &str,
    from: u64,
    mut push: impl FnMut(&[u8]) -> bool,
) -> anyhow::Result<bool> {
    let response = crabcord_api::http::open_media(url, from).await?;
    if from > 0 && response.status() != wreq::StatusCode::PARTIAL_CONTENT {
        anyhow::bail!("the server sent the whole file");
    }
    let mut pieces = response.bytes_stream();
    while let Some(piece) = pieces.next().await {
        if !push(&piece?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// How far through `duration` a `position` is, from 0 to 1.
fn fraction(position: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 0.;
    }
    (position.as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.)
}

impl Render for InlineVideo {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let (width, height) = self.size;
        let picture = match &self.frame {
            Some(frame) => img(frame.clone()).size_full().into_any_element(),
            None => img(self.poster.clone()).size_full().into_any_element(),
        };
        let overlay = match &self.state {
            State::Playing => None,
            State::Loading => Some(div().text_sm().child("Loading…").into_any_element()),
            State::Paused => Some(Icon::new(IconName::Play).size_6().into_any_element()),
            State::Ended => Some(Icon::new(IconName::RotateCcw).size_6().into_any_element()),
            State::Failed(err) => Some(
                div()
                    .p_2()
                    .text_xs()
                    .child(format!("{err} Click to open it."))
                    .into_any_element(),
            ),
        };
        let controls = matches!(self.state, State::Playing | State::Paused | State::Ended)
            .then(|| self.controls(cx));
        div()
            .id("inline-video")
            .group(GROUP)
            .relative()
            .w(px(width as f32))
            .h(px(height as f32))
            .rounded_md()
            .overflow_hidden()
            .bg(gpui_kit::black())
            .cursor_pointer()
            .child(picture)
            .when_some(overlay, |s, overlay| {
                s.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .min_w(px(48.))
                                .h(px(48.))
                                .px_3()
                                .rounded_full()
                                .bg(gpui_kit::black().opacity(0.6))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(gpui_kit::white())
                                .child(overlay),
                        ),
                )
            })
            .children(controls)
            .border_1()
            .border_color(palette.divider)
            .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, fraction};

    #[test]
    fn fraction_is_how_far_through_the_video() {
        assert_eq!(
            fraction(Duration::from_secs(3), Duration::from_secs(12)),
            0.25
        );
    }

    #[test]
    fn fraction_of_a_video_with_no_length_is_the_start() {
        assert_eq!(fraction(Duration::from_secs(3), Duration::ZERO), 0.);
    }

    #[test]
    fn fraction_never_passes_the_end() {
        assert_eq!(
            fraction(Duration::from_secs(20), Duration::from_secs(12)),
            1.
        );
    }
}

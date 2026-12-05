//! A video attachment playing in chat. It starts downloading on the first
//! click and plays in place as it arrives, with its sound, and a bar along
//! the bottom to pause it, move through it, change its volume and show it
//! full screen.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crabcord_voice::clip::{ClipPlayer, SoundTrack};
use crabcord_voice::download::{Download, Feed, Urgency};
use crabcord_voice::movie::{self, MoviePlayer};
use crabcord_voice::video::BgraFrame;
use futures::StreamExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::voice_message::clock;
use crate::settings::AppSettings;
use crate::theme::palette;

/// Hover group for the video and the bar that shows over it.
const GROUP: &str = "inline-video";

/// Videos narrower than this have no room for a volume slider or the
/// video's length beside the seek bar; they keep the mute button and the
/// time it's at.
const ROOMY_WIDTH: u32 = 320;

/// Samples in a second of decoded sound.
const SOUND_RATE: f64 = 48_000.0;

/// How far the sound may run from the picture before it's started again
/// in step; a stall in the download can leave them apart.
const DRIFT: Duration = Duration::from_millis(300);

/// A frame that has been this long coming means the video is waiting for
/// its download, and says so.
const BUFFERING: Duration = Duration::from_millis(400);

/// How much sound has to be decoded ahead before a video that ran out of
/// it plays on, in samples.
const SOUND_BUFFER: usize = 3 * SOUND_RATE as usize;

/// How often a playing video is checked for having stalled.
const BUFFERING_POLL: Duration = Duration::from_millis(200);

/// How long the bar stays over a full-screen video after the pointer or
/// a key last moved.
const BAR_LINGERS: Duration = Duration::from_secs(3);

/// How far the arrow keys move through a full-screen video.
const SKIP: Duration = Duration::from_secs(5);

/// Emitted when the video goes full screen or comes back to the chat, so
/// the chat shows it in the right place.
pub struct Resized;

impl EventEmitter<Resized> for InlineVideo {}

/// What a full-screen video remembers, to put things back afterwards.
struct Expanded {
    /// The window was full screen already, and stays so.
    window_was_fullscreen: bool,
    /// The window has gone full screen for the video. If it stops being
    /// so some other way, the video goes back to the chat.
    window_went_fullscreen: bool,
    /// What had the keyboard.
    focused: Option<FocusHandle>,
}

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
    /// Converted once here rather than on every frame it's drawn.
    poster: ImageSource,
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
    /// The sound is to start with the next frame: the picture is on its
    /// way to where it was sent, or waiting for its download.
    sound_waits: bool,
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
    /// Playing, but waiting for the frame that comes next, or for its
    /// sound.
    buffering: bool,
    /// The picture is held still while the sound catches up with it.
    held_for_sound: bool,
    /// The pixels frames are being decoded to fit in.
    fitted: (u32, u32),
    /// Set while the video fills the window.
    expanded: Option<Expanded>,
    /// Takes the keyboard while the video is full screen.
    focus: FocusHandle,
    /// When the pointer or a key last moved over the full-screen video.
    stirred: Instant,
    /// Runs while the bar shows over a full-screen video, and hides it
    /// once nothing has stirred for a while.
    bar_lingering: Option<Task<()>>,
    _frames: Option<Task<()>>,
    _buffering: Task<()>,
    _subscriptions: [Subscription; 3],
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
        let subscriptions = [
            cx.subscribe_in(&seek_bar, window, Self::on_seek_bar),
            cx.subscribe_in(&volume_bar, window, Self::on_volume_bar),
            cx.observe_window_bounds(window, Self::on_window_resized),
        ];
        let mut this = Self {
            url,
            poster: poster.into(),
            size,
            length,
            state: State::Loading,
            download: None,
            frame: None,
            player: None,
            sound: None,
            audio: None,
            audio_starts: 0,
            sound_waits: false,
            duration: Duration::ZERO,
            position: Duration::ZERO,
            volume: 1.0,
            muted: false,
            seek_bar,
            volume_bar,
            scrubbing: false,
            buffering: false,
            held_for_sound: false,
            fitted: (0, 0),
            expanded: None,
            focus: cx.focus_handle(),
            stirred: Instant::now(),
            bar_lingering: None,
            _frames: None,
            _buffering: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(BUFFERING_POLL).await;
                    if this.update(cx, Self::check_buffering).is_err() {
                        return;
                    }
                }
            }),
            _subscriptions: subscriptions,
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
            if let Some(expanded) = &this.expanded
                && !expanded.window_was_fullscreen
                && window.is_fullscreen()
            {
                window.toggle_fullscreen();
            }
        })
        .detach();
        this
    }

    /// Starts the download, and playback with it.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url.clone();
        let download = Download::start(self.length, move |feed| {
            crate::session::runtime().spawn(fetch(url.clone(), feed));
        });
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
        let fit = self.fit(window);
        self.fitted = fit;
        self._frames = Some(cx.spawn_in(window, async move |this, cx| {
            // This waits for enough of the file to arrive to open it.
            let started = cx
                .background_executor()
                .spawn(async move { MoviePlayer::start(download, from, fit) })
                .await;
            let mut frames = match started {
                Ok((player, frames)) => {
                    let started = this.update(cx, |this, cx| {
                        this.duration = player.duration;
                        this.player = Some(player);
                        this.state = State::Playing;
                        this.sound_waits = true;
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
        self.frame = crate::session::to_render_image(frame);
        // One last frame may still come once it's held for its sound.
        if self.held_for_sound {
            cx.notify();
            return;
        }
        self.buffering = false;
        let Some(player) = &self.player else {
            cx.notify();
            return;
        };
        let settled = player.settled();
        if !self.scrubbing {
            self.position = player.position();
            self.move_seek_bar(window, cx);
        }
        // A paused video shows the frame it was moved to, silently.
        if matches!(self.state, State::Playing) {
            if !self.sound_waits {
                self.keep_sound_in_step(cx);
            } else if settled {
                self.sound_waits = false;
                self.start_sound(cx);
            }
        }
        cx.notify();
    }

    /// Notices the picture stalling for want of its download. The sound
    /// stops with it, and both carry on with the next frame.
    fn check_buffering(&mut self, cx: &mut Context<Self>) {
        let playing = matches!(self.state, State::Playing);
        let track = self.audible_sound();
        let at = sample_at(self.position);
        if self.held_for_sound {
            // Enough of it now to play on without stopping again at once.
            if !playing || track.is_none_or(|track| track.ready(at, SOUND_BUFFER)) {
                self.hold_for_sound(false);
                cx.notify();
            }
            return;
        }
        let picture_stalled = self
            .player
            .as_ref()
            .is_some_and(|player| player.waiting() > BUFFERING);
        // The sound is decoded from the same download, a little ahead of
        // the picture, so it runs out first.
        let sound_ran_out = !self.sound_waits && track.is_some_and(|track| !track.ready(at, 1));
        if playing && !self.buffering && (picture_stalled || sound_ran_out) {
            self.buffering = true;
            self.stop_sound();
            self.sound_waits = true;
            if sound_ran_out {
                self.hold_for_sound(true);
            }
            cx.notify();
        }
    }

    /// Holds the picture still while the sound catches up, or lets it go.
    fn hold_for_sound(&mut self, hold: bool) {
        if self.held_for_sound != hold {
            self.held_for_sound = hold;
            if let Some(player) = &self.player {
                player.set_paused(hold);
            }
        }
        if !hold {
            self.buffering = false;
        }
    }

    /// Starts the sound again from where the picture is, if it has run
    /// away from it and that part of it has been decoded.
    fn keep_sound_in_step(&mut self, cx: &mut Context<Self>) {
        let (Some(audio), Some(track)) = (&self.audio, &self.sound) else {
            return;
        };
        let heard = Duration::from_secs_f64(audio.position() as f64 / SOUND_RATE);
        if heard.abs_diff(self.position) > DRIFT && track.has(sample_at(self.position)) {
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
                // Wherever it lands, the sound is looked at afresh.
                self.hold_for_sound(false);
                self.position = to;
                if let Some(player) = &self.player {
                    player.seek(to);
                }
                // The sound is decoded from there at once, paused or not.
                if let Some(track) = &self.sound {
                    track.seek(sample_at(to));
                }
                // It starts again with the frame there.
                self.stop_sound();
                self.sound_waits = true;
            }
            State::Ended => self.play_from(to, window, cx),
            State::Loading | State::Failed(_) => {}
        }
        cx.notify();
    }

    /// Moves [`SKIP`] through the video, backwards if `back`.
    fn skip(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let to = if back {
            self.position.saturating_sub(SKIP)
        } else {
            (self.position + SKIP).min(self.duration)
        };
        self.seek(to, window, cx);
        self.move_seek_bar(window, cx);
    }

    /// Where playback is, and whether it's moving (not paused, loading,
    /// buffering or ended).
    pub fn progress(&self) -> (Duration, bool) {
        let moving = matches!(self.state, State::Playing) && !self.buffering;
        (self.position, moving)
    }

    /// The size the chat shows the video at.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Whether it has played to its end and been left there.
    pub fn has_ended(&self) -> bool {
        matches!(self.state, State::Ended)
    }

    /// Whether the video fills the window rather than sitting in the chat.
    pub fn is_expanded(&self) -> bool {
        self.expanded.is_some()
    }

    /// The pixels the video is shown in, which its frames are decoded to
    /// fit.
    fn fit(&self, window: &Window) -> (u32, u32) {
        let scale = window.scale_factor();
        let pixels = |length: f32| (length * scale).ceil() as u32;
        if self.is_expanded() {
            let viewport = window.viewport_size();
            (
                pixels(viewport.width.into()),
                pixels(viewport.height.into()),
            )
        } else {
            (pixels(self.size.0 as f32), pixels(self.size.1 as f32))
        }
    }

    /// Has frames decoded at the size they're now shown at, if that has
    /// changed.
    fn refit(&mut self, window: &Window) {
        let fit = self.fit(window);
        let Some(player) = self.player.as_ref().filter(|_| fit != self.fitted) else {
            return;
        };
        self.fitted = fit;
        player.set_fit(fit);
        // A paused video shows its frame again, at the new size.
        if matches!(self.state, State::Paused) {
            player.seek(self.position);
        }
    }

    /// Fills the screen with the video, or puts it back in the chat.
    fn toggle_expanded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.expanded.take() {
            Some(expanded) => {
                if !expanded.window_was_fullscreen && window.is_fullscreen() {
                    window.toggle_fullscreen();
                }
                if let Some(focused) = expanded.focused {
                    window.focus(&focused, cx);
                }
                self.bar_lingering = None;
            }
            None => {
                let window_was_fullscreen = window.is_fullscreen();
                if !window_was_fullscreen {
                    window.toggle_fullscreen();
                }
                self.expanded = Some(Expanded {
                    window_was_fullscreen,
                    window_went_fullscreen: false,
                    focused: window.focused(cx),
                });
                window.focus(&self.focus, cx);
                self.stir(cx);
            }
        }
        self.refit(window);
        cx.emit(Resized);
        cx.notify();
    }

    /// The window changed size: as it does on its way to full screen, and
    /// when something else takes it out of full screen again.
    fn on_window_resized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(expanded) = &mut self.expanded {
            if window.is_fullscreen() {
                expanded.window_went_fullscreen = true;
            } else if expanded.window_went_fullscreen && !expanded.window_was_fullscreen {
                self.toggle_expanded(window, cx);
                return;
            }
        }
        self.refit(window);
    }

    /// The pointer or a key moved over the full-screen video: its bar
    /// shows, until nothing has for [`BAR_LINGERS`].
    fn stir(&mut self, cx: &mut Context<Self>) {
        self.stirred = Instant::now();
        if self.bar_lingering.is_some() {
            return;
        }
        self.bar_lingering = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(left) = this.read_with(cx, |this, _| {
                    (this.stirred + BAR_LINGERS).checked_duration_since(Instant::now())
                }) else {
                    return;
                };
                match left {
                    Some(left) => cx.background_executor().timer(left).await,
                    None => break,
                }
            }
            this.update(cx, |this, cx| {
                this.bar_lingering = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// The keys a full-screen video answers to.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_expanded() || event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" | "f" => self.toggle_expanded(window, cx),
            "space" | "k" => self.toggle(window, cx),
            "left" => self.skip(true, window, cx),
            "right" => self.skip(false, window, cx),
            "m" => self.toggle_mute(cx),
            _ => return,
        }
        if self.is_expanded() {
            self.stir(cx);
        }
        cx.stop_propagation();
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

    /// The sound, if the file is known to have any.
    fn audible_sound(&self) -> Option<&SoundTrack> {
        self.sound
            .as_ref()
            .filter(|track| track.audible() == Some(true))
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
        let from = sample_at(self.position);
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
                self.held_for_sound = false;
                self.buffering = false;
                self.stop_sound();
                self.state = State::Paused;
            }
            State::Paused => {
                if let Some(player) = &self.player {
                    player.set_paused(false);
                }
                self.state = State::Playing;
                // Still on its way to where it was moved while paused, the
                // sound waits for it as it does when playing.
                if !self.sound_waits {
                    self.start_sound(cx);
                }
            }
            State::Ended => self.play_from(Duration::ZERO, window, cx),
            // It starts by itself in a moment.
            State::Loading => {}
            State::Failed(_) => cx.open_url(&self.url),
        }
        cx.notify();
    }

    /// The bar along the bottom: play or pause, the time, the seek bar,
    /// the volume and full screen.
    fn controls(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let playing = matches!(self.state, State::Playing);
        let expanded = self.is_expanded();
        // A narrow video keeps what room it has for the seek bar.
        let roomy = expanded || self.size.0 >= ROOMY_WIDTH;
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
            .bg(black().opacity(0.6))
            .text_color(white())
            .text_xs()
            // While playing, the bar only shows with the pointer over the
            // video; full screen it always is, so there it shows for a
            // while after the pointer moves.
            .when(playing && !expanded, |s| {
                s.opacity(0.).group_hover(GROUP, |s| s.opacity(1.))
            })
            .when(playing && expanded && self.bar_lingering.is_none(), |s| {
                s.opacity(0.)
            })
            // A press on the bar is the bar's, not the picture's.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                button("video-play", play_icon)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx))),
            )
            .child(div().flex_none().child(if roomy {
                format!(
                    "{} / {}",
                    clock(self.position.as_secs_f64()),
                    clock(self.duration.as_secs_f64())
                )
            } else {
                clock(self.position.as_secs_f64())
            }))
            .child(div().flex_1().child(Slider::new(&self.seek_bar)))
            .when(self.audible_sound().is_some(), |s| {
                s.child(
                    button("video-mute", volume_icon)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                )
                .when(roomy, |s| {
                    s.child(
                        div()
                            .flex_none()
                            .w(px(56.))
                            .child(Slider::new(&self.volume_bar)),
                    )
                })
            })
            .child(
                button(
                    "video-expand",
                    if expanded {
                        IconName::Minimize
                    } else {
                        IconName::Maximize
                    },
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_expanded(window, cx))),
            )
    }
}

/// How many times in a row a download that got nowhere is tried again.
const FETCH_RETRIES: u32 = 3;

/// How long a download that broke off waits before it's tried again.
const FETCH_RETRY_AFTER: Duration = Duration::from_secs(1);

/// How often a download held back for a more urgent one looks again.
const HELD_POLL: Duration = Duration::from_millis(50);

/// How long nobody must have been stuck for a held download to carry on,
/// so it doesn't stop and start with every stutter.
const HELD_UNTIL_CLEAR_FOR: Duration = Duration::from_secs(2);

/// How a try at downloading part of a video ended.
enum Fetched {
    /// The download has all it wanted from there.
    Done,
    /// It was dropped to leave the connection to a part that's being
    /// waited for.
    Held,
    /// It broke off; picking up where it stopped may work.
    Broken(String),
    /// Trying again won't help.
    Refused(String),
}

/// Downloads a stretch of the video at `url` for `feed`, for as long as
/// it wants more. A download that breaks off, or stood aside for a more
/// urgent part, is picked up from where it stopped.
async fn fetch(url: String, feed: Feed) {
    let mut failures = 0;
    let why = loop {
        let Some(from) = feed.next() else {
            return;
        };
        tracing::debug!("fetching a video from byte {from}");
        let why = match fetch_from(&url, from, &feed).await {
            Fetched::Done => return,
            Fetched::Held => {
                wait_while_held(&feed).await;
                continue;
            }
            Fetched::Refused(why) => break why,
            Fetched::Broken(why) => why,
        };
        if feed.next() > Some(from) {
            failures = 0;
        }
        failures += 1;
        if failures > FETCH_RETRIES {
            break why;
        }
        tracing::debug!("a video's download from byte {from} broke off: {why}");
        tokio::time::sleep(FETCH_RETRY_AFTER).await;
    };
    tracing::debug!("a video's download was given up: {why}");
    feed.give_up(why);
}

/// Waits until `feed`'s stretch should carry on: a reader is stuck for
/// it, or it has been wanted for a while.
async fn wait_while_held(feed: &Feed) {
    let mut clear_for = Duration::ZERO;
    while clear_for < HELD_UNTIL_CLEAR_FOR {
        match feed.urgency() {
            Urgency::Awaited => return,
            Urgency::Wanted => clear_for += HELD_POLL,
            Urgency::Held => clear_for = Duration::ZERO,
        }
        tokio::time::sleep(HELD_POLL).await;
    }
}

/// Downloads `url` from byte `from` for `feed`.
async fn fetch_from(url: &str, from: u64, feed: &Feed) -> Fetched {
    let response = match crabcord_api::http::open_media(url, from).await {
        Ok(response) => response,
        Err(err) if err.is_status() => {
            return Fetched::Refused(format!("it can't be fetched: {err}"));
        }
        Err(err) => return Fetched::Broken(format!("the download failed: {err}")),
    };
    if from > 0 && response.status() != wreq::StatusCode::PARTIAL_CONTENT {
        return Fetched::Refused("the server only sends the whole file".to_owned());
    }
    let mut pieces = response.bytes_stream();
    while let Some(piece) = pieces.next().await {
        match piece {
            Ok(piece) if !feed.push(&piece) => return Fetched::Done,
            Ok(_) => {}
            Err(err) => return Fetched::Broken(format!("the download failed: {err}")),
        }
        if feed.urgency() == Urgency::Held {
            return Fetched::Held;
        }
    }
    Fetched::Broken("the download ended early".to_owned())
}

/// The size a picture of `size` is shown at to fill a `space` as far as
/// its shape allows.
fn enlarged(size: (u32, u32), space: (f32, f32)) -> (f32, f32) {
    let (width, height) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let scale = (space.0 / width).min(space.1 / height);
    (width * scale, height * scale)
}

/// Where in the sound a time in the video is, in samples.
fn sample_at(position: Duration) -> usize {
    (position.as_secs_f64() * SOUND_RATE) as usize
}

/// How far through `duration` a `position` is, from 0 to 1.
fn fraction(position: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 0.;
    }
    (position.as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.)
}

impl Render for InlineVideo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let (width, height) = self.size;
        let expanded = self.is_expanded();
        // Full screen, the picture is as large as fits the window.
        let shown = if expanded {
            let viewport = window.viewport_size();
            enlarged(self.size, (viewport.width.into(), viewport.height.into()))
        } else {
            (width as f32, height as f32)
        };
        let picture = match &self.frame {
            Some(frame) => img(frame.clone()),
            None => img(self.poster.clone()),
        }
        .w(px(shown.0))
        .h(px(shown.1));
        let spinner = || Spinner::new().color(white()).into_any_element();
        let overlay = match &self.state {
            State::Playing if self.buffering => Some(spinner()),
            State::Playing => None,
            State::Loading => Some(spinner()),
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
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .map(|s| {
                if expanded {
                    s.size_full()
                        .on_mouse_move(cx.listener(|this, _, _, cx| this.stir(cx)))
                } else {
                    s.w(px(width as f32))
                        .h(px(height as f32))
                        .rounded_md()
                        .border_1()
                        .border_color(palette.divider)
                }
            })
            .overflow_hidden()
            .bg(black())
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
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
                                .bg(black().opacity(0.6))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(white())
                                .child(overlay),
                        ),
                )
            })
            .children(controls)
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                // Keys are `on_key`'s, Space among them.
                if event.is_keyboard() {
                    return;
                }
                let failed = matches!(this.state, State::Failed(_));
                match event.click_count() {
                    // A second click undoes the first's pause or play, and
                    // goes full screen or back.
                    2 if !failed => {
                        this.toggle(window, cx);
                        this.toggle_expanded(window, cx);
                    }
                    2 => {}
                    _ => this.toggle(window, cx),
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, enlarged, fraction};

    #[test]
    fn a_full_screen_picture_fills_the_side_that_fits() {
        assert_eq!(enlarged((480, 270), (1920., 1200.)), (1920., 1080.));
        assert_eq!(enlarged((150, 300), (1920., 1200.)), (600., 1200.));
    }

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

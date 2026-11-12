//! A video attachment playing in chat. It downloads on the first click,
//! then plays, pauses and replays in place, with its sound.

use std::sync::Arc;

use crabcord_voice::clip::ClipPlayer;
use crabcord_voice::movie::{Bytes, MoviePlayer};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::on_tokio;
use crate::settings::AppSettings;
use crate::theme::palette;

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
    state: State,
    bytes: Option<Bytes>,
    frame: Option<Arc<RenderImage>>,
    player: Option<MoviePlayer>,
    sound: Option<Arc<[f32]>>,
    audio: Option<ClipPlayer>,
    /// Where the sound was paused, in 48 kHz samples.
    audio_position: usize,
    _frames: Option<Task<()>>,
}

impl InlineVideo {
    /// Starts downloading and playing `url`, shown at `size`.
    pub fn new(url: String, poster: String, size: (u32, u32), cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            url,
            poster,
            size,
            state: State::Loading,
            bytes: None,
            frame: None,
            player: None,
            sound: None,
            audio: None,
            audio_position: 0,
            _frames: None,
        };
        this.load(cx);
        cx.on_release(|this, cx| {
            if let Some(frame) = this.frame.take() {
                cx.drop_image(frame, None);
            }
        })
        .detach();
        this
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let url = self.url.clone();
        cx.spawn(async move |this, cx| {
            let loaded = on_tokio(async move {
                let bytes = Bytes(Arc::new(crabcord_api::http::fetch_media(&url).await?));
                let decoding = {
                    let bytes = bytes.clone();
                    tokio::task::spawn_blocking(move || {
                        crabcord_voice::movie::sound(&bytes).map(Arc::<[f32]>::from)
                    })
                };
                // Some videos have no sound; they still play, and so does one
                // whose sound can't be decoded.
                let sound = decoding
                    .await
                    .inspect_err(|err| tracing::warn!("a video's sound couldn't be decoded: {err}"))
                    .ok()
                    .flatten();
                anyhow::Ok((bytes, sound))
            })
            .await;
            this.update(cx, |this, cx| match loaded {
                Ok((bytes, sound)) => {
                    this.bytes = Some(bytes);
                    this.sound = sound;
                    this.play(cx);
                }
                Err(err) => {
                    this.state = State::Failed(err.to_string());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Plays from the start.
    fn play(&mut self, cx: &mut Context<Self>) {
        let Some(bytes) = self.bytes.clone() else {
            return;
        };
        self.state = State::Loading;
        self._frames = Some(cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { MoviePlayer::start(bytes) })
                .await;
            let mut frames = match started {
                Ok((player, frames)) => {
                    let started = this.update(cx, |this, cx| {
                        this.player = Some(player);
                        this.state = State::Playing;
                        this.start_sound(0, cx);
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
                let shown = this.update(cx, |this, cx| {
                    if let Some(old) = this.frame.take() {
                        cx.drop_image(old, None);
                    }
                    this.frame = crate::voice::to_render_image(frame);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                this.state = State::Ended;
                this.player = None;
                this.audio = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn start_sound(&mut self, from: usize, cx: &mut Context<Self>) {
        let Some(samples) = self.sound.clone() else {
            return;
        };
        let settings = AppSettings::get(cx);
        let (output, volume) = (settings.output_device.clone(), settings.output_volume);
        cx.spawn(async move |this, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { ClipPlayer::start(samples, from, output, volume) })
                .await;
            this.update(cx, |this, _| match started {
                // Paused or stopped while the speakers opened.
                Ok(audio) if matches!(this.state, State::Playing) => this.audio = Some(audio),
                Ok(_) => {}
                Err(err) => tracing::warn!("couldn't play the video's sound: {err}"),
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        match self.state {
            State::Playing => {
                if let Some(player) = &self.player {
                    player.set_paused(true);
                }
                if let Some(audio) = self.audio.take() {
                    self.audio_position = audio.position();
                }
                self.state = State::Paused;
            }
            State::Paused => {
                if let Some(player) = &self.player {
                    player.set_paused(false);
                }
                self.state = State::Playing;
                self.start_sound(self.audio_position, cx);
            }
            State::Ended => {
                self.audio_position = 0;
                self.play(cx);
            }
            State::Loading | State::Failed(_) => cx.open_url(&self.url),
        }
        cx.notify();
    }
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
        div()
            .id("inline-video")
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
            .border_1()
            .border_color(palette.divider)
            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
    }
}

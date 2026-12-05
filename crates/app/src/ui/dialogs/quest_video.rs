//! Watching a video quest in CrabCord, as Discord's own player does: the
//! clip plays here, and the time watched is reported as it plays, so the
//! quest completes once enough has been watched. Only time really played
//! counts: skipping ahead doesn't.

use std::time::{Duration, Instant};

use crabcord_api::Snowflake;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, on_tokio};
use crate::theme::palette;
use crate::ui::chat::attachments::inline_video::InlineVideo;

/// How often watched time is reported while the clip plays.
const REPORT_EVERY: Duration = Duration::from_secs(5);
/// How often the dialog checks the player's position.
const TICK: Duration = Duration::from_millis(500);

/// A video quest's clip and how much of it counts.
pub struct QuestClip {
    pub quest: Snowflake,
    pub name: String,
    /// The clip's address on Discord's CDN.
    pub url: String,
    pub size: (u32, u32),
    /// Seconds Discord wants watched.
    pub target: f64,
    /// Seconds already counted, where watching resumes.
    pub watched: f64,
}

/// Opens the clip's player.
pub fn open(session: Entity<Session>, clip: QuestClip, window: &mut Window, cx: &mut App) {
    let name = clip.name.clone();
    let view = cx.new(|cx| QuestVideo::new(session, clip, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(720.)).title(name.clone()).child(view.clone())
    });
}

struct QuestVideo {
    session: Entity<Session>,
    quest: Snowflake,
    target: f64,
    /// The furthest point reached by playing, which is what's reported.
    watched: f64,
    reported: f64,
    completed: bool,
    player: Option<Entity<InlineVideo>>,
    error: Option<String>,
    _load: Task<()>,
    _ticks: Task<()>,
}

impl QuestVideo {
    fn new(
        session: Entity<Session>,
        clip: QuestClip,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let QuestClip {
            quest,
            url,
            size,
            target,
            watched,
            ..
        } = clip;
        // The player needs the file's length before it starts.
        let window_handle = window.window_handle();
        let load = cx.spawn(async move |this, cx| {
            let address = url.clone();
            let length =
                on_tokio(async move { crabcord_api::http::media_length(&address).await }).await;
            window_handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        match length {
                            Ok(length) if length > 0 => {
                                let (width, height) =
                                    crate::ui::chat::fit(size.0, size.1, 672, 378);
                                this.player = Some(cx.new(|cx| {
                                    InlineVideo::new(
                                        url,
                                        String::new(),
                                        (width, height),
                                        length,
                                        window,
                                        cx,
                                    )
                                }));
                            }
                            Ok(_) => this.error = Some("The video couldn't be found.".to_owned()),
                            Err(err) => {
                                this.error = Some(format!("Couldn't load the video: {err}"));
                            }
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .ok();
        });
        let ticks = cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(TICK).await;
                let now = Instant::now();
                let elapsed = now - last;
                last = now;
                if this.update(cx, |this, cx| this.tick(elapsed, cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            session,
            quest,
            target,
            watched,
            reported: watched,
            completed: watched >= target,
            player: None,
            error: None,
            _load: load,
            _ticks: ticks,
        }
    }

    /// Counts what played since the last tick, and reports it now and then.
    fn tick(&mut self, elapsed: Duration, cx: &mut Context<Self>) {
        let Some(player) = &self.player else {
            return;
        };
        let (position, moving) = player.read(cx).progress();
        let position = position.as_secs_f64();
        // Playing on from what's counted adds to it; a jump ahead doesn't.
        let reachable = self.watched + elapsed.as_secs_f64() + TICK.as_secs_f64();
        if moving && position > self.watched && position <= reachable {
            self.watched = position.min(self.target);
            cx.notify();
        }
        let due = self.watched - self.reported >= REPORT_EVERY.as_secs_f64()
            || (self.watched >= self.target && self.reported < self.target);
        if due && !self.completed {
            self.report(cx);
        }
    }

    fn report(&mut self, cx: &mut Context<Self>) {
        let (client, quest, at) = (
            self.session.read(cx).client.clone(),
            self.quest,
            self.watched,
        );
        self.reported = at;
        if at >= self.target {
            self.completed = true;
        }
        cx.spawn(async move |_, _| {
            if let Err(err) =
                on_tokio(async move { client.quest_video_progress(quest, at).await }).await
            {
                tracing::warn!("couldn't report quest progress: {err}");
            }
        })
        .detach();
    }
}

/// "1:05".
fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl Render for QuestVideo {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let status = if self.completed {
            "Quest completed! Claim your reward from the Quests page.".to_owned()
        } else {
            format!(
                "Watched {} of {}",
                clock(self.watched.min(self.target)),
                clock(self.target)
            )
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(
                div()
                    .w(px(672.))
                    .h(px(378.))
                    .rounded(px(8.))
                    .overflow_hidden()
                    .bg(black())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(white().opacity(0.6))
                    .map(|s| match (&self.player, &self.error) {
                        (Some(player), _) => s.child(player.clone()),
                        (None, Some(error)) => s.child(error.clone()),
                        (None, None) => s.child("Loading the video…"),
                    }),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(if self.completed {
                        palette.online
                    } else {
                        palette.text_muted
                    })
                    .child(status),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::clock;

    #[test]
    fn clock_reads_minutes_and_seconds() {
        assert_eq!(clock(0.), "0:00");
        assert_eq!(clock(65.4), "1:05");
        assert_eq!(clock(-3.), "0:00");
    }
}

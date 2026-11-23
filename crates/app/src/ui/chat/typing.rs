//! Who's typing.

use std::time::Duration;

use crabcord_api::Snowflake;
use crabcord_store::{Change, Store};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::session::{Session, SessionEvent};
use crate::theme::palette;

/// How often the typing indicator redraws.
const TYPING_REFRESH: Duration = Duration::from_millis(400);

/// Three dots lighting up in turn while someone types. They step with the
/// typing refresh rather than animating every frame, which would redraw the
/// whole chat continuously in busy channels.
fn typing_dots() -> impl IntoElement {
    let palette = palette();
    let step = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        / TYPING_REFRESH.as_millis()) as usize;
    div().flex().gap(px(3.)).children((0..3).map(move |index| {
        div()
            .size(px(5.))
            .rounded_full()
            .bg(palette.text_muted)
            .opacity(if step % 3 == index { 1.0 } else { 0.35 })
    }))
}

fn typing_text(store: &Store, guild: Option<Snowflake>, typing: &[Snowflake]) -> Option<String> {
    let name = |user: &Snowflake| store.display_name(guild, *user);
    match typing {
        [] => None,
        [a] => Some(format!("{} is typing…", name(a))),
        [a, b] => Some(format!("{} and {} are typing…", name(a), name(b))),
        [a, b, c] => Some(format!(
            "{}, {} and {} are typing…",
            name(a),
            name(b),
            name(c)
        )),
        _ => Some("Several people are typing…".to_owned()),
    }
}

/// "Someone is typing…" under the composer, as its own view so its stepping
/// dots don't redraw the chat.
pub struct TypingIndicator {
    session: Entity<Session>,
    channel: Snowflake,
    _refresh: Option<Task<()>>,
    _subscription: Subscription,
}

impl TypingIndicator {
    pub(super) fn new(
        session: Entity<Session>,
        channel: Snowflake,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe(&session, |this, _, event: &SessionEvent, cx| {
            if let SessionEvent::Changed(Change::Typing(id)) = event
                && *id == this.channel
            {
                this.watch(cx);
            }
        });
        let mut this = Self {
            session,
            channel,
            _refresh: None,
            _subscription: subscription,
        };
        if !this.session.read(cx).store.typing_users(channel).is_empty() {
            this.watch(cx);
        }
        this
    }

    /// Redraws while anyone is typing so the dots step and the indicator
    /// expires.
    fn watch(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self._refresh.is_some() {
            return;
        }
        self._refresh = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TYPING_REFRESH).await;
                let still_typing = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        let store = &this.session.read(cx).store;
                        !store.typing_users(this.channel).is_empty()
                    })
                    .unwrap_or(false);
                if !still_typing {
                    break;
                }
            }
            this.update(cx, |this, _| this._refresh = None).ok();
        }));
    }
}

impl Render for TypingIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette();
        let store = &self.session.read(cx).store;
        let guild = store.channels.get(&self.channel).and_then(|c| c.guild_id);
        let text = typing_text(store, guild, &store.typing_users(self.channel));
        div()
            .h(px(24.))
            .when(text.is_some(), |s| s.bg(palette.chat))
            .text_xs()
            .text_color(palette.text_muted)
            .flex()
            .items_center()
            .gap_1p5()
            .when(text.is_some(), |s| s.child(typing_dots()))
            .children(text)
    }
}

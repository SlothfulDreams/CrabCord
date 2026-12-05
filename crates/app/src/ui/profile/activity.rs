//! The "Listening to Spotify" card on profiles: the track, how far along it
//! is, and buttons to play it or listen along.

use std::time::Duration;

use crabcord_api::models::Activity;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ProfileCard;
use crate::session::{Session, SpotifyLink, on_tokio, spotify_activity};
use crate::theme::Palette;

/// `00:35`, as Discord writes the times either side of the bar.
fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

impl ProfileCard {
    /// Redraws every second while the card shows a track playing.
    pub(super) fn tick_while_listening(&mut self, cx: &mut Context<Self>) {
        if self._tick.is_some() {
            return;
        }
        self._tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    /// The card, if they're listening to Spotify.
    pub(super) fn spotify_card(
        &mut self,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let user = self.user;
        let activity: Activity = {
            let store = &self.session.read(cx).store;
            spotify_activity(&store.presences.get(&user)?.activities)?.clone()
        };
        self.tick_while_listening(cx);
        let me = self.session.read(cx).store.my_id() == user;
        let link = self.session.update(cx, |s, cx| s.spotify_link(cx));
        let along = self.session.read(cx).listening_along() == Some(user);
        let now = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or_default();
        let (start, end) = activity
            .timestamps
            .as_ref()
            .map_or((None, None), |t| (t.start, t.end));
        let progress = start.zip(end).map(|(start, end)| {
            let length = end.saturating_sub(start).max(1);
            let elapsed = now.saturating_sub(start).min(length);
            (elapsed, length)
        });
        let art = activity
            .assets
            .as_ref()
            .and_then(|a| a.large_image.as_deref())
            .and_then(crabcord_api::spotify::album_art);
        let session = self.session.clone();

        let buttons = (!me).then(|| {
            let (label, enabled) = match &link {
                SpotifyLink::None => ("Connect Spotify", true),
                SpotifyLink::Linked(_) => ("Play on Spotify", true),
                SpotifyLink::Unknown | SpotifyLink::Loading => ("Play on Spotify", false),
            };
            let play_session = session.clone();
            let linked = matches!(link, SpotifyLink::Linked(_));
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("spotify-play")
                        .secondary()
                        .flex_1()
                        .h_8()
                        .icon(IconName::Music)
                        .label(label)
                        .disabled(!enabled)
                        .on_click(move |_, _, cx| {
                            if linked {
                                play_session.update(cx, |s, cx| s.play_on_spotify(user, cx));
                            } else {
                                connect_spotify(play_session.clone(), cx);
                            }
                        }),
                )
                .child(
                    Button::new("spotify-listen-along")
                        .secondary()
                        .size_8()
                        .map(|b| if along { b.primary() } else { b })
                        .icon(IconName::Headphones)
                        .disabled(!linked)
                        .tooltip(if along {
                            "Stop Listening Along"
                        } else {
                            "Listen Along"
                        })
                        .on_click(move |_, _, cx| {
                            session.update(cx, |s, cx| {
                                if along {
                                    s.stop_listening_along(cx);
                                } else {
                                    s.listen_along(user, cx);
                                }
                            });
                        }),
                )
        });

        Some(
            div()
                .p_3()
                .rounded(px(8.))
                .bg(black().opacity(0.25))
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.strong)
                        .child("Listening to Spotify")
                        .child(
                            Icon::new(IconName::Music)
                                .size_4()
                                .text_color(palette.text_muted),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(match art {
                            Some(url) => img(url)
                                .flex_none()
                                .size(px(64.))
                                .rounded(px(6.))
                                .into_any_element(),
                            None => div()
                                .flex_none()
                                .size(px(64.))
                                .rounded(px(6.))
                                .bg(palette.chip)
                                .into_any_element(),
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .child(
                                    div()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.strong)
                                        .child(activity.details.clone().unwrap_or_default()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(palette.text)
                                        .child(activity.state.unwrap_or_default()),
                                )
                                .children(progress.map(|(elapsed, length)| {
                                    div()
                                        .mt_1()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_xs()
                                        .text_color(palette.text)
                                        .child(clock(elapsed))
                                        .child(
                                            div()
                                                .flex_1()
                                                .h(px(2.))
                                                .rounded_full()
                                                .bg(palette.chip_strong)
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .rounded_full()
                                                        .bg(palette.strong)
                                                        .w(relative(
                                                            elapsed as f32 / length as f32,
                                                        )),
                                                ),
                                        )
                                        .child(clock(length))
                                })),
                        ),
                )
                .children(buttons)
                .into_any_element(),
        )
    }
}

/// Links a Spotify account, which happens on Spotify's site.
fn connect_spotify(session: Entity<Session>, cx: &mut App) {
    let client = session.read(cx).client.clone();
    cx.spawn(async move |cx| {
        let url = on_tokio(async move { client.connection_authorize_url("spotify").await }).await;
        if let Ok(url) = url {
            cx.update(|cx| cx.open_url(&url));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    #[test]
    fn writes_times_like_discord() {
        assert_eq!(super::clock(35_000), "00:35");
        assert_eq!(super::clock(196_400), "03:16");
    }
}

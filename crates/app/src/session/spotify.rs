//! Listen Along: playing what a friend plays on Spotify, on your own
//! Spotify, and following them to each next track. Discord gives the token
//! for your linked Spotify account; playback goes through Spotify's API.

use crabcord_api::Snowflake;
use crabcord_api::models::{Activity, ActivityType};
use gpui_kit::*;

use super::{Session, SessionEvent, on_tokio};

/// Your linked Spotify account, once asked about.
#[derive(Clone, Default)]
pub enum SpotifyLink {
    #[default]
    Unknown,
    Loading,
    /// Not linked.
    None,
    /// The connection's id.
    Linked(String),
}

/// What someone plays on Spotify, from their presence.
pub fn spotify_activity(activities: &[Activity]) -> Option<&Activity> {
    activities
        .iter()
        .find(|a| a.kind == ActivityType::Listening && a.name == "Spotify")
}

impl Session {
    /// Whether you've linked Spotify; starts finding out the first time.
    pub fn spotify_link(&mut self, cx: &mut Context<Self>) -> SpotifyLink {
        if matches!(self.spotify, SpotifyLink::Unknown) {
            self.spotify = SpotifyLink::Loading;
            let client = self.client.clone();
            cx.spawn(async move |this, cx| {
                let connections = on_tokio(async move { client.connections().await }).await;
                this.update(cx, |this, cx| {
                    let linked = connections.ok().and_then(|connections| {
                        connections
                            .iter()
                            .find(|c| c["type"] == "spotify")
                            .and_then(|c| c["id"].as_str().map(str::to_owned))
                    });
                    this.spotify = linked.map_or(SpotifyLink::None, SpotifyLink::Linked);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        self.spotify.clone()
    }

    /// Whose Spotify you're listening along to.
    pub fn listening_along(&self) -> Option<Snowflake> {
        self.listening_along
    }

    /// Starts playing what `user` plays, and keeps following them.
    pub fn listen_along(&mut self, user: Snowflake, cx: &mut Context<Self>) {
        self.listening_along = Some(user);
        self.synced_track = None;
        self.sync_listen_along(cx);
        cx.notify();
    }

    pub fn stop_listening_along(&mut self, cx: &mut Context<Self>) {
        self.listening_along = None;
        self.synced_track = None;
        cx.notify();
    }

    /// Plays what `user` is playing, from where they are in it, once.
    pub fn play_on_spotify(&mut self, user: Snowflake, cx: &mut Context<Self>) {
        let Some((track, position)) = self.spotify_position(user) else {
            return;
        };
        self.play_spotify_track(track, position, cx);
    }

    /// After a presence update: plays the host's new track, or stops when
    /// they stop listening.
    pub(super) fn sync_listen_along(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.listening_along else {
            return;
        };
        let Some((track, position)) = self.spotify_position(host) else {
            self.stop_listening_along(cx);
            return;
        };
        if self.synced_track.as_deref() == Some(track.as_str()) {
            return;
        }
        self.synced_track = Some(track.clone());
        self.play_spotify_track(track, position, cx);
    }

    /// The track `user` plays and how far in they are, in milliseconds.
    fn spotify_position(&self, user: Snowflake) -> Option<(String, u64)> {
        let presence = self.store.presences.get(&user)?;
        let activity = spotify_activity(&presence.activities)?;
        let track = activity.sync_id.clone()?;
        let start = activity.timestamps.as_ref()?.start?;
        let now = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(start);
        Some((track, now.saturating_sub(start)))
    }

    fn play_spotify_track(&mut self, track: String, position: u64, cx: &mut Context<Self>) {
        let SpotifyLink::Linked(connection) = self.spotify_link(cx) else {
            return;
        };
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = on_tokio(async move {
                let token = client
                    .spotify_token(&connection)
                    .await
                    .map_err(|err| err.to_string())?;
                crabcord_api::spotify::play(&token, &track, position)
                    .await
                    .map_err(|err| err.to_string())
            })
            .await;
            if let Err(err) = result {
                this.update(cx, |this, cx| {
                    this.listening_along = None;
                    cx.emit(SessionEvent::Error(err.into()));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }
}

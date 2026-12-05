//! The bit of Spotify's Web API that Listen Along needs: playing a track
//! from a point, on whichever device your Spotify is playing on. Discord
//! hands out the token for your linked account
//! ([`crate::Client::spotify_token`]).

use std::sync::LazyLock;

/// Errors from Spotify, for which Discord's status codes don't apply.
#[derive(Debug, thiserror::Error)]
pub enum SpotifyError {
    #[error("network error: {0}")]
    Http(#[from] wreq::Error),
    /// Nothing's playing anywhere: Spotify needs an open app to play on.
    #[error("open Spotify on one of your devices first")]
    NoDevice,
    /// Spotify only lets Premium accounts be controlled.
    #[error("listening along needs Spotify Premium")]
    NotPremium,
    #[error("Spotify returned {0}")]
    Status(u16),
}

static CLIENT: LazyLock<wreq::Client> = LazyLock::new(wreq::Client::new);

/// Plays track `id` (the activity's `sync_id`) from `position_ms`.
pub async fn play(token: &str, id: &str, position_ms: u64) -> Result<(), SpotifyError> {
    let response = CLIENT
        .put("https://api.spotify.com/v1/me/player/play")
        .bearer_auth(token)
        .json(&serde_json::json!({
            "uris": [format!("spotify:track:{id}")],
            "position_ms": position_ms,
        }))
        .send()
        .await?;
    match response.status().as_u16() {
        200..=299 => Ok(()),
        404 => Err(SpotifyError::NoDevice),
        403 => Err(SpotifyError::NotPremium),
        status => Err(SpotifyError::Status(status)),
    }
}

/// Album art for an activity's `spotify:<hash>` large image.
pub fn album_art(large_image: &str) -> Option<String> {
    let hash = large_image.strip_prefix("spotify:")?;
    Some(format!("https://i.scdn.co/image/{hash}"))
}

/// The track's page, for its `sync_id`.
pub fn track_url(id: &str) -> String {
    format!("https://open.spotify.com/track/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_album_art_and_track_links() {
        assert_eq!(
            album_art("spotify:ab67616d0000b273").as_deref(),
            Some("https://i.scdn.co/image/ab67616d0000b273")
        );
        assert_eq!(album_art("mp:external/x"), None);
        assert_eq!(track_url("4uLU6"), "https://open.spotify.com/track/4uLU6");
    }
}

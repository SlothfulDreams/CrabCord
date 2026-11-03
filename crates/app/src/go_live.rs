//! Go Live: streaming your screen to the call, and watching others'
//! streams. Each stream has its own media connection, separate from the
//! call's, on a server the gateway assigns it.

use std::sync::Arc;

use crabcord_api::Snowflake;
use crabcord_voice::{VideoSource, VoiceConnection};
use gpui_kit::RenderImage;

/// A stream you're sending or watching.
pub struct GoLive {
    /// `guild:{guild}:{channel}:{owner}` or `call:{channel}:{owner}`.
    pub key: String,
    pub owner: Snowflake,
    /// The screen being sent; None when watching.
    pub source: Option<VideoSource>,
    /// The stream's own voice server and channel, once Discord creates it.
    pub rtc: Option<(Snowflake, Snowflake)>,
    /// The stream's media server and token, once assigned; None while
    /// Discord finds a new one.
    pub server: Option<(String, String)>,
    pub connection: Option<VoiceConnection>,
    /// The newest frame: the stream when watching, a preview when sending.
    pub frame: Option<Arc<RenderImage>>,
}

impl GoLive {
    pub fn new(key: String, owner: Snowflake, source: Option<VideoSource>) -> Self {
        Self {
            key,
            owner,
            source,
            rtc: None,
            server: None,
            connection: None,
            frame: None,
        }
    }
}

/// The key of `owner`'s stream in a call.
pub fn stream_key(guild: Option<Snowflake>, channel: Snowflake, owner: Snowflake) -> String {
    match guild {
        Some(guild) => format!("guild:{guild}:{channel}:{owner}"),
        None => format!("call:{channel}:{owner}"),
    }
}

#[cfg(test)]
mod tests {
    use super::stream_key;
    use crabcord_api::Snowflake;

    #[test]
    fn stream_keys_name_the_place_and_owner() {
        assert_eq!(
            (
                stream_key(Some(Snowflake(1)), Snowflake(2), Snowflake(3)),
                stream_key(None, Snowflake(2), Snowflake(3)),
            ),
            ("guild:1:2:3".to_owned(), "call:2:3".to_owned())
        );
    }
}

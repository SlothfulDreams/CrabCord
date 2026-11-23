//! GIF search.

use serde::Deserialize;
use wreq::Method;

use super::{Client, encode_path};
use crate::error::Result;
use crate::properties::{self};

impl Client {
    /// Trending GIF categories, each with a preview, as the GIF picker
    /// opens on.
    pub async fn gif_categories(&self) -> Result<Vec<GifCategory>> {
        let body: serde_json::Value = self
            .get(&format!(
                "/gifs/trending?locale={}&media_format={GIF_FORMAT}",
                encode_path(&properties::system_locale())
            ))
            .await?;
        Ok(serde_json::from_value(body["categories"].clone()).unwrap_or_default())
    }

    /// GIFs matching `query`.
    pub async fn search_gifs(&self, query: &str) -> Result<Vec<Gif>> {
        self.get(&format!(
            "/gifs/search?q={}&media_format={GIF_FORMAT}&locale={}&limit=50",
            encode_path(query),
            encode_path(&properties::system_locale())
        ))
        .await
    }

    /// What's trending, for the picker's Trending category.
    pub async fn trending_gifs(&self) -> Result<Vec<Gif>> {
        self.get(&format!(
            "/gifs/trending-gifs?media_format={GIF_FORMAT}&locale={}&limit=50",
            encode_path(&properties::system_locale())
        ))
        .await
    }

    /// Tells Discord which result was picked, as the web client does.
    pub async fn gif_selected(&self, id: &str, query: &str) -> Result<()> {
        self.send_json_discard(
            Method::POST,
            "/gifs/select",
            serde_json::json!({ "id": id, "q": query }),
        )
        .await
    }
}

/// The format GIF results come in: small animated WebP, as the web client
/// asks for where it can play them.
const GIF_FORMAT: &str = "tinywebp";

/// A GIF from Discord's GIF search. Sending one sends its page link.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Gif {
    pub id: String,
    /// The page to send; Discord embeds it as the GIF.
    pub url: String,
    /// The animation to show in the picker.
    pub src: String,
    pub width: u32,
    pub height: u32,
}

/// A trending search term and a GIF to show for it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GifCategory {
    pub name: String,
    pub src: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_results_parse_into_links_and_previews() {
        let gifs: Vec<Gif> = serde_json::from_value(serde_json::json!([{
            "id": "abc", "title": "crab", "url": "https://klipy.com/gifs/crab",
            "src": "https://static.klipy.com/crab.webp", "gif_src": "https://x/crab.gif",
            "width": 220, "height": 124, "preview": "https://x/p.png"
        }]))
        .unwrap();
        assert_eq!(
            (gifs[0].url.as_str(), gifs[0].src.as_str(), gifs[0].height),
            (
                "https://klipy.com/gifs/crab",
                "https://static.klipy.com/crab.webp",
                124
            )
        );
    }
}

//! Server Discovery: public servers you can browse, search and join.

use serde::{Deserialize, Serialize};

use crate::Snowflake;
use crate::cdn;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscoverableGuild {
    pub id: Snowflake,
    pub name: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub splash: Option<String>,
    pub discovery_splash: Option<String>,
    pub approximate_member_count: u64,
    pub approximate_presence_count: u64,
    pub vanity_url_code: Option<String>,
}

impl DiscoverableGuild {
    pub fn icon_url(&self, size: u32) -> Option<String> {
        let hash = self.icon.as_deref()?;
        Some(cdn::guild_icon(self.id, hash, size, false))
    }

    /// The card's background picture.
    pub fn splash_url(&self, width: u32) -> Option<String> {
        match (&self.discovery_splash, &self.splash) {
            (Some(hash), _) => Some(cdn::discovery_splash(self.id, hash, width)),
            (None, Some(hash)) => Some(cdn::guild_splash(self.id, hash, width)),
            (None, None) => None,
        }
    }

    /// Where the server can be seen on the web.
    pub fn web_url(&self) -> String {
        match &self.vanity_url_code {
            Some(code) => format!("https://discord.com/invite/{code}"),
            None => format!("https://discord.com/servers/{}", self.id),
        }
    }
}

/// A page of discoverable servers. Browsing says `total`, searching
/// `total_count`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscoveryPage {
    pub guilds: Vec<DiscoverableGuild>,
    #[serde(alias = "total_count")]
    pub total: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscoveryCategory {
    pub id: u32,
    pub name: String,
    pub is_primary: bool,
}

#[cfg(test)]
mod tests {
    use super::{DiscoveryCategory, DiscoveryPage};

    #[test]
    fn reads_browse_and_search_pages() {
        let browse: DiscoveryPage = serde_json::from_value(serde_json::json!({
            "guilds": [{ "id": "1", "name": "Rust", "approximate_member_count": 100,
                          "discovery_splash": "abc", "vanity_url_code": "rust" }],
            "total": 1, "offset": 0, "limit": 48
        }))
        .unwrap();
        assert_eq!(browse.total, 1);
        assert_eq!(
            browse.guilds[0].web_url(),
            "https://discord.com/invite/rust"
        );
        assert!(
            browse.guilds[0]
                .splash_url(400)
                .unwrap()
                .ends_with("/discovery-splashes/1/abc.jpg?size=512")
        );
        let search: DiscoveryPage =
            serde_json::from_value(serde_json::json!({ "guilds": [], "total_count": 7 })).unwrap();
        assert_eq!(search.total, 7);
        let category: DiscoveryCategory = serde_json::from_value(
            serde_json::json!({ "id": 1, "name": "Gaming", "is_primary": true }),
        )
        .unwrap();
        assert!(category.is_primary);
    }
}

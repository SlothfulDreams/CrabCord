use serde::{Deserialize, Serialize};

use super::User;
use crate::{Snowflake, cdn};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Emoji {
    pub id: Option<Snowflake>,
    pub name: Option<String>,
    pub roles: Vec<Snowflake>,
    pub user: Option<User>,
    pub require_colons: bool,
    pub managed: bool,
    pub animated: bool,
    pub available: bool,
}

/// The emoji shape used in reactions and statuses: either a unicode emoji
/// (`id == None`) or a custom one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct PartialEmoji {
    pub id: Option<Snowflake>,
    pub name: Option<String>,
    pub animated: bool,
}

impl PartialEmoji {
    pub fn unicode(name: impl Into<String>) -> Self {
        Self {
            id: None,
            name: Some(name.into()),
            animated: false,
        }
    }

    pub fn url(&self, size: u32) -> Option<String> {
        self.id.map(|id| cdn::emoji(id, self.animated, size))
    }

    /// The path segment used by the reaction endpoints: `name:id` for custom
    /// emoji, the raw character for unicode ones.
    pub fn reaction_key(&self) -> String {
        let name = self.name.as_deref().unwrap_or("_");
        match self.id {
            Some(id) => format!("{name}:{id}"),
            None => name.to_owned(),
        }
    }
}

impl From<&Emoji> for PartialEmoji {
    fn from(emoji: &Emoji) -> Self {
        Self {
            id: emoji.id,
            name: emoji.name.clone(),
            animated: emoji.animated,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Sticker {
    pub id: Snowflake,
    pub pack_id: Option<Snowflake>,
    pub name: String,
    pub description: Option<String>,
    pub tags: String,
    pub format_type: u8,
    pub available: bool,
    pub guild_id: Option<Snowflake>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StickerItem {
    pub id: Snowflake,
    pub name: String,
    pub format_type: u8,
}

impl StickerItem {
    pub const FORMAT_PNG: u8 = 1;
    pub const FORMAT_APNG: u8 = 2;
    pub const FORMAT_LOTTIE: u8 = 3;
    pub const FORMAT_GIF: u8 = 4;

    pub fn url(&self, size: u32) -> String {
        cdn::sticker(self.id, self.format_type, size)
    }
}

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Channel, GuildProperties, User};

/// A server, group DM or friend invite, as previewed from its code.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Invite {
    pub code: String,
    #[serde(rename = "type")]
    pub kind: u8,
    pub channel: Option<Channel>,
    pub guild: Option<GuildProperties>,
    pub inviter: Option<User>,
    pub approximate_member_count: Option<u64>,
    pub approximate_presence_count: Option<u64>,
    pub expires_at: Option<DateTime<Utc>>,
    /// Only in a server's invite list.
    pub uses: Option<u32>,
    pub max_uses: Option<u32>,
}

/// A banned user, from a server's ban list.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GuildBan {
    pub user: User,
    pub reason: Option<String>,
}

impl Invite {
    pub const GUILD: u8 = 0;
    pub const GROUP_DM: u8 = 1;
    pub const FRIEND: u8 = 2;
}

/// The invite codes linked in `text`, in order and without duplicates.
pub fn invite_codes(text: &str) -> Vec<&str> {
    const PREFIXES: [&str; 3] = [
        "discord.gg/",
        "discord.com/invite/",
        "discordapp.com/invite/",
    ];
    let mut codes = Vec::new();
    for (start, _) in text.match_indices("discord") {
        let rest = &text[start..];
        let Some(prefix) = PREFIXES.iter().find(|p| rest.starts_with(**p)) else {
            continue;
        };
        let code = &rest[prefix.len()..];
        let end = code
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(code.len());
        let code = &code[..end];
        if !code.is_empty() && !codes.contains(&code) {
            codes.push(code);
        }
    }
    codes
}

#[cfg(test)]
mod tests {
    use super::invite_codes;

    #[test]
    fn finds_invite_codes() {
        assert_eq!(
            invite_codes(
                "join https://discord.gg/abc-1 or discord.com/invite/XyZ?event=1, \
                 again https://discord.gg/abc-1 and discord.com/channels/1/2"
            ),
            ["abc-1", "XyZ"]
        );
        assert!(invite_codes("https://discord.gg/").is_empty());
    }
}

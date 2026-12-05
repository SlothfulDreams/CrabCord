//! Decoding of the parts of the user settings protobuf CrabCord uses.
//!
//! Discord stores most user settings as a base64 protobuf
//! (`PreloadedUserSettings`). Only a handful of fields matter to the client,
//! so this is a small hand-written reader instead of generated code.

use base64::Engine as _;

use crate::Snowflake;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserSettings {
    pub guild_folders: Vec<GuildFolder>,
    pub status: Option<String>,
    pub custom_status: Option<CustomStatus>,
    pub privacy: Privacy,
    /// Whether the game you're playing shows on your profile; None is
    /// Discord's default, yes.
    pub show_current_game: Option<bool>,
    /// The language Discord speaks to you in: emails, Discovery and app
    /// commands.
    pub locale: Option<String>,
    pub appearance: Option<Appearance>,
}

/// The theme your account uses, which every client follows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Appearance {
    /// [`THEME_DARK`], [`THEME_LIGHT`], [`THEME_DARKER`] or
    /// [`THEME_MIDNIGHT`]; 0 if unset.
    pub theme: u32,
    /// A Nitro colour theme drawn instead, by its preset id.
    pub gradient_preset: Option<u32>,
}

/// Ash, in Discord's settings.
pub const THEME_DARK: u32 = 1;
pub const THEME_LIGHT: u32 = 2;
/// Dark, in Discord's settings.
pub const THEME_DARKER: u32 = 3;
/// Onyx, in Discord's settings.
pub const THEME_MIDNIGHT: u32 = 4;

/// The Privacy & Safety choices kept in the settings protobuf. Each is
/// None until Discord sends it, which means Discord's default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Privacy {
    /// DMs from other members of servers you're in (default: allowed).
    pub guild_dms_allowed: Option<bool>,
    /// DMs from server members you may not know go to message requests
    /// (default: on).
    pub message_requests: Option<bool>,
    /// Who may send you friend requests: [`FRIENDS_OF_FRIENDS`],
    /// [`SERVER_MEMBERS`] and [`EVERYONE`] (default: all three).
    pub friend_sources: Option<u32>,
    /// Which DMs are filtered for spam (default: [`SPAM_FILTER_NON_FRIENDS`]).
    pub spam_filter: Option<u32>,
}

pub const FRIENDS_OF_FRIENDS: u32 = 1 << 1;
pub const SERVER_MEMBERS: u32 = 1 << 2;
pub const EVERYONE: u32 = 1 << 3;
pub const SPAM_FILTER_OFF: u32 = 1;
pub const SPAM_FILTER_NON_FRIENDS: u32 = 2;
pub const SPAM_FILTER_EVERYONE: u32 = 3;

impl Privacy {
    /// Fields `newer` has replace those here, for partial updates.
    pub fn merge(&mut self, newer: Self) {
        self.guild_dms_allowed = newer.guild_dms_allowed.or(self.guild_dms_allowed);
        self.message_requests = newer.message_requests.or(self.message_requests);
        self.friend_sources = newer.friend_sources.or(self.friend_sources);
        self.spam_filter = newer.spam_filter.or(self.spam_filter);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuildFolder {
    /// Absent for the implicit single-guild "folders".
    pub id: Option<i64>,
    pub name: Option<String>,
    pub color: Option<u32>,
    pub guild_ids: Vec<Snowflake>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomStatus {
    pub text: String,
    pub emoji_id: Option<Snowflake>,
    pub emoji_name: Option<String>,
    pub expires_at_ms: u64,
}

impl UserSettings {
    pub fn from_base64(encoded: &str) -> Option<Self> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        Self::decode(&bytes)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut settings = Self::default();
        for field in Reader(bytes) {
            let field = field?;
            match (field.number, field.value) {
                (6, Value::Bytes(text)) => decode_text_and_images(text, &mut settings.privacy)?,
                (8, Value::Bytes(privacy)) => decode_privacy(privacy, &mut settings.privacy)?,
                (11, Value::Bytes(status)) => decode_status(status, &mut settings)?,
                (12, Value::Bytes(localization)) => {
                    settings.locale =
                        Reader(localization)
                            .flatten()
                            .find_map(|f| match (f.number, f.value) {
                                (1, Value::Bytes(wrapper)) => wrapped_string(wrapper),
                                _ => None,
                            });
                }
                (13, Value::Bytes(appearance)) => {
                    settings.appearance = Some(decode_appearance(appearance)?);
                }
                (14, Value::Bytes(folders)) => settings.guild_folders = decode_folders(folders)?,
                _ => {}
            }
        }
        Some(settings)
    }
}

/// An emoji you've used, as the frecency settings count it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmojiUse {
    /// A Unicode emoji's name ("sob") or a custom emoji's id.
    pub key: String,
    pub uses: u32,
    /// When it was last used, in milliseconds since the epoch.
    pub last_used_ms: u64,
}

/// The emoji in the frecency settings (sent and reacted with), most used
/// first, the latest used first among equals.
pub fn decode_emoji_frecency(encoded: &str) -> Option<Vec<EmojiUse>> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let mut uses: Vec<EmojiUse> = Vec::new();
    for field in Reader(&bytes) {
        let field = field?;
        // 6 is emoji_frecency, 13 emoji_reaction_frecency.
        let (6 | 13, Value::Bytes(frecency)) = (field.number, field.value) else {
            continue;
        };
        for entry in Reader(frecency) {
            let entry = entry?;
            let (1, Value::Bytes(entry)) = (entry.number, entry.value) else {
                continue;
            };
            let mut key = None;
            let (mut count, mut last) = (0, 0);
            for part in Reader(entry) {
                let part = part?;
                match (part.number, part.value) {
                    (1, Value::Bytes(name)) => {
                        key = Some(String::from_utf8_lossy(name).into_owned());
                    }
                    (2, Value::Bytes(item)) => (count, last) = decode_frecency_item(item)?,
                    _ => {}
                }
            }
            let Some(key) = key else {
                continue;
            };
            match uses.iter_mut().find(|u| u.key == key) {
                Some(known) => {
                    known.uses += count;
                    known.last_used_ms = known.last_used_ms.max(last);
                }
                None => uses.push(EmojiUse {
                    key,
                    uses: count,
                    last_used_ms: last,
                }),
            }
        }
    }
    uses.sort_by(|a, b| {
        b.uses
            .cmp(&a.uses)
            .then(b.last_used_ms.cmp(&a.last_used_ms))
    });
    Some(uses)
}

/// A FrecencyItem's total uses and latest use.
fn decode_frecency_item(item: &[u8]) -> Option<(u32, u64)> {
    let (mut total, mut last) = (0, 0);
    for field in Reader(item) {
        let field = field?;
        match (field.number, field.value) {
            (1, Value::Varint(n)) => total = u32::try_from(n).unwrap_or(u32::MAX),
            // recent_uses: packed, or one value per field.
            (2, Value::Bytes(packed)) => {
                let mut reader = Reader(packed);
                while !reader.0.is_empty() {
                    last = last.max(reader.varint()?);
                }
            }
            (2, Value::Varint(at)) => last = last.max(at),
            _ => {}
        }
    }
    Some((total, last))
}

/// Encodes a partial settings update that sets the status and, when given,
/// the custom status. Returns the base64 body for
/// `PATCH /users/@me/settings-proto/1`.
pub fn encode_status_update(status: &str, custom: Option<&CustomStatus>) -> String {
    let mut status_settings = Vec::new();
    write_bytes(1, &string_wrapper(status), &mut status_settings);
    if let Some(custom) = custom {
        let mut message = Vec::new();
        if !custom.text.is_empty() {
            write_bytes(1, custom.text.as_bytes(), &mut message);
        }
        if let Some(id) = custom.emoji_id {
            write_fixed64(2, id.0, &mut message);
        }
        if let Some(name) = &custom.emoji_name {
            write_bytes(3, name.as_bytes(), &mut message);
        }
        if custom.expires_at_ms != 0 {
            write_fixed64(4, custom.expires_at_ms, &mut message);
        }
        write_bytes(2, &message, &mut status_settings);
    }
    let mut settings = Vec::new();
    write_bytes(11, &status_settings, &mut settings);
    base64::engine::general_purpose::STANDARD.encode(settings)
}

/// Encodes whether your current game shows on your profile, for
/// `PATCH /users/@me/settings-proto/1`.
pub fn encode_activity_update(show_current_game: bool) -> String {
    let mut status = Vec::new();
    write_bytes(
        3,
        &varint_wrapper(u64::from(show_current_game)),
        &mut status,
    );
    let mut settings = Vec::new();
    write_bytes(11, &status, &mut settings);
    base64::engine::general_purpose::STANDARD.encode(settings)
}

/// Encodes the language Discord speaks to you in, for
/// `PATCH /users/@me/settings-proto/1`.
pub fn encode_locale_update(locale: &str) -> String {
    let mut localization = Vec::new();
    write_bytes(1, &string_wrapper(locale), &mut localization);
    let mut settings = Vec::new();
    write_bytes(12, &localization, &mut settings);
    base64::engine::general_purpose::STANDARD.encode(settings)
}

/// Encodes the order of your servers and folders, every one of them, for
/// `PATCH /users/@me/settings-proto/1`.
pub fn encode_folders_update(folders: &[GuildFolder]) -> String {
    let mut list = Vec::new();
    for folder in folders {
        let mut message = Vec::new();
        let packed: Vec<u8> = folder
            .guild_ids
            .iter()
            .flat_map(|id| id.0.to_le_bytes())
            .collect();
        write_bytes(1, &packed, &mut message);
        if let Some(id) = folder.id {
            write_bytes(2, &varint_wrapper(id as u64), &mut message);
        }
        if let Some(name) = &folder.name {
            write_bytes(3, &string_wrapper(name), &mut message);
        }
        if let Some(color) = folder.color {
            write_bytes(4, &varint_wrapper(u64::from(color)), &mut message);
        }
        write_bytes(1, &message, &mut list);
    }
    let mut settings = Vec::new();
    write_bytes(14, &list, &mut settings);
    base64::engine::general_purpose::STANDARD.encode(settings)
}

/// Encodes a partial settings update with the Privacy & Safety choices
/// that are set, for `PATCH /users/@me/settings-proto/1`.
pub fn encode_privacy_update(privacy: &Privacy) -> String {
    let mut private = Vec::new();
    if let Some(allowed) = privacy.guild_dms_allowed {
        // Discord keeps this twice; both say the same.
        write_varint_field(4, u64::from(!allowed), &mut private);
        write_bytes(27, &varint_wrapper(u64::from(!allowed)), &mut private);
    }
    if let Some(sources) = privacy.friend_sources {
        write_bytes(11, &varint_wrapper(u64::from(sources)), &mut private);
    }
    if let Some(requests) = privacy.message_requests {
        write_bytes(17, &varint_wrapper(u64::from(requests)), &mut private);
    }
    let mut settings = Vec::new();
    if let Some(filter) = privacy.spam_filter {
        let mut text = Vec::new();
        write_varint_field(27, u64::from(filter), &mut text);
        write_bytes(6, &text, &mut settings);
    }
    if !private.is_empty() {
        write_bytes(8, &private, &mut settings);
    }
    base64::engine::general_purpose::STANDARD.encode(settings)
}

fn decode_appearance(bytes: &[u8]) -> Option<Appearance> {
    let mut appearance = Appearance::default();
    for field in Reader(bytes) {
        let field = field?;
        match (field.number, field.value) {
            (1, Value::Varint(theme)) => appearance.theme = u32::try_from(theme).ok()?,
            (3, Value::Bytes(client_theme)) => {
                for field in Reader(client_theme) {
                    let field = field?;
                    if let (2, Value::Bytes(wrapper)) = (field.number, field.value) {
                        appearance.gradient_preset =
                            wrapped_varint(wrapper).and_then(|id| u32::try_from(id).ok());
                    }
                }
            }
            _ => {}
        }
    }
    Some(appearance)
}

fn decode_privacy(bytes: &[u8], privacy: &mut Privacy) -> Option<()> {
    for field in Reader(bytes) {
        let field = field?;
        match (field.number, field.value) {
            (4, Value::Varint(restricted)) => privacy.guild_dms_allowed = Some(restricted == 0),
            (27, Value::Bytes(wrapper)) => {
                privacy.guild_dms_allowed = Some(wrapped_varint(wrapper).unwrap_or(0) == 0);
            }
            (11, Value::Bytes(wrapper)) => {
                privacy.friend_sources = Some(wrapped_varint(wrapper).unwrap_or(0) as u32);
            }
            (17, Value::Bytes(wrapper)) => {
                privacy.message_requests = Some(wrapped_varint(wrapper).unwrap_or(0) != 0);
            }
            _ => {}
        }
    }
    Some(())
}

fn decode_text_and_images(bytes: &[u8], privacy: &mut Privacy) -> Option<()> {
    for field in Reader(bytes) {
        let field = field?;
        if let (27, Value::Varint(filter)) = (field.number, field.value) {
            privacy.spam_filter = Some(filter as u32);
        }
    }
    Some(())
}

fn write_varint_field(number: u32, value: u64, out: &mut Vec<u8>) {
    write_varint(u64::from(number) << 3, out);
    write_varint(value, out);
}

fn string_wrapper(value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    write_bytes(1, value.as_bytes(), &mut out);
    out
}

fn varint_wrapper(value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint_field(1, value, &mut out);
    out
}

fn write_varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn write_bytes(number: u32, payload: &[u8], out: &mut Vec<u8>) {
    write_varint(u64::from(number) << 3 | 2, out);
    write_varint(payload.len() as u64, out);
    out.extend_from_slice(payload);
}

fn write_fixed64(number: u32, value: u64, out: &mut Vec<u8>) {
    write_varint(u64::from(number) << 3 | 1, out);
    out.extend_from_slice(&value.to_le_bytes());
}

fn decode_status(bytes: &[u8], settings: &mut UserSettings) -> Option<()> {
    for field in Reader(bytes) {
        let field = field?;
        match (field.number, field.value) {
            (1, Value::Bytes(wrapper)) => settings.status = wrapped_string(wrapper),
            (2, Value::Bytes(custom)) => {
                settings.custom_status = Some(decode_custom_status(custom)?);
            }
            (3, Value::Bytes(wrapper)) => {
                settings.show_current_game = wrapped_varint(wrapper).map(|v| v != 0);
            }
            _ => {}
        }
    }
    Some(())
}

fn decode_custom_status(bytes: &[u8]) -> Option<CustomStatus> {
    let mut status = CustomStatus::default();
    for field in Reader(bytes) {
        let field = field?;
        match (field.number, field.value) {
            (1, Value::Bytes(text)) => status.text = String::from_utf8_lossy(text).into_owned(),
            (2, Value::Fixed64(id)) if id != 0 => status.emoji_id = Some(Snowflake(id)),
            (3, Value::Bytes(name)) if !name.is_empty() => {
                status.emoji_name = Some(String::from_utf8_lossy(name).into_owned());
            }
            (4, Value::Fixed64(expires)) => status.expires_at_ms = expires,
            _ => {}
        }
    }
    Some(status)
}

fn decode_folders(bytes: &[u8]) -> Option<Vec<GuildFolder>> {
    let mut folders = Vec::new();
    for field in Reader(bytes) {
        let field = field?;
        if let (1, Value::Bytes(folder)) = (field.number, field.value) {
            folders.push(decode_folder(folder)?);
        }
    }
    Some(folders)
}

fn decode_folder(bytes: &[u8]) -> Option<GuildFolder> {
    let mut folder = GuildFolder::default();
    for field in Reader(bytes) {
        let field = field?;
        match (field.number, field.value) {
            // Packed repeated fixed64.
            (1, Value::Bytes(packed)) => folder.guild_ids.extend(
                packed
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|chunk| Snowflake(u64::from_le_bytes(*chunk))),
            ),
            (1, Value::Fixed64(id)) => folder.guild_ids.push(Snowflake(id)),
            (2, Value::Bytes(wrapper)) => folder.id = wrapped_varint(wrapper).map(|v| v as i64),
            (3, Value::Bytes(wrapper)) => folder.name = wrapped_string(wrapper),
            (4, Value::Bytes(wrapper)) => folder.color = wrapped_varint(wrapper).map(|v| v as u32),
            _ => {}
        }
    }
    Some(folder)
}

/// `google.protobuf.StringValue` and friends keep the value in field 1.
fn wrapped_string(bytes: &[u8]) -> Option<String> {
    Reader(bytes)
        .flatten()
        .find_map(|f| match (f.number, f.value) {
            (1, Value::Bytes(s)) => Some(String::from_utf8_lossy(s).into_owned()),
            _ => None,
        })
}

fn wrapped_varint(bytes: &[u8]) -> Option<u64> {
    Reader(bytes)
        .flatten()
        .find_map(|f| match (f.number, f.value) {
            (1, Value::Varint(v)) => Some(v),
            _ => None,
        })
}

#[derive(Debug, Clone, Copy)]
enum Value<'a> {
    Varint(u64),
    Fixed64(u64),
    Bytes(&'a [u8]),
    /// Skipped; no field we read uses it.
    Fixed32,
}

struct Field<'a> {
    number: u32,
    value: Value<'a>,
}

/// Iterates the top-level fields of a message. Yields `None` on malformed
/// input and then stops.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        if self.0.len() < len {
            return None;
        }
        let (head, rest) = self.0.split_at(len);
        self.0 = rest;
        Some(head)
    }

    fn field(&mut self) -> Option<Field<'a>> {
        let key = self.varint()?;
        let number = u32::try_from(key >> 3).ok()?;
        let value = match key & 7 {
            0 => Value::Varint(self.varint()?),
            1 => Value::Fixed64(u64::from_le_bytes(self.take(8)?.try_into().ok()?)),
            2 => {
                let len = usize::try_from(self.varint()?).ok()?;
                Value::Bytes(self.take(len)?)
            }
            5 => {
                self.take(4)?;
                Value::Fixed32
            }
            _ => return None,
        };
        Some(Field { number, value })
    }
}

impl<'a> Iterator for Reader<'a> {
    type Item = Option<Field<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let field = self.field();
        if field.is_none() {
            self.0 = &[];
        }
        Some(field)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn activity_and_language_round_trip() {
        let decode = |encoded: String| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap();
            UserSettings::decode(&bytes).unwrap()
        };
        assert_eq!(
            decode(encode_activity_update(false)).show_current_game,
            Some(false)
        );
        assert_eq!(
            decode(encode_activity_update(true)).show_current_game,
            Some(true)
        );
        assert_eq!(
            decode(encode_locale_update("de")).locale.as_deref(),
            Some("de")
        );
    }

    #[test]
    fn server_order_round_trips() {
        let folders = vec![
            GuildFolder {
                id: None,
                name: None,
                color: None,
                guild_ids: vec![Snowflake(5)],
            },
            GuildFolder {
                id: Some(77),
                name: Some("Games".into()),
                color: Some(0x00ff00),
                guild_ids: vec![Snowflake(1), Snowflake(2)],
            },
        ];
        let encoded = encode_folders_update(&folders);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(UserSettings::decode(&bytes).unwrap().guild_folders, folders);
    }

    use super::*;

    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    fn bytes_field(number: u32, payload: &[u8], out: &mut Vec<u8>) {
        varint(u64::from(number) << 3 | 2, out);
        varint(payload.len() as u64, out);
        out.extend_from_slice(payload);
    }

    fn wrapper_string(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        bytes_field(1, s.as_bytes(), &mut out);
        out
    }

    #[test]
    fn decodes_folders_and_status() {
        // Folder: guilds [10, 20] packed, id 7, name "Games", color 0xff0000.
        let mut folder = Vec::new();
        let packed: Vec<u8> = [10u64, 20].iter().flat_map(|v| v.to_le_bytes()).collect();
        bytes_field(1, &packed, &mut folder);
        let mut id = Vec::new();
        varint(1 << 3, &mut id);
        varint(7, &mut id);
        bytes_field(2, &id, &mut folder);
        bytes_field(3, &wrapper_string("Games"), &mut folder);
        let mut color = Vec::new();
        varint(1 << 3, &mut color);
        varint(0xff0000, &mut color);
        bytes_field(4, &color, &mut folder);

        // Single guild without a folder, unpacked fixed64.
        let mut single = Vec::new();
        varint(1 << 3 | 1, &mut single);
        single.extend_from_slice(&30u64.to_le_bytes());

        let mut folders = Vec::new();
        bytes_field(1, &folder, &mut folders);
        bytes_field(1, &single, &mut folders);

        let mut status = Vec::new();
        bytes_field(1, &wrapper_string("dnd"), &mut status);
        let mut custom = Vec::new();
        bytes_field(1, b"busy", &mut custom);
        bytes_field(2, &custom, &mut status);

        let mut settings = Vec::new();
        // An unrelated varint field first.
        varint(1 << 3, &mut settings);
        varint(99, &mut settings);
        bytes_field(11, &status, &mut settings);
        bytes_field(14, &folders, &mut settings);

        let decoded = UserSettings::decode(&settings).unwrap();
        assert_eq!(decoded.status.as_deref(), Some("dnd"));
        assert_eq!(decoded.custom_status.unwrap().text, "busy");
        assert_eq!(
            decoded.guild_folders,
            vec![
                GuildFolder {
                    id: Some(7),
                    name: Some("Games".into()),
                    color: Some(0xff0000),
                    guild_ids: vec![Snowflake(10), Snowflake(20)],
                },
                GuildFolder {
                    guild_ids: vec![Snowflake(30)],
                    ..Default::default()
                },
            ]
        );
    }

    #[test]
    fn decodes_emoji_frecency() {
        let item = |total: u64, at: u64| {
            let mut recent = Vec::new();
            varint(at, &mut recent);
            let mut item = Vec::new();
            varint(1 << 3, &mut item);
            varint(total, &mut item);
            bytes_field(2, &recent, &mut item);
            item
        };
        let entry = |key: &str, item: Vec<u8>| {
            let mut entry = Vec::new();
            bytes_field(1, key.as_bytes(), &mut entry);
            bytes_field(2, &item, &mut entry);
            entry
        };
        let mut emoji = Vec::new();
        bytes_field(1, &entry("sob", item(2, 500)), &mut emoji);
        bytes_field(1, &entry("joy", item(5, 100)), &mut emoji);
        let mut reactions = Vec::new();
        bytes_field(1, &entry("sob", item(4, 900)), &mut reactions);
        let mut settings = Vec::new();
        bytes_field(6, &emoji, &mut settings);
        bytes_field(13, &reactions, &mut settings);
        let encoded = base64::engine::general_purpose::STANDARD.encode(settings);

        let uses = decode_emoji_frecency(&encoded).unwrap();
        assert_eq!(uses[0].key, "sob");
        assert_eq!((uses[0].uses, uses[0].last_used_ms), (6, 900));
        assert_eq!(uses[1].key, "joy");
    }

    #[test]
    fn decodes_the_theme_and_colour_theme() {
        let mut preset = Vec::new();
        varint(1 << 3, &mut preset);
        varint(8, &mut preset);
        let mut client_theme = Vec::new();
        bytes_field(2, &preset, &mut client_theme);
        let mut appearance = Vec::new();
        varint(1 << 3, &mut appearance);
        varint(u64::from(THEME_DARKER), &mut appearance);
        // Developer mode, which isn't read.
        varint(2 << 3, &mut appearance);
        varint(1, &mut appearance);
        bytes_field(3, &client_theme, &mut appearance);
        let mut settings = Vec::new();
        bytes_field(13, &appearance, &mut settings);

        let decoded = UserSettings::decode(&settings).unwrap();
        assert_eq!(
            decoded.appearance,
            Some(Appearance {
                theme: THEME_DARKER,
                gradient_preset: Some(8),
            })
        );
    }

    #[test]
    fn status_update_roundtrips() {
        let custom = CustomStatus {
            text: "coding".into(),
            emoji_id: None,
            emoji_name: Some("🦀".into()),
            expires_at_ms: 0,
        };
        let encoded = encode_status_update("idle", Some(&custom));
        let decoded = UserSettings::from_base64(&encoded).unwrap();
        assert_eq!(decoded.status.as_deref(), Some("idle"));
        assert_eq!(decoded.custom_status, Some(custom));
    }

    #[test]
    fn rejects_garbage() {
        assert!(UserSettings::decode(&[0x0a, 0xff]).is_none());
        assert_eq!(UserSettings::decode(&[]), Some(UserSettings::default()));
    }

    #[test]
    fn privacy_choices_round_trip_through_the_protobuf() {
        let privacy = Privacy {
            guild_dms_allowed: Some(false),
            message_requests: Some(true),
            friend_sources: Some(FRIENDS_OF_FRIENDS | SERVER_MEMBERS),
            spam_filter: Some(SPAM_FILTER_EVERYONE),
        };
        let decoded = UserSettings::from_base64(&encode_privacy_update(&privacy)).unwrap();
        assert_eq!(decoded.privacy, privacy);
    }

    #[test]
    fn unchanged_privacy_choices_are_left_out() {
        let only_filter = Privacy {
            spam_filter: Some(SPAM_FILTER_OFF),
            ..Default::default()
        };
        let decoded = UserSettings::from_base64(&encode_privacy_update(&only_filter)).unwrap();
        assert_eq!(decoded.privacy, only_filter);
    }
}

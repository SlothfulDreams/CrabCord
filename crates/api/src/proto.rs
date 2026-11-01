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
                (11, Value::Bytes(status)) => decode_status(status, &mut settings)?,
                (14, Value::Bytes(folders)) => settings.guild_folders = decode_folders(folders)?,
                _ => {}
            }
        }
        Some(settings)
    }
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

fn string_wrapper(value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    write_bytes(1, value.as_bytes(), &mut out);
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
                let mut status = CustomStatus::default();
                for field in Reader(custom) {
                    let field = field?;
                    match (field.number, field.value) {
                        (1, Value::Bytes(text)) => {
                            status.text = String::from_utf8_lossy(text).into_owned()
                        }
                        (2, Value::Fixed64(id)) if id != 0 => status.emoji_id = Some(Snowflake(id)),
                        (3, Value::Bytes(name)) if !name.is_empty() => {
                            status.emoji_name = Some(String::from_utf8_lossy(name).into_owned())
                        }
                        (4, Value::Fixed64(expires)) => status.expires_at_ms = expires,
                        _ => {}
                    }
                }
                settings.custom_status = Some(status);
            }
            _ => {}
        }
    }
    Some(())
}

fn decode_folders(bytes: &[u8]) -> Option<Vec<GuildFolder>> {
    let mut folders = Vec::new();
    for field in Reader(bytes) {
        let field = field?;
        let (1, Value::Bytes(folder_bytes)) = (field.number, field.value) else {
            continue;
        };
        let mut folder = GuildFolder::default();
        for field in Reader(folder_bytes) {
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
                (4, Value::Bytes(wrapper)) => {
                    folder.color = wrapped_varint(wrapper).map(|v| v as u32)
                }
                _ => {}
            }
        }
        folders.push(folder);
    }
    Some(folders)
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
}

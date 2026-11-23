//! Slash commands: reading a command index, resolving `/name sub
//! option:value` text against it, and building the interaction to run it.

use serde_json::{Value, json};

use crate::Snowflake;
use crate::interactions::InteractionTarget;

/// Option types, from Discord's application command option type.
pub mod option {
    pub const SUB_COMMAND: u64 = 1;
    pub const SUB_COMMAND_GROUP: u64 = 2;
    pub const STRING: u64 = 3;
    pub const INTEGER: u64 = 4;
    pub const BOOLEAN: u64 = 5;
    pub const USER: u64 = 6;
    pub const CHANNEL: u64 = 7;
    pub const ROLE: u64 = 8;
    pub const MENTIONABLE: u64 = 9;
    pub const NUMBER: u64 = 10;
}

/// Commands typed into the message box.
const CHAT_INPUT: u64 = 1;
const APPLICATION_COMMAND: u8 = 2;

/// A command as typed, subcommands included: `/config set`.
#[derive(Debug, Clone)]
pub struct CommandEntry {
    /// The full name after the slash, e.g. `config set`.
    pub name: String,
    pub description: String,
    pub application_id: Snowflake,
    pub application_name: String,
    /// The top-level command object from the index.
    pub root: Value,
    /// The subcommand group and subcommand under it, as (name, type).
    pub path: Vec<(String, u64)>,
    /// The options the leaf takes.
    pub options: Vec<Value>,
}

/// Every runnable command in a command index, subcommands spelled out.
pub fn entries(index: &Value) -> Vec<CommandEntry> {
    let app_name = |id: &str| {
        index["applications"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["id"].as_str() == Some(id))
            .and_then(|a| a["name"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let mut out = Vec::new();
    for command in index["application_commands"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if command["type"].as_u64().unwrap_or(CHAT_INPUT) != CHAT_INPUT {
            continue;
        }
        let Some(name) = command["name"].as_str() else {
            continue;
        };
        let app = command["application_id"].as_str().unwrap_or_default();
        let Ok(application_id) = app.parse().map(Snowflake) else {
            continue;
        };
        let base = CommandEntry {
            name: name.to_owned(),
            description: text(command, "description"),
            application_id,
            application_name: app_name(app),
            root: command.clone(),
            path: Vec::new(),
            options: Vec::new(),
        };
        expand(base, &command["options"], &mut out);
    }
    out
}

/// `entry` with its subcommands spelled out, or itself if it has none.
fn expand(entry: CommandEntry, options: &Value, out: &mut Vec<CommandEntry>) {
    let options = options.as_array().map_or_default(Vec::as_slice);
    let subs: Vec<&Value> = options
        .iter()
        .filter(|o| {
            matches!(
                o["type"].as_u64(),
                Some(option::SUB_COMMAND | option::SUB_COMMAND_GROUP)
            )
        })
        .collect();
    if subs.is_empty() {
        out.push(CommandEntry {
            options: options.to_vec(),
            ..entry
        });
        return;
    }
    for sub in subs {
        let name = sub["name"].as_str().unwrap_or_default();
        let mut path = entry.path.clone();
        path.push((name.to_owned(), sub["type"].as_u64().unwrap_or_default()));
        let child = CommandEntry {
            name: format!("{} {name}", entry.name),
            description: text(sub, "description"),
            path,
            ..entry.clone()
        };
        expand(child, &sub["options"], out);
    }
}

/// The localized text Discord sends, falling back to the default.
fn text(value: &Value, field: &str) -> String {
    value[format!("{field}_localized")]
        .as_str()
        .or_else(|| value[field].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// The longest command `input` starts with, and the text after its name.
pub fn resolve<'a>(
    entries: &'a [CommandEntry],
    input: &'a str,
) -> Option<(&'a CommandEntry, &'a str)> {
    let body = input.strip_prefix('/')?;
    entries
        .iter()
        .filter(|e| {
            body.strip_prefix(e.name.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        })
        .max_by_key(|e| e.name.len())
        .map(|e| (e, body[e.name.len()..].trim_start()))
}

/// Why a command's typed options couldn't be parsed. Displays as a
/// message to show whoever typed it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OptionError {
    #[error("Expected an option like name:value, found \"{0}\"")]
    NotAnOption(String),
    #[error("/{command} has no option \"{option}\"")]
    Unknown { command: String, option: String },
    #[error("/{command} needs {option}:")]
    Missing { command: String, option: String },
    #[error("{option} should be {wanted}")]
    Invalid {
        option: String,
        wanted: &'static str,
    },
}

/// Parses `name:value name2:value two` into the leaf's typed options.
/// A value runs until the next ` name:` of one of the command's options.
pub fn parse_options(entry: &CommandEntry, args: &str) -> Result<Vec<Value>, OptionError> {
    let names: Vec<&str> = entry
        .options
        .iter()
        .filter_map(|o| o["name"].as_str())
        .collect();
    let mut found: Vec<(&str, String)> = Vec::new();
    let mut rest = args.trim();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once(':') else {
            return Err(OptionError::NotAnOption(rest.to_owned()));
        };
        let name = name.trim();
        if !names.contains(&name) {
            return Err(OptionError::Unknown {
                command: entry.name.clone(),
                option: name.to_owned(),
            });
        }
        // The value ends where the next known option starts.
        let end = names
            .iter()
            .filter_map(|n| after.find(&format!(" {n}:")))
            .min()
            .unwrap_or(after.len());
        found.push((name, after[..end].trim().to_owned()));
        rest = after[end..].trim_start();
    }
    let mut options = Vec::new();
    for def in &entry.options {
        let name = def["name"].as_str().unwrap_or_default();
        let kind = def["type"].as_u64().unwrap_or(option::STRING);
        match found.iter().find(|(n, _)| *n == name) {
            Some((_, raw)) => options.push(json!({
                "type": kind,
                "name": name,
                "value": typed_value(kind, raw).ok_or_else(|| invalid(name, kind))?,
            })),
            None if def["required"].as_bool() == Some(true) => {
                return Err(OptionError::Missing {
                    command: entry.name.clone(),
                    option: name.to_owned(),
                });
            }
            None => {}
        }
    }
    Ok(options)
}

fn invalid(name: &str, kind: u64) -> OptionError {
    let wanted = match kind {
        option::INTEGER => "a whole number",
        option::NUMBER => "a number",
        option::BOOLEAN => "true or false",
        option::USER => "a user mention",
        option::CHANNEL => "a channel mention",
        option::ROLE => "a role mention",
        option::MENTIONABLE => "a user or role mention",
        _ => "a value",
    };
    OptionError::Invalid {
        option: name.to_owned(),
        wanted,
    }
}

/// A typed option value from what was typed; mentions become IDs.
fn typed_value(kind: u64, raw: &str) -> Option<Value> {
    let id = |prefixes: &[&str]| {
        let inner = raw.strip_prefix('<')?.strip_suffix('>')?;
        prefixes
            .iter()
            .find_map(|p| inner.strip_prefix(p))
            .filter(|id| id.parse::<u64>().is_ok())
            .map(|id| Value::from(id.to_owned()))
    };
    match kind {
        option::INTEGER => raw.parse::<i64>().ok().map(Value::from),
        option::NUMBER => raw.parse::<f64>().ok().map(Value::from),
        option::BOOLEAN => match raw.to_lowercase().as_str() {
            "true" | "yes" => Some(true.into()),
            "false" | "no" => Some(false.into()),
            _ => None,
        },
        option::USER => id(&["@!", "@"]),
        option::CHANNEL => id(&["#"]),
        option::ROLE => id(&["@&"]),
        option::MENTIONABLE => id(&["@&", "@!", "@"]),
        _ => (!raw.is_empty()).then(|| raw.into()),
    }
}

/// The body for running `entry` with `options`, as the web client sends.
pub fn command_interaction(
    target: InteractionTarget<'_>,
    entry: &CommandEntry,
    mut options: Vec<Value>,
) -> Value {
    for (name, kind) in entry.path.iter().rev() {
        options = vec![json!({ "type": kind, "name": name, "options": options })];
    }
    let root = &entry.root;
    json!({
        "type": APPLICATION_COMMAND,
        "application_id": target.application_id.to_string(),
        "guild_id": target.guild_id.map(|g| g.to_string()),
        "channel_id": target.channel_id.to_string(),
        "session_id": target.session_id,
        "data": {
            "version": root["version"],
            "id": root["id"],
            "guild_id": root["guild_id"],
            "name": root["name"],
            "type": root["type"].as_u64().unwrap_or(CHAT_INPUT),
            "options": options,
            "application_command": root,
        },
        "nonce": target.nonce.to_string(),
        "analytics_location": "slash_ui",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Value {
        json!({
            "applications": [{ "id": "7", "name": "Helper" }],
            "application_commands": [
                {
                    "id": "100", "application_id": "7", "version": "1", "name": "ping",
                    "description": "Pong", "type": 1, "options": [
                        { "type": 4, "name": "times", "description": "", "required": true },
                        { "type": 3, "name": "note", "description": "" },
                        { "type": 6, "name": "who", "description": "" }
                    ]
                },
                {
                    "id": "101", "application_id": "7", "version": "1", "name": "config",
                    "description": "", "type": 1, "options": [
                        { "type": 1, "name": "set", "description": "Set one", "options": [
                            { "type": 3, "name": "key", "description": "", "required": true }
                        ] }
                    ]
                },
                { "id": "102", "application_id": "7", "version": "1", "name": "Report", "type": 3 }
            ]
        })
    }

    #[test]
    fn entries_spell_out_subcommands_and_skip_context_menu_commands() {
        let names: Vec<String> = entries(&index()).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["ping", "config set"]);
    }

    #[test]
    fn resolve_finds_the_longest_matching_command() {
        let entries = entries(&index());
        let (entry, rest) = resolve(&entries, "/config set key:a").unwrap();
        assert_eq!((entry.name.as_str(), rest), ("config set", "key:a"));
    }

    #[test]
    fn options_parse_into_typed_values_with_spaces_in_strings() {
        let entries = entries(&index());
        let options = parse_options(&entries[0], "times:3 note:hello there who:<@!42>").unwrap();
        assert_eq!(
            options,
            vec![
                json!({ "type": 4, "name": "times", "value": 3 }),
                json!({ "type": 3, "name": "note", "value": "hello there" }),
                json!({ "type": 6, "name": "who", "value": "42" }),
            ]
        );
    }

    #[test]
    fn missing_required_options_are_reported() {
        let entries = entries(&index());
        assert_eq!(
            parse_options(&entries[0], "note:hi"),
            Err(OptionError::Missing {
                command: "ping".to_owned(),
                option: "times".to_owned(),
            })
        );
    }

    #[test]
    fn subcommand_options_nest_under_their_path() {
        let entries = entries(&index());
        let target = InteractionTarget {
            application_id: Snowflake(7),
            channel_id: Snowflake(2),
            guild_id: None,
            session_id: "s",
            nonce: Snowflake(9),
        };
        let options = parse_options(&entries[1], "key:a").unwrap();
        let body = command_interaction(target, &entries[1], options);
        assert_eq!(
            body["data"]["options"],
            json!([{ "type": 1, "name": "set", "options": [
                { "type": 3, "name": "key", "value": "a" }
            ] }])
        );
    }
}

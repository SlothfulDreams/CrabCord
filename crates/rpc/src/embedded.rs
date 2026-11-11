//! The Embedded App SDK's protocol: how an activity's page talks to the
//! Discord client running it. Messages are `[opcode, payload]` arrays,
//! passed with `postMessage`; commands carry a nonce their reply repeats.

use serde_json::{Value, json};

/// The page introducing itself; answered with READY.
pub const HANDSHAKE: u64 = 0;
/// A command, reply or event.
pub const FRAME: u64 = 1;
/// The page closing the connection.
pub const CLOSE: u64 = 2;

/// A command's arguments were wrong.
pub const INVALID_PAYLOAD: u32 = 4000;
/// A command CrabCord doesn't support.
pub const INVALID_COMMAND: u32 = 4002;
/// An event that can't be subscribed to.
pub const INVALID_EVENT: u32 = 4004;
/// A channel the activity can't see.
pub const INVALID_CHANNEL: u32 = 4005;
/// An OAuth2 access token Discord doesn't accept.
pub const INVALID_TOKEN: u32 = 4009;
/// Authorization was refused or failed.
pub const OAUTH2_ERROR: u32 = 5000;

/// A message from the activity.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// The page's first message.
    Handshake {
        /// The activity's application ID.
        client_id: String,
    },
    /// A command to answer.
    Command {
        /// The command's name, such as `AUTHORIZE`.
        cmd: String,
        /// Its arguments.
        args: Value,
        /// The event, for SUBSCRIBE and UNSUBSCRIBE.
        evt: Option<String>,
        /// Repeated in the reply.
        nonce: String,
    },
    /// The page closed the connection.
    Close,
}

impl Incoming {
    /// Reads a message the page posted; None if it isn't one of the SDK's.
    pub fn parse(message: &Value) -> Option<Self> {
        let opcode = message.get(0)?.as_u64()?;
        let payload = message.get(1)?;
        match opcode {
            HANDSHAKE => Some(Self::Handshake {
                client_id: payload["client_id"].as_str()?.to_owned(),
            }),
            FRAME => Some(Self::Command {
                cmd: payload["cmd"].as_str()?.to_owned(),
                args: payload.get("args").cloned().unwrap_or(Value::Null),
                evt: payload["evt"].as_str().map(str::to_owned),
                nonce: payload["nonce"].as_str()?.to_owned(),
            }),
            CLOSE => Some(Self::Close),
            _ => None,
        }
    }
}

/// The reply to a handshake: the READY event.
pub fn ready(user: Value) -> Value {
    dispatch(
        "READY",
        json!({
            "v": 1,
            "config": {
                "cdn_host": "cdn.discordapp.com",
                "api_endpoint": "//discord.com/api",
                "environment": "production",
            },
            "user": user,
        }),
    )
}

/// A command's answer.
pub fn reply(cmd: &str, nonce: &str, data: Value) -> Value {
    json!([FRAME, { "cmd": cmd, "evt": null, "nonce": nonce, "data": data }])
}

/// A command's failure.
pub fn error(cmd: &str, nonce: &str, code: u32, message: &str) -> Value {
    json!([FRAME, {
        "cmd": cmd,
        "evt": "ERROR",
        "nonce": nonce,
        "data": { "code": code, "message": message },
    }])
}

/// An event the activity subscribed to (or READY).
pub fn dispatch(evt: &str, data: Value) -> Value {
    json!([FRAME, { "cmd": "DISPATCH", "evt": evt, "nonce": null, "data": data }])
}

/// A user as the SDK's schemas want one.
pub fn user(
    id: &str,
    username: &str,
    global_name: Option<&str>,
    avatar: Option<&str>,
    bot: bool,
) -> Value {
    json!({
        "id": id,
        "username": username,
        "discriminator": "0",
        "global_name": global_name,
        "avatar": avatar,
        "bot": bot,
        "flags": 0,
        "public_flags": 0,
    })
}

/// The scopes an AUTHORIZE asks for: a list, or one space-separated string,
/// under `scope` or `scopes`.
pub fn scopes(args: &Value) -> Vec<String> {
    let value = args.get("scope").or_else(|| args.get("scopes"));
    match value {
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect(),
        Some(Value::String(list)) => list.split_whitespace().map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

/// The code from the URL OAuth2 authorization redirects to.
pub fn code_from_location(location: &str) -> Option<String> {
    let query = location.split(['?', '#']).nth(1)?;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == "code").then(|| value.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_handshakes_and_commands() {
        let handshake =
            json!([0, { "v": 1, "encoding": "json", "client_id": "123", "frame_id": "f" }]);
        assert_eq!(
            Incoming::parse(&handshake),
            Some(Incoming::Handshake {
                client_id: "123".into()
            })
        );
        let subscribe = json!([1, {
            "cmd": "SUBSCRIBE", "evt": "SPEAKING_START",
            "args": { "channel_id": "9" }, "nonce": "n1"
        }]);
        let Some(Incoming::Command {
            cmd,
            evt,
            nonce,
            args,
        }) = Incoming::parse(&subscribe)
        else {
            panic!("not a command");
        };
        assert_eq!(
            (cmd.as_str(), evt.as_deref(), nonce.as_str()),
            ("SUBSCRIBE", Some("SPEAKING_START"), "n1")
        );
        assert_eq!(args["channel_id"], "9");
        assert_eq!(Incoming::parse(&json!(["hello"])), None);
    }

    #[test]
    fn frames_match_the_sdk() {
        let ready = ready(json!(null));
        assert_eq!(
            (ready[0].clone(), ready[1]["evt"].clone()),
            (json!(1), json!("READY"))
        );
        assert_eq!(ready[1]["data"]["config"]["environment"], "production");
        let failed = error("AUTHORIZE", "n", OAUTH2_ERROR, "no");
        assert_eq!(
            (failed[1]["evt"].clone(), failed[1]["data"]["code"].clone()),
            (json!("ERROR"), json!(5000))
        );
        assert_eq!(reply("X", "n", json!({ "a": 1 }))[1]["evt"], Value::Null);
    }

    #[test]
    fn reads_scopes_and_codes() {
        assert_eq!(
            scopes(&json!({ "scope": ["identify", "guilds"] })),
            ["identify", "guilds"]
        );
        assert_eq!(
            scopes(&json!({ "scopes": "identify rpc.voice.read" })),
            ["identify", "rpc.voice.read"]
        );
        assert_eq!(
            code_from_location("https://example.com/cb?code=abc123&state=x").as_deref(),
            Some("abc123")
        );
        assert_eq!(
            code_from_location("https://example.com/cb?error=access_denied"),
            None
        );
    }
}

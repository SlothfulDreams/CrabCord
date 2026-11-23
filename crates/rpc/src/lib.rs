//! A local Rich Presence server speaking the IPC protocol game SDKs use
//! (`discord-ipc-N` sockets / named pipes), so games can show what you are
//! playing while CrabCord is the only client running.
//!
//! Each frame is an 8-byte header (opcode and payload length, both little
//! endian `u32`) followed by a JSON payload. Only the commands needed for
//! presence are implemented: the handshake, `SET_ACTIVITY` and ping.

#![warn(missing_docs)]

pub mod embedded;

use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;

const MAX_PAYLOAD: usize = 64 * 1024;

mod op {
    pub const HANDSHAKE: u32 = 0;
    pub const FRAME: u32 = 1;
    pub const CLOSE: u32 = 2;
    pub const PING: u32 = 3;
    pub const PONG: u32 = 4;
}

/// What a game connected over IPC asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum RpcEvent {
    /// A game set (or, with `activity: None`, cleared) its activity.
    SetActivity {
        /// Which IPC connection, so one game can't clear another's activity.
        connection: u64,
        /// The game's Discord application, for resolving its art assets.
        application_id: String,
        /// The activity as the game sent it, in the SDK's JSON shape.
        activity: Option<Value>,
    },
    /// The game disconnected; its activity should be cleared.
    Disconnected {
        /// The IPC connection that closed.
        connection: u64,
    },
}

/// Starts listening on the first free IPC endpoint. `user` is the partial
/// user object sent to games in the READY dispatch. The server and its
/// connections stop once the returned receiver is dropped.
pub fn spawn(runtime: &tokio::runtime::Handle, user: Value) -> mpsc::UnboundedReceiver<RpcEvent> {
    let (events, receiver) = mpsc::unbounded_channel();
    runtime.spawn(async move {
        if let Err(err) = platform::listen(events, user).await {
            tracing::warn!("rich presence server unavailable: {err}");
        }
    });
    receiver
}

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

async fn read_frame<S: AsyncRead + Unpin>(stream: &mut S) -> std::io::Result<(u32, Value)> {
    let mut header = [0u8; 8];
    stream.read_exact(&mut header).await?;
    let [o0, o1, o2, o3, l0, l1, l2, l3] = header;
    let opcode = u32::from_le_bytes([o0, o1, o2, o3]);
    let len = u32::from_le_bytes([l0, l1, l2, l3]) as usize;
    if len > MAX_PAYLOAD {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await?;
    let value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
    Ok((opcode, value))
}

async fn write_frame<S: AsyncWrite + Unpin>(
    stream: &mut S,
    opcode: u32,
    payload: &Value,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(payload)?;
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    stream.write_all(&frame).await
}

#[derive(Default, Deserialize)]
struct Handshake {
    #[serde(default)]
    client_id: String,
}

#[derive(Deserialize)]
struct Command {
    cmd: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    nonce: Value,
}

/// Serves one game connection until it disconnects.
async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    events: mpsc::UnboundedSender<RpcEvent>,
    user: Value,
) {
    let connection = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
    if let Err(err) = serve_inner(&mut stream, connection, &events, &user).await {
        tracing::debug!(connection, "rpc connection closed: {err}");
    }
    let _ = events.send(RpcEvent::Disconnected { connection });
}

async fn serve_inner<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    connection: u64,
    events: &mpsc::UnboundedSender<RpcEvent>,
    user: &Value,
) -> std::io::Result<()> {
    let (opcode, payload) = read_frame(stream).await?;
    if opcode != op::HANDSHAKE {
        return Err(std::io::Error::other("expected handshake"));
    }
    let handshake: Handshake = serde_json::from_value(payload).unwrap_or_default();
    if handshake.client_id.is_empty() {
        write_frame(
            stream,
            op::CLOSE,
            &json!({ "code": 4000, "message": "Invalid client ID" }),
        )
        .await?;
        return Ok(());
    }
    let application_id = handshake.client_id;
    write_frame(stream, op::FRAME, &ready_payload(user)).await?;

    loop {
        let (opcode, payload) = read_frame(stream).await?;
        match opcode {
            op::PING => write_frame(stream, op::PONG, &payload).await?,
            op::CLOSE => return Ok(()),
            op::FRAME => {
                let command = match serde_json::from_value::<Command>(payload) {
                    Ok(command) => command,
                    Err(err) => {
                        tracing::debug!(connection, "ignoring malformed rpc command: {err}");
                        continue;
                    }
                };
                let reply = match command.cmd.as_str() {
                    "SET_ACTIVITY" => {
                        let activity = command
                            .args
                            .get("activity")
                            .filter(|a| !a.is_null())
                            .cloned();
                        let _ = events.send(RpcEvent::SetActivity {
                            connection,
                            application_id: application_id.clone(),
                            activity: activity.clone(),
                        });
                        json!({ "cmd": "SET_ACTIVITY", "evt": null, "data": activity, "nonce": command.nonce })
                    }
                    other => json!({
                        "cmd": other,
                        "evt": "ERROR",
                        "data": { "code": 4000, "message": format!("Unsupported command {other}") },
                        "nonce": command.nonce,
                    }),
                };
                write_frame(stream, op::FRAME, &reply).await?;
            }
            _ => {}
        }
    }
}

/// The READY dispatch that answers a successful handshake.
fn ready_payload(user: &Value) -> Value {
    json!({
        "cmd": "DISPATCH",
        "evt": "READY",
        "nonce": null,
        "data": {
            "v": 1,
            "config": {
                "cdn_host": "cdn.discordapp.com",
                "api_endpoint": "//discord.com/api",
                "environment": "production",
            },
            "user": user,
        },
    })
}

/// Converts an SDK activity into the shape the gateway expects for a user
/// presence: buttons become labels plus `metadata.button_urls`, and the
/// application ID is attached.
pub fn to_gateway_activity(application_id: &str, activity: &Value) -> Value {
    let mut out = activity.clone();
    let Some(object) = out.as_object_mut() else {
        return Value::Null;
    };
    object.insert("application_id".into(), json!(application_id));
    object.entry("type").or_insert(json!(0));
    object.entry("name").or_insert(json!(""));
    if let Some(Value::Array(buttons)) = object.remove("buttons") {
        let labels: Vec<Value> = buttons
            .iter()
            .filter_map(|b| b.get("label").cloned())
            .collect();
        let urls: Vec<Value> = buttons
            .iter()
            .filter_map(|b| b.get("url").cloned())
            .collect();
        if !labels.is_empty() {
            object.insert("buttons".into(), Value::Array(labels));
            object.insert("metadata".into(), json!({ "button_urls": urls }));
        }
    }
    // Games send timestamps in seconds; presences use milliseconds.
    if let Some(timestamps) = object.get_mut("timestamps").and_then(Value::as_object_mut) {
        for key in ["start", "end"] {
            if let Some(value) = timestamps.get(key).and_then(Value::as_u64)
                && value < 10_000_000_000
            {
                timestamps.insert(key.into(), json!(value * 1000));
            }
        }
    }
    object.remove("instance");
    out
}

#[cfg(unix)]
mod platform {
    use std::path::PathBuf;

    use serde_json::Value;
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::mpsc;

    use super::{RpcEvent, serve};

    /// Where SDKs look for the socket: the first runtime or temp directory
    /// the environment names, else `/tmp`.
    fn socket_dir() -> PathBuf {
        ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
            .iter()
            .find_map(|var| std::env::var_os(var).map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/tmp"))
    }

    async fn bind() -> std::io::Result<UnixListener> {
        let base = socket_dir();
        for index in 0..10 {
            let path = base.join(format!("discord-ipc-{index}"));
            if path.exists() {
                // Another client (e.g. the official app) owns it.
                if UnixStream::connect(&path).await.is_ok() {
                    continue;
                }
                let _ = std::fs::remove_file(&path);
            }
            match UnixListener::bind(&path) {
                Ok(listener) => {
                    tracing::info!("rich presence listening on {}", path.display());
                    return Ok(listener);
                }
                Err(err) => tracing::debug!("cannot bind {}: {err}", path.display()),
            }
        }
        Err(std::io::Error::other("no free discord-ipc socket"))
    }

    pub(super) async fn listen(
        events: mpsc::UnboundedSender<RpcEvent>,
        user: Value,
    ) -> std::io::Result<()> {
        let listener = bind().await?;
        // Connections end with the listener, which ends with the session.
        let mut connections = tokio::task::JoinSet::new();
        loop {
            let (stream, _) = tokio::select! {
                () = events.closed() => return Ok(()),
                accepted = listener.accept() => accepted?,
            };
            while connections.try_join_next().is_some() {}
            connections.spawn(serve(stream, events.clone(), user.clone()));
        }
    }
}

#[cfg(windows)]
mod platform {
    use serde_json::Value;
    use tokio::net::windows::named_pipe::ServerOptions;
    use tokio::sync::mpsc;

    use super::{RpcEvent, serve};

    pub(super) async fn listen(
        events: mpsc::UnboundedSender<RpcEvent>,
        user: Value,
    ) -> std::io::Result<()> {
        for index in 0..10 {
            let name = format!(r"\\.\pipe\discord-ipc-{index}");
            let Ok(mut server) = ServerOptions::new().first_pipe_instance(true).create(&name)
            else {
                continue;
            };
            tracing::info!("rich presence listening on {name}");
            // Connections end with the listener, which ends with the session.
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = events.closed() => return Ok(()),
                    connected = server.connect() => connected?,
                }
                let connected = server;
                server = ServerOptions::new().create(&name)?;
                while connections.try_join_next().is_some() {}
                connections.spawn(serve(connected, events.clone(), user.clone()));
            }
        }
        Err(std::io::Error::other("no free discord-ipc pipe"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send(stream: &mut tokio::io::DuplexStream, opcode: u32, payload: Value) {
        write_frame(stream, opcode, &payload).await.unwrap();
    }

    #[tokio::test]
    async fn handshake_and_set_activity() {
        let (mut game, server) = tokio::io::duplex(64 * 1024);
        let (events_tx, mut events) = mpsc::unbounded_channel();
        tokio::spawn(serve(
            server,
            events_tx,
            json!({ "id": "1", "username": "crab" }),
        ));

        send(
            &mut game,
            op::HANDSHAKE,
            json!({ "v": 1, "client_id": "42" }),
        )
        .await;
        let (opcode, ready) = read_frame(&mut game).await.unwrap();
        assert_eq!(opcode, op::FRAME);
        assert_eq!(ready["evt"], "READY");
        assert_eq!(ready["data"]["user"]["username"], "crab");

        send(
            &mut game,
            op::FRAME,
            json!({ "cmd": "SET_ACTIVITY", "args": { "pid": 1, "activity": { "state": "In a match" } }, "nonce": "n1" }),
        )
        .await;
        let (_, reply) = read_frame(&mut game).await.unwrap();
        assert_eq!(reply["nonce"], "n1");
        let RpcEvent::SetActivity {
            application_id,
            activity,
            ..
        } = events.recv().await.unwrap()
        else {
            panic!("expected SetActivity");
        };
        assert_eq!(application_id, "42");
        assert_eq!(activity.unwrap()["state"], "In a match");

        send(&mut game, op::PING, json!({ "x": 1 })).await;
        let (opcode, pong) = read_frame(&mut game).await.unwrap();
        assert_eq!((opcode, pong["x"].as_u64()), (op::PONG, Some(1)));

        drop(game);
        assert!(matches!(
            events.recv().await,
            Some(RpcEvent::Disconnected { .. })
        ));
    }

    #[test]
    fn converts_buttons_and_timestamps() {
        let activity = json!({
            "details": "Ranked",
            "timestamps": { "start": 1_700_000_000u64 },
            "buttons": [{ "label": "Join", "url": "https://example.com" }],
            "instance": false,
        });
        let converted = to_gateway_activity("42", &activity);
        assert_eq!(converted["application_id"], "42");
        assert_eq!(converted["buttons"], json!(["Join"]));
        assert_eq!(
            converted["metadata"]["button_urls"],
            json!(["https://example.com"])
        );
        assert_eq!(converted["timestamps"]["start"], 1_700_000_000_000u64);
        assert!(converted.get("instance").is_none());
    }
}

use std::collections::VecDeque;
use std::time::Duration;

use crabcord_api::ClientProperties;
use futures_util::{SinkExt as _, StreamExt as _};
use serde::Deserialize;
use serde_json::json;
use serde_json::value::RawValue;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::compression::ZstdStream;
use crate::{Command, Event, GatewayEvent};

pub const GATEWAY_URL: &str = "wss://gateway.discord.gg";

/// Discord closes the connection (4008) after 120 payloads in 60 seconds.
/// Stay under it with room for heartbeats.
const SEND_LIMIT: usize = 110;
const SEND_WINDOW: Duration = Duration::from_secs(60);

/// The capability set the official web client identifies with.
pub const CAPABILITIES: u64 = 1_734_653;

mod op {
    pub const DISPATCH: u8 = 0;
    pub const HEARTBEAT: u8 = 1;
    pub const IDENTIFY: u8 = 2;
    pub const RESUME: u8 = 6;
    pub const RECONNECT: u8 = 7;
    pub const INVALID_SESSION: u8 = 9;
    pub const HELLO: u8 = 10;
    pub const HEARTBEAT_ACK: u8 = 11;
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Deserialize)]
struct Payload {
    op: u8,
    #[serde(default)]
    d: Option<Box<RawValue>>,
    #[serde(default)]
    s: Option<u64>,
    #[serde(default)]
    t: Option<String>,
}

struct Session {
    id: String,
    resume_url: String,
    sequence: Option<u64>,
}

/// Why a single connection ended.
enum Exit {
    /// Reconnect, resuming if we still have a session.
    Reconnect,
    /// Reconnect with a fresh IDENTIFY.
    Reidentify,
    /// The token was rejected; stop for good.
    AuthFailed,
    /// Something we cannot recover from (bad payload, disallowed intent...).
    Fatal(String),
    /// The client asked us to stop.
    Shutdown,
}

pub(crate) struct Runner {
    pub(crate) token: String,
    pub(crate) properties: ClientProperties,
    pub(crate) events: mpsc::UnboundedSender<GatewayEvent>,
    pub(crate) commands: mpsc::UnboundedReceiver<Command>,
    session: Option<Session>,
    /// Commands waiting for room in the send budget; kept across reconnects.
    pending: VecDeque<Command>,
}

impl Runner {
    pub(crate) fn new(
        token: String,
        properties: ClientProperties,
        events: mpsc::UnboundedSender<GatewayEvent>,
        commands: mpsc::UnboundedReceiver<Command>,
    ) -> Self {
        Self {
            token,
            properties,
            events,
            commands,
            session: None,
            pending: VecDeque::new(),
        }
    }

    pub(crate) async fn run(mut self) {
        let mut failures = 0u32;
        loop {
            let url = match &self.session {
                Some(session) => session.resume_url.clone(),
                None => GATEWAY_URL.to_owned(),
            };
            let started = Instant::now();
            let exit = match self.connect(&url).await {
                Ok(socket) => {
                    self.emit(GatewayEvent::Connecting);
                    self.drive(socket).await
                }
                Err(err) => {
                    tracing::warn!("gateway connection failed: {err}");
                    Exit::Reconnect
                }
            };

            match exit {
                Exit::Shutdown => return,
                Exit::AuthFailed => {
                    self.emit(GatewayEvent::AuthFailed);
                    return;
                }
                Exit::Fatal(reason) => {
                    self.emit(GatewayEvent::Fatal(reason));
                    return;
                }
                Exit::Reidentify => self.session = None,
                Exit::Reconnect => {}
            }
            self.emit(GatewayEvent::Disconnected);

            // Back off only when connections keep dying quickly.
            if started.elapsed() > Duration::from_secs(60) {
                failures = 0;
            }
            failures += 1;
            let delay = Duration::from_millis(
                (500 * 2u64.pow(failures.min(6))) + rand::random_range(0..1000),
            );
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                command = self.commands.recv() => {
                    if matches!(command, None | Some(Command::Shutdown)) {
                        return;
                    }
                }
            }
        }
    }

    fn emit(&self, event: GatewayEvent) {
        let _ = self.events.send(event);
    }

    async fn connect(&self, base: &str) -> Result<Socket, tokio_tungstenite::tungstenite::Error> {
        let url = format!("{base}/?encoding=json&v=9&compress=zstd-stream");
        let mut request = url.into_client_request()?;
        let headers = request.headers_mut();
        headers.insert("Origin", "https://discord.com".parse().unwrap());
        if let Ok(agent) = self.properties.browser_user_agent.parse() {
            headers.insert("User-Agent", agent);
        }
        let (socket, _) = tokio_tungstenite::connect_async(request).await?;
        Ok(socket)
    }

    async fn drive(&mut self, mut socket: Socket) -> Exit {
        let mut zstd = match ZstdStream::new() {
            Ok(zstd) => zstd,
            Err(err) => return Exit::Fatal(err.to_string()),
        };

        // Wait for HELLO before anything else.
        let interval = loop {
            match read(&mut socket, &mut zstd).await {
                Ok(Some(payload)) if payload.op == op::HELLO => {
                    #[derive(Deserialize)]
                    struct Hello {
                        heartbeat_interval: u64,
                    }
                    let hello: Option<Hello> =
                        payload.d.and_then(|d| serde_json::from_str(d.get()).ok());
                    match hello {
                        Some(hello) => break Duration::from_millis(hello.heartbeat_interval),
                        None => return Exit::Reconnect,
                    }
                }
                Ok(Some(_)) => continue,
                Ok(None) => return Exit::Reconnect,
                Err(exit) => return exit,
            }
        };

        let hello_payload = match &self.session {
            Some(session) => json!({
                "op": op::RESUME,
                "d": {
                    "token": self.token,
                    "session_id": session.id,
                    "seq": session.sequence,
                }
            }),
            None => self.identify_payload(),
        };
        if send(&mut socket, &hello_payload).await.is_err() {
            return Exit::Reconnect;
        }
        let mut budget = SendBudget::default();
        budget.record();

        // The first heartbeat is jittered so reconnect storms spread out.
        let jitter = interval.mul_f64(rand::random::<f64>());
        let mut heartbeat = tokio::time::interval_at(Instant::now() + jitter, interval);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut acked = true;

        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    if !acked {
                        tracing::warn!("heartbeat not acknowledged, reconnecting");
                        let _ = close(&mut socket, CloseCode::Library(4000)).await;
                        return Exit::Reconnect;
                    }
                    acked = false;
                    budget.record();
                    if self.send_heartbeat(&mut socket).await.is_err() {
                        return Exit::Reconnect;
                    }
                }
                _ = tokio::time::sleep_until(budget.next_slot()), if !self.pending.is_empty() => {
                    if self.flush(&mut socket, &mut budget).await.is_err() {
                        return Exit::Reconnect;
                    }
                }
                command = self.commands.recv() => {
                    let Some(command) = command else {
                        let _ = close(&mut socket, CloseCode::Normal).await;
                        return Exit::Shutdown;
                    };
                    if let Command::Shutdown = command {
                        let _ = close(&mut socket, CloseCode::Normal).await;
                        return Exit::Shutdown;
                    }
                    self.enqueue(command);
                    if self.flush(&mut socket, &mut budget).await.is_err() {
                        return Exit::Reconnect;
                    }
                }
                payload = read(&mut socket, &mut zstd) => {
                    let payload = match payload {
                        Ok(Some(payload)) => payload,
                        Ok(None) => continue,
                        Err(exit) => return exit,
                    };
                    match payload.op {
                        op::DISPATCH => self.dispatch(payload),
                        op::HEARTBEAT => {
                            budget.record();
                            if self.send_heartbeat(&mut socket).await.is_err() {
                                return Exit::Reconnect;
                            }
                        }
                        op::HEARTBEAT_ACK => acked = true,
                        op::RECONNECT => {
                            let _ = close(&mut socket, CloseCode::Library(4000)).await;
                            return Exit::Reconnect;
                        }
                        op::INVALID_SESSION => {
                            let resumable = payload
                                .d
                                .is_some_and(|d| d.get() == "true");
                            let _ = close(&mut socket, CloseCode::Library(4000)).await;
                            tokio::time::sleep(Duration::from_millis(
                                rand::random_range(1000..5000),
                            ))
                            .await;
                            return if resumable { Exit::Reconnect } else { Exit::Reidentify };
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn dispatch(&mut self, payload: Payload) {
        if let (Some(session), Some(seq)) = (&mut self.session, payload.s) {
            session.sequence = Some(seq);
        }
        let (Some(name), Some(data)) = (payload.t, payload.d) else {
            return;
        };
        let event = match Event::parse(&name, data) {
            Ok(event) => event,
            Err(err) => {
                tracing::warn!("failed to parse {name}: {err}");
                return;
            }
        };
        match &event {
            Event::Ready(ready) => {
                self.session = Some(Session {
                    id: ready.session_id.clone(),
                    resume_url: ready.resume_gateway_url.clone(),
                    sequence: payload.s,
                });
                if let Some(token) = &ready.auth_token {
                    self.token = token.clone();
                }
            }
            Event::Resumed => tracing::info!("gateway session resumed"),
            _ => {}
        }
        self.emit(GatewayEvent::Dispatch(event));
    }

    /// Queues a command. Only the latest presence matters, so a newer one
    /// replaces any that is still waiting.
    fn enqueue(&mut self, command: Command) {
        if matches!(command, Command::UpdatePresence { .. }) {
            self.pending
                .retain(|queued| !matches!(queued, Command::UpdatePresence { .. }));
        }
        self.pending.push_back(command);
    }

    /// Sends queued commands while the budget allows.
    async fn flush(&mut self, socket: &mut Socket, budget: &mut SendBudget) -> Result<(), ()> {
        while budget.has_room() {
            let Some(command) = self.pending.pop_front() else {
                break;
            };
            budget.record();
            send(socket, &command.to_payload()).await?;
        }
        Ok(())
    }

    async fn send_heartbeat(&self, socket: &mut Socket) -> Result<(), ()> {
        let seq = self.session.as_ref().and_then(|s| s.sequence);
        send(socket, &json!({ "op": op::HEARTBEAT, "d": seq })).await
    }

    fn identify_payload(&self) -> serde_json::Value {
        let mut properties = serde_json::to_value(&self.properties).unwrap_or_default();
        if let Some(object) = properties.as_object_mut() {
            object.insert("is_fast_connect".into(), false.into());
            object.insert("gateway_connect_reasons".into(), "AppSkeleton".into());
        }
        json!({
            "op": op::IDENTIFY,
            "d": {
                "token": self.token,
                "capabilities": CAPABILITIES,
                "properties": properties,
                "presence": {
                    "status": "unknown",
                    "since": 0,
                    "activities": [],
                    "afk": false,
                },
                "compress": false,
                "client_state": {
                    "guild_versions": {},
                },
            }
        })
    }
}

/// Sliding window of recent sends on one connection.
#[derive(Default)]
struct SendBudget {
    sent: VecDeque<Instant>,
}

impl SendBudget {
    fn expire(&mut self) {
        let now = Instant::now();
        while self.sent.front().is_some_and(|t| now - *t >= SEND_WINDOW) {
            self.sent.pop_front();
        }
    }

    fn has_room(&mut self) -> bool {
        self.expire();
        self.sent.len() < SEND_LIMIT
    }

    fn record(&mut self) {
        self.sent.push_back(Instant::now());
    }

    /// When the oldest send leaves the window.
    fn next_slot(&self) -> Instant {
        match self.sent.front() {
            Some(oldest) if self.sent.len() >= SEND_LIMIT => *oldest + SEND_WINDOW,
            _ => Instant::now(),
        }
    }
}

/// Reads one payload. `Ok(None)` means a frame that carried no payload.
async fn read(socket: &mut Socket, zstd: &mut ZstdStream) -> Result<Option<Payload>, Exit> {
    let message = match socket.next().await {
        Some(Ok(message)) => message,
        Some(Err(err)) => {
            tracing::warn!("gateway read error: {err}");
            return Err(Exit::Reconnect);
        }
        None => return Err(Exit::Reconnect),
    };
    let bytes = match message {
        WsMessage::Binary(bytes) => match zstd.decompress(&bytes) {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!("gateway decompression failed: {err}");
                return Err(Exit::Reconnect);
            }
        },
        WsMessage::Text(text) => text.as_bytes().to_vec(),
        WsMessage::Close(frame) => return Err(close_exit(frame)),
        _ => return Ok(None),
    };
    match serde_json::from_slice(&bytes) {
        Ok(payload) => Ok(Some(payload)),
        Err(err) => {
            tracing::warn!("invalid gateway payload: {err}");
            Ok(None)
        }
    }
}

fn close_exit(frame: Option<CloseFrame>) -> Exit {
    let Some(frame) = frame else {
        return Exit::Reconnect;
    };
    let code: u16 = frame.code.into();
    tracing::warn!(code, reason = %frame.reason, "gateway closed");
    match code {
        4004 => Exit::AuthFailed,
        // Invalid sequence or session timed out: the session is gone.
        4007 | 4009 => Exit::Reidentify,
        4010..=4014 => Exit::Fatal(format!("gateway closed with {code}: {}", frame.reason)),
        _ => Exit::Reconnect,
    }
}

async fn send(socket: &mut Socket, payload: &serde_json::Value) -> Result<(), ()> {
    socket
        .send(WsMessage::text(payload.to_string()))
        .await
        .map_err(|err| tracing::warn!("gateway send failed: {err}"))
}

async fn close(socket: &mut Socket, code: CloseCode) -> Result<(), ()> {
    socket
        .close(Some(CloseFrame {
            code,
            reason: "".into(),
        }))
        .await
        .map_err(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_budget_fills_up() {
        let mut budget = SendBudget::default();
        for _ in 0..SEND_LIMIT {
            assert!(budget.has_room());
            budget.record();
        }
        assert!(!budget.has_room());
        assert!(budget.next_slot() > Instant::now() + SEND_WINDOW - Duration::from_secs(1));
    }
}

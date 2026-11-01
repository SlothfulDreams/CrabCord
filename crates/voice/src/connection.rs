//! A voice connection: the voice WebSocket, the UDP media socket and the
//! audio engine, run as one task on the Tokio runtime.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::audio::{AudioConfig, AudioControl, AudioEngine, Captured, FRAME_SAMPLES};
use crate::dave::{self, Dave, Outgoing};
use crate::discovery;
use crate::rtp::{self, Mode, Transport};

mod op {
    pub const IDENTIFY: u8 = 0;
    pub const SELECT_PROTOCOL: u8 = 1;
    pub const READY: u8 = 2;
    pub const HEARTBEAT: u8 = 3;
    pub const SESSION_DESCRIPTION: u8 = 4;
    pub const SPEAKING: u8 = 5;
    pub const HELLO: u8 = 8;
    pub const CLIENTS_CONNECT: u8 = 11;
    pub const CLIENT_DISCONNECT: u8 = 13;
}

const UDP_KEEPALIVE: Duration = Duration::from_secs(5);

/// What's needed to connect, from VOICE_STATE_UPDATE and VOICE_SERVER_UPDATE.
#[derive(Debug, Clone)]
pub struct VoiceInfo {
    pub endpoint: String,
    pub token: String,
    pub session_id: String,
    /// The guild ID, or the channel ID for DM calls.
    pub server_id: u64,
    pub channel_id: u64,
    pub user_id: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    Connected,
    Speaking {
        user_id: u64,
        speaking: bool,
    },
    SelfSpeaking(bool),
    UserConnected(u64),
    UserDisconnected(u64),
    /// The DAVE verification code changed (empty for transport-only calls).
    PrivacyCode(Option<String>),
    Disconnected(String),
}

#[derive(Debug)]
enum Command {
    Disconnect,
}

/// Handle to a running voice connection. Dropping it disconnects.
pub struct VoiceConnection {
    pub control: Arc<AudioControl>,
    commands: mpsc::UnboundedSender<Command>,
}

impl VoiceConnection {
    pub fn connect(
        runtime: &tokio::runtime::Handle,
        info: VoiceInfo,
        audio: AudioConfig,
        control: Arc<AudioControl>,
    ) -> (Self, mpsc::UnboundedReceiver<VoiceEvent>) {
        let (events, receiver) = mpsc::unbounded_channel();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let task_control = control.clone();
        runtime.spawn(async move {
            let reason = match run(info, audio, task_control, command_rx, events.clone()).await {
                Ok(()) => "disconnected".to_owned(),
                Err(err) => err,
            };
            let _ = events.send(VoiceEvent::Disconnected(reason));
        });
        (Self { control, commands }, receiver)
    }

    pub fn disconnect(&self) {
        let _ = self.commands.send(Command::Disconnect);
    }
}

impl Drop for VoiceConnection {
    fn drop(&mut self) {
        self.disconnect();
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn send_json(socket: &mut Socket, opcode: u8, data: Value) -> Result<(), String> {
    socket
        .send(WsMessage::text(
            json!({ "op": opcode, "d": data }).to_string(),
        ))
        .await
        .map_err(|e| e.to_string())
}

async fn send_outgoing(socket: &mut Socket, messages: Vec<Outgoing>) -> Result<(), String> {
    for message in messages {
        let frame = match message {
            Outgoing::Json(value) => WsMessage::text(value.to_string()),
            Outgoing::Binary(bytes) => WsMessage::binary(bytes),
        };
        socket.send(frame).await.map_err(|e| e.to_string())?;
    }
    Ok(())
}

enum Incoming {
    Json {
        op: u8,
        data: Value,
        seq: Option<i64>,
    },
    Binary {
        op: u8,
        payload: Vec<u8>,
        seq: u16,
    },
    Closed(String),
}

async fn read(socket: &mut Socket) -> Incoming {
    loop {
        let Some(message) = socket.next().await else {
            return Incoming::Closed("voice socket closed".into());
        };
        match message {
            Ok(WsMessage::Text(text)) => {
                let Ok(value) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                return Incoming::Json {
                    op: value["op"].as_u64().unwrap_or(255) as u8,
                    seq: value["seq"].as_i64(),
                    data: value["d"].clone(),
                };
            }
            Ok(WsMessage::Binary(bytes)) if bytes.len() >= 3 => {
                return Incoming::Binary {
                    seq: u16::from_be_bytes([bytes[0], bytes[1]]),
                    op: bytes[2],
                    payload: bytes[3..].to_vec(),
                };
            }
            Ok(WsMessage::Close(frame)) => {
                return Incoming::Closed(frame.map_or_else(
                    || "voice socket closed".to_owned(),
                    |f| format!("voice closed ({}): {}", u16::from(f.code), f.reason),
                ));
            }
            Ok(_) => continue,
            Err(err) => return Incoming::Closed(err.to_string()),
        }
    }
}

/// Reads until `wanted` arrives, handling whatever else shows up first.
async fn expect(socket: &mut Socket, wanted: u8, dave: &mut Dave) -> Result<Value, String> {
    loop {
        match read(socket).await {
            Incoming::Json { op, data, .. } if op == wanted => return Ok(data),
            Incoming::Json { op, data, .. } if (21..=24).contains(&op) => {
                let replies = dave.handle_json(op, &data);
                send_outgoing(socket, replies).await?;
            }
            Incoming::Binary { op, payload, .. } => {
                let replies = dave.handle_binary(op, &payload);
                send_outgoing(socket, replies).await?;
            }
            Incoming::Closed(reason) => return Err(reason),
            _ => {}
        }
    }
}

async fn run(
    info: VoiceInfo,
    audio: AudioConfig,
    control: Arc<AudioControl>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<VoiceEvent>,
) -> Result<(), String> {
    let endpoint = info
        .endpoint
        .trim_start_matches("wss://")
        .trim_end_matches('/');
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("wss://{endpoint}/?v=8"))
        .await
        .map_err(|e| format!("voice connect failed: {e}"))?;
    let mut dave = Dave::new(info.user_id, info.channel_id);

    let hello = expect(&mut socket, op::HELLO, &mut dave).await?;
    let heartbeat_interval =
        Duration::from_millis(hello["heartbeat_interval"].as_f64().unwrap_or(13_750.0) as u64);

    send_json(
        &mut socket,
        op::IDENTIFY,
        json!({
            "server_id": info.server_id.to_string(),
            "channel_id": info.channel_id.to_string(),
            "user_id": info.user_id.to_string(),
            "session_id": info.session_id,
            "token": info.token,
            "video": false,
            "max_dave_protocol_version": dave::MAX_PROTOCOL_VERSION,
        }),
    )
    .await?;

    let ready = expect(&mut socket, op::READY, &mut dave).await?;
    let ssrc = ready["ssrc"].as_u64().unwrap_or(0) as u32;
    let modes: Vec<String> = serde_json::from_value(ready["modes"].clone()).unwrap_or_default();
    let mode = Mode::choose(&modes).ok_or("voice server offered no supported encryption mode")?;
    let server: SocketAddr = format!(
        "{}:{}",
        ready["ip"].as_str().unwrap_or_default(),
        ready["port"].as_u64().unwrap_or_default()
    )
    .parse()
    .map_err(|e| format!("bad voice server address: {e}"))?;

    let udp = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| e.to_string())?;
    let (address, port) = discovery::discover(&udp, server, ssrc)
        .await
        .map_err(|e| format!("IP discovery failed: {e}"))?;
    send_json(
        &mut socket,
        op::SELECT_PROTOCOL,
        json!({
            "protocol": "udp",
            "data": { "address": address, "port": port, "mode": mode.name() },
            "codecs": [{ "name": "opus", "type": "audio", "priority": 1000, "payload_type": rtp::OPUS_PAYLOAD_TYPE }],
        }),
    )
    .await?;

    let description = expect(&mut socket, op::SESSION_DESCRIPTION, &mut dave).await?;
    let key: Vec<u8> =
        serde_json::from_value(description["secret_key"].clone()).unwrap_or_default();
    let key: [u8; 32] = key
        .try_into()
        .map_err(|_| "voice server sent an invalid key")?;
    let mode = description["mode"]
        .as_str()
        .and_then(Mode::from_name)
        .unwrap_or(mode);
    let replies = dave.start(description["dave_protocol_version"].as_u64().unwrap_or(0) as u16);
    send_outgoing(&mut socket, replies).await?;
    let mut transport = Transport::new(mode, &key);

    let (frames_tx, mut frames) = mpsc::unbounded_channel();
    let engine = {
        let control = control.clone();
        tokio::task::spawn_blocking(move || AudioEngine::start(audio, control, frames_tx))
            .await
            .map_err(|e| e.to_string())??
    };
    let _ = events.send(VoiceEvent::Connected);
    let _ = events.send(VoiceEvent::PrivacyCode(dave.privacy_code()));

    let mut heartbeat = tokio::time::interval(heartbeat_interval);
    let mut keepalive = tokio::time::interval(UDP_KEEPALIVE);
    let mut keepalive_counter = 0u32;
    let mut sequence: u16 = rand::random();
    let mut timestamp: u32 = rand::random();
    let mut seq_ack: i64 = -1;
    let mut users_by_ssrc: HashMap<u32, u64> = HashMap::new();
    let mut privacy_code = dave.privacy_code();
    let mut buffer = vec![0u8; 4096];

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                let nonce = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                send_json(&mut socket, op::HEARTBEAT, json!({ "t": nonce, "seq_ack": seq_ack })).await?;
            }
            _ = keepalive.tick() => {
                keepalive_counter = keepalive_counter.wrapping_add(1);
                let mut packet = [0u8; 8];
                packet[..4].copy_from_slice(&keepalive_counter.to_be_bytes());
                let _ = udp.send_to(&packet, server).await;
            }
            command = commands.recv() => {
                match command {
                    Some(Command::Disconnect) | None => {
                        let _ = socket.close(None).await;
                        return Ok(());
                    }
                }
            }
            captured = frames.recv() => {
                match captured {
                    Some(Captured::Speaking(speaking)) => {
                        send_json(
                            &mut socket,
                            op::SPEAKING,
                            json!({ "speaking": u8::from(speaking), "delay": 0, "ssrc": ssrc }),
                        )
                        .await?;
                        let _ = events.send(VoiceEvent::SelfSpeaking(speaking));
                    }
                    Some(Captured::Frame(frame)) => {
                        let Some(payload) = dave.encrypt_opus(&frame) else {
                            continue;
                        };
                        let packet = transport.seal(sequence, timestamp, ssrc, &payload);
                        sequence = sequence.wrapping_add(1);
                        timestamp = timestamp.wrapping_add(FRAME_SAMPLES as u32);
                        let _ = udp.send_to(&packet, server).await;
                    }
                    None => return Err("audio stopped".into()),
                }
            }
            received = udp.recv_from(&mut buffer) => {
                let Ok((len, _)) = received else { continue };
                let packet = &buffer[..len];
                if rtp::is_rtcp(packet) {
                    continue;
                }
                let Ok(rtp_packet) = transport.open(packet) else { continue };
                if rtp_packet.payload_type != rtp::OPUS_PAYLOAD_TYPE {
                    continue;
                }
                let Some(user) = users_by_ssrc.get(&rtp_packet.ssrc).copied() else { continue };
                if let Some(frame) = dave.decrypt_opus(user, &rtp_packet.payload) {
                    engine.play(rtp_packet.ssrc, &frame);
                }
            }
            incoming = read(&mut socket) => {
                match incoming {
                    Incoming::Closed(reason) => return Err(reason),
                    Incoming::Binary { op, payload, seq } => {
                        seq_ack = i64::from(seq);
                        let replies = dave.handle_binary(op, &payload);
                        send_outgoing(&mut socket, replies).await?;
                    }
                    Incoming::Json { op, data, seq } => {
                        if let Some(seq) = seq {
                            seq_ack = seq;
                        }
                        match op {
                            op::SPEAKING => {
                                let user = data["user_id"].as_str().and_then(|u| u.parse().ok());
                                let speaking_ssrc = data["ssrc"].as_u64().map(|s| s as u32);
                                if let (Some(user), Some(speaking_ssrc)) = (user, speaking_ssrc) {
                                    users_by_ssrc.insert(speaking_ssrc, user);
                                    let speaking = data["speaking"].as_u64().unwrap_or(0) != 0;
                                    let _ = events.send(VoiceEvent::Speaking { user_id: user, speaking });
                                }
                            }
                            op::CLIENTS_CONNECT => {
                                for user in data["user_ids"].as_array().into_iter().flatten() {
                                    if let Some(user) = user.as_str().and_then(|u| u.parse().ok()) {
                                        dave.connected.insert(user);
                                        let _ = events.send(VoiceEvent::UserConnected(user));
                                    }
                                }
                            }
                            op::CLIENT_DISCONNECT => {
                                if let Some(user) = data["user_id"].as_str().and_then(|u| u.parse::<u64>().ok()) {
                                    dave.connected.remove(&user);
                                    let gone: Vec<u32> = users_by_ssrc
                                        .iter()
                                        .filter(|(_, u)| **u == user)
                                        .map(|(s, _)| *s)
                                        .collect();
                                    for ssrc in gone {
                                        users_by_ssrc.remove(&ssrc);
                                        engine.remove_speaker(ssrc);
                                    }
                                    let _ = events.send(VoiceEvent::UserDisconnected(user));
                                }
                            }
                            21..=24 => {
                                let replies = dave.handle_json(op, &data);
                                send_outgoing(&mut socket, replies).await?;
                            }
                            _ => {}
                        }
                    }
                }
                let code = dave.privacy_code();
                if code != privacy_code {
                    privacy_code = code.clone();
                    let _ = events.send(VoiceEvent::PrivacyCode(code));
                }
            }
        }
    }
}

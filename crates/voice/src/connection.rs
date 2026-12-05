//! A voice connection: the voice WebSocket, the UDP media socket and the
//! audio engine, run as one task on the Tokio runtime.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crabcord_api::http::{Message as WsMessage, WebSocket as Socket};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};

use crate::VoiceError;
use crate::audio::{AudioConfig, AudioControl, AudioEngine, Captured, FRAME_SAMPLES};
use crate::capture::{self, Capture, VideoSource};
use crate::dave::{self, Dave, Outgoing};
use crate::discovery;
use crate::rtp::{self, Mode, Transport};
use crate::simulcast::{self, Layer, VideoQuality};
use crate::video::{self, BgraFrame, Depacketizer, VideoEncoder, VideoFrame};
use crate::video_worker::{self, Decoder, Encoded, LayerControl, LayerEncoder};

mod op {
    pub const IDENTIFY: u8 = 0;
    pub const SELECT_PROTOCOL: u8 = 1;
    pub const READY: u8 = 2;
    pub const HEARTBEAT: u8 = 3;
    pub const SESSION_DESCRIPTION: u8 = 4;
    pub const SPEAKING: u8 = 5;
    pub const HELLO: u8 = 8;
    pub const CLIENTS_CONNECT: u8 = 11;
    pub const VIDEO: u8 = 12;
    pub const CLIENT_DISCONNECT: u8 = 13;
    pub const MEDIA_SINK_WANTS: u8 = 15;
}

const UDP_KEEPALIVE: Duration = Duration::from_secs(5);

/// The DAVE opcodes that arrive as JSON rather than binary.
const DAVE_JSON_OPS: std::ops::RangeInclusive<u8> =
    dave::op::PREPARE_TRANSITION..=dave::op::PREPARE_EPOCH;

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
    /// A Go Live stream's connection rather than a call's: its video is a
    /// screen share.
    pub go_live: bool,
    pub quality: VideoQuality,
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
    /// A decoded video frame. `user_id` is our own ID for the local preview.
    VideoFrame {
        user_id: u64,
        frame: BgraFrame,
    },
    /// A user's camera or screen stopped.
    VideoEnded(u64),
    /// Starting our own video failed.
    VideoError(String),
    Disconnected(String),
}

#[derive(Debug)]
enum Command {
    Disconnect,
    SetVideo(Option<VideoSource>),
}

/// Handle to a running voice connection. Dropping it disconnects.
pub struct VoiceConnection {
    pub control: Arc<AudioControl>,
    commands: mpsc::UnboundedSender<Command>,
    /// Dropped with the handle, which ends a connection still setting up.
    _alive: oneshot::Sender<()>,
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
        let (alive, dropped) = oneshot::channel();
        let task_control = control.clone();
        runtime.spawn(async move {
            let run = run(
                info,
                audio,
                task_control,
                command_rx,
                dropped,
                events.clone(),
            );
            let reason = match run.await {
                Ok(()) => "disconnected".to_owned(),
                Err(err) => err.to_string(),
            };
            let _ = events.send(VoiceEvent::Disconnected(reason));
        });
        (
            Self {
                control,
                commands,
                _alive: alive,
            },
            receiver,
        )
    }

    pub fn disconnect(&self) {
        let _ = self.commands.send(Command::Disconnect);
    }

    /// Starts sending a camera or screen, or stops with `None`.
    pub fn set_video(&self, source: Option<VideoSource>) {
        let _ = self.commands.send(Command::SetVideo(source));
    }
}

impl Drop for VoiceConnection {
    fn drop(&mut self) {
        self.disconnect();
    }
}

async fn send_json(socket: &mut Socket, opcode: u8, data: Value) -> Result<(), VoiceError> {
    socket
        .send(WsMessage::text(
            json!({ "op": opcode, "d": data }).to_string(),
        ))
        .await?;
    Ok(())
}

async fn send_outgoing(socket: &mut Socket, messages: Vec<Outgoing>) -> Result<(), VoiceError> {
    for message in messages {
        let frame = match message {
            Outgoing::Json(value) => WsMessage::text(value.to_string()),
            Outgoing::Binary(bytes) => WsMessage::binary(bytes),
        };
        socket.send(frame).await?;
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
                let Ok(mut value) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                return Incoming::Json {
                    op: value["op"].as_u64().unwrap_or(255) as u8,
                    seq: value["seq"].as_i64(),
                    data: value.get_mut("d").map_or_default(Value::take),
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
/// Reads until the `wanted` op. DAVE's messages are answered on the way;
/// everything else is kept in `later` for the session to handle once it's
/// up. Joining a call under way, the server says who is in it, which SSRC
/// is whose and who is speaking during the handshake, and dropping that
/// leaves their audio unplayable.
async fn expect(
    socket: &mut Socket,
    wanted: u8,
    dave: &mut Dave,
    later: &mut VecDeque<Incoming>,
) -> Result<Value, VoiceError> {
    loop {
        match read(socket).await {
            Incoming::Json { op, data, .. } if op == wanted => return Ok(data),
            Incoming::Json { op, data, .. } if DAVE_JSON_OPS.contains(&op) => {
                let replies = dave.handle_json(op, &data);
                send_outgoing(socket, replies).await?;
            }
            // DAVE rejects keys from anyone it hasn't been told about, so
            // who is connected matters straight away; the session sees it
            // again later.
            Incoming::Json { op, data, seq } if op == op::CLIENTS_CONNECT => {
                for user in data["user_ids"].as_array().into_iter().flatten() {
                    if let Some(user) = user_id(user) {
                        dave.connected.insert(user);
                    }
                }
                later.push_back(Incoming::Json { op, data, seq });
            }
            Incoming::Json { op, data, seq } if op == op::CLIENT_DISCONNECT => {
                if let Some(user) = user_id(&data["user_id"]) {
                    dave.connected.remove(&user);
                }
                later.push_back(Incoming::Json { op, data, seq });
            }
            Incoming::Binary { op, payload, .. } => {
                let replies = dave.handle_binary(op, &payload);
                send_outgoing(socket, replies).await?;
            }
            Incoming::Closed(reason) => return Err(VoiceError::Closed(reason)),
            json @ Incoming::Json { .. } => later.push_back(json),
        }
    }
}

/// What the handshake kept back, then the socket.
async fn next_incoming(later: &mut VecDeque<Incoming>, socket: &mut Socket) -> Incoming {
    match later.pop_front() {
        Some(incoming) => incoming,
        None => read(socket).await,
    }
}

/// Discord sends user IDs as decimal strings.
fn user_id(value: &Value) -> Option<u64> {
    value.as_str().and_then(|id| id.parse().ok())
}

/// Everything negotiated before media can flow.
struct Handshake {
    socket: Socket,
    heartbeat_interval: Duration,
    ssrc: u32,
    layers: Vec<Layer>,
    udp: UdpSocket,
    server: SocketAddr,
    transport: Transport,
    /// Messages that came during the handshake, for the session.
    later: VecDeque<Incoming>,
}

/// Opens the voice WebSocket and UDP socket and negotiates the session.
async fn handshake(info: &VoiceInfo, dave: &mut Dave) -> Result<Handshake, VoiceError> {
    let endpoint = info
        .endpoint
        .trim_start_matches("wss://")
        .trim_end_matches('/');
    let mut socket = crabcord_api::http::websocket(&format!("wss://{endpoint}/?v=8"))
        .await
        .map_err(VoiceError::Connect)?;

    let mut later = VecDeque::new();
    let hello = expect(&mut socket, op::HELLO, dave, &mut later).await?;
    let heartbeat_interval = heartbeat_interval(&hello);

    send_json(
        &mut socket,
        op::IDENTIFY,
        json!({
            "server_id": info.server_id.to_string(),
            "channel_id": info.channel_id.to_string(),
            "user_id": info.user_id.to_string(),
            "session_id": info.session_id,
            "token": info.token,
            "video": true,
            "streams": simulcast::identify_streams(info.go_live),
            "max_dave_protocol_version": dave::MAX_PROTOCOL_VERSION,
        }),
    )
    .await?;

    let ready = expect(&mut socket, op::READY, dave, &mut later).await?;
    let ssrc = ready["ssrc"].as_u64().unwrap_or(0) as u32;
    let layers = simulcast::assigned(&ready, info.go_live, ssrc, info.quality);
    let modes: Vec<String> = serde_json::from_value(ready["modes"].clone()).unwrap_or_default();
    let mode = Mode::choose(&modes).ok_or(VoiceError::NoEncryptionMode)?;
    let server: SocketAddr = format!(
        "{}:{}",
        ready["ip"].as_str().unwrap_or_default(),
        ready["port"].as_u64().unwrap_or_default()
    )
    .parse()?;

    let udp = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(VoiceError::Udp)?;
    let (address, port) = discovery::discover(&udp, server, ssrc)
        .await
        .map_err(VoiceError::Discovery)?;
    send_json(
        &mut socket,
        op::SELECT_PROTOCOL,
        json!({
            "protocol": "udp",
            "data": { "address": address, "port": port, "mode": mode.name() },
            "codecs": [
                { "name": "opus", "type": "audio", "priority": 1000, "payload_type": rtp::OPUS_PAYLOAD_TYPE },
                {
                    "name": "H264",
                    "type": "video",
                    "priority": 1000,
                    "payload_type": video::H264_PAYLOAD_TYPE,
                    "rtx_payload_type": video::H264_RTX_PAYLOAD_TYPE,
                    "encode": true,
                    "decode": true,
                },
            ],
        }),
    )
    .await?;

    let description = expect(&mut socket, op::SESSION_DESCRIPTION, dave, &mut later).await?;
    let key: Vec<u8> =
        serde_json::from_value(description["secret_key"].clone()).unwrap_or_default();
    let key: [u8; 32] = key.try_into().map_err(|_| VoiceError::InvalidKey)?;
    let mode = description["mode"]
        .as_str()
        .and_then(Mode::from_name)
        .unwrap_or(mode);
    let replies = dave.start(description["dave_protocol_version"].as_u64().unwrap_or(0) as u16);
    send_outgoing(&mut socket, replies).await?;
    tracing::info!(
        endpoint,
        mode = mode.name(),
        dave = dave.protocol_version(),
        "voice session established"
    );

    Ok(Handshake {
        socket,
        heartbeat_interval,
        ssrc,
        layers,
        udp,
        server,
        transport: Transport::new(mode, &key),
        later,
    })
}

/// Other participants' media, keyed by SSRC.
#[derive(Default)]
struct RemoteStreams {
    audio_users: HashMap<u32, u64>,
    video_users: HashMap<u32, u64>,
    depacketizers: HashMap<u32, Depacketizer>,
}

impl RemoteStreams {
    /// Forgets a user's audio streams; returns their SSRCs so the mixer can
    /// drop them too.
    fn remove_audio(&mut self, user: u64) -> Vec<u32> {
        let gone: Vec<u32> = self
            .audio_users
            .iter()
            .filter(|(_, u)| **u == user)
            .map(|(ssrc, _)| *ssrc)
            .collect();
        for ssrc in &gone {
            self.audio_users.remove(ssrc);
        }
        gone
    }

    /// Forgets a user's video streams; returns their SSRCs so the decoder
    /// can drop them too.
    fn stop_video(&mut self, user: u64) -> Vec<u32> {
        let gone: Vec<u32> = self
            .video_users
            .iter()
            .filter(|(_, u)| **u == user)
            .map(|(ssrc, _)| *ssrc)
            .collect();
        for ssrc in &gone {
            self.video_users.remove(ssrc);
            self.depacketizers.remove(ssrc);
        }
        gone
    }

    /// Feeds a video packet to its stream; returns the sender and the
    /// decrypted access unit once a frame is complete.
    fn video_unit(&mut self, packet: &rtp::Packet, dave: &mut Dave) -> Option<(u64, Vec<u8>)> {
        let user = *self.video_users.get(&packet.ssrc)?;
        let access_unit = self.depacketizers.entry(packet.ssrc).or_default().push(
            packet.sequence,
            packet.timestamp,
            packet.marker,
            &packet.payload,
        )?;
        Some((user, dave.decrypt_video(user, &access_unit)?))
    }
}

async fn run(
    info: VoiceInfo,
    audio: AudioConfig,
    control: Arc<AudioControl>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut dropped: oneshot::Receiver<()>,
    events: mpsc::UnboundedSender<VoiceEvent>,
) -> Result<(), VoiceError> {
    let mut dave = Dave::new(info.user_id, info.channel_id);
    // Leaving during the handshake ends it here, before the microphone opens.
    let Handshake {
        mut socket,
        heartbeat_interval,
        ssrc,
        layers,
        udp,
        server,
        mut transport,
        mut later,
    } = tokio::select! {
        handshake = handshake(&info, &mut dave) => handshake?,
        _ = &mut dropped => return Ok(()),
    };

    let (frames_tx, mut frames) = mpsc::unbounded_channel();
    let engine = {
        let control = control.clone();
        tokio::task::spawn_blocking(move || AudioEngine::start(audio, control, frames_tx)).await??
    };
    // Left while the audio devices opened: close them again straight away.
    if !matches!(dropped.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
        drop(engine);
        let _ = socket.send(WsMessage::Close(None)).await;
        return Ok(());
    }
    let _ = events.send(VoiceEvent::Connected);
    let _ = events.send(VoiceEvent::PrivacyCode(dave.privacy_code()));

    let mut heartbeat = tokio::time::interval(heartbeat_interval);
    let mut keepalive = tokio::time::interval(UDP_KEEPALIVE);
    let mut keepalive_counter = 0u32;
    let mut sequence: u16 = rand::random();
    let mut timestamp: u32 = rand::random();
    let mut seq_ack: i64 = -1;
    let mut remote = RemoteStreams::default();
    let decoder = Decoder::start(events.clone())?;
    let mut outgoing_video = OutgoingVideo::new(&layers);
    // The server drops connections that send or receive media before
    // announcing both; listeners such as Go Live viewers never would.
    send_json(
        &mut socket,
        op::SPEAKING,
        json!({ "speaking": 0, "delay": 0, "ssrc": ssrc }),
    )
    .await?;
    send_json(
        &mut socket,
        op::VIDEO,
        simulcast::video_payload(ssrc, &layers, false, info.go_live),
    )
    .await?;
    send_json(
        &mut socket,
        op::MEDIA_SINK_WANTS,
        simulcast::receive_wants(),
    )
    .await?;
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
                        let _ = socket.send(WsMessage::Close(None)).await;
                        return Ok(());
                    }
                    Some(Command::SetVideo(Some(source))) => {
                        // Each capture gets its own queue, so frames still
                        // queued from a stopped one are never shown or sent.
                        // Two frames of slack; capture drops frames the
                        // encoder can't keep up with.
                        let (captured_tx, captured) = mpsc::channel(2);
                        let active = start_video(source, info.quality, control.clone(), &layers, captured_tx)
                            .await
                            .and_then(|(capture, encoders)| outgoing_video.start(capture, encoders, captured))
                            .inspect_err(|err| {
                                let _ = events.send(VoiceEvent::VideoError(err.to_string()));
                            })
                            .is_ok();
                        send_json(&mut socket, op::VIDEO, simulcast::video_payload(ssrc, &layers, active, info.go_live)).await?;
                    }
                    Some(Command::SetVideo(None)) => {
                        outgoing_video.stop();
                        let _ = events.send(VoiceEvent::VideoEnded(info.user_id));
                        send_json(&mut socket, op::VIDEO, simulcast::video_payload(ssrc, &layers, false, info.go_live)).await?;
                    }
                }
            }
            encoded = outgoing_video.next_frame() => {
                let Some(encoded) = encoded else {
                    // The capture ended by itself, e.g. a camera unplugged.
                    outgoing_video.stop();
                    let _ = events.send(VoiceEvent::VideoEnded(info.user_id));
                    send_json(&mut socket, op::VIDEO, simulcast::video_payload(ssrc, &layers, false, info.go_live)).await?;
                    continue;
                };
                let Encoded { preview, units, timestamp } = encoded;
                let _ = events.send(VoiceEvent::VideoFrame { user_id: info.user_id, frame: preview });
                for packet in outgoing_video.packets(units, timestamp, &mut dave, &mut transport) {
                    let _ = udp.send_to(&packet, server).await;
                }
            }
            captured = frames.recv() => {
                match captured {
                    Some(Captured::Speaking(speaking)) => {
                        send_json(
                            &mut socket,
                            op::SPEAKING,
                            json!({ "speaking": speaking_flags(speaking, info.go_live), "delay": 0, "ssrc": ssrc }),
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
                    None => return Err(VoiceError::AudioStopped),
                }
            }
            received = udp.recv_from(&mut buffer) => {
                let Ok((len, _)) = received else { continue };
                let packet = &buffer[..len];
                if rtp::is_rtcp(packet) {
                    continue;
                }
                let Ok(rtp_packet) = transport.open(packet) else { continue };
                match rtp_packet.payload_type {
                    video::H264_PAYLOAD_TYPE => {
                        if let Some((user, unit)) = remote.video_unit(&rtp_packet, &mut dave) {
                            decoder.decode(rtp_packet.ssrc, user, unit);
                        }
                    }
                    rtp::OPUS_PAYLOAD_TYPE => {
                        let Some(user) = remote.audio_users.get(&rtp_packet.ssrc).copied() else { continue };
                        if let Some(frame) = dave.decrypt_opus(user, &rtp_packet.payload) {
                            engine.play(rtp_packet.ssrc, user, &frame);
                        }
                    }
                    _ => {}
                }
            }
            incoming = next_incoming(&mut later, &mut socket) => {
                match incoming {
                    Incoming::Closed(reason) => return Err(VoiceError::Closed(reason)),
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
                                let user = user_id(&data["user_id"]);
                                let speaking_ssrc = data["ssrc"].as_u64().map(|s| s as u32);
                                if let (Some(user), Some(speaking_ssrc)) = (user, speaking_ssrc) {
                                    remote.audio_users.insert(speaking_ssrc, user);
                                    let speaking = data["speaking"].as_u64().unwrap_or(0) != 0;
                                    let _ = events.send(VoiceEvent::Speaking { user_id: user, speaking });
                                }
                            }
                            op::VIDEO => {
                                let Some(user) = user_id(&data["user_id"]) else { continue };
                                if let Some(audio) = data["audio_ssrc"].as_u64() {
                                    remote.audio_users.insert(audio as u32, user);
                                }
                                let ssrcs = simulcast::remote_ssrcs(&data);
                                if ssrcs.is_empty() {
                                    decoder.forget(user, remote.stop_video(user));
                                } else {
                                    for video in ssrcs {
                                        remote.video_users.insert(video, user);
                                    }
                                }
                            }
                            op::MEDIA_SINK_WANTS => {
                                outgoing_video.want(&simulcast::wanted(&data, &layers));
                            }
                            op::CLIENTS_CONNECT => {
                                for user in data["user_ids"].as_array().into_iter().flatten() {
                                    if let Some(user) = user_id(user) {
                                        dave.connected.insert(user);
                                        let _ = events.send(VoiceEvent::UserConnected(user));
                                    }
                                }
                            }
                            op::CLIENT_DISCONNECT => {
                                if let Some(user) = user_id(&data["user_id"]) {
                                    dave.connected.remove(&user);
                                    for ssrc in remote.remove_audio(user) {
                                        engine.remove_speaker(ssrc);
                                    }
                                    decoder.forget(user, remote.stop_video(user));
                                    let _ = events.send(VoiceEvent::UserDisconnected(user));
                                }
                            }
                            op if DAVE_JSON_OPS.contains(&op) => {
                                let replies = dave.handle_json(op, &data);
                                send_outgoing(&mut socket, replies).await?;
                            }
                            _ => {}
                        }
                    }
                }
                let code = dave.privacy_code();
                if code != privacy_code {
                    privacy_code.clone_from(&code);
                    let _ = events.send(VoiceEvent::PrivacyCode(code));
                }
            }
        }
    }
}

/// The speaking flags for our audio: a stream's sound is SOUNDSHARE (2),
/// which shows no speaking ring; a call's is VOICE (1).
fn speaking_flags(speaking: bool, go_live: bool) -> u8 {
    match (speaking, go_live) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    }
}

/// Opens the capture source and an encoder for each layer.
async fn start_video(
    source: VideoSource,
    quality: VideoQuality,
    control: Arc<AudioControl>,
    layers: &[Layer],
    frames: mpsc::Sender<VideoFrame>,
) -> Result<(Capture, Vec<VideoEncoder>), VoiceError> {
    let capture =
        tokio::task::spawn_blocking(move || capture::start(source, quality, control, frames))
            .await??;
    let encoders = layers
        .iter()
        .map(|layer| VideoEncoder::new(layer.bitrate, layer.fps as f32))
        .collect::<Result<_, _>>()?;
    Ok((capture, encoders))
}

/// Our camera or screen while it's being sent. Frames are encoded on
/// their own thread; this seals and numbers each layer's packets.
struct OutgoingVideo {
    layers: Vec<OutgoingLayer>,
    controls: Arc<[LayerControl]>,
    capture: Option<Capture>,
    encoded: Option<mpsc::Receiver<Encoded>>,
    /// The video clock's zero, kept across captures so timestamps on each
    /// SSRC only move forward.
    started: std::time::Instant,
}

struct OutgoingLayer {
    ssrc: u32,
    scale: u32,
    sequence: u16,
}

impl OutgoingVideo {
    fn new(layers: &[Layer]) -> Self {
        Self {
            layers: layers
                .iter()
                .map(|layer| OutgoingLayer {
                    ssrc: layer.ssrc,
                    scale: layer.scale,
                    sequence: rand::random(),
                })
                .collect(),
            controls: layers
                .iter()
                .map(|_| LayerControl {
                    wanted: true.into(),
                    keyframe: false.into(),
                })
                .collect(),
            capture: None,
            encoded: None,
            started: std::time::Instant::now(),
        }
    }

    fn start(
        &mut self,
        capture: Capture,
        encoders: Vec<VideoEncoder>,
        captured: mpsc::Receiver<VideoFrame>,
    ) -> Result<(), VoiceError> {
        let layers = encoders
            .into_iter()
            .zip(&self.layers)
            .map(|(encoder, layer)| LayerEncoder {
                encoder,
                scale: layer.scale,
            })
            .collect();
        self.encoded = Some(video_worker::encode(
            captured,
            layers,
            self.controls.clone(),
            self.started,
        )?);
        self.capture = Some(capture);
        Ok(())
    }

    /// Stops the capture; the encoder thread ends with it.
    fn stop(&mut self) {
        self.capture = None;
        self.encoded = None;
    }

    /// Applies the voice server's wants. A layer coming back starts on a
    /// keyframe so its viewers can decode straight away.
    fn want(&mut self, wanted: &[bool]) {
        for (control, &wanted) in self.controls.iter().zip(wanted) {
            let was = control.wanted.swap(wanted, Ordering::Relaxed);
            if wanted && !was {
                control.keyframe.store(true, Ordering::Relaxed);
            }
        }
    }

    /// The next encoded frame; never resolves while nothing is capturing.
    async fn next_frame(&mut self) -> Option<Encoded> {
        match &mut self.encoded {
            Some(encoded) => encoded.recv().await,
            None => std::future::pending().await,
        }
    }

    /// Seals each layer's access unit into numbered RTP packets.
    fn packets(
        &mut self,
        units: Vec<(usize, Vec<u8>)>,
        timestamp: u32,
        dave: &mut Dave,
        transport: &mut Transport,
    ) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        for (index, unit) in units {
            let Some(layer) = self.layers.get_mut(index) else {
                continue;
            };
            let Some(unit) = dave.encrypt_video(&unit) else {
                continue;
            };
            let payloads = video::packetize(&unit);
            let last = payloads.len().saturating_sub(1);
            for (index, payload) in payloads.iter().enumerate() {
                packets.push(transport.seal_with(
                    video::H264_PAYLOAD_TYPE,
                    index == last,
                    layer.sequence,
                    timestamp,
                    layer.ssrc,
                    payload,
                ));
                layer.sequence = layer.sequence.wrapping_add(1);
            }
        }
        packets
    }
}

/// The heartbeat interval HELLO asks for, kept within bounds: a timer
/// panics on an interval of zero, and on one too long to add to the clock.
fn heartbeat_interval(hello: &Value) -> Duration {
    let millis = hello["heartbeat_interval"].as_f64().unwrap_or(13_750.0);
    Duration::from_millis((millis as u64).clamp(1_000, 600_000))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Duration, heartbeat_interval, speaking_flags};

    #[test]
    fn heartbeat_interval_stays_within_bounds() {
        let interval = |value| heartbeat_interval(&json!({ "heartbeat_interval": value }));
        assert_eq!(interval(json!(13_750.5)), Duration::from_millis(13_750));
        assert_eq!(interval(json!(0)), Duration::from_secs(1));
        assert_eq!(interval(json!(-5)), Duration::from_secs(1));
        assert_eq!(interval(json!(1e300)), Duration::from_secs(600));
        assert_eq!(interval(json!(null)), Duration::from_millis(13_750));
    }

    #[test]
    fn stream_audio_is_soundshare() {
        assert_eq!(
            [
                speaking_flags(true, false),
                speaking_flags(true, true),
                speaking_flags(false, true)
            ],
            [1, 2, 0]
        );
    }
}

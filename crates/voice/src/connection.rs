//! A voice connection: the voice WebSocket, the UDP media socket and the
//! audio engine, run as one task on the Tokio runtime.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::net::SocketAddr;
use std::sync::Arc;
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
use crate::simulcast::{self, Layer};
use crate::video::{self, Depacketizer, VideoDecoder, VideoEncoder, VideoFrame};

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
        frame: Arc<VideoFrame>,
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
                let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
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
async fn expect(socket: &mut Socket, wanted: u8, dave: &mut Dave) -> Result<Value, VoiceError> {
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
            Incoming::Closed(reason) => return Err(VoiceError::Closed(reason)),
            _ => {}
        }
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

    let hello = expect(&mut socket, op::HELLO, dave).await?;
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
            "video": true,
            "streams": simulcast::identify_streams(info.go_live),
            "max_dave_protocol_version": dave::MAX_PROTOCOL_VERSION,
        }),
    )
    .await?;

    let ready = expect(&mut socket, op::READY, dave).await?;
    let ssrc = ready["ssrc"].as_u64().unwrap_or(0) as u32;
    let layers = simulcast::assigned(&ready, info.go_live, ssrc);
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

    let description = expect(&mut socket, op::SESSION_DESCRIPTION, dave).await?;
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
    })
}

/// Other participants' media, keyed by SSRC.
#[derive(Default)]
struct RemoteStreams {
    audio_users: HashMap<u32, u64>,
    video_users: HashMap<u32, u64>,
    depacketizers: HashMap<u32, Depacketizer>,
    decoders: HashMap<u32, VideoDecoder>,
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

    fn stop_video(&mut self, user: u64) {
        let gone: Vec<u32> = self
            .video_users
            .iter()
            .filter(|(_, u)| **u == user)
            .map(|(ssrc, _)| *ssrc)
            .collect();
        for ssrc in gone {
            self.video_users.remove(&ssrc);
            self.depacketizers.remove(&ssrc);
            self.decoders.remove(&ssrc);
        }
    }

    /// Feeds a video packet to its stream; returns the sender and the frame
    /// once one is complete and decoded.
    fn decode_video(&mut self, packet: &rtp::Packet, dave: &mut Dave) -> Option<(u64, VideoFrame)> {
        let user = *self.video_users.get(&packet.ssrc)?;
        let access_unit = self.depacketizers.entry(packet.ssrc).or_default().push(
            packet.sequence,
            packet.timestamp,
            packet.marker,
            &packet.payload,
        )?;
        let access_unit = dave.decrypt_video(user, &access_unit)?;
        let decoder = match self.decoders.entry(packet.ssrc) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(VideoDecoder::new().ok()?),
        };
        let frame = decoder.decode(&access_unit)?;
        Some((user, frame))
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
                        let active = match start_video(source, &layers, captured_tx).await {
                            Ok((capture, encoders)) => {
                                outgoing_video.start(capture, encoders, captured);
                                true
                            }
                            Err(err) => {
                                let _ = events.send(VoiceEvent::VideoError(err.to_string()));
                                false
                            }
                        };
                        send_json(&mut socket, op::VIDEO, simulcast::video_payload(ssrc, &layers, active, info.go_live)).await?;
                    }
                    Some(Command::SetVideo(None)) => {
                        outgoing_video.stop();
                        let _ = events.send(VoiceEvent::VideoEnded(info.user_id));
                        send_json(&mut socket, op::VIDEO, simulcast::video_payload(ssrc, &layers, false, info.go_live)).await?;
                    }
                }
            }
            frame = outgoing_video.next_frame() => {
                let Some(frame) = frame else {
                    // The capture ended by itself, e.g. a camera unplugged.
                    outgoing_video.stop();
                    let _ = events.send(VoiceEvent::VideoEnded(info.user_id));
                    send_json(&mut socket, op::VIDEO, simulcast::video_payload(ssrc, &layers, false, info.go_live)).await?;
                    continue;
                };
                let frame = Arc::new(frame);
                let _ = events.send(VoiceEvent::VideoFrame { user_id: info.user_id, frame: frame.clone() });
                for packet in outgoing_video.encode(&frame, &mut dave, &mut transport) {
                    let _ = udp.send_to(&packet, server).await;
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
                        if let Some((user, frame)) = remote.decode_video(&rtp_packet, &mut dave) {
                            let _ = events.send(VoiceEvent::VideoFrame { user_id: user, frame: Arc::new(frame) });
                        }
                    }
                    rtp::OPUS_PAYLOAD_TYPE => {
                        let Some(user) = remote.audio_users.get(&rtp_packet.ssrc).copied() else { continue };
                        if let Some(frame) = dave.decrypt_opus(user, &rtp_packet.payload) {
                            engine.play(rtp_packet.ssrc, &frame);
                        }
                    }
                    _ => {}
                }
            }
            incoming = read(&mut socket) => {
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
                                if !ssrcs.is_empty() {
                                    for video in ssrcs {
                                        remote.video_users.insert(video, user);
                                    }
                                } else {
                                    remote.stop_video(user);
                                    let _ = events.send(VoiceEvent::VideoEnded(user));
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
                                    remote.stop_video(user);
                                    let _ = events.send(VoiceEvent::VideoEnded(user));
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
                    privacy_code.clone_from(&code);
                    let _ = events.send(VoiceEvent::PrivacyCode(code));
                }
            }
        }
    }
}

/// Opens the capture source and an encoder for each layer.
async fn start_video(
    source: VideoSource,
    layers: &[Layer],
    frames: mpsc::Sender<VideoFrame>,
) -> Result<(Capture, Vec<VideoEncoder>), VoiceError> {
    let capture =
        tokio::task::spawn_blocking(move || capture::start(source, simulcast::FPS, frames))
            .await??;
    let encoders = layers
        .iter()
        .map(|layer| VideoEncoder::new(layer.bitrate, simulcast::FPS as f32))
        .collect::<Result<_, _>>()?;
    Ok((capture, encoders))
}

/// Our camera or screen while it's being sent, one encoder per layer.
struct OutgoingVideo {
    layers: Vec<OutgoingLayer>,
    capture: Option<Capture>,
    captured: Option<mpsc::Receiver<VideoFrame>>,
    started: std::time::Instant,
    frames: u64,
}

struct OutgoingLayer {
    ssrc: u32,
    scale: u32,
    sequence: u16,
    encoder: Option<VideoEncoder>,
    /// Off when no viewer wants this layer, per Media Sink Wants.
    wanted: bool,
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
                    encoder: None,
                    wanted: true,
                })
                .collect(),
            capture: None,
            captured: None,
            started: std::time::Instant::now(),
            frames: 0,
        }
    }

    fn start(
        &mut self,
        capture: Capture,
        encoders: Vec<VideoEncoder>,
        captured: mpsc::Receiver<VideoFrame>,
    ) {
        self.capture = Some(capture);
        for (layer, encoder) in self.layers.iter_mut().zip(encoders) {
            layer.encoder = Some(encoder);
        }
        self.captured = Some(captured);
        self.frames = 0;
    }

    fn stop(&mut self) {
        self.capture = None;
        for layer in &mut self.layers {
            layer.encoder = None;
        }
        self.captured = None;
    }

    /// Applies the voice server's wants. A layer coming back starts on a
    /// keyframe so its viewers can decode straight away.
    fn want(&mut self, wanted: &[bool]) {
        for (layer, &wanted) in self.layers.iter_mut().zip(wanted) {
            if wanted
                && !layer.wanted
                && let Some(encoder) = &mut layer.encoder
            {
                encoder.request_keyframe();
            }
            layer.wanted = wanted;
        }
    }

    /// The next captured frame; never resolves while nothing is capturing.
    async fn next_frame(&mut self) -> Option<VideoFrame> {
        match &mut self.captured {
            Some(captured) => captured.recv().await,
            None => std::future::pending().await,
        }
    }

    /// Encodes a frame into sealed RTP packets for every wanted layer.
    fn encode(
        &mut self,
        frame: &VideoFrame,
        dave: &mut Dave,
        transport: &mut Transport,
    ) -> Vec<Vec<u8>> {
        // Periodic keyframes let late joiners start decoding.
        let keyframe = self.frames.is_multiple_of(60);
        self.frames += 1;
        let timestamp =
            (self.started.elapsed().as_secs_f64() * f64::from(video::CLOCK_RATE)) as u32;
        let mut packets = Vec::new();
        for layer in &mut self.layers {
            let Some(encoder) = layer.encoder.as_mut().filter(|_| layer.wanted) else {
                continue;
            };
            if keyframe {
                encoder.request_keyframe();
            }
            let shrunk;
            let frame = if layer.scale > 1 {
                shrunk = video::shrink(frame, layer.scale);
                &shrunk
            } else {
                frame
            };
            let Ok(access_unit) = encoder.encode(frame) else {
                continue;
            };
            if access_unit.is_empty() {
                continue;
            }
            let Some(access_unit) = dave.encrypt_video(&access_unit) else {
                continue;
            };
            let payloads = video::packetize(&access_unit);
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

//! One application's sound, for a Go Live stream to carry instead of
//! everything the computer plays. On Linux it's recorded through
//! PulseAudio, or PipeWire's Pulse server: a record stream tied to the
//! app's own playback stream. Elsewhere there are no apps to pick.

/// An application playing sound just now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayingApp {
    /// Its playback stream (a Pulse sink input).
    pub id: u32,
    pub name: String,
}

/// The rate an app's sound is recorded at.
pub const RATE: u32 = 48_000;

#[cfg(target_os = "linux")]
pub use linux::{Recording, playing_apps, record};

#[cfg(not(target_os = "linux"))]
pub use other::{Recording, playing_apps, record};

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{BufReader, Read as _};
    use std::os::unix::net::UnixStream;
    use std::thread::JoinHandle;

    use pulseaudio::protocol::{self, Prop};

    use super::{PlayingApp, RATE};
    use crate::VoiceError;

    /// The channels sound is recorded in.
    const CHANNELS: u8 = 2;

    /// How much sound the server hands over at a time: 20 ms.
    const FRAGMENT: u32 = RATE / 50 * CHANNELS as u32 * 4;

    /// A connection to the sound server, and the next request's number.
    struct Connection {
        socket: BufReader<UnixStream>,
        version: u16,
        sequence: u32,
    }

    fn failed(err: impl std::fmt::Display) -> VoiceError {
        VoiceError::Capture(format!("couldn't record the app's sound: {err}"))
    }

    impl Connection {
        fn open() -> Result<Self, VoiceError> {
            let path = pulseaudio::socket_path_from_env().ok_or(VoiceError::NoSystemAudio)?;
            let socket = UnixStream::connect(path).map_err(|_| VoiceError::NoSystemAudio)?;
            let cookie = pulseaudio::cookie_path_from_env()
                .and_then(|path| std::fs::read(path).ok())
                .unwrap_or_default();
            let mut connection = Self {
                socket: BufReader::new(socket),
                version: protocol::MAX_VERSION,
                sequence: 0,
            };
            let auth: protocol::AuthReply =
                connection.ask(protocol::Command::Auth(protocol::AuthParams {
                    version: protocol::MAX_VERSION,
                    supports_shm: false,
                    supports_memfd: false,
                    cookie,
                }))?;
            connection.version = protocol::MAX_VERSION.min(auth.version);
            let mut props = protocol::Props::new();
            props.set(Prop::ApplicationName, c"CrabCord");
            let _: protocol::SetClientNameReply =
                connection.ask(protocol::Command::SetClientName(props))?;
            Ok(connection)
        }

        /// Sends `command` and reads its reply.
        fn ask<R: protocol::CommandReply>(
            &mut self,
            command: protocol::Command,
        ) -> Result<R, VoiceError> {
            self.sequence += 1;
            protocol::write_command_message(
                self.socket.get_mut(),
                self.sequence,
                &command,
                self.version,
            )
            .map_err(failed)?;
            let (_, reply) =
                protocol::read_reply_message(&mut self.socket, self.version).map_err(failed)?;
            Ok(reply)
        }
    }

    /// The apps playing sound just now, besides CrabCord itself.
    pub fn playing_apps() -> Result<Vec<PlayingApp>, VoiceError> {
        let mut connection = Connection::open()?;
        let inputs: protocol::SinkInputInfoList =
            connection.ask(protocol::Command::GetSinkInputInfoList)?;
        let me = std::process::id().to_string();
        let text = |input: &protocol::SinkInputInfo, prop| {
            let bytes = input.props.get(prop)?;
            let text = String::from_utf8_lossy(bytes);
            let text = text.trim_end_matches('\0').trim();
            (!text.is_empty()).then(|| text.to_owned())
        };
        Ok(inputs
            .iter()
            .filter(|input| text(input, Prop::ApplicationProcessId).as_deref() != Some(&*me))
            .map(|input| PlayingApp {
                id: input.index,
                name: text(input, Prop::ApplicationName)
                    .or_else(|| text(input, Prop::ApplicationProcessBinary))
                    .unwrap_or_else(|| input.name.to_string_lossy().into_owned()),
            })
            .collect())
    }

    /// Recording an app's sound; it stops when dropped.
    pub struct Recording {
        socket: UnixStream,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            // The reading thread's next read fails, and it ends.
            let _ = self.socket.shutdown(std::net::Shutdown::Both);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// Records the app playing `app`, handing `push` its sound at [`RATE`]
    /// Hz, with its channel count.
    pub fn record(
        app: u32,
        push: impl FnMut(&[f32], usize) + Send + 'static,
    ) -> Result<Recording, VoiceError> {
        let mut connection = Connection::open()?;
        let input: protocol::SinkInputInfo =
            connection.ask(protocol::Command::GetSinkInputInfo(app))?;
        let sink: protocol::SinkInfo =
            connection.ask(protocol::Command::GetSinkInfo(protocol::GetSinkInfo {
                index: Some(input.sink_index),
                name: None,
            }))?;
        let monitor = sink.monitor_source_index.ok_or(VoiceError::NoSystemAudio)?;
        let mut props = protocol::Props::new();
        props.set(Prop::MediaName, c"Go Live sound");
        let stream: protocol::CreateRecordStreamReply = connection.ask(
            protocol::Command::CreateRecordStream(protocol::RecordStreamParams {
                sample_spec: protocol::SampleSpec {
                    format: protocol::SampleFormat::Float32Le,
                    channels: CHANNELS,
                    sample_rate: RATE,
                },
                channel_map: protocol::ChannelMap::stereo(),
                source_index: Some(monitor),
                direct_on_input_index: Some(app),
                buffer_attr: protocol::stream::BufferAttr {
                    fragment_size: FRAGMENT,
                    ..Default::default()
                },
                props,
                ..Default::default()
            }),
        )?;
        let socket = connection.socket.get_ref().try_clone().map_err(failed)?;
        let channel = stream.channel;
        let thread = std::thread::Builder::new()
            .name("crabcord-app-sound".into())
            .spawn(move || read_sound(connection, channel, push))
            .map_err(VoiceError::Thread)?;
        Ok(Recording {
            socket,
            thread: Some(thread),
        })
    }

    /// Hands what arrives on `channel` to `push` until the connection
    /// closes.
    fn read_sound(mut connection: Connection, channel: u32, mut push: impl FnMut(&[f32], usize)) {
        let mut bytes = Vec::new();
        let mut samples = Vec::new();
        loop {
            let Ok(descriptor) = protocol::read_descriptor(&mut connection.socket) else {
                return;
            };
            if descriptor.channel == u32::MAX {
                // A message from the server, such as the stream moving.
                if protocol::Command::read_tag_prefixed(&mut connection.socket, connection.version)
                    .is_err()
                {
                    return;
                }
                continue;
            }
            bytes.resize(descriptor.length as usize, 0);
            if connection.socket.read_exact(&mut bytes).is_err() {
                return;
            }
            if descriptor.channel != channel {
                continue;
            }
            samples.clear();
            samples.extend(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|sample| f32::from_le_bytes(*sample)),
            );
            push(&samples, usize::from(CHANNELS));
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    use super::PlayingApp;
    use crate::VoiceError;

    /// Recording an app's sound, which only Linux offers.
    pub struct Recording;

    pub fn playing_apps() -> Result<Vec<PlayingApp>, VoiceError> {
        Ok(Vec::new())
    }

    pub fn record(
        _app: u32,
        _push: impl FnMut(&[f32], usize) + Send + 'static,
    ) -> Result<Recording, VoiceError> {
        Err(VoiceError::NoSystemAudio)
    }
}

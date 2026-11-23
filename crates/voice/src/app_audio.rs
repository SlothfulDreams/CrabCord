//! One application's sound, for a Go Live stream to carry instead of
//! everything the computer plays. On Linux it's recorded through
//! PulseAudio, or PipeWire's Pulse server: a record stream tied to the
//! app's own playback stream. On Windows (10 2004 and later) it's WASAPI's
//! process loopback. On macOS there are no apps to pick.

/// An application playing sound just now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayingApp {
    /// Its playback stream (a Pulse sink input) on Linux; its process on
    /// Windows.
    pub id: u32,
    pub name: String,
}

/// The rate an app's sound is recorded at.
pub const RATE: u32 = 48_000;

#[cfg(target_os = "linux")]
pub use linux::{Recording, playing_apps, record};

#[cfg(windows)]
pub use windows::{Recording, playing_apps, record};

#[cfg(not(any(target_os = "linux", windows)))]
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

#[cfg(windows)]
mod windows {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;

    use wasapi::{
        AudioClient, DeviceEnumerator, Direction, SampleType, SessionState, StreamMode, WaveFormat,
        initialize_mta,
    };

    use super::{PlayingApp, RATE};
    use crate::VoiceError;

    const CHANNELS: usize = 2;

    /// How long a read waits for sound before checking whether to stop.
    const WAIT_MS: u32 = 100;

    fn failed(err: impl std::fmt::Display) -> VoiceError {
        VoiceError::Capture(format!("couldn't record the app's sound: {err}"))
    }

    /// The apps playing on the default output, by process. It runs on a
    /// thread of its own, where COM can be set up as WASAPI likes.
    pub fn playing_apps() -> Result<Vec<PlayingApp>, VoiceError> {
        std::thread::Builder::new()
            .name("crabcord-app-list".into())
            .spawn(list_apps)
            .map_err(VoiceError::Thread)?
            .join()
            .map_err(|_| VoiceError::ThreadGone)?
    }

    fn list_apps() -> Result<Vec<PlayingApp>, VoiceError> {
        initialize_mta().ok().map_err(failed)?;
        let sessions = DeviceEnumerator::new()
            .and_then(|devices| devices.get_default_device(Direction::Render))
            .and_then(|device| device.get_iaudiosessionmanager())
            .and_then(|manager| manager.get_audiosessionenumerator())
            .map_err(failed)?;
        let own = std::process::id();
        let mut apps: Vec<PlayingApp> = Vec::new();
        for index in 0..sessions.get_count().map_err(failed)? {
            let Ok(session) = sessions.get_session(index) else {
                continue;
            };
            if !matches!(session.get_state(), Ok(SessionState::Active)) {
                continue;
            }
            // Process 0 is the system's own sounds.
            let Ok(process) = session.get_process_id() else {
                continue;
            };
            if process == 0 || process == own || apps.iter().any(|app| app.id == process) {
                continue;
            }
            // Names starting with @ point into a DLL's resources.
            let name = session
                .get_display_name()
                .ok()
                .filter(|name| !name.is_empty() && !name.starts_with('@'))
                .or_else(|| process_name(process))
                .unwrap_or_else(|| format!("Process {process}"));
            apps.push(PlayingApp { id: process, name });
        }
        Ok(apps)
    }

    /// The name of a process's program, like "firefox".
    fn process_name(process: u32) -> Option<String> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        };
        use windows::core::PWSTR;
        // SAFETY: the handle is checked, only read through, and closed.
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) }.ok()?;
        let mut path = [0_u16; 1024];
        let mut length = path.len() as u32;
        // SAFETY: `path` holds `length` characters, which is updated to
        // how many were written.
        let named = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &raw mut length,
            )
        };
        // SAFETY: the handle came from OpenProcess and isn't used after.
        unsafe { CloseHandle(handle) }.ok();
        named.ok()?;
        let path = String::from_utf16_lossy(path.get(..length as usize)?);
        std::path::Path::new(&path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    }

    /// Recording an app's sound; it stops when dropped.
    pub struct Recording {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// Records process `app` and those it started, handing `push` the
    /// sound at [`RATE`] Hz, with its channel count.
    pub fn record(
        app: u32,
        push: impl FnMut(&[f32], usize) + Send + 'static,
    ) -> Result<Recording, VoiceError> {
        let stop = Arc::new(AtomicBool::new(false));
        // The thread says whether the recording started.
        let (started, starting) = std::sync::mpsc::sync_channel(1);
        let stopping = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("crabcord-app-sound".into())
            .spawn(move || match open(app) {
                Ok(recorder) => {
                    started.send(Ok(())).ok();
                    recorder.run(&stopping, push);
                }
                Err(err) => {
                    started.send(Err(err)).ok();
                }
            })
            .map_err(VoiceError::Thread)?;
        starting.recv().map_err(|_| VoiceError::ThreadGone)??;
        Ok(Recording {
            stop,
            thread: Some(thread),
        })
    }

    struct Recorder {
        client: AudioClient,
        capture: wasapi::AudioCaptureClient,
        event: wasapi::Handle,
    }

    fn open(app: u32) -> Result<Recorder, VoiceError> {
        initialize_mta().ok().map_err(failed)?;
        let format = WaveFormat::new(32, 32, SampleType::Float, RATE as usize, CHANNELS, None);
        let mut client = AudioClient::new_application_loopback_client(app, true).map_err(failed)?;
        let mode = StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: 0,
        };
        client
            .initialize_client(&format, Direction::Capture, mode, None)
            .map_err(failed)?;
        let event = client.set_get_eventhandle().map_err(failed)?;
        let capture = client.get_audiocaptureclient().map_err(failed)?;
        client.start_stream().map_err(failed)?;
        Ok(Recorder {
            client,
            capture,
            event,
        })
    }

    impl Recorder {
        /// Reads until `stop` is set or the app goes away.
        fn run(self, stop: &AtomicBool, mut push: impl FnMut(&[f32], usize)) {
            let frame = CHANNELS * 4;
            let mut bytes = Vec::new();
            let mut samples = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                // A timeout is only quiet: the app may be between sounds.
                if self.event.wait_for_event(WAIT_MS).is_err() {
                    continue;
                }
                loop {
                    let frames = match self.capture.get_next_packet_size() {
                        Ok(Some(frames)) if frames > 0 => frames as usize,
                        Ok(_) => break,
                        Err(err) => {
                            tracing::warn!("stopped recording the app's sound: {err}");
                            return;
                        }
                    };
                    bytes.resize(frames * frame, 0);
                    let read = match self.capture.read_from_device(&mut bytes) {
                        Ok((read, _)) => read as usize,
                        Err(err) => {
                            tracing::warn!("stopped recording the app's sound: {err}");
                            return;
                        }
                    };
                    samples.clear();
                    samples.extend(
                        bytes[..read * frame]
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|sample| f32::from_le_bytes(*sample)),
                    );
                    push(&samples, CHANNELS);
                }
            }
            self.client.stop_stream().ok();
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod other {
    use super::PlayingApp;
    use crate::VoiceError;

    /// Recording an app's sound, which isn't done on macOS.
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

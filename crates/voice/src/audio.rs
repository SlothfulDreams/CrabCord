//! Microphone capture, Opus encode/decode and playback mixing.
//!
//! Discord voice is 48 kHz stereo Opus in 20 ms frames. Capture is mixed to
//! mono, resampled to 48 kHz, gated by voice activity or push-to-talk and
//! encoded on the audio thread. Incoming frames are decoded per speaker and
//! mixed in the output callback.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, SupportedBufferSize};
use tokio::sync::mpsc;

use crate::VoiceError;
use crate::processing::{Processor, Stages};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Samples per channel in one 20 ms frame.
pub const FRAME_SAMPLES: usize = 960;
/// Opus "silence" frame, sent a few times when speech stops.
pub const SILENCE_FRAME: [u8; 3] = [0xF8, 0xFF, 0xFE];
/// How long speech is considered ongoing after the level drops (in frames).
const VAD_HANGOVER_FRAMES: u32 = 15;
/// System audio quieter than this is taken for silence.
const SYSTEM_AUDIO_FLOOR_DB: f32 = -70.0;
/// Max buffered playback per speaker before old audio is dropped (~200 ms).
const MAX_BUFFERED: usize = SAMPLE_RATE as usize / 5 * CHANNELS;

#[derive(Debug, Clone, Default)]
pub struct AudioConfig {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// What to send: the microphone for calls, what the computer is playing
    /// for a Go Live stream, or nothing when only listening.
    pub capture: AudioSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioSource {
    #[default]
    None,
    Microphone,
    /// The computer's own output, sent with a Go Live stream.
    System,
    /// One app's sound, sent with a Go Live stream: its
    /// [`crate::app_audio::PlayingApp::id`].
    App(u32),
}

/// Live controls shared with the audio threads.
#[derive(Debug)]
pub struct AudioControl {
    pub muted: AtomicBool,
    pub deafened: AtomicBool,
    pub push_to_talk: AtomicBool,
    pub ptt_active: AtomicBool,
    /// In a stage's audience, where your microphone stays silent.
    pub suppressed: AtomicBool,
    input_volume: AtomicU32,
    output_volume: AtomicU32,
    vad_threshold_db: AtomicU32,
    /// Latest input level in dBFS, for the settings meter.
    input_level_db: AtomicU32,
    /// By user ID.
    user_volumes: Mutex<HashMap<u64, f32>>,
    echo_cancellation: AtomicBool,
    noise_suppression: AtomicBool,
    automatic_gain: AtomicBool,
    /// Shared by capture, which it cleans up, and playback, which it hears
    /// as the echo to cancel.
    processor: Mutex<Processor>,
    /// Blur the camera's background.
    background_blur: AtomicBool,
    /// Cancels the call's own sound out of system audio being streamed,
    /// so viewers don't hear themselves; only there while streaming it.
    system_echo: Mutex<Option<Processor>>,
}

impl Default for AudioControl {
    fn default() -> Self {
        Self {
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            push_to_talk: AtomicBool::new(false),
            ptt_active: AtomicBool::new(false),
            suppressed: AtomicBool::new(false),
            input_volume: AtomicU32::new(1f32.to_bits()),
            output_volume: AtomicU32::new(1f32.to_bits()),
            vad_threshold_db: AtomicU32::new((-50f32).to_bits()),
            input_level_db: AtomicU32::new((-100f32).to_bits()),
            user_volumes: Mutex::new(HashMap::new()),
            echo_cancellation: AtomicBool::new(false),
            noise_suppression: AtomicBool::new(false),
            automatic_gain: AtomicBool::new(false),
            processor: Mutex::new(Processor::default()),
            system_echo: Mutex::new(None),
            background_blur: AtomicBool::new(false),
        }
    }
}

fn load(value: &AtomicU32) -> f32 {
    f32::from_bits(value.load(Ordering::Relaxed))
}

fn store(value: &AtomicU32, v: f32) {
    value.store(v.to_bits(), Ordering::Relaxed);
}

impl AudioControl {
    /// Switches push-to-talk on or off; either way the key counts as up.
    pub fn set_push_to_talk(&self, on: bool) {
        self.push_to_talk.store(on, Ordering::Relaxed);
        self.release_ptt();
    }

    /// For when the key's release can't be seen: the window lost focus or
    /// the call ended.
    pub fn release_ptt(&self) {
        self.ptt_active.store(false, Ordering::Relaxed);
    }

    pub fn set_input_volume(&self, volume: f32) {
        store(&self.input_volume, volume.clamp(0.0, 2.0));
    }

    pub fn set_output_volume(&self, volume: f32) {
        store(&self.output_volume, volume.clamp(0.0, 2.0));
    }

    /// Turns echo cancellation, noise suppression and automatic gain
    /// control on or off; takes effect on the next frame.
    pub fn set_processing(&self, stages: Stages) {
        self.echo_cancellation
            .store(stages.echo_cancellation, Ordering::Relaxed);
        self.noise_suppression
            .store(stages.noise_suppression, Ordering::Relaxed);
        self.automatic_gain
            .store(stages.automatic_gain, Ordering::Relaxed);
    }

    fn processing(&self) -> Stages {
        Stages {
            echo_cancellation: self.echo_cancellation.load(Ordering::Relaxed),
            noise_suppression: self.noise_suppression.load(Ordering::Relaxed),
            automatic_gain: self.automatic_gain.load(Ordering::Relaxed),
        }
    }

    pub fn set_background_blur(&self, on: bool) {
        self.background_blur.store(on, Ordering::Relaxed);
    }

    pub fn background_blur(&self) -> bool {
        self.background_blur.load(Ordering::Relaxed)
    }

    fn system_echo(&self) -> std::sync::MutexGuard<'_, Option<Processor>> {
        self.system_echo
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn processor(&self) -> std::sync::MutexGuard<'_, Processor> {
        let mut processor = self
            .processor
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        processor.set_stages(self.processing());
        processor
    }

    pub fn set_vad_threshold(&self, db: f32) {
        store(&self.vad_threshold_db, db.clamp(-100.0, 0.0));
    }

    pub fn input_level_db(&self) -> f32 {
        load(&self.input_level_db)
    }

    /// How loud `user` plays, from 0 (muted for you) to 2; 1 is as sent.
    pub fn set_user_volume(&self, user: u64, volume: f32) {
        self.user_volumes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user, volume.clamp(0.0, 2.0));
    }

    fn transmitting(&self) -> bool {
        !self.muted.load(Ordering::Relaxed)
            && !self.deafened.load(Ordering::Relaxed)
            && !self.suppressed.load(Ordering::Relaxed)
            && (!self.push_to_talk.load(Ordering::Relaxed)
                || self.ptt_active.load(Ordering::Relaxed))
    }
}

/// An encoded frame ready to be sent, or a change in speaking state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Captured {
    Frame(Vec<u8>),
    Speaking(bool),
}

pub fn input_devices() -> Vec<String> {
    device_names(cpal::default_host().input_devices())
}

pub fn output_devices() -> Vec<String> {
    device_names(cpal::default_host().output_devices())
}

/// Names of the devices a person would pick, without duplicates.
fn device_names<I: Iterator<Item = cpal::Device>>(devices: Result<I, cpal::Error>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for description in devices
        .into_iter()
        .flatten()
        .filter_map(|d| d.description().ok())
    {
        let name = description.name();
        if is_selectable(description.driver()) && !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// ALSA lists every software plugin (resamplers, `null`, JACK, OSS...) and
/// several PCMs per sound card (`hw:`, `plughw:`, `surround51:`...). Only
/// the sound servers and one entry per card output are real choices.
#[cfg(target_os = "linux")]
fn is_selectable(alsa_pcm: Option<&str>) -> bool {
    const SOUND_SERVERS: [&str; 2] = ["pipewire", "pulse"];
    const CARD_PCMS: [&str; 3] = ["sysdefault:", "front:", "hdmi:"];
    alsa_pcm.is_some_and(|pcm| {
        SOUND_SERVERS.contains(&pcm) || CARD_PCMS.iter().any(|prefix| pcm.starts_with(prefix))
    })
}

#[cfg(not(target_os = "linux"))]
fn is_selectable(_: Option<&str>) -> bool {
    true
}

pub(crate) fn find_device(input: bool, name: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(name) = name {
        let devices = if input {
            host.input_devices()
        } else {
            host.output_devices()
        };
        if let Some(device) = devices.ok()?.find(|d| {
            d.description()
                .is_ok_and(|desc| desc.name() == name && is_selectable(desc.driver()))
        }) {
            return Some(device);
        }
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

/// Converts between sample rates by linear interpolation. Good enough for
/// voice; keeps state across calls so frames join seamlessly.
#[derive(Debug, Clone)]
pub struct Resampler {
    ratio: f64,
    position: f64,
    last: f32,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            ratio: f64::from(from) / f64::from(to),
            position: 0.0,
            last: 0.0,
        }
    }

    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if (self.ratio - 1.0).abs() < f64::EPSILON {
            output.extend_from_slice(input);
            return;
        }
        while self.position < input.len() as f64 {
            let index = self.position.floor() as isize;
            let fraction = (self.position - index as f64) as f32;
            let a = if index <= 0 {
                self.last
            } else {
                input[index as usize - 1]
            };
            let b = input[index.max(0) as usize];
            let sample = if index < 0 {
                self.last
            } else {
                a + (b - a) * fraction
            };
            output.push(sample);
            self.position += self.ratio;
        }
        self.position -= input.len() as f64;
        self.last = input.last().copied().unwrap_or(self.last);
    }
}

pub fn level_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -100.0;
    }
    let mean = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    (10.0 * mean.max(1e-10).log10()).max(-100.0)
}

/// Decoded audio waiting to be played, per speaker. The output callback
/// takes from it, so it's locked only to hand sound over.
#[derive(Default)]
struct Mixer {
    /// By SSRC: who's speaking, and their sound waiting to play.
    speakers: HashMap<u32, (u64, VecDeque<f32>)>,
}

/// The most samples one Opus frame decodes to: 120 ms of stereo.
const MAX_DECODED: usize = FRAME_SAMPLES * CHANNELS * 6;

/// What decodes each speaker's sound, apart from the [`Mixer`] so the
/// output callback never waits on it.
struct Decoding {
    decoders: HashMap<u32, opus::Decoder>,
    pcm: Vec<f32>,
}

impl Default for Decoding {
    fn default() -> Self {
        Self {
            decoders: HashMap::new(),
            pcm: vec![0.0; MAX_DECODED],
        }
    }
}

/// A thread holding cpal streams open; cpal streams must stay on the
/// thread that created them. Dropping it has the thread close them,
/// without waiting for it to: closing a device can take a while, and
/// what drops this is often a thread that mustn't stall.
pub(crate) struct StreamThread {
    /// Dropped to tell the thread to close the streams.
    stop: std::sync::mpsc::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

impl StreamThread {
    /// Runs `open` on a new thread named `name` and keeps the streams it
    /// returns playing; fails with `open`'s error.
    pub(crate) fn spawn<S>(
        name: &str,
        open: impl FnOnce() -> Result<S, VoiceError> + Send + 'static,
    ) -> Result<Self, VoiceError> {
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || match open() {
                Ok(streams) => {
                    let _ = ready_tx.send(Ok(()));
                    // Nothing is ever sent: this returns when `stop` drops.
                    let _ = stopped.recv();
                    drop(streams);
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                }
            })
            .map_err(VoiceError::Thread)?;
        ready_rx.recv().map_err(|_| VoiceError::ThreadGone)??;
        Ok(Self { stop, thread })
    }

    /// Closes the streams and waits until they're closed, for when what
    /// they were feeding is about to be read.
    pub(crate) fn close(self) {
        drop(self.stop);
        let _ = self.thread.join();
    }
}

pub struct AudioEngine {
    pub control: Arc<AudioControl>,
    /// Keeps the frame channel open when nothing captures into it, so the
    /// connection doesn't read its closing as the audio having stopped.
    _idle_frames: Option<mpsc::UnboundedSender<Captured>>,
    mixer: Arc<Mutex<Mixer>>,
    decoding: Mutex<Decoding>,
    /// None only in tests, which feed the mixer directly.
    _streams: Option<StreamThread>,
}

impl AudioEngine {
    /// Opens the devices and starts capture. Encoded frames are delivered on
    /// `frames`.
    pub fn start(
        config: AudioConfig,
        control: Arc<AudioControl>,
        frames: mpsc::UnboundedSender<Captured>,
    ) -> Result<Self, VoiceError> {
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let idle_frames = (config.capture == AudioSource::None).then(|| frames.clone());
        let streams = {
            let (control, mixer) = (control.clone(), mixer.clone());
            StreamThread::spawn("crabcord-audio", move || {
                open_streams(&config, control, mixer, frames)
            })?
        };
        Ok(Self {
            control,
            _idle_frames: idle_frames,
            mixer,
            decoding: Mutex::default(),
            _streams: Some(streams),
        })
    }

    /// Decodes an Opus frame from `user`'s `ssrc` and queues it for
    /// playback.
    pub fn play(&self, ssrc: u32, user: u64, frame: &[u8]) {
        let mut decoding = self.decoding.lock().unwrap_or_else(PoisonError::into_inner);
        let Decoding { decoders, pcm } = &mut *decoding;
        let decoder = match decoders.entry(ssrc) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let Ok(decoder) = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Stereo) else {
                    return;
                };
                entry.insert(decoder)
            }
        };
        let samples = match decoder.decode_float(frame, pcm, false) {
            Ok(samples) => samples,
            Err(err) => {
                tracing::trace!("undecodable voice frame from {ssrc}: {err}");
                return;
            }
        };
        let mut mixer = self.mixer.lock().unwrap_or_else(PoisonError::into_inner);
        let (speaker, buffer) = mixer.speakers.entry(ssrc).or_default();
        *speaker = user;
        buffer.extend(&pcm[..samples * CHANNELS]);
        let excess = buffer.len().saturating_sub(MAX_BUFFERED);
        buffer.drain(..excess);
    }

    pub fn remove_speaker(&self, ssrc: u32) {
        self.decoding
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .decoders
            .remove(&ssrc);
        self.mixer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .speakers
            .remove(&ssrc);
    }
}

/// Where the sound sent comes from, held open while it's sent.
enum Input {
    Device(cpal::Stream),
    App {
        _recording: crate::app_audio::Recording,
    },
}

fn open_streams(
    config: &AudioConfig,
    control: Arc<AudioControl>,
    mixer: Arc<Mutex<Mixer>>,
    frames: mpsc::UnboundedSender<Captured>,
) -> Result<(Option<Input>, cpal::Stream), VoiceError> {
    let input = match config.capture {
        AudioSource::None => None,
        AudioSource::Microphone => {
            Some(Input::Device(open_input(config, control.clone(), frames)?))
        }
        AudioSource::System => Some(Input::Device(open_system_audio(control.clone(), frames)?)),
        AudioSource::App(app) => Some(Input::App {
            _recording: open_app_audio(app, control.clone(), frames)?,
        }),
    };
    let output_stream = open_output(config, control, mixer)?;
    if let Some(Input::Device(input)) = &input {
        input.play()?;
    }
    output_stream.play()?;
    Ok((input, output_stream))
}

/// Records one app's sound, for a Go Live stream.
fn open_app_audio(
    app: u32,
    control: Arc<AudioControl>,
    frames: mpsc::UnboundedSender<Captured>,
) -> Result<crate::app_audio::Recording, VoiceError> {
    let mut capture = Capture::new(crate::app_audio::RATE, control, frames, Sending::App)?;
    crate::app_audio::record(app, move |samples, channels| {
        capture.push(samples, channels);
    })
}

fn open_input(
    config: &AudioConfig,
    control: Arc<AudioControl>,
    frames: mpsc::UnboundedSender<Captured>,
) -> Result<cpal::Stream, VoiceError> {
    let input =
        find_device(true, config.input_device.as_deref()).ok_or(VoiceError::NoMicrophone)?;
    let input_config = input.default_input_config()?;
    let mut capture = Capture::new(
        input_config.sample_rate(),
        control,
        frames,
        Sending::Microphone,
    )?;
    input_stream_for(&input, &input_config, move |samples, channels| {
        capture.push(samples, channels);
    })
}

/// Records what the computer is playing, for a Go Live stream.
fn open_system_audio(
    control: Arc<AudioControl>,
    frames: mpsc::UnboundedSender<Captured>,
) -> Result<cpal::Stream, VoiceError> {
    let (device, config) = system_audio_device().ok_or(VoiceError::NoSystemAudio)?;
    let mut capture = Capture::new(config.sample_rate(), control, frames, Sending::Computer)?;
    input_stream_for(&device, &config, move |samples, channels| {
        capture.push(samples, channels);
    })
}

/// The default output's monitor, through PulseAudio or PipeWire's Pulse
/// server.
#[cfg(target_os = "linux")]
fn system_audio_device() -> Option<(cpal::Device, cpal::SupportedStreamConfig)> {
    let host = cpal::host_from_id(cpal::HostId::PulseAudio).ok()?;
    let sink = host.default_output_device()?.id().ok()?;
    let monitor = format!("{}.monitor", sink.id());
    let device = host
        .input_devices()
        .ok()?
        .find(|d| d.id().is_ok_and(|id| id.id() == monitor))?;
    let config = device.default_input_config().ok()?;
    Some((device, config))
}

/// The default output, which WASAPI and Core Audio (macOS 14.6 and later)
/// record in loopback when it's opened for input.
#[cfg(not(target_os = "linux"))]
fn system_audio_device() -> Option<(cpal::Device, cpal::SupportedStreamConfig)> {
    let device = cpal::default_host().default_output_device()?;
    let config = device.default_output_config().ok()?;
    Some((device, config))
}

/// Opens the microphone in its own sample format, handing `push` each
/// buffer as `f32` with its channel count.
pub(crate) fn input_stream_for(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    push: impl FnMut(&[f32], usize) + Send + 'static,
) -> Result<cpal::Stream, VoiceError> {
    match config.sample_format() {
        SampleFormat::F32 => input_stream::<f32>(device, config, push),
        SampleFormat::F64 => input_stream::<f64>(device, config, push),
        SampleFormat::I16 => input_stream::<i16>(device, config, push),
        SampleFormat::I32 => input_stream::<i32>(device, config, push),
        SampleFormat::I8 => input_stream::<i8>(device, config, push),
        SampleFormat::U16 => input_stream::<u16>(device, config, push),
        SampleFormat::U32 => input_stream::<u32>(device, config, push),
        SampleFormat::U8 => input_stream::<u8>(device, config, push),
        format => Err(VoiceError::SampleFormat {
            device: "microphone",
            format,
        }),
    }
}

fn open_output(
    config: &AudioConfig,
    control: Arc<AudioControl>,
    mixer: Arc<Mutex<Mixer>>,
) -> Result<cpal::Stream, VoiceError> {
    let output =
        find_device(false, config.output_device.as_deref()).ok_or(VoiceError::NoSpeaker)?;
    let output_config = output.default_output_config()?;
    // Only the call's sound is the echo its microphone hears.
    let reference = config.capture == AudioSource::Microphone;
    let playback = Playback::new(output_config.sample_rate(), control, mixer, reference);
    match output_config.sample_format() {
        SampleFormat::F32 => output_stream::<f32>(&output, &output_config, playback),
        SampleFormat::F64 => output_stream::<f64>(&output, &output_config, playback),
        SampleFormat::I16 => output_stream::<i16>(&output, &output_config, playback),
        SampleFormat::I32 => output_stream::<i32>(&output, &output_config, playback),
        SampleFormat::I8 => output_stream::<i8>(&output, &output_config, playback),
        SampleFormat::U16 => output_stream::<u16>(&output, &output_config, playback),
        SampleFormat::U32 => output_stream::<u32>(&output, &output_config, playback),
        SampleFormat::U8 => output_stream::<u8>(&output, &output_config, playback),
        format => Err(VoiceError::SampleFormat {
            device: "speaker",
            format,
        }),
    }
}

/// Captures in the device's own sample format, converted to the `f32`
/// the encoder takes.
fn input_stream<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut push: impl FnMut(&[f32], usize) + Send + 'static,
) -> Result<cpal::Stream, VoiceError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels() as usize;
    let mut samples: Vec<f32> = Vec::new();
    device
        .build_input_stream::<T, _, _>(
            short_buffers(config),
            move |data: &[T], _| {
                samples.clear();
                samples.extend(data.iter().map(|s| s.to_sample::<f32>()));
                push(&samples, channels);
            },
            |err| tracing::warn!("input stream error: {err}"),
            None,
        )
        .map_err(VoiceError::from)
}

/// How much sound a device is asked to take at a time.
const BUFFER: std::time::Duration = std::time::Duration::from_millis(20);

/// A device's stream settings with short buffers. Left to its own choice
/// PulseAudio buffers about two seconds of playback, so what's heard runs
/// that far behind what the stream was given.
pub(crate) fn short_buffers(config: &cpal::SupportedStreamConfig) -> cpal::StreamConfig {
    let mut stream = config.config();
    if let SupportedBufferSize::Range { min, max } = *config.buffer_size() {
        let frames = (f64::from(config.sample_rate()) * BUFFER.as_secs_f64()) as u32;
        stream.buffer_size = BufferSize::Fixed(frames.clamp(min, max));
    }
    stream
}

/// Mixes in `f32` and plays in the device's own sample format.
fn output_stream<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut playback: Playback,
) -> Result<cpal::Stream, VoiceError>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels() as usize;
    let mut samples: Vec<f32> = Vec::new();
    device
        .build_output_stream::<T, _, _>(
            short_buffers(config),
            move |data: &mut [T], _| {
                samples.resize(data.len(), 0.0);
                playback.fill(&mut samples, channels);
                for (out, sample) in data.iter_mut().zip(&samples) {
                    *out = T::from_sample(*sample);
                }
            },
            |err| tracing::warn!("output stream error: {err}"),
            None,
        )
        .map_err(VoiceError::from)
}

struct Capture {
    control: Arc<AudioControl>,
    encoder: opus::Encoder,
    resampler: Resampler,
    mono: Vec<f32>,
    pending: Vec<f32>,
    frames: mpsc::UnboundedSender<Captured>,
    speaking: bool,
    hangover: u32,
    silence_left: u8,
    /// Sound for a Go Live stream rather than the microphone.
    system: bool,
    /// The call's own sound is cancelled out of it: it's what the whole
    /// computer is playing.
    cancels_call: bool,
}

/// What a [`Capture`] sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sending {
    Microphone,
    /// Everything the computer plays, the call included.
    Computer,
    /// One app's sound.
    App,
}

impl Drop for Capture {
    fn drop(&mut self) {
        if self.cancels_call {
            *self.control.system_echo() = None;
        }
    }
}

impl Capture {
    fn new(
        input_rate: u32,
        control: Arc<AudioControl>,
        frames: mpsc::UnboundedSender<Captured>,
        sending: Sending,
    ) -> Result<Self, VoiceError> {
        let system = sending != Sending::Microphone;
        let cancels_call = sending == Sending::Computer;
        let (application, bitrate) = if system {
            (opus::Application::Audio, 128_000)
        } else {
            (opus::Application::Voip, 64_000)
        };
        let mut encoder = opus::Encoder::new(SAMPLE_RATE, opus::Channels::Stereo, application)?;
        let _ = encoder.set_bitrate(opus::Bitrate::Bits(bitrate));
        if cancels_call {
            let mut echo = Processor::default();
            echo.set_stages(Stages {
                echo_cancellation: true,
                noise_suppression: false,
                automatic_gain: false,
            });
            *control.system_echo() = Some(echo);
        }
        let _ = encoder.set_inband_fec(true);
        let _ = encoder.set_packet_loss_perc(5);
        Ok(Self {
            control,
            encoder,
            resampler: Resampler::new(input_rate, SAMPLE_RATE),
            mono: Vec::new(),
            pending: Vec::new(),
            frames,
            speaking: false,
            hangover: 0,
            silence_left: 0,
            system,
            cancels_call,
        })
    }

    fn push(&mut self, data: &[f32], channels: usize) {
        let gain = load(&self.control.input_volume);
        self.mono.clear();
        self.mono.extend(
            data.chunks(channels.max(1))
                .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32 * gain),
        );
        self.resampler.process(&self.mono, &mut self.pending);
        while self.pending.len() >= FRAME_SAMPLES {
            let mut frame = [0.0; FRAME_SAMPLES];
            frame.copy_from_slice(&self.pending[..FRAME_SAMPLES]);
            self.pending.drain(..FRAME_SAMPLES);
            self.process_frame(&mut frame);
        }
    }

    fn process_frame(&mut self, frame: &mut [f32; FRAME_SAMPLES]) {
        if self.cancels_call {
            if let Some(echo) = self.control.system_echo().as_mut() {
                echo.capture(frame);
            }
        } else if !self.system {
            self.control.processor().capture(frame);
        }
        let level = level_db(frame);
        let sound = if self.system {
            // Anything audible is sent, whatever the microphone is doing.
            level >= SYSTEM_AUDIO_FLOOR_DB
        } else {
            store(&self.control.input_level_db, level);
            let threshold = load(&self.control.vad_threshold_db);
            self.control.push_to_talk.load(Ordering::Relaxed) || level >= threshold
        };
        if sound {
            self.hangover = VAD_HANGOVER_FRAMES;
        } else {
            self.hangover = self.hangover.saturating_sub(1);
        }
        let allowed = self.system || self.control.transmitting();
        let active = allowed && self.hangover > 0;

        if active != self.speaking {
            self.speaking = active;
            let _ = self.frames.send(Captured::Speaking(active));
            if !active {
                self.silence_left = 5;
            }
        }
        if active {
            let mut stereo = [0.0; FRAME_SAMPLES * CHANNELS];
            for (pair, sample) in stereo.as_chunks_mut::<CHANNELS>().0.iter_mut().zip(&*frame) {
                *pair = [*sample; CHANNELS];
            }
            let mut out = [0u8; 1275];
            if let Ok(len) = self.encoder.encode_float(&stereo, &mut out) {
                let _ = self.frames.send(Captured::Frame(out[..len].to_vec()));
            }
        } else if self.silence_left > 0 {
            self.silence_left -= 1;
            let _ = self.frames.send(Captured::Frame(SILENCE_FRAME.to_vec()));
        }
    }
}

struct Playback {
    /// Whether what's played is the echo reference for the microphone.
    reference: bool,
    control: Arc<AudioControl>,
    mixer: Arc<Mutex<Mixer>>,
    /// Converts the 48 kHz mix to the device rate, per channel.
    resamplers: [Resampler; 2],
    rate_ratio: f64,
    queue: VecDeque<f32>,
    /// Kept between calls so playing allocates nothing: the 48 kHz mix,
    /// the mono echo reference, and each side before and after it's
    /// converted to the device's rate.
    mixed: Vec<f32>,
    heard: Vec<f32>,
    sides: [Vec<f32>; 2],
    converted: [Vec<f32>; 2],
}

impl Playback {
    fn new(
        output_rate: u32,
        control: Arc<AudioControl>,
        mixer: Arc<Mutex<Mixer>>,
        reference: bool,
    ) -> Self {
        Self {
            reference,
            control,
            mixer,
            resamplers: [
                Resampler::new(SAMPLE_RATE, output_rate),
                Resampler::new(SAMPLE_RATE, output_rate),
            ],
            rate_ratio: f64::from(output_rate) / f64::from(SAMPLE_RATE),
            queue: VecDeque::new(),
            mixed: Vec::new(),
            heard: Vec::new(),
            sides: [Vec::new(), Vec::new()],
            converted: [Vec::new(), Vec::new()],
        }
    }

    /// Mixes `frames` stereo samples at 48 kHz from every speaker into
    /// `self.mixed`.
    fn mix(&mut self, frames: usize) {
        self.mixed.clear();
        self.mixed.resize(frames * CHANNELS, 0.0);
        let mut mixer = self.mixer.lock().unwrap_or_else(PoisonError::into_inner);
        let volumes = self
            .control
            .user_volumes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (user, buffer) in mixer.speakers.values_mut() {
            let volume = volumes.get(user).copied().unwrap_or(1.0);
            let count = buffer.len().min(self.mixed.len());
            for (sample, value) in self.mixed.iter_mut().zip(buffer.drain(..count)) {
                *sample += value * volume;
            }
        }
    }

    fn fill(&mut self, data: &mut [f32], channels: usize) {
        let channels = channels.max(1);
        let frames_needed = data.len() / channels;
        if self.control.deafened.load(Ordering::Relaxed) {
            data.fill(0.0);
            // Keep draining so audio doesn't pile up while deafened.
            self.mix(frames_needed);
            return;
        }
        let gain = load(&self.control.output_volume);
        while self.queue.len() / CHANNELS < frames_needed {
            let source_frames = ((frames_needed as f64 / self.rate_ratio).ceil() as usize).max(1);
            self.mix(source_frames);
            if self.reference {
                // What's about to play is the echo to cancel from the
                // microphone.
                self.heard.clear();
                self.heard.extend(
                    self.mixed
                        .as_chunks::<CHANNELS>()
                        .0
                        .iter()
                        .map(|pair| pair.iter().sum::<f32>() / CHANNELS as f32 * gain),
                );
                self.control.processor().render(&self.heard);
                if let Some(echo) = self.control.system_echo().as_mut() {
                    echo.render(&self.heard);
                }
            }
            for (side, ((samples, converted), resampler)) in self
                .sides
                .iter_mut()
                .zip(&mut self.converted)
                .zip(&mut self.resamplers)
                .enumerate()
            {
                samples.clear();
                samples.extend(self.mixed.iter().skip(side).step_by(CHANNELS));
                converted.clear();
                resampler.process(samples, converted);
            }
            let [left, right] = &self.converted;
            for (a, b) in left.iter().zip(right) {
                self.queue.push_back(*a);
                self.queue.push_back(*b);
            }
        }
        for frame in data.chunks_mut(channels) {
            let left = self.queue.pop_front().unwrap_or(0.0) * gain;
            let right = self.queue.pop_front().unwrap_or(0.0) * gain;
            if frame.len() == 1 {
                frame[0] = f32::midpoint(left, right).clamp(-1.0, 1.0);
            } else {
                frame[0] = left.clamp(-1.0, 1.0);
                frame[1] = right.clamp(-1.0, 1.0);
                frame[2..].fill(0.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device_config(rate: u32, buffer_size: SupportedBufferSize) -> cpal::SupportedStreamConfig {
        cpal::SupportedStreamConfig::new(2, rate, buffer_size, SampleFormat::F32)
    }

    #[test]
    fn short_buffers_ask_for_20_ms_at_a_time() {
        let range = SupportedBufferSize::Range {
            min: 1,
            max: 1 << 20,
        };
        assert_eq!(
            short_buffers(&device_config(48_000, range)).buffer_size,
            BufferSize::Fixed(960)
        );
    }

    #[test]
    fn short_buffers_stay_within_what_the_device_takes() {
        let range = SupportedBufferSize::Range {
            min: 2_048,
            max: 8_192,
        };
        assert_eq!(
            short_buffers(&device_config(48_000, range)).buffer_size,
            BufferSize::Fixed(2_048)
        );
    }

    #[test]
    fn short_buffers_leave_a_device_that_wont_say_to_choose() {
        let config = device_config(48_000, SupportedBufferSize::Unknown);
        assert_eq!(short_buffers(&config).buffer_size, BufferSize::Default);
    }

    #[test]
    fn resampler_changes_length() {
        let mut down = Resampler::new(96_000, 48_000);
        let mut out = Vec::new();
        down.process(&vec![0.5; 1920], &mut out);
        assert_eq!(out.len(), 960);
        assert!(out.iter().skip(1).all(|s| (s - 0.5).abs() < 1e-6));

        let mut same = Resampler::new(48_000, 48_000);
        let mut out = Vec::new();
        same.process(&[1.0, 2.0], &mut out);
        assert_eq!(out, [1.0, 2.0]);
    }

    #[test]
    fn level_db_measures_silence_and_full_scale() {
        assert_eq!(level_db(&[]), -100.0);
        assert!(level_db(&[0.0; 960]) <= -99.0);
        let loud = level_db(&[1.0; 960]);
        assert!(loud.abs() < 0.01);
    }

    #[test]
    fn vad_gates_frames() {
        let control = Arc::new(AudioControl::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut capture =
            Capture::new(SAMPLE_RATE, control.clone(), tx, Sending::Microphone).unwrap();

        // Quiet input never transmits.
        capture.push(&[0.0; FRAME_SAMPLES * 2], 1);
        assert!(rx.try_recv().is_err());

        // Loud input starts speaking and sends frames.
        let tone: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|i| (i as f32 * 0.1).sin() * 0.5)
            .collect();
        capture.push(&tone, 1);
        assert_eq!(rx.try_recv().unwrap(), Captured::Speaking(true));
        assert!(matches!(rx.try_recv().unwrap(), Captured::Frame(f) if f.len() > 3));

        // Muting stops it and sends the silence tail.
        control.muted.store(true, Ordering::Relaxed);
        capture.push(&tone, 1);
        assert_eq!(rx.try_recv().unwrap(), Captured::Speaking(false));
        assert_eq!(
            rx.try_recv().unwrap(),
            Captured::Frame(SILENCE_FRAME.to_vec())
        );
    }

    #[test]
    fn decode_and_mix() {
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let control = Arc::new(AudioControl::default());
        let engine = AudioEngine {
            control: control.clone(),
            _idle_frames: None,
            mixer: mixer.clone(),
            decoding: Mutex::default(),
            _streams: None,
        };
        let mut encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Stereo, opus::Application::Voip)
                .unwrap();
        let mut out = [0u8; 1275];
        let len = encoder
            .encode_float(&[0.2; FRAME_SAMPLES * 2], &mut out)
            .unwrap();
        engine.play(7, 70, &out[..len]);
        assert_eq!(
            mixer.lock().unwrap().speakers[&7].1.len(),
            FRAME_SAMPLES * 2
        );

        let mut playback = Playback::new(SAMPLE_RATE, control.clone(), mixer.clone(), true);
        let mut data = vec![0f32; 480 * 2];
        playback.fill(&mut data, 2);
        assert_eq!(data.len(), 960);
        assert!(data.iter().any(|s| *s != 0.0), "it's heard");

        // Muted for you, the same sound plays as silence.
        control.set_user_volume(70, 0.0);
        engine.play(7, 70, &out[..len]);
        let mut playback = Playback::new(SAMPLE_RATE, control, mixer, true);
        playback.fill(&mut data, 2);
        assert!(data.iter().all(|s| *s == 0.0));
    }
}

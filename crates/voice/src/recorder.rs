//! Recording voice messages: the microphone as mono Ogg Opus, with the
//! waveform Discord draws.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use crate::VoiceError;
use crate::audio::{FRAME_SAMPLES, Resampler, SAMPLE_RATE};

/// Discord stops voice messages at 20 minutes.
pub const MAX_SECONDS: f64 = 20.0 * 60.0;
const BITRATE: i32 = 48_000;
/// The waveform has at most this many points, one level byte each.
const WAVEFORM_POINTS: usize = 256;
const SERIAL: u32 = 0x4352_4142;

/// A recorded clip, ready to send.
#[derive(Debug, Clone)]
pub struct VoiceClip {
    pub ogg: Vec<u8>,
    pub duration_secs: f64,
    /// Levels from 0 to 255 across the clip.
    pub waveform: Vec<u8>,
}

/// The microphone being recorded; stops when finished or dropped.
pub struct Recorder {
    stop: Arc<AtomicBool>,
    /// Mono samples at 48 kHz so far.
    samples: Arc<Mutex<Vec<f32>>>,
    thread: Option<JoinHandle<()>>,
}

impl Recorder {
    /// Starts recording from the microphone named `input`, or the default.
    pub fn start(input: Option<String>, gain: f32) -> Result<Self, VoiceError> {
        let stop = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = {
            let (stop, samples) = (stop.clone(), samples.clone());
            std::thread::Builder::new()
                .name("crabcord-record".into())
                .spawn(move || {
                    // cpal streams must stay on the thread that created them.
                    match open(input.as_deref(), gain, samples) {
                        Ok(stream) => {
                            let _ = ready_tx.send(Ok(()));
                            while !stop.load(Ordering::Relaxed) {
                                std::thread::sleep(std::time::Duration::from_millis(50));
                            }
                            drop(stream);
                        }
                        Err(err) => {
                            let _ = ready_tx.send(Err(err));
                        }
                    }
                })
                .map_err(VoiceError::Thread)?
        };
        ready_rx.recv().map_err(|_| VoiceError::ThreadGone)??;
        Ok(Self {
            stop,
            samples,
            thread: Some(thread),
        })
    }

    /// How long the recording is so far.
    pub fn seconds(&self) -> f64 {
        let samples = self.samples.lock().unwrap_or_else(PoisonError::into_inner);
        samples.len() as f64 / f64::from(SAMPLE_RATE)
    }

    /// Stops recording and encodes the clip.
    pub fn finish(mut self) -> Result<VoiceClip, VoiceError> {
        self.halt();
        let samples =
            std::mem::take(&mut *self.samples.lock().unwrap_or_else(PoisonError::into_inner));
        encode(&samples)
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.halt();
    }
}

fn open(
    input: Option<&str>,
    gain: f32,
    samples: Arc<Mutex<Vec<f32>>>,
) -> Result<cpal::Stream, VoiceError> {
    use cpal::traits::{DeviceTrait as _, StreamTrait as _};
    let device = crate::audio::find_device(true, input).ok_or(VoiceError::NoMicrophone)?;
    let config = device.default_input_config()?;
    let mut resampler = Resampler::new(config.sample_rate(), SAMPLE_RATE);
    let (mut mono, mut resampled) = (Vec::new(), Vec::new());
    let limit = (MAX_SECONDS * f64::from(SAMPLE_RATE)) as usize;
    let stream = crate::audio::input_stream_for(&device, &config, move |data, channels| {
        mono.clear();
        mono.extend(
            data.chunks(channels.max(1))
                .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32 * gain),
        );
        resampled.clear();
        resampler.process(&mono, &mut resampled);
        let mut samples = samples.lock().unwrap_or_else(PoisonError::into_inner);
        let room = limit.saturating_sub(samples.len());
        samples.extend_from_slice(&resampled[..resampled.len().min(room)]);
    })?;
    stream.play()?;
    Ok(stream)
}

/// Encodes mono 48 kHz samples as an Ogg Opus clip.
pub fn encode(samples: &[f32]) -> Result<VoiceClip, VoiceError> {
    let mut encoder =
        opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)?;
    encoder.set_bitrate(opus::Bitrate::Bits(BITRATE))?;
    let pre_skip = u16::try_from(encoder.get_lookahead()?).unwrap_or(312);
    let mut packets = Vec::new();
    let mut out = [0u8; 1275];
    let mut frame = [0f32; FRAME_SAMPLES];
    for chunk in samples.chunks(FRAME_SAMPLES) {
        frame[..chunk.len()].copy_from_slice(chunk);
        frame[chunk.len()..].fill(0.0);
        let length = encoder.encode_float(&frame, &mut out)?;
        packets.push(out[..length].to_vec());
    }
    Ok(VoiceClip {
        ogg: ogg(&packets, pre_skip, samples.len() as u64),
        duration_secs: samples.len() as f64 / f64::from(SAMPLE_RATE),
        waveform: waveform(samples),
    })
}

/// The loudness across the clip: the peak of each stretch, square-rooted
/// so quiet speech still shows, as up to 256 bytes.
fn waveform(samples: &[f32]) -> Vec<u8> {
    if samples.is_empty() {
        return Vec::new();
    }
    // A point per 100 ms, merged down to the most Discord keeps.
    let window = (SAMPLE_RATE as usize / 10).max(samples.len().div_ceil(WAVEFORM_POINTS));
    samples
        .chunks(window)
        .map(|chunk| {
            let peak = chunk.iter().fold(0f32, |peak, s| peak.max(s.abs()));
            (peak.min(1.0).sqrt() * 255.0).round() as u8
        })
        .collect()
}

/// An Ogg Opus stream: the header, the tags, then the audio, with granule
/// positions counting the 48 kHz samples decoded so far.
fn ogg(packets: &[Vec<u8>], pre_skip: u16, total_samples: u64) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.push(1);
    head.push(1);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    let vendor = b"crabcord";
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0u32.to_le_bytes());

    let mut out = Vec::new();
    let mut sequence = 0;
    let mut page = |out: &mut Vec<u8>, flags: u8, granule: u64, packets: &[&[u8]]| {
        write_page(out, flags, granule, sequence, packets);
        sequence += 1;
    };
    page(&mut out, 0x02, 0, &[&head]);
    page(&mut out, 0, 0, &[&tags]);

    let end = u64::from(pre_skip) + total_samples;
    let mut granule = u64::from(pre_skip);
    let mut pending: Vec<&[u8]> = Vec::new();
    let mut segments = 0;
    for (index, packet) in packets.iter().enumerate() {
        let needed = packet.len() / 255 + 1;
        if segments + needed > 255 {
            page(&mut out, 0, granule.min(end), &pending);
            pending.clear();
            segments = 0;
        }
        pending.push(packet);
        segments += needed;
        granule += FRAME_SAMPLES as u64;
        if index + 1 == packets.len() {
            page(&mut out, 0x04, end, &pending);
        }
    }
    if packets.is_empty() {
        page(&mut out, 0x04, end, &[]);
    }
    out
}

fn write_page(out: &mut Vec<u8>, flags: u8, granule: u64, sequence: u32, packets: &[&[u8]]) {
    let start = out.len();
    out.extend_from_slice(b"OggS");
    out.push(0);
    out.push(flags);
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&SERIAL.to_le_bytes());
    out.extend_from_slice(&sequence.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    let lacing: Vec<u8> = packets
        .iter()
        .flat_map(|packet| {
            let full = packet.len() / 255;
            std::iter::repeat_n(255, full).chain([(packet.len() % 255) as u8])
        })
        .collect();
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    for packet in packets {
        out.extend_from_slice(packet);
    }
    let crc = crc(&out[start..]);
    out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
}

/// Ogg's CRC-32: polynomial 0x04c11db7, unreflected, no final XOR.
fn crc(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0u32, |crc, &byte| {
        (0..8).fold(crc ^ (u32::from(byte) << 24), |crc, _| {
            if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32) -> Vec<f32> {
        (0..(seconds * SAMPLE_RATE as f32) as usize)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32).sin() * 0.5)
            .collect()
    }

    #[test]
    fn recorded_clips_decode_to_their_length() {
        let samples = tone(1.5);
        let clip = encode(&samples).unwrap();
        let decoded = crate::clip::decode(&clip.ogg).unwrap();
        assert_eq!(
            (
                clip.duration_secs,
                decoded.len().abs_diff(samples.len()) < FRAME_SAMPLES
            ),
            (1.5, true)
        );
    }

    #[test]
    fn ogg_pages_carry_valid_checksums() {
        let clip = encode(&tone(0.5)).unwrap();
        let mut rest = &clip.ogg[..];
        let mut pages = 0;
        while !rest.is_empty() {
            let segments = usize::from(rest[26]);
            let length = 27
                + segments
                + rest[27..27 + segments]
                    .iter()
                    .map(|&s| usize::from(s))
                    .sum::<usize>();
            let mut page = rest[..length].to_vec();
            let stored = u32::from_le_bytes([page[22], page[23], page[24], page[25]]);
            page[22..26].fill(0);
            assert_eq!(crc(&page), stored);
            rest = &rest[length..];
            pages += 1;
        }
        assert_eq!(pages, 3);
    }

    #[test]
    fn waveforms_follow_loudness_and_fit_discords_limit() {
        let mut samples = tone(1.0);
        samples.extend(std::iter::repeat_n(0.0, SAMPLE_RATE as usize));
        let short = waveform(&samples);
        let long = waveform(&tone(60.0));
        assert_eq!(
            (
                short.len(),
                short[0] > 150,
                short[19],
                long.len() <= WAVEFORM_POINTS
            ),
            (20, true, 0, true)
        );
    }
}

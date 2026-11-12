//! Recording voice messages: the microphone as mono Ogg Opus, with the
//! waveform Discord draws.

use std::sync::{Arc, Mutex, PoisonError};

use crate::VoiceError;
use crate::audio::{FRAME_SAMPLES, Resampler, SAMPLE_RATE, StreamThread};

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
    /// The clip so far, encoded as it comes in. None once finished.
    clip: Arc<Mutex<Option<ClipEncoder>>>,
    stream: StreamThread,
}

impl Recorder {
    /// Starts recording from the microphone named `input`, or the default.
    pub fn start(input: Option<String>, gain: f32) -> Result<Self, VoiceError> {
        let clip = Arc::new(Mutex::new(Some(ClipEncoder::new()?)));
        let stream = {
            let clip = clip.clone();
            StreamThread::spawn("crabcord-record", move || {
                open(input.as_deref(), gain, clip)
            })?
        };
        Ok(Self { clip, stream })
    }

    /// How long the recording is so far.
    pub fn seconds(&self) -> f64 {
        let clip = self.clip.lock().unwrap_or_else(PoisonError::into_inner);
        clip.as_ref().map_or(0.0, ClipEncoder::seconds)
    }

    /// Stops recording and finishes the clip.
    pub fn finish(self) -> Result<VoiceClip, VoiceError> {
        let Self { clip, stream } = self;
        stream.close();
        let clip = clip.lock().unwrap_or_else(PoisonError::into_inner).take();
        clip.ok_or(VoiceError::ThreadGone)?.finish()
    }
}

fn open(
    input: Option<&str>,
    gain: f32,
    clip: Arc<Mutex<Option<ClipEncoder>>>,
) -> Result<cpal::Stream, VoiceError> {
    use cpal::traits::{DeviceTrait as _, StreamTrait as _};
    let device = crate::audio::find_device(true, input).ok_or(VoiceError::NoMicrophone)?;
    let config = device.default_input_config()?;
    let mut resampler = Resampler::new(config.sample_rate(), SAMPLE_RATE);
    let (mut mono, mut resampled) = (Vec::new(), Vec::new());
    let stream = crate::audio::input_stream_for(&device, &config, move |data, channels| {
        mono.clear();
        mono.extend(
            data.chunks(channels.max(1))
                .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32 * gain),
        );
        resampled.clear();
        resampler.process(&mono, &mut resampled);
        let mut clip = clip.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(clip) = clip.as_mut()
            && let Err(err) = clip.push(&resampled)
        {
            tracing::warn!("voice message encoding failed: {err}");
        }
    })?;
    stream.play()?;
    Ok(stream)
}

/// Encodes mono 48 kHz samples as an Ogg Opus clip.
pub fn encode(samples: &[f32]) -> Result<VoiceClip, VoiceError> {
    let mut clip = ClipEncoder::new()?;
    clip.push(samples)?;
    clip.finish()
}

/// A clip encoded as it's recorded, so only compressed audio is kept:
/// about 7 MB for 20 minutes instead of 230 MB of samples.
pub struct ClipEncoder {
    encoder: opus::Encoder,
    pre_skip: u16,
    /// Samples waiting for a full Opus frame.
    pending: Vec<f32>,
    packets: Vec<Vec<u8>>,
    /// Samples taken in, up to Discord's limit.
    samples: usize,
    /// The loudest sample of each 100 ms, for the waveform.
    peaks: Vec<f32>,
    peak: f32,
    peak_samples: usize,
}

/// Samples per waveform point before merging: 100 ms.
const PEAK_WINDOW: usize = SAMPLE_RATE as usize / 10;

impl ClipEncoder {
    pub fn new() -> Result<Self, VoiceError> {
        let mut encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)?;
        encoder.set_bitrate(opus::Bitrate::Bits(BITRATE))?;
        let pre_skip = u16::try_from(encoder.get_lookahead()?).unwrap_or(312);
        Ok(Self {
            encoder,
            pre_skip,
            pending: Vec::with_capacity(FRAME_SAMPLES),
            packets: Vec::new(),
            samples: 0,
            peaks: Vec::new(),
            peak: 0.0,
            peak_samples: 0,
        })
    }

    pub fn seconds(&self) -> f64 {
        self.samples as f64 / f64::from(SAMPLE_RATE)
    }

    /// Adds samples, encoding each full frame. Past [`MAX_SECONDS`] the
    /// rest is dropped.
    pub fn push(&mut self, samples: &[f32]) -> Result<(), VoiceError> {
        let limit = (MAX_SECONDS * f64::from(SAMPLE_RATE)) as usize;
        let samples = &samples[..samples.len().min(limit.saturating_sub(self.samples))];
        self.samples += samples.len();
        for &sample in samples {
            self.peak = self.peak.max(sample.abs());
            self.peak_samples += 1;
            if self.peak_samples == PEAK_WINDOW {
                self.peaks.push(std::mem::take(&mut self.peak));
                self.peak_samples = 0;
            }
        }
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (FRAME_SAMPLES - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.pending.len() == FRAME_SAMPLES {
                self.encode_pending()?;
            }
        }
        Ok(())
    }

    fn encode_pending(&mut self) -> Result<(), VoiceError> {
        self.pending.resize(FRAME_SAMPLES, 0.0);
        let mut out = [0u8; 1275];
        let length = self.encoder.encode_float(&self.pending, &mut out)?;
        self.packets.push(out[..length].to_vec());
        self.pending.clear();
        Ok(())
    }

    pub fn finish(mut self) -> Result<VoiceClip, VoiceError> {
        if self.peak_samples > 0 {
            self.peaks.push(self.peak);
        }
        // Opus delays its output by `pre_skip` samples, so encode that much
        // silence past the end to get the last of the clip out.
        let encoded = self.packets.len() * FRAME_SAMPLES;
        let needed = self.samples + usize::from(self.pre_skip);
        let padding = needed.saturating_sub(encoded).div_ceil(FRAME_SAMPLES);
        for _ in 0..padding {
            self.encode_pending()?;
        }
        Ok(VoiceClip {
            ogg: ogg(&self.packets, self.pre_skip, self.samples as u64),
            duration_secs: self.seconds(),
            waveform: waveform(&self.peaks),
        })
    }
}

/// The loudness across the clip from its 100 ms peaks, merged down to the
/// 256 points Discord keeps and square-rooted so quiet speech still shows.
fn waveform(peaks: &[f32]) -> Vec<u8> {
    let group = peaks.len().div_ceil(WAVEFORM_POINTS).max(1);
    peaks
        .chunks(group)
        .map(|chunk| {
            let peak = chunk.iter().fold(0f32, |loudest, &p| loudest.max(p));
            (peak.min(1.0).sqrt() * 255.0).round() as u8
        })
        .collect()
}

/// An Ogg Opus stream: the header, the tags, then the audio. Each page's
/// granule position counts the 48 kHz samples decoded by its end, pre-skip
/// included; the last one marks where the clip ends, trimming the padding.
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
    let mut granule = 0;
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
    fn recorded_clips_decode_to_exactly_their_length() {
        let samples = tone(1.5);
        let clip = encode(&samples).unwrap();
        let decoded = crate::clip::decode(&clip.ogg).unwrap();
        assert_eq!((clip.duration_secs, decoded.len()), (1.5, samples.len()));
    }

    #[test]
    fn clips_pushed_in_pieces_decode_to_exactly_their_length() {
        let samples = tone(1.2);
        let mut clip = ClipEncoder::new().unwrap();
        // Uneven pieces, as the microphone delivers them.
        for piece in samples.chunks(441) {
            clip.push(piece).unwrap();
        }
        let decoded = crate::clip::decode(&clip.finish().unwrap().ogg).unwrap();
        assert_eq!(decoded.len(), samples.len());
    }

    #[test]
    fn ogg_pages_carry_valid_checksums() {
        let clip = encode(&tone(0.5)).unwrap();
        let mut rest = &clip.ogg[..];
        let mut valid = Vec::new();
        while !rest.is_empty() {
            let segments = usize::from(rest[26]);
            let body: usize = rest[27..27 + segments]
                .iter()
                .map(|&s| usize::from(s))
                .sum();
            let mut page = rest[..27 + segments + body].to_vec();
            let stored = u32::from_le_bytes([page[22], page[23], page[24], page[25]]);
            page[22..26].fill(0);
            valid.push(crc(&page) == stored);
            rest = &rest[page.len()..];
        }
        // The header, the tags and one page of audio.
        assert_eq!(valid, [true, true, true]);
    }

    #[test]
    fn waveforms_follow_loudness_and_fit_discords_limit() {
        let mut samples = tone(1.0);
        samples.extend(std::iter::repeat_n(0.0, SAMPLE_RATE as usize));
        let short = encode(&samples).unwrap().waveform;
        let long = encode(&tone(60.0)).unwrap().waveform;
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

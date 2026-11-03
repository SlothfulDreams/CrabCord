//! Voice messages: Ogg Opus clips decoded and played on the speakers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::VoiceError;
use crate::audio::{Resampler, SAMPLE_RATE, find_device};

/// The longest Opus frame, 120 ms at 48 kHz, per channel.
const MAX_FRAME: usize = 5760;

/// The Opus packets in an Ogg stream, in order.
fn ogg_packets(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    let mut packet = Vec::new();
    let mut rest = bytes;
    while rest.len() >= 27 && rest.starts_with(b"OggS") {
        let segments = usize::from(rest[26]);
        let Some(table) = rest.get(27..27 + segments) else {
            break;
        };
        let mut data = &rest[27 + segments..];
        for &length in table {
            let length = usize::from(length);
            let Some(segment) = data.get(..length) else {
                return packets;
            };
            packet.extend_from_slice(segment);
            data = &data[length..];
            // A segment shorter than 255 bytes ends its packet.
            if length < 255 {
                packets.push(std::mem::take(&mut packet));
            }
        }
        let used: usize = table.iter().map(|l| usize::from(*l)).sum();
        rest = &rest[27 + segments + used..];
    }
    packets
}

/// Decodes an Ogg Opus file to mono samples at 48 kHz.
pub fn decode(bytes: &[u8]) -> Result<Vec<f32>, VoiceError> {
    let packets = ogg_packets(bytes);
    let head = packets
        .first()
        .filter(|p| p.starts_with(b"OpusHead") && p.len() >= 19)
        .ok_or_else(|| VoiceError::Capture("not an Opus voice message".to_owned()))?;
    let channels = usize::from(head[9]).max(1);
    let pre_skip = usize::from(u16::from_le_bytes([head[10], head[11]]));
    let layout = if channels == 1 {
        opus::Channels::Mono
    } else {
        opus::Channels::Stereo
    };
    let channels = if channels == 1 { 1 } else { 2 };
    let mut decoder = opus::Decoder::new(SAMPLE_RATE, layout)?;
    let mut frame = vec![0f32; MAX_FRAME * channels];
    let mut samples = Vec::new();
    // After the header and the tags packet comes the audio.
    for packet in packets.iter().skip(2) {
        let Ok(decoded) = decoder.decode_float(packet, &mut frame, false) else {
            continue;
        };
        samples.extend(
            frame[..decoded * channels]
                .chunks(channels)
                .map(|f| f.iter().sum::<f32>() / channels as f32),
        );
    }
    samples.drain(..pre_skip.min(samples.len()));
    Ok(samples)
}

/// Decodes a soundboard sound (MP3 or Ogg Vorbis) to mono samples at
/// 48 kHz.
pub fn decode_sound(bytes: Vec<u8>) -> Result<Vec<f32>, VoiceError> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let unreadable =
        |err: &dyn std::fmt::Display| VoiceError::Capture(format!("unreadable sound: {err}"));
    let source = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| unreadable(&e))?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| unreadable(&"no audio track"))?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| unreadable(&"no audio codec"))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| unreadable(&e))?;
    let mut mono = Vec::new();
    let mut rate = SAMPLE_RATE;
    let mut interleaved: Vec<f32> = Vec::new();
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id != track_id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else {
            continue;
        };
        let spec = decoded.spec();
        rate = spec.rate();
        let channels = spec.channels().count().max(1);
        interleaved.resize(decoded.samples_interleaved(), 0.0);
        decoded.copy_to_slice_interleaved(&mut interleaved);
        mono.extend(
            interleaved
                .chunks(channels)
                .map(|f| f.iter().sum::<f32>() / channels as f32),
        );
    }
    let mut samples = Vec::with_capacity(mono.len());
    Resampler::new(rate, SAMPLE_RATE).process(&mono, &mut samples);
    Ok(samples)
}

/// A voice message playing on the speakers; stops when dropped.
pub struct ClipPlayer {
    stop: Arc<AtomicBool>,
    /// How far it has played, in 48 kHz samples.
    played: Arc<AtomicUsize>,
    total: usize,
    thread: Option<JoinHandle<()>>,
}

impl ClipPlayer {
    /// Plays `samples` (mono, 48 kHz) from sample `from` on the speakers
    /// named `output`, or the default ones, at `volume`.
    pub fn start(
        samples: Arc<[f32]>,
        from: usize,
        output: Option<String>,
        volume: f32,
    ) -> Result<Self, VoiceError> {
        let stop = Arc::new(AtomicBool::new(false));
        let played = Arc::new(AtomicUsize::new(from));
        let total = samples.len();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = {
            let (stop, played) = (stop.clone(), played.clone());
            std::thread::Builder::new()
                .name("crabcord-clip".into())
                .spawn(move || {
                    // cpal streams must stay on the thread that created them.
                    match open(&samples, from, output.as_deref(), volume, played) {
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
            played,
            total,
            thread: Some(thread),
        })
    }

    /// The play position, in 48 kHz samples.
    pub fn position(&self) -> usize {
        self.played.load(Ordering::Relaxed).min(self.total)
    }

    pub fn finished(&self) -> bool {
        self.position() >= self.total
    }
}

impl Drop for ClipPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Opens an output stream playing `samples` from `from`, resampled to the
/// device's rate once up front.
fn open(
    samples: &[f32],
    from: usize,
    output: Option<&str>,
    volume: f32,
    played: Arc<AtomicUsize>,
) -> Result<cpal::Stream, VoiceError> {
    let device = find_device(false, output).ok_or(VoiceError::NoSpeaker)?;
    let config = device.default_output_config()?;
    let rate = config.sample_rate();
    let mut resampled = Vec::with_capacity(samples.len());
    Resampler::new(SAMPLE_RATE, rate).process(&samples[from.min(samples.len())..], &mut resampled);
    let clip = Clip {
        samples: resampled,
        next: 0,
        from,
        ratio: f64::from(SAMPLE_RATE) / f64::from(rate),
        channels: usize::from(config.channels()).max(1),
        volume,
        played,
    };
    let stream = match config.sample_format() {
        SampleFormat::F32 => stream::<f32>(&device, &config, clip),
        SampleFormat::I16 => stream::<i16>(&device, &config, clip),
        SampleFormat::I32 => stream::<i32>(&device, &config, clip),
        SampleFormat::U16 => stream::<u16>(&device, &config, clip),
        SampleFormat::F64 => stream::<f64>(&device, &config, clip),
        format => Err(VoiceError::SampleFormat {
            device: "speaker",
            format,
        }),
    }?;
    stream.play()?;
    Ok(stream)
}

/// The clip as the output callback reads it.
struct Clip {
    /// At the device's rate.
    samples: Vec<f32>,
    next: usize,
    /// Where playback started, in 48 kHz samples.
    from: usize,
    /// 48 kHz samples per device sample.
    ratio: f64,
    channels: usize,
    volume: f32,
    played: Arc<AtomicUsize>,
}

fn stream<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut clip: Clip,
) -> Result<cpal::Stream, VoiceError>
where
    T: SizedSample + FromSample<f32>,
{
    device
        .build_output_stream::<T, _, _>(
            config.config(),
            move |data: &mut [T], _| {
                for frame in data.chunks_mut(clip.channels) {
                    let sample = clip.samples.get(clip.next).copied().unwrap_or(0.0) * clip.volume;
                    frame.fill(T::from_sample(sample));
                    clip.next += 1;
                }
                let at = clip.from + (clip.next as f64 * clip.ratio) as usize;
                clip.played.store(at, Ordering::Relaxed);
            },
            |err| tracing::warn!("voice message stream error: {err}"),
            None,
        )
        .map_err(VoiceError::from)
}

#[cfg(test)]
mod tests {
    use super::{decode, ogg_packets};

    fn page(segments: &[u8], data: &[u8]) -> Vec<u8> {
        let mut page = b"OggS".to_vec();
        page.extend([0u8; 22]);
        page.push(segments.len() as u8);
        page.extend_from_slice(segments);
        page.extend_from_slice(data);
        page
    }

    /// A page holding whole packets, each under 255 bytes.
    fn page_of(packets: &[Vec<u8>]) -> Vec<u8> {
        let lengths: Vec<u8> = packets.iter().map(|p| p.len() as u8).collect();
        page(&lengths, &packets.concat())
    }

    #[test]
    fn decodes_a_mono_voice_message_dropping_the_pre_skip() {
        let mut head = b"OpusHead".to_vec();
        head.extend([1, 1]);
        head.extend(312u16.to_le_bytes());
        head.extend(48_000u32.to_le_bytes());
        head.extend([0, 0, 0]);
        let mut encoder =
            opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let tone: Vec<f32> = (0..960).map(|i| (i as f32 / 10.0).sin() * 0.5).collect();
        let frames: Vec<Vec<u8>> = (0..5)
            .map(|_| encoder.encode_vec_float(&tone, 200).unwrap())
            .collect();
        let mut bytes = page_of(&[head, b"OpusTags".to_vec()]);
        bytes.extend(page_of(&frames));
        assert_eq!(decode(&bytes).unwrap().len(), 5 * 960 - 312);
    }

    #[test]
    fn packets_continue_across_full_segments_and_pages() {
        let long = vec![7u8; 300];
        let mut bytes = page(&[255], &long[..255]);
        bytes.extend(page(&[45, 3], &[&long[255..], &[1, 2, 3]].concat()));
        let packets = ogg_packets(&bytes);
        assert_eq!(packets, vec![long, vec![1, 2, 3]]);
    }
}

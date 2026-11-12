//! Voice messages: Ogg Opus clips decoded and played on the speakers.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::VoiceError;
use crate::audio::{Resampler, SAMPLE_RATE, StreamThread, find_device};

/// The longest Opus frame, 120 ms at 48 kHz, per channel.
const MAX_FRAME: usize = 5760;

/// The packets in an Ogg stream, in order, and the last page's granule
/// position: for Opus, the samples decoded by the end, pre-skip included.
fn ogg_packets(bytes: &[u8]) -> (Vec<Vec<u8>>, Option<u64>) {
    let mut packets = Vec::new();
    let mut packet = Vec::new();
    let mut end = None;
    let mut rest = bytes;
    while rest.len() >= 27 && rest.starts_with(b"OggS") {
        let mut granule = [0; 8];
        granule.copy_from_slice(&rest[6..14]);
        // All ones: no packet finishes on this page.
        end = Some(u64::from_le_bytes(granule))
            .filter(|&g| g != u64::MAX)
            .or(end);
        let segments = usize::from(rest[26]);
        let Some(table) = rest.get(27..27 + segments) else {
            break;
        };
        let mut data = &rest[27 + segments..];
        for &length in table {
            let length = usize::from(length);
            let Some(segment) = data.get(..length) else {
                return (packets, end);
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
    (packets, end)
}

/// Decodes an Ogg Opus file to mono samples at 48 kHz.
pub fn decode(bytes: &[u8]) -> Result<Vec<f32>, VoiceError> {
    let (packets, end) = ogg_packets(bytes);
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
    // The last page marks where the clip ends; past it is encoder padding.
    // A position inside the pre-skip can't be right, so it's ignored.
    if let Some(end) = end
        .and_then(|end| usize::try_from(end).ok())
        .filter(|&end| end >= pre_skip)
    {
        samples.truncate(end);
    }
    samples.drain(..pre_skip.min(samples.len()));
    Ok(samples)
}

/// Decodes any audio file CrabCord can play (Ogg Opus, MP3, Ogg Vorbis,
/// FLAC, WAV, or AAC in MP4) to mono samples at 48 kHz.
pub fn decode_any(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> Result<Vec<f32>, VoiceError> {
    // Opus in Ogg, which voice messages are, has a decoder of its own.
    let data = bytes.as_ref();
    let opus = data.starts_with(b"OggS") && data.windows(8).take(64).any(|w| w == b"OpusHead");
    if opus {
        decode(data)
    } else {
        decode_sound(bytes)
    }
}

/// Decodes a sound in any format but Ogg Opus (soundboard sounds are MP3
/// or Ogg Vorbis) to mono samples at 48 kHz.
pub fn decode_sound(
    bytes: impl AsRef<[u8]> + Send + Sync + 'static,
) -> Result<Vec<f32>, VoiceError> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
    use symphonia::core::meta::MetadataOptions;

    let unreadable =
        |err: &dyn std::fmt::Display| VoiceError::Capture(format!("unreadable sound: {err}"));
    let source = MediaSourceStream::new(
        Box::new(std::io::Cursor::new(bytes)),
        MediaSourceStreamOptions::default(),
    );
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

/// How many samples a [`SoundTrack`] keeps in each piece: a second.
const TRACK_PIECE: usize = SAMPLE_RATE as usize;

/// A sound that grows while it's decoded: mono, at 48 kHz. Cloning it
/// shares the same sound.
#[derive(Clone, Default)]
pub struct SoundTrack(Arc<Mutex<Track>>);

#[derive(Default)]
struct Track {
    /// A second each, but for the last, which may be shorter.
    pieces: Vec<Arc<[f32]>>,
    /// Decoded, but not yet a whole piece.
    pending: Vec<f32>,
    /// Nothing more will be added.
    finished: bool,
    /// Whether there's any sound at all, once that's known.
    audible: Option<bool>,
}

impl SoundTrack {
    fn track(&self) -> MutexGuard<'_, Track> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds the samples decoded next.
    pub fn push(&self, mut samples: &[f32]) {
        let mut track = self.track();
        while !samples.is_empty() {
            let room = TRACK_PIECE - track.pending.len();
            let (now, later) = samples.split_at(samples.len().min(room));
            track.pending.extend_from_slice(now);
            if track.pending.len() == TRACK_PIECE {
                let piece = std::mem::replace(&mut track.pending, Vec::with_capacity(TRACK_PIECE));
                track.pieces.push(piece.into());
            }
            samples = later;
        }
    }

    /// Says whether the file has any sound, once it has been opened.
    pub fn set_audible(&self, audible: bool) {
        self.track().audible = Some(audible);
    }

    /// Whether there's any sound; None until the file has been opened.
    pub fn audible(&self) -> Option<bool> {
        self.track().audible
    }

    /// Nothing more will be added.
    pub fn finish(&self) {
        let mut track = self.track();
        if !track.pending.is_empty() {
            let piece = std::mem::take(&mut track.pending);
            track.pieces.push(piece.into());
        }
        track.finished = true;
    }

    /// The samples decoded so far, and whether that's all of them.
    pub fn decoded(&self) -> (usize, bool) {
        let track = self.track();
        let whole: usize = track.pieces.iter().map(|piece| piece.len()).sum();
        (whole + track.pending.len(), track.finished)
    }
}

/// What a clip plays: a whole sound, or one still being decoded.
enum Sound {
    Whole(Arc<[f32]>),
    Growing {
        track: SoundTrack,
        /// The pieces seen so far, so the track is only locked for new ones.
        pieces: Vec<Arc<[f32]>>,
        finished: bool,
    },
}

impl Sound {
    /// Copies the samples from `at` on into `out` and returns how many
    /// there were. Fewer than asked for means the sound has ended, or the
    /// rest isn't decoded yet.
    fn read(&mut self, at: usize, out: &mut [f32]) -> usize {
        match self {
            Self::Whole(samples) => {
                let rest = samples.get(at..).unwrap_or_default();
                let count = rest.len().min(out.len());
                out[..count].copy_from_slice(&rest[..count]);
                count
            }
            Self::Growing {
                track,
                pieces,
                finished,
            } => {
                let mut count = 0;
                while count < out.len() {
                    let (piece, offset) = ((at + count) / TRACK_PIECE, (at + count) % TRACK_PIECE);
                    if piece >= pieces.len() && !*finished {
                        let track = track.track();
                        pieces.extend_from_slice(&track.pieces[pieces.len()..]);
                        *finished = track.finished;
                    }
                    let Some(rest) = pieces.get(piece).and_then(|piece| piece.get(offset..)) else {
                        break;
                    };
                    if rest.is_empty() {
                        break;
                    }
                    let taken = rest.len().min(out.len() - count);
                    out[count..count + taken].copy_from_slice(&rest[..taken]);
                    count += taken;
                }
                count
            }
        }
    }
}

/// A sound playing on the speakers; stops when dropped.
pub struct ClipPlayer {
    /// How far it has played, in 48 kHz samples.
    played: Arc<AtomicUsize>,
    /// The volume, as an `f32`'s bits.
    volume: Arc<AtomicU32>,
    /// How long the sound is, if that's known.
    total: usize,
    _stream: StreamThread,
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
        let total = samples.len();
        Self::play(Sound::Whole(samples), total, from, output, volume)
    }

    /// Plays a sound that's still being decoded, from sample `from`.
    /// Where it hasn't been decoded yet there's silence, and it waits.
    pub fn start_track(
        track: SoundTrack,
        from: usize,
        output: Option<String>,
        volume: f32,
    ) -> Result<Self, VoiceError> {
        let sound = Sound::Growing {
            track,
            pieces: Vec::new(),
            finished: false,
        };
        Self::play(sound, usize::MAX, from, output, volume)
    }

    fn play(
        sound: Sound,
        total: usize,
        from: usize,
        output: Option<String>,
        volume: f32,
    ) -> Result<Self, VoiceError> {
        let played = Arc::new(AtomicUsize::new(from));
        let volume = Arc::new(AtomicU32::new(volume.to_bits()));
        let stream = {
            let (played, volume) = (played.clone(), volume.clone());
            StreamThread::spawn("crabcord-clip", move || {
                open(sound, from, output.as_deref(), volume, played)
            })?
        };
        Ok(Self {
            played,
            volume,
            total,
            _stream: stream,
        })
    }

    /// The play position, in 48 kHz samples.
    pub fn position(&self) -> usize {
        self.played.load(Ordering::Relaxed).min(self.total)
    }

    pub fn finished(&self) -> bool {
        self.position() >= self.total
    }

    /// Changes the volume of what's playing.
    pub fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }
}

/// Opens an output stream playing `sound` from `from`.
fn open(
    sound: Sound,
    from: usize,
    output: Option<&str>,
    volume: Arc<AtomicU32>,
    played: Arc<AtomicUsize>,
) -> Result<cpal::Stream, VoiceError> {
    let device = find_device(false, output).ok_or(VoiceError::NoSpeaker)?;
    let config = device.default_output_config()?;
    let clip = Clip::new(sound, from, config.sample_rate());
    let stream = match config.sample_format() {
        SampleFormat::F32 => stream::<f32>(&device, &config, clip, volume, played),
        SampleFormat::I16 => stream::<i16>(&device, &config, clip, volume, played),
        SampleFormat::I32 => stream::<i32>(&device, &config, clip, volume, played),
        SampleFormat::U16 => stream::<u16>(&device, &config, clip, volume, played),
        SampleFormat::F64 => stream::<f64>(&device, &config, clip, volume, played),
        format => Err(VoiceError::SampleFormat {
            device: "speaker",
            format,
        }),
    }?;
    stream.play()?;
    Ok(stream)
}

/// How many 48 kHz samples a clip takes from its sound at a time.
const BLOCK: usize = 960;

/// A sound as the output callback reads it: a sample at a time, at the
/// device's rate.
struct Clip {
    sound: Sound,
    /// The next 48 kHz sample to take from the sound.
    next: usize,
    /// Converts to the device's rate, a block at a time.
    resampler: Resampler,
    /// 48 kHz samples per device sample.
    ratio: f64,
    block: [f32; BLOCK],
    /// The last block at the device's rate, and how much of it has played.
    ready: Vec<f32>,
    ready_played: usize,
}

impl Clip {
    fn new(sound: Sound, from: usize, device_rate: u32) -> Self {
        Self {
            sound,
            next: from,
            resampler: Resampler::new(SAMPLE_RATE, device_rate),
            ratio: f64::from(SAMPLE_RATE) / f64::from(device_rate),
            block: [0.0; BLOCK],
            ready: Vec::new(),
            ready_played: 0,
        }
    }

    /// The next sample to play. Silence once the sound has ended, and
    /// while what comes next isn't decoded yet.
    fn next_sample(&mut self) -> f32 {
        if self.ready_played == self.ready.len() {
            let count = self.sound.read(self.next, &mut self.block);
            self.next += count;
            self.ready.clear();
            self.ready_played = 0;
            self.resampler
                .process(&self.block[..count], &mut self.ready);
        }
        let Some(&sample) = self.ready.get(self.ready_played) else {
            return 0.0;
        };
        self.ready_played += 1;
        sample
    }

    /// How far it has played, in 48 kHz samples.
    fn position(&self) -> usize {
        let unplayed = (self.ready.len() - self.ready_played) as f64 * self.ratio;
        self.next.saturating_sub(unplayed as usize)
    }
}

fn stream<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut clip: Clip,
    volume: Arc<AtomicU32>,
    played: Arc<AtomicUsize>,
) -> Result<cpal::Stream, VoiceError>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels()).max(1);
    device
        .build_output_stream::<T, _, _>(
            crate::audio::short_buffers(config),
            move |data: &mut [T], _| {
                let volume = f32::from_bits(volume.load(Ordering::Relaxed));
                for frame in data.chunks_mut(channels) {
                    frame.fill(T::from_sample(clip.next_sample() * volume));
                }
                played.store(clip.position(), Ordering::Relaxed);
            },
            |err| tracing::warn!("clip stream error: {err}"),
            None,
        )
        .map_err(VoiceError::from)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Clip, SAMPLE_RATE, Sound, SoundTrack, TRACK_PIECE, decode, ogg_packets};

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
        let (packets, _) = ogg_packets(&bytes);
        assert_eq!(packets, vec![long, vec![1, 2, 3]]);
    }

    /// A WAV file of `seconds` of silence: 16-bit stereo at 44.1 kHz.
    fn wav(seconds: u32) -> Vec<u8> {
        let (rate, channels, bits) = (44_100u32, 2u16, 16u16);
        let data = rate * seconds * u32::from(channels) * u32::from(bits / 8);
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(channels) * u32::from(bits / 8)).to_le_bytes());
        out.extend((channels * bits / 8).to_le_bytes());
        out.extend(bits.to_le_bytes());
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        out.resize(out.len() + data as usize, 0);
        out
    }

    #[test]
    fn audio_files_decode_to_48_khz_mono() {
        let samples = super::decode_any(wav(2)).unwrap();
        assert!(samples.len().abs_diff(96_000) < 100);
    }

    #[test]
    fn a_whole_sound_plays_through_in_order() {
        let sound: Arc<[f32]> = (0..2_000).map(|i| i as f32).collect();
        let mut clip = Clip::new(Sound::Whole(sound), 500, SAMPLE_RATE);
        let played: Vec<f32> = (0..1_600).map(|_| clip.next_sample()).collect();
        let expected: Vec<f32> = (500..2_000).map(|i| i as f32).collect();
        assert_eq!(played[..1_500], expected);
        assert_eq!(played[1_500..], [0.0; 100]);
        assert_eq!(clip.position(), 2_000);
    }

    #[test]
    fn a_clip_waits_for_sound_still_being_decoded() {
        let track = SoundTrack::default();
        let sound = Sound::Growing {
            track: track.clone(),
            pieces: Vec::new(),
            finished: false,
        };
        let mut clip = Clip::new(sound, 0, SAMPLE_RATE);
        assert_eq!(clip.next_sample(), 0.0);
        assert_eq!(clip.position(), 0);

        let decoded: Vec<f32> = (1..=TRACK_PIECE + 10).map(|i| i as f32).collect();
        track.push(&decoded);
        track.finish();
        let played: Vec<f32> = (0..decoded.len()).map(|_| clip.next_sample()).collect();
        assert_eq!(played, decoded);
        assert_eq!(clip.next_sample(), 0.0);
    }

    #[test]
    fn a_clip_plays_at_the_devices_rate() {
        let sound: Arc<[f32]> = vec![0.5; 4_800].into();
        let mut clip = Clip::new(Sound::Whole(sound), 0, 96_000);
        let played = (0..20_000)
            .map(|_| clip.next_sample())
            .filter(|s| *s != 0.0)
            .count();
        assert!(played.abs_diff(9_600) <= 2, "{played}");
    }

    #[test]
    fn a_sound_track_counts_what_has_been_decoded() {
        let track = SoundTrack::default();
        track.push(&vec![0.0; TRACK_PIECE + 5]);
        assert_eq!(track.decoded(), (TRACK_PIECE + 5, false));
        track.finish();
        assert_eq!(track.decoded(), (TRACK_PIECE + 5, true));
    }
}

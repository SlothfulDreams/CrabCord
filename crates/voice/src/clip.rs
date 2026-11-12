//! Voice messages: Ogg Opus clips decoded and played on the speakers.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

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

/// A left and a right sample.
pub type Frame = [f32; 2];

/// How far ahead of where it's playing a [`SoundTrack`] is decoded.
const TRACK_AHEAD: usize = 5 * SAMPLE_RATE as usize;

/// How much of a [`SoundTrack`] is kept behind where it's playing, so it
/// can start again a moment back without being decoded again.
const TRACK_BEHIND: usize = SAMPLE_RATE as usize;

/// How long a [`SoundFeed`] with enough decoded sleeps before looking
/// again at what's wanted.
const FEED_POLL: std::time::Duration = std::time::Duration::from_millis(20);

/// A video's sound, in stereo at 48 kHz, decoded as it plays: only the
/// few seconds around where it's playing are kept. A [`SoundFeed`] fills
/// it. Cloning it shares the same sound.
#[derive(Clone, Default)]
pub struct SoundTrack(Arc<Mutex<Track>>);

#[derive(Default)]
struct Track {
    /// Where in the sound `frames` starts.
    start: usize,
    frames: VecDeque<Frame>,
    /// Where it's playing, or will from; decoding keeps ahead of this.
    playing: usize,
    /// Playing has moved away from what's decoded, and decoding has yet
    /// to start again from `start`.
    jumped: bool,
    /// The sound's end has been decoded.
    finished: bool,
    /// Whether there's any sound at all, once that's known.
    audible: Option<bool>,
}

impl Track {
    fn end(&self) -> usize {
        self.start + self.frames.len()
    }
}

fn locked(track: &Mutex<Track>) -> MutexGuard<'_, Track> {
    track.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SoundTrack {
    /// What decodes the sound into this track. It stops being asked for
    /// more once the track and its clones are dropped.
    pub fn feed(&self) -> SoundFeed {
        SoundFeed(Arc::downgrade(&self.0))
    }

    /// Whether there's any sound; None until the file has been opened.
    pub fn audible(&self) -> Option<bool> {
        locked(&self.0).audible
    }

    /// Whether the sound at `at` is decoded and ready to play.
    pub fn has(&self, at: usize) -> bool {
        let track = locked(&self.0);
        (track.start..track.end()).contains(&at)
    }

    /// Whether the sound from `at` on is decoded for `ahead` samples, or
    /// to its end.
    pub fn ready(&self, at: usize, ahead: usize) -> bool {
        let track = locked(&self.0);
        track.start <= at && (track.finished || track.end() >= at.saturating_add(ahead))
    }

    /// Has the sound ready to play from `to`. If that isn't among what's
    /// decoded, decoding starts again from there.
    pub fn seek(&self, to: usize) {
        let mut track = locked(&self.0);
        track.playing = to;
        if !(track.start..=track.end()).contains(&to) {
            track.start = to;
            track.frames.clear();
            track.jumped = true;
            track.finished = false;
        }
    }

    /// Copies the frames from `at` on into `out` and returns how many
    /// there were. Fewer than asked for means the rest isn't decoded yet,
    /// or the sound has ended.
    fn read(&self, at: usize, out: &mut [Frame]) -> usize {
        let mut track = locked(&self.0);
        track.playing = at;
        // Before what's decoded there is none: the sound starts later.
        let silent = track.start.saturating_sub(at).min(out.len());
        let (silence, out) = out.split_at_mut(silent);
        silence.fill([0.0; 2]);
        let from = (at + silent).saturating_sub(track.start);
        let ready = track.frames.range(from.min(track.frames.len())..);
        let mut count = silent;
        for (out, frame) in out.iter_mut().zip(ready) {
            *out = *frame;
            count += 1;
        }
        count
    }
}

/// What a [`SoundFeed`] is to decode next.
#[derive(Debug, PartialEq, Eq)]
pub enum Wanted {
    /// The sound from this sample on: playing has moved there.
    From(usize),
    /// What follows the last it pushed.
    More,
}

/// The decoding side of a [`SoundTrack`].
pub struct SoundFeed(Weak<Mutex<Track>>);

impl SoundFeed {
    /// Says whether the file has any sound, once it has been opened.
    pub fn set_audible(&self, audible: bool) {
        if let Some(track) = self.0.upgrade() {
            locked(&track).audible = Some(audible);
        }
    }

    /// What to decode next. This waits while enough is decoded ahead of
    /// where the sound is playing, and after its end until playing moves
    /// back. None once nobody holds the track any more.
    pub fn wanted(&self) -> Option<Wanted> {
        loop {
            {
                let track = self.0.upgrade()?;
                let mut track = locked(&track);
                if std::mem::take(&mut track.jumped) {
                    return Some(Wanted::From(track.start));
                }
                let ahead = track.end().saturating_sub(track.playing);
                if !track.finished && ahead < TRACK_AHEAD {
                    return Some(Wanted::More);
                }
            }
            std::thread::sleep(FEED_POLL);
        }
    }

    /// Adds the frames decoded next, which start at `position` in the
    /// sound. After [`Wanted::From`], and at the very start, that's where
    /// they're put; the rest follow on from the ones before.
    pub fn push(&self, position: usize, mut frames: &[Frame]) {
        let Some(track) = self.0.upgrade() else {
            return;
        };
        let mut track = locked(&track);
        // Playing has moved since these were decoded.
        if track.jumped {
            return;
        }
        if track.frames.is_empty() {
            // Decoding starts a little before where it was asked to.
            let early = track.start.saturating_sub(position).min(frames.len());
            frames = &frames[early..];
            if frames.is_empty() {
                return;
            }
            track.start = track.start.max(position);
        }
        track.frames.extend(frames);
        let behind = track
            .playing
            .saturating_sub(TRACK_BEHIND)
            .saturating_sub(track.start)
            .min(track.frames.len());
        track.frames.drain(..behind);
        track.start += behind;
    }

    /// The sound's end has been decoded.
    pub fn finish(&self) {
        if let Some(track) = self.0.upgrade() {
            let mut track = locked(&track);
            track.finished = !track.jumped;
        }
    }
}

/// What a clip plays: a whole sound in mono, or a video's as it's
/// decoded.
enum Sound {
    Whole(Arc<[f32]>),
    Track(SoundTrack),
}

impl Sound {
    /// Copies the frames from `at` on into `out` and returns how many
    /// there were. Fewer than asked for means the sound has ended, or the
    /// rest isn't decoded yet.
    fn read(&self, at: usize, out: &mut [Frame]) -> usize {
        match self {
            Self::Whole(samples) => {
                let rest = samples.get(at..).unwrap_or_default();
                let count = rest.len().min(out.len());
                for (out, sample) in out.iter_mut().zip(rest) {
                    *out = [*sample; 2];
                }
                count
            }
            Self::Track(track) => track.read(at, out),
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

    /// Plays a video's sound from sample `from`. Where it isn't decoded
    /// yet there's silence, and it waits.
    pub fn start_track(
        track: SoundTrack,
        from: usize,
        output: Option<String>,
        volume: f32,
    ) -> Result<Self, VoiceError> {
        track.seek(from);
        Self::play(Sound::Track(track), usize::MAX, from, output, volume)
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

impl Drop for ClipPlayer {
    /// The speakers close in their own time; until they have, they're
    /// given silence.
    fn drop(&mut self) {
        self.set_volume(0.0);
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

/// How many 48 kHz frames a clip takes from its sound at a time.
const BLOCK: usize = 960;

/// A sound as the output callback reads it: a frame at a time, at the
/// device's rate.
struct Clip {
    sound: Sound,
    /// The next 48 kHz frame to take from the sound.
    next: usize,
    /// Convert each side to the device's rate, a block at a time.
    resamplers: [Resampler; 2],
    /// 48 kHz samples per device sample.
    ratio: f64,
    block: [Frame; BLOCK],
    /// One side of `block`, for its resampler.
    side: [f32; BLOCK],
    /// Each side of the last block at the device's rate, and how much of
    /// it has played.
    ready: [Vec<f32>; 2],
    ready_played: usize,
}

impl Clip {
    fn new(sound: Sound, from: usize, device_rate: u32) -> Self {
        Self {
            sound,
            next: from,
            resamplers: [(); 2].map(|()| Resampler::new(SAMPLE_RATE, device_rate)),
            ratio: f64::from(SAMPLE_RATE) / f64::from(device_rate),
            block: [[0.0; 2]; BLOCK],
            side: [0.0; BLOCK],
            ready: [Vec::new(), Vec::new()],
            ready_played: 0,
        }
    }

    /// The next frame to play. Silence once the sound has ended, and
    /// while what comes next isn't decoded yet.
    fn next_frame(&mut self) -> Frame {
        if self.ready_played == self.ready[0].len() {
            let count = self.sound.read(self.next, &mut self.block);
            self.next += count;
            self.ready_played = 0;
            let sides = self.ready.iter_mut().zip(&mut self.resamplers);
            for (channel, (ready, resampler)) in sides.enumerate() {
                for (sample, frame) in self.side.iter_mut().zip(&self.block[..count]) {
                    *sample = frame[channel];
                }
                ready.clear();
                resampler.process(&self.side[..count], ready);
            }
        }
        let [left, right] = &self.ready;
        let (Some(&left), Some(&right)) =
            (left.get(self.ready_played), right.get(self.ready_played))
        else {
            return [0.0; 2];
        };
        self.ready_played += 1;
        [left, right]
    }

    /// How far it has played, in 48 kHz samples.
    fn position(&self) -> usize {
        let unplayed = (self.ready[0].len() - self.ready_played) as f64 * self.ratio;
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
                    let [left, right] = clip.next_frame().map(|sample| sample * volume);
                    match frame {
                        // One speaker gets both sides.
                        [only] => *only = T::from_sample((left + right) / 2.0),
                        // Speakers past the front pair stay silent.
                        [first, second, rest @ ..] => {
                            *first = T::from_sample(left);
                            *second = T::from_sample(right);
                            rest.fill(T::EQUILIBRIUM);
                        }
                        [] => {}
                    }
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

    use super::{
        Clip, FEED_POLL, Frame, SAMPLE_RATE, Sound, SoundTrack, TRACK_AHEAD, TRACK_BEHIND, Wanted,
        decode, ogg_packets,
    };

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

    /// The left side of the next `count` frames a clip plays.
    fn play(clip: &mut Clip, count: usize) -> Vec<f32> {
        (0..count).map(|_| clip.next_frame()[0]).collect()
    }

    /// Frames counting up from `from`, the right side the left's negative.
    fn counting(from: usize, count: usize) -> Vec<Frame> {
        (from..from + count)
            .map(|i| [i as f32, -(i as f32)])
            .collect()
    }

    #[test]
    fn a_whole_sound_plays_through_in_order() {
        let sound: Arc<[f32]> = (0..2_000).map(|i| i as f32).collect();
        let mut clip = Clip::new(Sound::Whole(sound), 500, SAMPLE_RATE);
        let played = play(&mut clip, 1_600);
        let expected: Vec<f32> = (500..2_000).map(|i| i as f32).collect();
        assert_eq!(played[..1_500], expected);
        assert_eq!(played[1_500..], [0.0; 100]);
        assert_eq!(clip.position(), 2_000);
    }

    #[test]
    fn a_mono_sound_plays_on_both_sides() {
        let sound: Arc<[f32]> = vec![0.25; 10].into();
        let mut clip = Clip::new(Sound::Whole(sound), 0, SAMPLE_RATE);
        assert_eq!(clip.next_frame(), [0.25, 0.25]);
    }

    #[test]
    fn a_clip_plays_at_the_devices_rate() {
        let sound: Arc<[f32]> = vec![0.5; 4_800].into();
        let mut clip = Clip::new(Sound::Whole(sound), 0, 96_000);
        let played = play(&mut clip, 20_000)
            .into_iter()
            .filter(|s| *s != 0.0)
            .count();
        assert!(played.abs_diff(9_600) <= 2, "{played}");
    }

    #[test]
    fn a_clip_waits_for_sound_still_being_decoded() {
        let track = SoundTrack::default();
        let feed = track.feed();
        let mut clip = Clip::new(Sound::Track(track), 0, SAMPLE_RATE);
        assert_eq!(clip.next_frame(), [0.0; 2]);
        assert_eq!(clip.position(), 0);

        feed.push(0, &counting(1, 2_000));
        let played: Vec<Frame> = (0..2_000).map(|_| clip.next_frame()).collect();
        assert_eq!(played, counting(1, 2_000), "each side on its own");
        assert_eq!(clip.next_frame(), [0.0; 2]);
        assert_eq!(clip.position(), 2_000);
    }

    #[test]
    fn a_track_is_decoded_only_a_little_ahead_of_where_it_plays() {
        let track = SoundTrack::default();
        let feed = track.feed();
        assert_eq!(feed.wanted(), Some(Wanted::More));
        feed.push(0, &counting(0, TRACK_AHEAD));
        // Enough for now: this would wait until more of it has played.
        let waiting = std::thread::spawn(move || feed.wanted());
        std::thread::sleep(FEED_POLL * 3);
        assert!(!waiting.is_finished());

        let mut out = [[0.0; 2]; 16];
        assert_eq!(track.read(4_000, &mut out), 16);
        assert_eq!(out[0], [4_000.0, -4_000.0]);
        assert_eq!(waiting.join().unwrap(), Some(Wanted::More));
    }

    #[test]
    fn a_track_forgets_what_has_played() {
        let track = SoundTrack::default();
        let feed = track.feed();
        feed.push(0, &counting(0, 3 * TRACK_BEHIND));
        track.read(2 * TRACK_BEHIND + 7, &mut [[0.0; 2]; 1]);
        feed.push(3 * TRACK_BEHIND, &counting(0, 1));
        assert!(!track.has(TRACK_BEHIND));
        assert!(track.has(TRACK_BEHIND + 7));
        assert!(track.has(3 * TRACK_BEHIND));
        assert!(!track.has(3 * TRACK_BEHIND + 1));
    }

    #[test]
    fn a_jump_has_the_sound_decoded_from_there() {
        let track = SoundTrack::default();
        let feed = track.feed();
        feed.push(0, &counting(0, 1_000));
        // A jump within what's decoded changes nothing.
        track.seek(500);
        assert_eq!(feed.wanted(), Some(Wanted::More));

        track.seek(90_000);
        assert!(!track.has(500));
        // What was on its way from the old place is dropped.
        feed.push(1_000, &counting(1_000, 10));
        assert!(!track.has(90_000));
        assert_eq!(feed.wanted(), Some(Wanted::From(90_000)));
        // Decoding starts a little before; only what was asked for is kept.
        feed.push(89_990, &counting(89_990, 20));
        let mut out = [[0.0; 2]; 2];
        assert_eq!(track.read(90_000, &mut out), 2);
        assert_eq!(out, [[90_000.0, -90_000.0], [90_001.0, -90_001.0]]);
    }

    #[test]
    fn a_track_is_ready_once_enough_ahead_is_decoded() {
        let track = SoundTrack::default();
        let feed = track.feed();
        feed.push(0, &counting(0, 100));
        assert!(track.ready(10, 90));
        assert!(!track.ready(10, 91));
        feed.finish();
        assert!(track.ready(10, 1_000), "it ends sooner");
        track.seek(5_000);
        assert!(!track.ready(5_000, 1), "decoding starts again there");
    }

    #[test]
    fn sound_that_starts_late_is_silent_until_then() {
        let track = SoundTrack::default();
        let feed = track.feed();
        feed.push(4, &counting(4, 4));
        let mut out = [[9.0; 2]; 6];
        assert_eq!(track.read(2, &mut out), 6);
        assert_eq!(out[..2], [[0.0; 2]; 2]);
        assert_eq!(out[2..], counting(4, 4));
    }

    #[test]
    fn a_finished_track_is_decoded_again_after_a_jump_back() {
        let track = SoundTrack::default();
        let feed = track.feed();
        feed.push(0, &counting(0, 3 * TRACK_BEHIND));
        track.read(3 * TRACK_BEHIND, &mut [[0.0; 2]; 1]);
        feed.push(3 * TRACK_BEHIND, &counting(0, 1));
        feed.finish();
        let waiting = std::thread::spawn(move || feed.wanted());
        std::thread::sleep(FEED_POLL * 3);
        assert!(!waiting.is_finished(), "there's no more to decode");
        // Further back than is kept.
        track.seek(0);
        assert_eq!(waiting.join().unwrap(), Some(Wanted::From(0)));
    }

    #[test]
    fn a_feed_stops_once_its_track_is_dropped() {
        let track = SoundTrack::default();
        let feed = track.feed();
        feed.finish();
        let waiting = std::thread::spawn(move || feed.wanted());
        drop(track);
        assert_eq!(waiting.join().unwrap(), None);
    }
}

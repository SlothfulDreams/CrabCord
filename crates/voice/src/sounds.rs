//! CrabCord's interface sounds, made from short tones rather than
//! recordings, so nothing needs bundling.

use crate::audio::SAMPLE_RATE;

/// How loud the sounds are, before the output volume.
const LEVEL: f32 = 0.22;
/// Fade in and out over this long, in seconds, so notes don't click.
const ATTACK: f32 = 0.004;
const RELEASE: f32 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sound {
    /// A message that raised a notification.
    Message,
    /// Someone joined your call, or you joined one.
    Join,
    /// Someone left your call.
    Leave,
    /// You left a call.
    Disconnect,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
    /// An incoming call; one ring, played over and over.
    Ring,
}

/// The notes of a sound: (frequency in Hz, length in seconds).
fn notes(sound: Sound) -> &'static [(f32, f32)] {
    match sound {
        Sound::Message => &[(1046.5, 0.07), (1318.5, 0.11)],
        Sound::Join => &[(659.3, 0.09), (880.0, 0.13)],
        Sound::Leave => &[(880.0, 0.09), (659.3, 0.13)],
        Sound::Disconnect => &[(659.3, 0.08), (523.3, 0.08), (392.0, 0.14)],
        Sound::Mute => &[(523.3, 0.07), (392.0, 0.1)],
        Sound::Unmute => &[(392.0, 0.07), (523.3, 0.1)],
        Sound::Deafen => &[(440.0, 0.07), (329.6, 0.1)],
        Sound::Undeafen => &[(329.6, 0.07), (440.0, 0.1)],
        Sound::Ring => &[
            (784.0, 0.08),
            (987.8, 0.08),
            (784.0, 0.08),
            (987.8, 0.08),
            (0.0, 1.2),
        ],
    }
}

/// The sound as mono samples at 48 kHz.
pub fn samples(sound: Sound) -> Vec<f32> {
    let rate = SAMPLE_RATE as f32;
    let mut out = Vec::new();
    for &(frequency, length) in notes(sound) {
        let count = (length * rate) as usize;
        if frequency == 0.0 {
            out.resize(out.len() + count, 0.0);
            continue;
        }
        for i in 0..count {
            let t = i as f32 / rate;
            let envelope = (t / ATTACK).min(1.0) * ((length - t) / RELEASE).clamp(0.0, 1.0);
            let phase = std::f32::consts::TAU * frequency * t;
            // A little of the octave above softens the pure tone.
            let wave = phase.sin() + 0.2 * (2.0 * phase).sin();
            out.push(wave * envelope * LEVEL / 1.2);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_short_quiet_and_start_and_end_silent() {
        let message = samples(Sound::Message);
        let peak = message.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert_eq!(
            (
                message.len(),
                peak <= LEVEL,
                message[0],
                message.last().copied().unwrap_or(1.0).abs() < 0.01
            ),
            (8_640, true, 0.0, true)
        );
    }
}

//! Cleaning up the microphone before it's sent: echo cancellation, noise
//! suppression and automatic gain control, by WebRTC's audio processing
//! (Sonora's pure Rust port), the same family Discord's clients use.

use sonora::config::{EchoCanceller, GainController2, NoiseSuppression};
use sonora::{AudioProcessing, Config, StreamConfig};

use crate::audio::SAMPLE_RATE;

/// WebRTC processes 10 ms at a time.
const CHUNK: usize = SAMPLE_RATE as usize / 100;

/// Which stages are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stages {
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub automatic_gain: bool,
}

impl Stages {
    fn any(self) -> bool {
        self.echo_cancellation || self.noise_suppression || self.automatic_gain
    }

    fn config(self) -> Config {
        Config {
            echo_canceller: self.echo_cancellation.then(EchoCanceller::default),
            noise_suppression: self.noise_suppression.then(NoiseSuppression::default),
            gain_controller2: self.automatic_gain.then(GainController2::default),
            ..Default::default()
        }
    }
}

/// Processes mono 48 kHz capture, with what's being played as the echo
/// reference.
pub struct Processor {
    apm: AudioProcessing,
    stages: Stages,
    /// Played audio waiting for a full chunk.
    render_pending: Vec<f32>,
    out: Vec<f32>,
}

impl std::fmt::Debug for Processor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Processor")
            .field("stages", &self.stages)
            .finish()
    }
}

impl Default for Processor {
    fn default() -> Self {
        let stream = StreamConfig::new(SAMPLE_RATE, 1);
        Self {
            apm: AudioProcessing::builder()
                .config(Stages::default().config())
                .capture_config(stream)
                .render_config(stream)
                .build(),
            stages: Stages::default(),
            render_pending: Vec::with_capacity(CHUNK),
            out: vec![0.0; CHUNK],
        }
    }
}

impl Processor {
    /// Turns stages on or off; only reconfigures when they change.
    pub fn set_stages(&mut self, stages: Stages) {
        if stages != self.stages {
            self.stages = stages;
            self.apm.apply_config(stages.config());
        }
    }

    /// Cleans up `frame` in place; its length must be a multiple of 10 ms.
    pub fn capture(&mut self, frame: &mut [f32]) {
        if !self.stages.any() {
            return;
        }
        for chunk in frame.as_chunks_mut::<CHUNK>().0 {
            match self.apm.process_capture_f32(&[chunk], &mut [&mut self.out]) {
                Ok(()) => chunk.copy_from_slice(&self.out),
                // The chunk is sent as it was recorded.
                Err(err) => tracing::trace!("microphone cleanup skipped: {err:?}"),
            }
        }
    }

    /// Notes audio about to be played (mono, 48 kHz), for echo cancellation.
    pub fn render(&mut self, mono: &[f32]) {
        if !self.stages.echo_cancellation {
            self.render_pending.clear();
            return;
        }
        self.render_pending.extend_from_slice(mono);
        let whole = self.render_pending.len() / CHUNK * CHUNK;
        for chunk in self.render_pending[..whole].as_chunks::<CHUNK>().0 {
            // The render side's output is unused; it only informs capture.
            if let Err(err) = self.apm.process_render_f32(&[chunk], &mut [&mut self.out]) {
                tracing::trace!("echo reference skipped: {err:?}");
            }
        }
        self.render_pending.drain(..whole);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize) -> Vec<f32> {
        // A fixed pseudo-random hiss, the same every run.
        let mut seed = 0x2545_f491_u32;
        (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as f32 / u32::MAX as f32 - 0.5) * 0.05
            })
            .collect()
    }

    fn energy(samples: &[f32]) -> f32 {
        samples.iter().map(|s| s * s).sum()
    }

    #[test]
    fn noise_suppression_quiets_steady_hiss() {
        let mut processor = Processor::default();
        processor.set_stages(Stages {
            noise_suppression: true,
            ..Default::default()
        });
        let mut last = Vec::new();
        // A couple of seconds for the suppressor to learn the noise.
        for _ in 0..200 {
            let mut frame = noise(960);
            let before = energy(&frame);
            processor.capture(&mut frame);
            last.push(energy(&frame) / before);
        }
        let settled = last[150..].iter().sum::<f32>() / 50.0;
        assert!(settled < 0.5, "kept {settled} of the noise");
    }
}

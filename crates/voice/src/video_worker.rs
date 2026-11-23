//! Video encoding and decoding on threads of their own. The connection's
//! loop also carries audio every 20 ms, and a 720p frame takes OpenH264
//! around 20 ms to encode and a few to decode.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use tokio::sync::mpsc;

use crate::video::{self, BgraFrame, VideoDecoder, VideoEncoder, VideoFrame};
use crate::{VoiceError, VoiceEvent};

/// Frames between keyframes, so viewers who join late can start decoding.
const KEYFRAME_INTERVAL: u64 = 60;

/// Encoded frames waiting for the connection to send them. Two frames of
/// slack; past that the encoder waits and capture drops frames.
const ENCODED_QUEUE: usize = 2;

/// Video waiting to be decoded. A full queue means decoding has fallen
/// behind, and frames are dropped rather than shown ever later.
const DECODE_QUEUE: usize = 64;

/// One simulcast layer's switches, flipped by the connection for the
/// encoder thread.
#[derive(Debug, Default)]
pub struct LayerControl {
    /// Off while no viewer wants the layer.
    pub wanted: AtomicBool,
    /// Set to start the layer's next frame on a keyframe.
    pub keyframe: AtomicBool,
}

/// A layer's encoder, and how much it shrinks frames first.
pub struct LayerEncoder {
    pub encoder: VideoEncoder,
    pub scale: u32,
}

/// One captured frame, encoded.
pub struct Encoded {
    /// The frame as captured, for the local preview.
    pub preview: BgraFrame,
    /// Each wanted layer's access unit, by layer index.
    pub units: Vec<(usize, Vec<u8>)>,
    /// When it was encoded, on the 90 kHz video clock from `started`.
    pub timestamp: u32,
}

/// Encodes frames from `captured` for each wanted layer on a new thread,
/// which ends when the capture does or the receiver is dropped.
pub fn encode(
    mut captured: mpsc::Receiver<VideoFrame>,
    mut layers: Vec<LayerEncoder>,
    controls: Arc<[LayerControl]>,
    started: Instant,
) -> Result<mpsc::Receiver<Encoded>, VoiceError> {
    let (encoded, receiver) = mpsc::channel(ENCODED_QUEUE);
    std::thread::Builder::new()
        .name("crabcord-encode".into())
        .spawn(move || {
            let mut count = 0u64;
            while let Some(frame) = captured.blocking_recv() {
                let periodic = count.is_multiple_of(KEYFRAME_INTERVAL);
                count += 1;
                let mut units = Vec::new();
                for (index, (layer, control)) in layers.iter_mut().zip(controls.iter()).enumerate()
                {
                    if !control.wanted.load(Ordering::Relaxed) {
                        continue;
                    }
                    if control.keyframe.swap(false, Ordering::Relaxed) || periodic {
                        layer.encoder.request_keyframe();
                    }
                    let shrunk;
                    let input = if layer.scale > 1 {
                        shrunk = video::shrink(&frame, layer.scale);
                        &shrunk
                    } else {
                        &frame
                    };
                    match layer.encoder.encode(input) {
                        Ok(unit) if !unit.is_empty() => units.push((index, unit)),
                        Ok(_) => {}
                        Err(err) => tracing::debug!("video encoding failed: {err}"),
                    }
                }
                let timestamp =
                    (started.elapsed().as_secs_f64() * f64::from(video::CLOCK_RATE)) as u32;
                let done = Encoded {
                    preview: frame.into(),
                    units,
                    timestamp,
                };
                if encoded.blocking_send(done).is_err() {
                    break;
                }
            }
        })
        .map_err(VoiceError::Thread)?;
    Ok(receiver)
}

enum DecodeJob {
    Frame {
        ssrc: u32,
        user: u64,
        unit: Vec<u8>,
    },
    /// A user's video stopped: drop their decoders, then say so. Going
    /// through the queue keeps their last frames from arriving after.
    Forget {
        user: u64,
        ssrcs: Vec<u32>,
    },
}

/// Decodes remote video on a thread of its own, sending each frame as a
/// [`VoiceEvent::VideoFrame`]. The thread ends when this is dropped.
pub struct Decoder {
    jobs: std::sync::mpsc::Sender<DecodeJob>,
    /// Frames queued and not yet decoded.
    queued: Arc<AtomicUsize>,
}

impl Decoder {
    pub fn start(events: mpsc::UnboundedSender<VoiceEvent>) -> Result<Self, VoiceError> {
        let (jobs, queue) = std::sync::mpsc::channel();
        let queued = Arc::new(AtomicUsize::new(0));
        let pending = queued.clone();
        std::thread::Builder::new()
            .name("crabcord-decode".into())
            .spawn(move || {
                let mut decoders: HashMap<u32, VideoDecoder> = HashMap::new();
                for job in queue {
                    match job {
                        DecodeJob::Frame { ssrc, user, unit } => {
                            pending.fetch_sub(1, Ordering::Relaxed);
                            let decoder = match decoders.entry(ssrc) {
                                Entry::Occupied(entry) => entry.into_mut(),
                                Entry::Vacant(entry) => match VideoDecoder::new() {
                                    Ok(decoder) => entry.insert(decoder),
                                    Err(err) => {
                                        tracing::debug!(
                                            ssrc,
                                            "video decoder failed to open: {err}"
                                        );
                                        continue;
                                    }
                                },
                            };
                            if let Some(frame) = decoder.decode(&unit) {
                                let frame = frame.into();
                                let _ = events.send(VoiceEvent::VideoFrame {
                                    user_id: user,
                                    frame,
                                });
                            }
                        }
                        DecodeJob::Forget { user, ssrcs } => {
                            for ssrc in ssrcs {
                                decoders.remove(&ssrc);
                            }
                            let _ = events.send(VoiceEvent::VideoEnded(user));
                        }
                    }
                }
            })
            .map_err(VoiceError::Thread)?;
        Ok(Self { jobs, queued })
    }

    /// Queues an access unit from `user`'s stream `ssrc`.
    pub fn decode(&self, ssrc: u32, user: u64, unit: Vec<u8>) {
        if self.queued.load(Ordering::Relaxed) >= DECODE_QUEUE {
            tracing::debug!(ssrc, "video decoding fell behind; dropped a frame");
            return;
        }
        self.queued.fetch_add(1, Ordering::Relaxed);
        let _ = self.jobs.send(DecodeJob::Frame { ssrc, user, unit });
    }

    /// Ends `user`'s video once the frames queued before have been shown.
    pub fn forget(&self, user: u64, ssrcs: Vec<u32>) {
        let _ = self.jobs.send(DecodeJob::Forget { user, ssrcs });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> VideoFrame {
        VideoFrame {
            width: 64,
            height: 64,
            rgba: vec![128; 64 * 64 * 4],
        }
    }

    fn layer(scale: u32) -> LayerEncoder {
        LayerEncoder {
            encoder: VideoEncoder::new(500_000, 30.0).unwrap(),
            scale,
        }
    }

    #[test]
    fn only_wanted_layers_are_encoded() {
        let (frames, captured) = mpsc::channel(2);
        let controls: Arc<[LayerControl]> = vec![
            LayerControl {
                wanted: true.into(),
                keyframe: false.into(),
            },
            LayerControl::default(),
        ]
        .into();
        let mut encoded =
            encode(captured, vec![layer(1), layer(2)], controls, Instant::now()).unwrap();
        frames.blocking_send(frame()).unwrap();
        let done = encoded.blocking_recv().unwrap();
        let layers: Vec<usize> = done.units.iter().map(|(index, _)| *index).collect();
        assert_eq!(layers, [0]);
    }

    #[test]
    fn video_ends_after_its_last_frame() {
        let mut encoder = VideoEncoder::new(500_000, 30.0).unwrap();
        let unit = encoder.encode(&frame()).unwrap();
        let (events, mut received) = mpsc::unbounded_channel();
        let decoder = Decoder::start(events).unwrap();
        decoder.decode(5, 7, unit);
        decoder.forget(7, vec![5]);
        let order: Vec<&str> = [received.blocking_recv(), received.blocking_recv()]
            .iter()
            .map(|event| match event {
                Some(VoiceEvent::VideoFrame { user_id: 7, .. }) => "frame",
                Some(VoiceEvent::VideoEnded(7)) => "ended",
                _ => "other",
            })
            .collect();
        assert_eq!(order, ["frame", "ended"]);
    }
}

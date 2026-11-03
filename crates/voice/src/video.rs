//! H.264 video: RTP packetization (RFC 6184) and encode/decode through
//! OpenH264.
//!
//! An encoded frame ("access unit") is a sequence of NAL units. Small NALs
//! travel in one RTP packet each; large ones are split into FU-A fragments.
//! The last packet of a frame carries the RTP marker bit.

use std::collections::BTreeMap;

use openh264::decoder::Decoder;
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate};
use openh264::formats::{RgbaSliceU8, YUVBuffer, YUVSource};

use crate::VoiceError;

pub const H264_PAYLOAD_TYPE: u8 = 103;
pub const H264_RTX_PAYLOAD_TYPE: u8 = 104;
/// RTP clock rate for video.
pub const CLOCK_RATE: u32 = 90_000;
/// Keep packets comfortably under a typical 1500-byte MTU after headers.
const MAX_PAYLOAD: usize = 1100;

const NAL_FU_A: u8 = 28;
const NAL_STAP_A: u8 = 24;

/// Splits an Annex-B byte stream (`00 00 01` / `00 00 00 01` start codes)
/// into NAL units.
pub fn split_annex_b(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i] == 0 && stream[i + 1] == 0 && stream[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &start)| {
            let mut end = starts.get(n + 1).map_or(stream.len(), |next| next - 3);
            // A 4-byte start code leaves a trailing zero on the previous NAL.
            while end > start && stream[end - 1] == 0 && starts.get(n + 1).is_some() {
                end -= 1;
            }
            &stream[start..end]
        })
        .filter(|nal| !nal.is_empty())
        .collect()
}

/// RTP payloads for one frame, in order. The caller sets the marker bit on
/// the last one.
pub fn packetize(access_unit: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    for nal in split_annex_b(access_unit) {
        if nal.len() <= MAX_PAYLOAD {
            packets.push(nal.to_vec());
            continue;
        }
        let header = nal[0];
        let indicator = (header & 0xE0) | NAL_FU_A;
        let kind = header & 0x1F;
        let body = &nal[1..];
        let chunks: Vec<&[u8]> = body.chunks(MAX_PAYLOAD - 2).collect();
        for (index, chunk) in chunks.iter().enumerate() {
            let mut fu_header = kind;
            if index == 0 {
                fu_header |= 0x80;
            }
            if index == chunks.len() - 1 {
                fu_header |= 0x40;
            }
            let mut packet = Vec::with_capacity(chunk.len() + 2);
            packet.push(indicator);
            packet.push(fu_header);
            packet.extend_from_slice(chunk);
            packets.push(packet);
        }
    }
    packets
}

/// Reassembles RTP payloads into Annex-B frames.
#[derive(Default)]
pub struct Depacketizer {
    /// Payloads of the frame being assembled, by RTP sequence number.
    pending: BTreeMap<u16, Vec<u8>>,
    timestamp: Option<u32>,
}

impl Depacketizer {
    /// Adds a packet; returns a complete frame when `marker` closes one.
    pub fn push(
        &mut self,
        sequence: u16,
        timestamp: u32,
        marker: bool,
        payload: &[u8],
    ) -> Option<Vec<u8>> {
        if self.timestamp != Some(timestamp) {
            // A new frame started; anything incomplete is lost.
            self.pending.clear();
            self.timestamp = Some(timestamp);
        }
        self.pending.insert(sequence, payload.to_vec());
        if !marker {
            return None;
        }
        let packets = std::mem::take(&mut self.pending);
        self.timestamp = None;
        // Order by distance back from the marker, which ends the frame, so a
        // frame spanning the sequence rollover (65535, 0, ...) stays in order.
        let mut packets: Vec<_> = packets.into_iter().collect();
        packets.sort_by_key(|(seq, _)| seq.wrapping_sub(sequence) as i16);
        Self::assemble(packets.into_iter().map(|(_, packet)| packet))
    }

    fn assemble(packets: impl Iterator<Item = Vec<u8>>) -> Option<Vec<u8>> {
        let mut frame = Vec::new();
        let mut fragment: Option<Vec<u8>> = None;
        for packet in packets {
            let Some(&first) = packet.first() else {
                continue;
            };
            match first & 0x1F {
                NAL_FU_A if packet.len() > 2 => {
                    let fu = packet[1];
                    if fu & 0x80 != 0 {
                        fragment = Some(vec![(first & 0xE0) | (fu & 0x1F)]);
                    }
                    let current = fragment.as_mut()?;
                    current.extend_from_slice(&packet[2..]);
                    if fu & 0x40 != 0 {
                        frame.extend_from_slice(&[0, 0, 0, 1]);
                        frame.extend_from_slice(&fragment.take()?);
                    }
                }
                NAL_STAP_A => {
                    let mut rest = &packet[1..];
                    while rest.len() > 2 {
                        let size = u16::from_be_bytes([rest[0], rest[1]]) as usize;
                        if rest.len() < 2 + size {
                            break;
                        }
                        frame.extend_from_slice(&[0, 0, 0, 1]);
                        frame.extend_from_slice(&rest[2..2 + size]);
                        rest = &rest[2 + size..];
                    }
                }
                _ => {
                    frame.extend_from_slice(&[0, 0, 0, 1]);
                    frame.extend_from_slice(&packet);
                }
            }
        }
        (!frame.is_empty()).then_some(frame)
    }
}

/// A decoded frame in RGBA.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VideoFrame({}x{})", self.width, self.height)
    }
}

/// A frame in BGRA, the byte order GPUI draws, ready to show.
#[derive(Clone, PartialEq, Eq)]
pub struct BgraFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl From<VideoFrame> for BgraFrame {
    /// Swaps red and blue in place.
    fn from(frame: VideoFrame) -> Self {
        let mut bgra = frame.rgba;
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Self {
            width: frame.width,
            height: frame.height,
            bgra,
        }
    }
}

impl std::fmt::Debug for BgraFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BgraFrame({}x{})", self.width, self.height)
    }
}

/// Encodes on the GPU when it can, and with OpenH264 otherwise.
pub struct VideoEncoder {
    encoder: Encoder,
    #[cfg(feature = "hardware-encoding")]
    hardware: Hardware,
}

/// The GPU encoder, opened at the first frame's size and reopened when the
/// size changes.
#[cfg(feature = "hardware-encoding")]
struct Hardware {
    encoder: Option<crate::hardware::HardwareEncoder>,
    /// Set once no hardware encoder works, so it isn't retried each frame.
    unavailable: bool,
    bitrate: u32,
    fps: u32,
}

impl VideoEncoder {
    pub fn new(bitrate_bps: u32, fps: f32) -> Result<Self, VoiceError> {
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(fps));
        let encoder = Encoder::with_api_config(openh264::OpenH264API::from_source(), config)?;
        Ok(Self {
            encoder,
            #[cfg(feature = "hardware-encoding")]
            hardware: Hardware {
                encoder: None,
                unavailable: false,
                bitrate: bitrate_bps,
                fps: fps as u32,
            },
        })
    }

    pub fn request_keyframe(&mut self) {
        self.encoder.force_intra_frame();
        #[cfg(feature = "hardware-encoding")]
        if let Some(encoder) = &mut self.hardware.encoder {
            encoder.request_keyframe();
        }
    }

    /// Encodes on the GPU, or None to fall back to OpenH264.
    #[cfg(feature = "hardware-encoding")]
    fn encode_on_gpu(&mut self, rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
        let hardware = &mut self.hardware;
        if hardware.unavailable {
            return None;
        }
        if hardware
            .encoder
            .as_ref()
            .is_none_or(|e| e.size() != (width, height))
        {
            hardware.encoder = crate::hardware::HardwareEncoder::open(
                width,
                height,
                hardware.bitrate,
                hardware.fps,
            );
            hardware.unavailable = hardware.encoder.is_none();
        }
        let encoder = hardware.encoder.as_mut()?;
        match encoder.encode(rgba) {
            Ok(encoded) => Some(encoded),
            Err(err) => {
                tracing::warn!(encoder = encoder.name(), %err, "hardware encoding failed");
                hardware.encoder = None;
                hardware.unavailable = true;
                // OpenH264 picks up mid-stream, so it starts on a keyframe.
                self.encoder.force_intra_frame();
                None
            }
        }
    }

    /// Encodes an RGBA frame. Dimensions are rounded down to even numbers.
    pub fn encode(&mut self, frame: &VideoFrame) -> Result<Vec<u8>, VoiceError> {
        let width = (frame.width & !1) as usize;
        let height = (frame.height & !1) as usize;
        if width == 0 || height == 0 {
            return Err(VoiceError::EmptyFrame);
        }
        let cropped;
        let data = if width as u32 == frame.width && height as u32 == frame.height {
            &frame.rgba[..]
        } else {
            cropped = crop(&frame.rgba, frame.width as usize, width, height);
            &cropped[..]
        };
        #[cfg(feature = "hardware-encoding")]
        if let Some(encoded) = self.encode_on_gpu(data, width as u32, height as u32) {
            return Ok(encoded);
        }
        let yuv = YUVBuffer::from_rgb8_source(RgbaSliceU8::new(data, (width, height)));
        let stream = self.encoder.encode(&yuv)?;
        Ok(stream.to_vec())
    }
}

/// Shrinks a frame by `factor`, averaging each block of pixels.
pub fn shrink(frame: &VideoFrame, factor: u32) -> VideoFrame {
    let (width, height) = (frame.width / factor, frame.height / factor);
    let (f, stride) = (factor as usize, frame.width as usize * 4);
    let area = (f * f) as u32;
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let mut sum = [0u32; 4];
            for dy in 0..f {
                let row = (y * f + dy) * stride + x * f * 4;
                for pixel in frame.rgba[row..row + f * 4].as_chunks::<4>().0 {
                    for (total, value) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(*value);
                    }
                }
            }
            rgba.extend(sum.map(|total| (total / area) as u8));
        }
    }
    VideoFrame {
        width,
        height,
        rgba,
    }
}

fn crop(rgba: &[u8], stride: usize, width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        let start = row * stride * 4;
        out.extend_from_slice(&rgba[start..start + width * 4]);
    }
    out
}

pub struct VideoDecoder {
    decoder: Decoder,
}

impl VideoDecoder {
    pub fn new() -> Result<Self, VoiceError> {
        Ok(Self {
            decoder: Decoder::new()?,
        })
    }

    pub fn decode(&mut self, access_unit: &[u8]) -> Option<VideoFrame> {
        let yuv = self.decoder.decode(access_unit).ok()??;
        let (width, height) = yuv.dimensions();
        let mut rgba = vec![0u8; width * height * 4];
        yuv.write_rgba8(&mut rgba);
        Some(VideoFrame {
            width: width as u32,
            height: height as u32,
            rgba,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_annex_b() {
        let stream = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5,
        ];
        let nals = split_annex_b(&stream);
        assert_eq!(
            nals,
            vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4, 5][..]]
        );
    }

    #[test]
    fn fragments_and_reassembles() {
        let mut big = vec![0x65];
        big.extend((0..5000).map(|i| (i % 251) as u8 + 1));
        let mut access_unit = vec![0, 0, 0, 1, 0x67, 9, 9];
        access_unit.extend_from_slice(&[0, 0, 0, 1]);
        access_unit.extend_from_slice(&big);

        let packets = packetize(&access_unit);
        assert!(packets.len() > 2);
        assert!(packets.iter().all(|p| p.len() <= MAX_PAYLOAD));

        let mut depacketizer = Depacketizer::default();
        let last = packets.len() - 1;
        let mut frame = None;
        for (index, packet) in packets.iter().enumerate() {
            frame = depacketizer.push(index as u16, 3000, index == last, packet);
        }
        assert_eq!(frame.unwrap(), access_unit);
    }

    #[test]
    fn reassembles_across_sequence_rollover() {
        let mut access_unit = vec![0, 0, 0, 1, 0x65];
        access_unit.extend(std::iter::repeat_n(3u8, 4000));
        let packets = packetize(&access_unit);
        assert!(packets.len() > 2);

        let mut depacketizer = Depacketizer::default();
        let last = packets.len() - 1;
        let mut frame = None;
        for (index, packet) in packets.iter().enumerate() {
            let sequence = u16::MAX.wrapping_add(index as u16);
            frame = depacketizer.push(sequence, 3000, index == last, packet);
        }
        assert_eq!(frame.unwrap(), access_unit);
    }

    #[test]
    fn missing_fragment_drops_frame() {
        let mut big = vec![0x65];
        big.extend(std::iter::repeat_n(7u8, 3000));
        let mut access_unit = vec![0, 0, 0, 1];
        access_unit.extend_from_slice(&big);
        let packets = packetize(&access_unit);
        let mut depacketizer = Depacketizer::default();
        // Skip the first fragment.
        let mut frame = None;
        for (index, packet) in packets.iter().enumerate().skip(1) {
            frame = depacketizer.push(index as u16, 1, index == packets.len() - 1, packet);
        }
        assert!(frame.is_none());
    }

    #[test]
    fn shrinking_averages_each_block() {
        let frame = VideoFrame {
            width: 2,
            height: 2,
            rgba: [
                [0, 0, 0, 255],
                [100, 0, 0, 255],
                [0, 200, 0, 255],
                [100, 200, 40, 255],
            ]
            .concat(),
        };
        assert_eq!(
            shrink(&frame, 2),
            VideoFrame {
                width: 1,
                height: 1,
                rgba: vec![50, 100, 10, 255],
            }
        );
    }

    #[test]
    fn encode_decode_roundtrip() {
        let frame = VideoFrame {
            width: 64,
            height: 48,
            rgba: (0..64 * 48)
                .flat_map(|i| [(i % 256) as u8, 128, 64, 255])
                .collect(),
        };
        let mut encoder = VideoEncoder::new(500_000, 30.0).unwrap();
        let encoded = encoder.encode(&frame).unwrap();
        assert!(!encoded.is_empty());
        let mut decoder = VideoDecoder::new().unwrap();
        let decoded = decoder.decode(&encoded).unwrap();
        assert_eq!((decoded.width, decoded.height), (64, 48));
    }
}

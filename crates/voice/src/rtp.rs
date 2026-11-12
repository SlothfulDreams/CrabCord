//! RTP framing and the transport encryption layered on top of it.
//!
//! In the `*_rtpsize` modes the 12-byte RTP header (plus the 4-byte header
//! of an RTP extension, if present) is authenticated but left in the clear;
//! everything after it is encrypted. A 32-bit counter is used as the nonce
//! and appended to the packet in the clear.

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{AeadInOut, KeyInit};
use chacha20poly1305::XChaCha20Poly1305;

pub const RTP_HEADER_LEN: usize = 12;
pub const OPUS_PAYLOAD_TYPE: u8 = 120;
const NONCE_SUFFIX_LEN: usize = 4;
/// Both ciphers authenticate with a tag this long.
const TAG_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Aes256Gcm,
    XChaCha20Poly1305,
}

impl Mode {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Aes256Gcm => "aead_aes256_gcm_rtpsize",
            Self::XChaCha20Poly1305 => "aead_xchacha20_poly1305_rtpsize",
        }
    }

    /// Picks the preferred mode the server offers.
    pub fn choose(offered: &[String]) -> Option<Self> {
        [Self::Aes256Gcm, Self::XChaCha20Poly1305]
            .into_iter()
            .find(|mode| offered.iter().any(|m| m == mode.name()))
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Aes256Gcm, Self::XChaCha20Poly1305]
            .into_iter()
            .find(|mode| mode.name() == name)
    }
}

enum Cipher {
    Aes(Box<Aes256Gcm>),
    ChaCha(Box<XChaCha20Poly1305>),
}

pub struct Transport {
    cipher: Cipher,
    nonce: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Packet {
    pub sequence: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload_type: u8,
    pub marker: bool,
    pub payload: Vec<u8>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TransportError {
    #[error("packet too short")]
    TooShort,
    #[error("not an RTP packet")]
    NotRtp,
    #[error("decryption failed")]
    Decrypt,
}

impl Transport {
    pub fn new(mode: Mode, key: &[u8; 32]) -> Self {
        let cipher = match mode {
            Mode::Aes256Gcm => Cipher::Aes(Box::new(Aes256Gcm::new(key.into()))),
            Mode::XChaCha20Poly1305 => Cipher::ChaCha(Box::new(XChaCha20Poly1305::new(key.into()))),
        };
        Self { cipher, nonce: 0 }
    }

    /// Builds and encrypts an Opus RTP packet.
    pub fn seal(&mut self, sequence: u16, timestamp: u32, ssrc: u32, payload: &[u8]) -> Vec<u8> {
        self.seal_with(OPUS_PAYLOAD_TYPE, false, sequence, timestamp, ssrc, payload)
    }

    /// Builds and encrypts an RTP packet with any payload type.
    pub fn seal_with(
        &mut self,
        payload_type: u8,
        marker: bool,
        sequence: u16,
        timestamp: u32,
        ssrc: u32,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut header = [0u8; RTP_HEADER_LEN];
        header[0] = 0x80;
        header[1] = (payload_type & 0x7f) | if marker { 0x80 } else { 0 };
        header[2..4].copy_from_slice(&sequence.to_be_bytes());
        header[4..8].copy_from_slice(&timestamp.to_be_bytes());
        header[8..12].copy_from_slice(&ssrc.to_be_bytes());

        let counter = self.nonce;
        self.nonce = self.nonce.wrapping_add(1);

        // The payload is encrypted where it sits in the packet.
        let mut packet =
            Vec::with_capacity(RTP_HEADER_LEN + payload.len() + TAG_LEN + NONCE_SUFFIX_LEN);
        packet.extend_from_slice(&header);
        packet.extend_from_slice(payload);
        let (header, body) = packet.split_at_mut(RTP_HEADER_LEN);
        let tag: [u8; TAG_LEN] = match &self.cipher {
            Cipher::Aes(cipher) => {
                let nonce = nonce_bytes::<12>(counter);
                cipher
                    .encrypt_inout_detached((&nonce).into(), header, body.into())
                    .expect("AES-GCM encryption cannot fail for RTP-sized input")
                    .into()
            }
            Cipher::ChaCha(cipher) => {
                let nonce = nonce_bytes::<24>(counter);
                cipher
                    .encrypt_inout_detached((&nonce).into(), header, body.into())
                    .expect("XChaCha20 encryption cannot fail for RTP-sized input")
                    .into()
            }
        };
        packet.extend_from_slice(&tag);
        packet.extend_from_slice(&counter.to_be_bytes());
        packet
    }

    /// Decrypts an incoming RTP packet, stripping any header extension.
    pub fn open(&self, packet: &[u8]) -> Result<Packet, TransportError> {
        if packet.len() < RTP_HEADER_LEN + TAG_LEN + NONCE_SUFFIX_LEN {
            return Err(TransportError::TooShort);
        }
        if packet[0] >> 6 != 2 {
            return Err(TransportError::NotRtp);
        }
        let csrc_count = (packet[0] & 0x0f) as usize;
        let has_extension = packet[0] & 0x10 != 0;
        let mut header_len = RTP_HEADER_LEN + csrc_count * 4;
        let mut extension_words = 0usize;
        if has_extension {
            if packet.len() < header_len + 4 {
                return Err(TransportError::TooShort);
            }
            extension_words =
                u16::from_be_bytes([packet[header_len + 2], packet[header_len + 3]]) as usize;
            // rtpsize: only the 4-byte extension header is in the clear.
            header_len += 4;
        }

        let (sealed, counter) = packet
            .split_last_chunk::<NONCE_SUFFIX_LEN>()
            .ok_or(TransportError::TooShort)?;
        let counter = u32::from_be_bytes(*counter);
        let counter_start = sealed.len();
        let tag_start = counter_start
            .checked_sub(TAG_LEN)
            .ok_or(TransportError::TooShort)?;
        if tag_start < header_len {
            return Err(TransportError::TooShort);
        }
        let aad = &packet[..header_len];
        let mut body = packet[header_len..tag_start].to_vec();
        let tag: [u8; TAG_LEN] = packet[tag_start..counter_start]
            .try_into()
            .map_err(|_| TransportError::TooShort)?;

        let ok = match &self.cipher {
            Cipher::Aes(cipher) => {
                let nonce = nonce_bytes::<12>(counter);
                cipher
                    .decrypt_inout_detached(
                        (&nonce).into(),
                        aad,
                        body.as_mut_slice().into(),
                        (&tag).into(),
                    )
                    .is_ok()
            }
            Cipher::ChaCha(cipher) => {
                let nonce = nonce_bytes::<24>(counter);
                cipher
                    .decrypt_inout_detached(
                        (&nonce).into(),
                        aad,
                        body.as_mut_slice().into(),
                        (&tag).into(),
                    )
                    .is_ok()
            }
        };
        if !ok {
            return Err(TransportError::Decrypt);
        }

        // The extension body was encrypted with the payload; drop it.
        let skip = extension_words * 4;
        if body.len() < skip {
            return Err(TransportError::TooShort);
        }
        body.drain(..skip);

        Ok(Packet {
            sequence: u16::from_be_bytes([packet[2], packet[3]]),
            timestamp: u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]),
            ssrc: u32::from_be_bytes([packet[8], packet[9], packet[10], packet[11]]),
            payload_type: packet[1] & 0x7f,
            marker: packet[1] & 0x80 != 0,
            payload: body,
        })
    }
}

/// The 32-bit counter in big endian, zero padded to the cipher's nonce size.
fn nonce_bytes<const N: usize>(counter: u32) -> [u8; N] {
    let mut nonce = [0u8; N];
    nonce[..4].copy_from_slice(&counter.to_be_bytes());
    nonce
}

/// RTCP packets share the socket; payload types 72–76 (with the marker bit
/// these appear as 200–204) are control traffic, not media.
pub fn is_rtcp(packet: &[u8]) -> bool {
    packet.len() >= 2 && (192..=223).contains(&packet[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_both_modes() {
        for mode in [Mode::Aes256Gcm, Mode::XChaCha20Poly1305] {
            let key = [7u8; 32];
            let mut sender = Transport::new(mode, &key);
            let receiver = Transport::new(mode, &key);
            let sealed = sender.seal(42, 960, 1234, b"opus frame");
            let opened = receiver.open(&sealed).unwrap();
            assert_eq!(
                opened,
                Packet {
                    sequence: 42,
                    timestamp: 960,
                    ssrc: 1234,
                    payload_type: OPUS_PAYLOAD_TYPE,
                    marker: false,
                    payload: b"opus frame".to_vec(),
                }
            );
            // The counter advances per packet.
            let second = sender.seal(43, 1920, 1234, b"x");
            assert_eq!(&second[second.len() - 4..], &1u32.to_be_bytes());
        }
    }

    #[test]
    fn marker_and_payload_type() {
        let key = [3u8; 32];
        let mut sender = Transport::new(Mode::XChaCha20Poly1305, &key);
        let sealed = sender.seal_with(103, true, 1, 90_000, 5, b"nal");
        let opened = Transport::new(Mode::XChaCha20Poly1305, &key)
            .open(&sealed)
            .unwrap();
        assert_eq!((opened.payload_type, opened.marker), (103, true));
    }

    #[test]
    fn rejects_tampering_and_wrong_key() {
        let mut sender = Transport::new(Mode::Aes256Gcm, &[1u8; 32]);
        let mut sealed = sender.seal(1, 1, 1, b"hello");
        let receiver = Transport::new(Mode::Aes256Gcm, &[2u8; 32]);
        assert_eq!(receiver.open(&sealed), Err(TransportError::Decrypt));
        let receiver = Transport::new(Mode::Aes256Gcm, &[1u8; 32]);
        sealed[13] ^= 1;
        assert_eq!(receiver.open(&sealed), Err(TransportError::Decrypt));
        assert_eq!(receiver.open(&[0x80; 8]), Err(TransportError::TooShort));
    }

    #[test]
    fn strips_encrypted_extension() {
        // Build a packet with a one-word header extension by hand.
        let key = [9u8; 32];
        let cipher = Aes256Gcm::new((&key).into());
        let mut header = vec![0x90, OPUS_PAYLOAD_TYPE, 0, 5, 0, 0, 0, 10, 0, 0, 0, 3];
        header.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x01]);
        let mut body = vec![0x10, 0xAA, 0, 0];
        body.extend_from_slice(b"audio");
        let nonce = nonce_bytes::<12>(77);
        let tag = cipher
            .encrypt_inout_detached((&nonce).into(), &header, body.as_mut_slice().into())
            .unwrap();
        let mut packet = header.clone();
        packet.extend_from_slice(&body);
        packet.extend_from_slice(&tag);
        packet.extend_from_slice(&77u32.to_be_bytes());

        let opened = Transport::new(Mode::Aes256Gcm, &key).open(&packet).unwrap();
        assert_eq!(opened.payload, b"audio");
        assert_eq!(opened.ssrc, 3);
    }

    #[test]
    fn chooses_preferred_mode() {
        let offered = vec![
            "aead_xchacha20_poly1305_rtpsize".to_owned(),
            "aead_aes256_gcm_rtpsize".to_owned(),
        ];
        assert_eq!(Mode::choose(&offered), Some(Mode::Aes256Gcm));
        assert_eq!(Mode::choose(&offered[..1]), Some(Mode::XChaCha20Poly1305));
        assert_eq!(Mode::choose(&[]), None);
    }
}

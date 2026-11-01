//! Discord voice: gateway, RTP transport, DAVE end-to-end encryption and audio.

pub mod audio;
pub mod capture;
mod connection;
pub mod dave;
pub mod discovery;
pub mod rtp;
pub mod video;
pub use capture::VideoSource;
pub use connection::{VoiceConnection, VoiceEvent, VoiceInfo};
pub use video::VideoFrame;

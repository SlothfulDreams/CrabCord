//! Discord voice: gateway, RTP transport, DAVE end-to-end encryption and audio.

pub mod audio;
pub mod capture;
pub mod clip;
mod connection;
pub mod dave;
pub mod discovery;
mod error;
pub mod rtp;
mod simulcast;
pub mod video;
pub use capture::VideoSource;
pub use connection::{VoiceConnection, VoiceEvent, VoiceInfo};
pub use error::VoiceError;
pub use video::VideoFrame;

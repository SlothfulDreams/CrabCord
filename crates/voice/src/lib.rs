//! Discord voice: gateway, RTP transport, DAVE end-to-end encryption and audio.

pub mod app_audio;
pub mod audio;
pub mod blur;
pub mod capture;
pub mod clip;
mod connection;
pub mod dave;
pub mod discovery;
pub mod download;
mod error;
#[cfg(feature = "hardware-encoding")]
mod hardware;
pub mod movie;
mod movie_ffmpeg;
pub mod processing;
pub mod recorder;
pub mod rtp;
mod simulcast;
pub mod sounds;
pub mod video;
mod video_worker;
pub use audio::AudioSource;
pub use capture::VideoSource;
pub use connection::{VoiceConnection, VoiceEvent, VoiceInfo};
pub use error::VoiceError;
pub use simulcast::VideoQuality;
pub use video::{BgraFrame, VideoFrame};

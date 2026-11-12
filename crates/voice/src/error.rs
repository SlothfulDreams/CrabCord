//! Why a call, its audio or its video could not start, or stopped.

use crabcord_api::http::HttpError;

#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    #[error("no microphone found")]
    NoMicrophone,
    #[error("no audio output found")]
    NoSpeaker,
    #[error("can't record what the computer is playing")]
    NoSystemAudio,
    #[error("unsupported {device} sample format {format}")]
    SampleFormat {
        device: &'static str,
        format: cpal::SampleFormat,
    },
    #[error("audio device: {0}")]
    Audio(#[from] cpal::Error),
    #[error("opus: {0}")]
    Opus(#[from] opus::Error),
    #[error("audio stopped")]
    AudioStopped,
    #[error("could not start a worker thread: {0}")]
    Thread(#[source] std::io::Error),
    #[error("a worker thread stopped before it was ready")]
    ThreadGone,
    #[error("background task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
    #[error("voice connect failed: {0}")]
    Connect(#[source] HttpError),
    #[error("voice socket: {0}")]
    Socket(#[from] HttpError),
    /// The voice server closed the connection, with its reason.
    #[error("{0}")]
    Closed(String),
    #[error("voice server offered no supported encryption mode")]
    NoEncryptionMode,
    #[error("bad voice server address: {0}")]
    Address(#[from] std::net::AddrParseError),
    #[error("UDP socket: {0}")]
    Udp(#[source] std::io::Error),
    #[error("IP discovery failed: {0}")]
    Discovery(#[source] std::io::Error),
    #[error("voice server sent an invalid key")]
    InvalidKey,
    /// A camera, screen, video or sound could not be opened; the message
    /// says which, and why.
    #[error("{0}")]
    Capture(String),
    #[error("video codec: {0}")]
    Codec(#[from] openh264::Error),
    #[error("empty video frame")]
    EmptyFrame,
}

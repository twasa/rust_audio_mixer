//! Windows Core Audio (WASAPI) and `IPolicyConfig` backend running on a dedicated MTA worker thread.

pub mod callbacks;
pub mod enumerator;
pub mod policy_config;
pub mod worker;

pub use policy_config::set_default_endpoint_all_roles;
pub use worker::{AudioEngineHandle, WakeCallback};

/// Errors produced by the Windows Core Audio backend.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("Windows COM/API error: {0}")]
    Windows(#[from] windows::core::Error),
    #[error("invalid audio input: {0}")]
    InvalidInput(String),
    #[error("audio worker channel closed")]
    ChannelClosed,
    #[error("failed to spawn audio worker thread: {0}")]
    SpawnFailed(#[from] std::io::Error),
}

/// Convenience result alias for the `audio` module.
pub type Result<T> = std::result::Result<T, AudioError>;

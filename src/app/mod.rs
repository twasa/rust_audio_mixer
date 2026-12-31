//! Application composition root wiring the STA UI loop, tray, and MTA audio worker.
//!
//! Implemented in Milestone 5.

use crate::domain::FlyoutState;

/// Entry point for the application runtime.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let _state = FlyoutState::new();
    tracing::info!("rust_audio_mixer initialized (scaffold)");
    Ok(())
}

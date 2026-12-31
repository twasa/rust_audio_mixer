#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tracing_subscriber::EnvFilter;

fn main() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    if let Err(err) = rust_audio_mixer::app::run() {
        tracing::error!(error = %err, "rust_audio_mixer exited with error");
        std::process::exit(1);
    }
}

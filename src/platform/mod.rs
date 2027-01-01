//! Windows platform integration: system tray, context menu, autostart, icon resolver, and DWM theme.

pub mod autostart;
pub mod dwm_theme;
pub mod icon_resolver;
pub mod single_instance;
pub mod tray;

use thiserror::Error;

/// Errors returned by Windows platform integration helpers.
#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("autostart error: {0}")]
    Autostart(String),

    #[error("registry operation {context} failed with Win32 error code {code}")]
    Registry { context: &'static str, code: u32 },

    #[error("tray error: {0}")]
    Tray(String),

    #[error("single-instance error: {0}")]
    SingleInstance(String),
}

pub use autostart::{
    format_autostart_command, is_autostart_enabled, normalize_autostart_command,
    set_autostart_enabled, AUTOSTART_VALUE_NAME, RUN_SUBKEY,
};
pub use dwm_theme::{
    apply_window_backdrop, classify_backdrop_tier, detect_system_theme, detect_windows_version,
    win10_acrylic_gradient_color, SystemTheme, WindowsBackdropTier, WindowsVersion,
    WIN11_22H2_MIN_BUILD, WIN11_MIN_BUILD,
};
pub use icon_resolver::{
    expand_env_vars, parse_resource_path, premultiply_bgra_in_place, IconBitmap, IconResolver,
    ResourceIconSpec, DEFAULT_ICON_SIZE,
};
pub use single_instance::{
    notify_existing_instance, show_flyout_message, SingleInstanceGuard, SINGLE_INSTANCE_MUTEX_NAME,
};
pub use tray::{TrayIcon, TrayMenuAction, TRAY_TOOLTIP, WM_TRAY_ICON};

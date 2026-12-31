use crate::domain::model::{AudioSnapshot, DeviceId, SessionId, Volume};

/// Commands sent from the UI thread (STA) to the Audio Worker thread (MTA).
#[derive(Debug, Clone, PartialEq)]
pub enum AudioCommand {
    /// Set master volume for a playback device.
    SetDeviceVolume { device_id: DeviceId, volume: Volume },
    /// Set master mute state for a playback device.
    SetDeviceMute { device_id: DeviceId, muted: bool },
    /// Set volume for a specific audio session on a playback device.
    SetSessionVolume {
        device_id: DeviceId,
        session_id: SessionId,
        volume: Volume,
    },
    /// Set mute state for a specific audio session on a playback device.
    SetSessionMute {
        device_id: DeviceId,
        session_id: SessionId,
        muted: bool,
    },
    /// Switch the Windows default playback device across Console, Multimedia, and Communications roles.
    SetDefaultDevice { device_id: DeviceId },
    /// Request a full re-enumeration of all active playback devices and sessions.
    RefreshAll,
    /// Gracefully shut down the Audio Worker thread and release all COM objects.
    Shutdown,
}

/// Events sent from the Audio Worker thread (MTA) to the UI thread (STA).
#[derive(Debug, Clone, PartialEq)]
pub enum AudioEvent {
    /// Full replacement snapshot of all active playback devices and sessions.
    SnapshotUpdated(AudioSnapshot),
    /// Incremental update when a device's master volume or mute state changes.
    DeviceVolumeChanged {
        device_id: DeviceId,
        volume: Volume,
        muted: bool,
    },
    /// Incremental update when an audio session's volume or mute state changes.
    SessionVolumeChanged {
        device_id: DeviceId,
        session_id: SessionId,
        volume: Volume,
        muted: bool,
    },
    /// Notification that the default playback device changed.
    DefaultDeviceChanged { device_id: Option<DeviceId> },
    /// Recoverable backend error message for logging or non-fatal UI diagnostics.
    BackendError(String),
}

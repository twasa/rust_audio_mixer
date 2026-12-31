use std::fmt;

/// Opaque identifier for a Windows playback audio endpoint device (WASAPI endpoint ID).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for DeviceId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for DeviceId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for DeviceId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Opaque identifier for an audio session instance (`IAudioSessionControl2::GetSessionInstanceIdentifier`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(String);

impl SessionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for SessionId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SessionId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// Clamped scalar audio volume guaranteed to stay within `[0.0, 1.0]` and never be `NaN`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Volume(f32);

impl Volume {
    pub const MIN: Self = Self(0.0);
    pub const MAX: Self = Self(1.0);

    /// Creates a new `Volume`, mapping `NaN` to `0.0` and clamping all other values to `[0.0, 1.0]`.
    pub fn new(raw: f32) -> Self {
        if raw.is_nan() {
            return Self::MIN;
        }
        Self(raw.clamp(0.0, 1.0))
    }

    /// Creates a `Volume` from an integer percentage (`0..=100`; values `> 100` clamp to `100`).
    pub fn from_percent(percent: u8) -> Self {
        Self(f32::from(percent.min(100)) / 100.0)
    }

    /// Returns the underlying scalar value in `[0.0, 1.0]`.
    pub fn as_scalar(self) -> f32 {
        self.0
    }

    /// Returns the rounded integer percentage in `0..=100`.
    pub fn as_percent(self) -> u8 {
        (self.0 * 100.0).round().clamp(0.0, 100.0) as u8
    }

    /// Returns `true` if `self` and `other` differ by at most `epsilon`.
    pub fn approx_eq(self, other: Self, epsilon: f32) -> bool {
        (self.0 - other.0).abs() <= epsilon.max(0.0)
    }
}

impl Default for Volume {
    fn default() -> Self {
        Self::MIN
    }
}

impl fmt::Display for Volume {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.as_percent())
    }
}

/// Cacheable key describing how the platform layer should resolve an icon for an audio session.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconKey {
    /// Windows System Sounds pseudo-session.
    SystemSounds,
    /// Full path to a Win32 executable (`.exe`).
    ExecutablePath(String),
    /// Application User Model ID for UWP / Packaged Store apps.
    AppUserModelId(String),
    /// Indirect icon resource path returned by WASAPI (e.g. `@%SystemRoot%\System32\AudioSrv.Dll,-203`).
    ResourcePath(String),
    /// Fallback icon when no process or resource icon can be resolved.
    DefaultApp,
}

/// Represents a single audio session belonging to a playback device.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSession {
    pub id: SessionId,
    pub device_id: DeviceId,
    pub process_id: u32,
    pub display_name: String,
    pub icon_key: IconKey,
    pub volume: Volume,
    pub muted: bool,
    pub is_system_sounds: bool,
    pub is_active: bool,
}

/// Represents an active Windows playback audio endpoint device and its sessions.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioDevice {
    pub id: DeviceId,
    pub name: String,
    pub volume: Volume,
    pub muted: bool,
    pub is_default: bool,
    pub sessions: Vec<AudioSession>,
}

/// Immutable point-in-time snapshot of all active playback devices and sessions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioSnapshot {
    pub default_device_id: Option<DeviceId>,
    pub devices: Vec<AudioDevice>,
}

impl AudioSnapshot {
    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    pub fn default_device(&self) -> Option<&AudioDevice> {
        if let Some(default_id) = &self.default_device_id {
            if let Some(device) = self.devices.iter().find(|d| &d.id == default_id) {
                return Some(device);
            }
        }
        self.devices.iter().find(|d| d.is_default)
    }

    pub fn device(&self, id: &DeviceId) -> Option<&AudioDevice> {
        self.devices.iter().find(|d| &d.id == id)
    }

    pub fn device_mut(&mut self, id: &DeviceId) -> Option<&mut AudioDevice> {
        self.devices.iter_mut().find(|d| &d.id == id)
    }

    pub fn find_session_mut(
        &mut self,
        device_id: &DeviceId,
        session_id: &SessionId,
    ) -> Option<&mut AudioSession> {
        self.device_mut(device_id)?
            .sessions
            .iter_mut()
            .find(|s| &s.id == session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_clamps_out_of_range_and_handles_nan_and_infinities() {
        assert_eq!(Volume::new(f32::NAN), Volume::MIN);
        assert_eq!(Volume::new(f32::NEG_INFINITY), Volume::MIN);
        assert_eq!(Volume::new(f32::INFINITY), Volume::MAX);
        assert_eq!(Volume::new(-0.5), Volume::MIN);
        assert_eq!(Volume::new(1.5), Volume::MAX);
        assert!((Volume::new(0.42).as_scalar() - 0.42).abs() < f32::EPSILON);
    }

    #[test]
    fn volume_percent_round_trip_and_clamping() {
        for p in 0..=100u8 {
            let v = Volume::from_percent(p);
            assert_eq!(v.as_percent(), p);
        }
        assert_eq!(Volume::from_percent(150).as_percent(), 100);
        assert_eq!(Volume::from_percent(255), Volume::MAX);
        assert_eq!(Volume::new(0.496).as_percent(), 50);
        assert_eq!(Volume::new(0.494).as_percent(), 49);
        assert_eq!(format!("{}", Volume::from_percent(75)), "75%");
    }

    #[test]
    fn volume_approx_eq_handles_epsilon() {
        let a = Volume::new(0.5);
        let b = Volume::new(0.504);
        assert!(a.approx_eq(b, 0.005));
        assert!(!a.approx_eq(b, 0.001));
    }

    #[test]
    fn ids_display_and_convert() {
        let dev = DeviceId::from("dev-1");
        let sess = SessionId::from("sess-1".to_string());
        assert_eq!(dev.as_str(), "dev-1");
        assert_eq!(dev.to_string(), "dev-1");
        assert_eq!(sess.as_str(), "sess-1");
        assert_eq!(sess.to_string(), "sess-1");
    }

    #[test]
    fn snapshot_lookup_helpers_work() {
        let dev_id = DeviceId::new("dev-1");
        let sess_id = SessionId::new("sess-1");
        let mut snap = AudioSnapshot {
            default_device_id: Some(dev_id.clone()),
            devices: vec![AudioDevice {
                id: dev_id.clone(),
                name: "Speakers".into(),
                volume: Volume::from_percent(50),
                muted: false,
                is_default: true,
                sessions: vec![AudioSession {
                    id: sess_id.clone(),
                    device_id: dev_id.clone(),
                    process_id: 1234,
                    display_name: "Firefox".into(),
                    icon_key: IconKey::ExecutablePath(r"C:\firefox.exe".into()),
                    volume: Volume::from_percent(80),
                    muted: false,
                    is_system_sounds: false,
                    is_active: true,
                }],
            }],
        };

        assert!(!snap.is_empty());
        assert_eq!(
            snap.default_device().map(|d| d.name.as_str()),
            Some("Speakers")
        );
        assert!(snap.device(&dev_id).is_some());
        let sess = snap.find_session_mut(&dev_id, &sess_id).unwrap();
        sess.muted = true;
        assert!(snap.device(&dev_id).unwrap().sessions[0].muted);
    }
}

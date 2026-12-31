use std::cmp::Ordering;

use crate::domain::model::{AudioDevice, AudioSession, AudioSnapshot, DeviceId, SessionId, Volume};
use crate::domain::protocol::{AudioCommand, AudioEvent};

/// Identifies which volume slider is currently being dragged by the user.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SliderTarget {
    Device(DeviceId),
    Session {
        device_id: DeviceId,
        session_id: SessionId,
    },
}

/// Tracks an active slider drag so WASAPI echo notifications do not cause visual jitter.
#[derive(Debug, Clone, PartialEq)]
pub struct DragState {
    pub target: SliderTarget,
    pub volume: Volume,
}

/// Pure-Rust UI state machine for the EarTrumpet-style audio flyout.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlyoutState {
    snapshot: AudioSnapshot,
    expanded_all_devices: bool,
    scroll_offset: f32,
    active_drag: Option<DragState>,
    last_error: Option<String>,
}

impl FlyoutState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether all active playback devices are expanded (`true`) or only the default device is shown (`false`).
    pub fn is_expanded(&self) -> bool {
        self.expanded_all_devices
    }

    /// Sets whether all active playback devices are expanded.
    pub fn set_expanded(&mut self, expanded: bool) {
        if self.expanded_all_devices != expanded {
            self.expanded_all_devices = expanded;
            self.scroll_offset = 0.0;
        }
    }

    /// Toggles the expanded state and returns the new value.
    pub fn toggle_expanded(&mut self) -> bool {
        let next = !self.expanded_all_devices;
        self.set_expanded(next);
        next
    }

    /// Current vertical scroll offset in DIPs (`>= 0.0`).
    pub fn scroll_offset(&self) -> f32 {
        self.scroll_offset
    }

    /// Clamps and sets the vertical scroll offset to `[0.0, max_scroll.max(0.0)]`.
    pub fn set_scroll_offset(&mut self, offset: f32, max_scroll: f32) {
        let upper = if max_scroll.is_finite() {
            max_scroll.max(0.0)
        } else {
            0.0
        };
        if !offset.is_finite() {
            self.scroll_offset = 0.0;
            return;
        }
        self.scroll_offset = offset.clamp(0.0, upper);
    }

    /// Adjusts the vertical scroll offset by `delta` and clamps to `[0.0, max_scroll.max(0.0)]`.
    pub fn scroll_by(&mut self, delta: f32, max_scroll: f32) {
        if !delta.is_finite() {
            return;
        }
        self.set_scroll_offset(self.scroll_offset + delta, max_scroll);
    }

    /// Resets vertical scroll to the top.
    pub fn reset_scroll(&mut self) {
        self.scroll_offset = 0.0;
    }

    /// Returns the currently active slider drag, if any.
    pub fn active_drag(&self) -> Option<&DragState> {
        self.active_drag.as_ref()
    }

    /// Returns `true` if `target` is currently locked by an active user drag.
    pub fn is_dragging(&self, target: &SliderTarget) -> bool {
        self.active_drag
            .as_ref()
            .is_some_and(|drag| &drag.target == target)
    }

    /// Begins dragging a slider, immediately updates local state, and returns the `AudioCommand` to dispatch.
    pub fn begin_drag(&mut self, target: SliderTarget, volume: Volume) -> AudioCommand {
        self.active_drag = Some(DragState {
            target: target.clone(),
            volume,
        });
        self.apply_local_volume(&target, volume);
        command_for_target(&target, volume)
    }

    /// Updates an active slider drag with a new volume, updating local state and returning the `AudioCommand` to dispatch.
    pub fn update_drag(&mut self, volume: Volume) -> Option<AudioCommand> {
        let target = {
            let drag = self.active_drag.as_mut()?;
            drag.volume = volume;
            drag.target.clone()
        };
        self.apply_local_volume(&target, volume);
        Some(command_for_target(&target, volume))
    }

    /// Releases the active drag lock so subsequent backend events synchronize normally.
    pub fn end_drag(&mut self) {
        self.active_drag = None;
    }

    /// Returns the most recent backend error, if any.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns the normalized full snapshot.
    pub fn snapshot(&self) -> &AudioSnapshot {
        &self.snapshot
    }

    /// Total number of active playback devices.
    pub fn device_count(&self) -> usize {
        self.snapshot.devices.len()
    }

    /// Returns `true` if there is at least one non-default playback device to expand.
    pub fn has_additional_devices(&self) -> bool {
        self.snapshot.devices.len() > 1
    }

    /// Projects the devices currently visible in the flyout:
    /// - Empty when no playback devices exist.
    /// - All normalized devices (default first) when `expanded_all_devices` is `true`.
    /// - Only the default device (or first device as fallback) when collapsed.
    pub fn visible_devices(&self) -> Vec<&AudioDevice> {
        if self.snapshot.devices.is_empty() {
            return Vec::new();
        }
        if self.expanded_all_devices {
            self.snapshot.devices.iter().collect()
        } else {
            vec![&self.snapshot.devices[0]]
        }
    }

    /// Applies an `AudioEvent` from the backend worker while preserving invariants:
    /// - Default device is always ordered first.
    /// - Active drag target's local volume is preserved against WASAPI echo jitter.
    pub fn apply_event(&mut self, event: AudioEvent) {
        match event {
            AudioEvent::SnapshotUpdated(mut snapshot) => {
                self.last_error = None;
                normalize_snapshot(&mut snapshot);
                self.snapshot = snapshot;

                if self.snapshot.is_empty() {
                    self.scroll_offset = 0.0;
                    self.active_drag = None;
                } else if let Some(drag) = self.active_drag.clone() {
                    if !self.apply_local_volume(&drag.target, drag.volume) {
                        // Dragged device or session disappeared; release stale drag lock.
                        self.active_drag = None;
                    }
                }
            }
            AudioEvent::DeviceVolumeChanged {
                device_id,
                volume,
                muted,
            } => {
                let is_locked = self.is_dragging(&SliderTarget::Device(device_id.clone()));
                if let Some(device) = self.snapshot.device_mut(&device_id) {
                    if !is_locked {
                        device.volume = volume;
                    }
                    device.muted = muted;
                }
            }
            AudioEvent::SessionVolumeChanged {
                device_id,
                session_id,
                volume,
                muted,
            } => {
                let is_locked = self.is_dragging(&SliderTarget::Session {
                    device_id: device_id.clone(),
                    session_id: session_id.clone(),
                });
                if let Some(session) = self.snapshot.find_session_mut(&device_id, &session_id) {
                    if !is_locked {
                        session.volume = volume;
                    }
                    session.muted = muted;
                }
            }
            AudioEvent::DefaultDeviceChanged { device_id } => {
                self.snapshot.default_device_id = device_id;
                normalize_snapshot(&mut self.snapshot);
            }
            AudioEvent::BackendError(msg) => {
                self.last_error = Some(msg);
            }
        }
    }

    /// Updates local volume for `target`. Returns `true` if the target exists in the current snapshot.
    fn apply_local_volume(&mut self, target: &SliderTarget, volume: Volume) -> bool {
        match target {
            SliderTarget::Device(device_id) => {
                if let Some(device) = self.snapshot.device_mut(device_id) {
                    device.volume = volume;
                    true
                } else {
                    false
                }
            }
            SliderTarget::Session {
                device_id,
                session_id,
            } => {
                if let Some(session) = self.snapshot.find_session_mut(device_id, session_id) {
                    session.volume = volume;
                    true
                } else {
                    false
                }
            }
        }
    }
}

fn command_for_target(target: &SliderTarget, volume: Volume) -> AudioCommand {
    match target {
        SliderTarget::Device(device_id) => AudioCommand::SetDeviceVolume {
            device_id: device_id.clone(),
            volume,
        },
        SliderTarget::Session {
            device_id,
            session_id,
        } => AudioCommand::SetSessionVolume {
            device_id: device_id.clone(),
            session_id: session_id.clone(),
            volume,
        },
    }
}

/// Normalizes device and session ordering and synchronizes `is_default` flags with `default_device_id`.
fn normalize_snapshot(snapshot: &mut AudioSnapshot) {
    // Reconcile default_device_id with device.is_default flags.
    if snapshot.default_device_id.is_none() {
        snapshot.default_device_id = snapshot
            .devices
            .iter()
            .find(|d| d.is_default)
            .map(|d| d.id.clone());
    }

    for device in &mut snapshot.devices {
        device.is_default = snapshot
            .default_device_id
            .as_ref()
            .is_some_and(|def_id| def_id == &device.id);
        device.sessions.sort_by(compare_sessions);
    }

    snapshot.devices.sort_by(compare_devices);
}

fn compare_devices(a: &AudioDevice, b: &AudioDevice) -> Ordering {
    // Default device always comes first.
    b.is_default
        .cmp(&a.is_default)
        .then_with(|| cmp_case_insensitive(&a.name, &b.name))
        .then_with(|| a.id.cmp(&b.id))
}

fn compare_sessions(a: &AudioSession, b: &AudioSession) -> Ordering {
    // System Sounds first, then active sessions before inactive, then alphabetical name, then ID.
    b.is_system_sounds
        .cmp(&a.is_system_sounds)
        .then_with(|| b.is_active.cmp(&a.is_active))
        .then_with(|| cmp_case_insensitive(&a.display_name, &b.display_name))
        .then_with(|| a.id.cmp(&b.id))
}

fn cmp_case_insensitive(a: &str, b: &str) -> Ordering {
    let a_lower = a.to_lowercase();
    let b_lower = b.to_lowercase();
    a_lower.cmp(&b_lower).then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::model::IconKey;

    fn make_session(
        dev_id: &str,
        sess_id: &str,
        name: &str,
        vol: u8,
        is_system_sounds: bool,
        is_active: bool,
    ) -> AudioSession {
        AudioSession {
            id: SessionId::new(sess_id),
            device_id: DeviceId::new(dev_id),
            process_id: if is_system_sounds { 0 } else { 42 },
            display_name: name.to_string(),
            icon_key: if is_system_sounds {
                IconKey::SystemSounds
            } else {
                IconKey::DefaultApp
            },
            volume: Volume::from_percent(vol),
            muted: false,
            is_system_sounds,
            is_active,
        }
    }

    fn make_device(
        id: &str,
        name: &str,
        vol: u8,
        is_default: bool,
        sessions: Vec<AudioSession>,
    ) -> AudioDevice {
        AudioDevice {
            id: DeviceId::new(id),
            name: name.to_string(),
            volume: Volume::from_percent(vol),
            muted: false,
            is_default,
            sessions,
        }
    }

    fn sample_snapshot() -> AudioSnapshot {
        AudioSnapshot {
            default_device_id: Some(DeviceId::new("dev-b")),
            devices: vec![
                make_device("dev-c", "USB Headset", 70, false, vec![]),
                make_device(
                    "dev-b",
                    "Realtek Speakers",
                    50,
                    true,
                    vec![
                        make_session("dev-b", "s-spotify", "Spotify", 60, false, false),
                        make_session("dev-b", "s-chrome", "Chrome", 80, false, true),
                        make_session("dev-b", "s-sys", "System Sounds", 100, true, false),
                    ],
                ),
                make_device("dev-a", "HDMI Monitor", 40, false, vec![]),
            ],
        }
    }

    #[test]
    fn default_device_is_ordered_first_and_sessions_normalized() {
        let mut state = FlyoutState::new();
        state.apply_event(AudioEvent::SnapshotUpdated(sample_snapshot()));

        let devices = &state.snapshot().devices;
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].id.as_str(), "dev-b");
        assert!(devices[0].is_default);
        assert_eq!(devices[1].id.as_str(), "dev-a"); // HDMI Monitor before USB Headset
        assert_eq!(devices[2].id.as_str(), "dev-c");

        let sessions = &devices[0].sessions;
        assert_eq!(sessions[0].id.as_str(), "s-sys"); // System Sounds first
        assert_eq!(sessions[1].id.as_str(), "s-chrome"); // Active before inactive
        assert_eq!(sessions[2].id.as_str(), "s-spotify");
    }

    #[test]
    fn collapsed_shows_only_default_device_and_expanded_shows_all() {
        let mut state = FlyoutState::new();
        state.apply_event(AudioEvent::SnapshotUpdated(sample_snapshot()));

        assert!(!state.is_expanded());
        assert!(state.has_additional_devices());
        assert_eq!(state.device_count(), 3);

        let collapsed = state.visible_devices();
        assert_eq!(collapsed.len(), 1);
        assert_eq!(collapsed[0].id.as_str(), "dev-b");

        assert!(state.toggle_expanded());
        let expanded = state.visible_devices();
        assert_eq!(expanded.len(), 3);
        assert_eq!(expanded[0].id.as_str(), "dev-b");
        assert_eq!(expanded[1].id.as_str(), "dev-a");
        assert_eq!(expanded[2].id.as_str(), "dev-c");
    }

    #[test]
    fn drag_lock_prevents_wasapi_echo_jitter_for_device_and_session() {
        let mut state = FlyoutState::new();
        state.apply_event(AudioEvent::SnapshotUpdated(sample_snapshot()));

        let dev_target = SliderTarget::Device(DeviceId::new("dev-b"));
        let cmd = state.begin_drag(dev_target.clone(), Volume::from_percent(65));
        assert_eq!(
            cmd,
            AudioCommand::SetDeviceVolume {
                device_id: DeviceId::new("dev-b"),
                volume: Volume::from_percent(65),
            }
        );
        assert!(state.is_dragging(&dev_target));

        // Echo event with stale volume must be ignored, while mute still updates.
        state.apply_event(AudioEvent::DeviceVolumeChanged {
            device_id: DeviceId::new("dev-b"),
            volume: Volume::from_percent(52),
            muted: true,
        });
        let dev = state.snapshot().device(&DeviceId::new("dev-b")).unwrap();
        assert_eq!(dev.volume.as_percent(), 65);
        assert!(dev.muted);

        // Full snapshot update during drag must also preserve dragged volume.
        state.apply_event(AudioEvent::SnapshotUpdated(sample_snapshot()));
        let dev = state.snapshot().device(&DeviceId::new("dev-b")).unwrap();
        assert_eq!(dev.volume.as_percent(), 65);

        // Update drag moves local value and emits command.
        let update_cmd = state.update_drag(Volume::from_percent(72));
        assert_eq!(
            update_cmd,
            Some(AudioCommand::SetDeviceVolume {
                device_id: DeviceId::new("dev-b"),
                volume: Volume::from_percent(72),
            })
        );
        assert_eq!(
            state
                .snapshot()
                .device(&DeviceId::new("dev-b"))
                .unwrap()
                .volume
                .as_percent(),
            72
        );

        // After ending drag, backend updates apply normally.
        state.end_drag();
        assert!(state.active_drag().is_none());
        state.apply_event(AudioEvent::DeviceVolumeChanged {
            device_id: DeviceId::new("dev-b"),
            volume: Volume::from_percent(33),
            muted: false,
        });
        assert_eq!(
            state
                .snapshot()
                .device(&DeviceId::new("dev-b"))
                .unwrap()
                .volume
                .as_percent(),
            33
        );
    }

    #[test]
    fn drag_lock_for_session_and_release_when_session_disappears() {
        let mut state = FlyoutState::new();
        state.apply_event(AudioEvent::SnapshotUpdated(sample_snapshot()));

        let sess_target = SliderTarget::Session {
            device_id: DeviceId::new("dev-b"),
            session_id: SessionId::new("s-chrome"),
        };
        let cmd = state.begin_drag(sess_target.clone(), Volume::from_percent(45));
        assert_eq!(
            cmd,
            AudioCommand::SetSessionVolume {
                device_id: DeviceId::new("dev-b"),
                session_id: SessionId::new("s-chrome"),
                volume: Volume::from_percent(45),
            }
        );

        // Stale echo for Chrome session is ignored.
        state.apply_event(AudioEvent::SessionVolumeChanged {
            device_id: DeviceId::new("dev-b"),
            session_id: SessionId::new("s-chrome"),
            volume: Volume::from_percent(80),
            muted: false,
        });
        let chrome = state
            .snapshot()
            .device(&DeviceId::new("dev-b"))
            .unwrap()
            .sessions
            .iter()
            .find(|s| s.id.as_str() == "s-chrome")
            .unwrap();
        assert_eq!(chrome.volume.as_percent(), 45);

        // Other sessions still update normally.
        state.apply_event(AudioEvent::SessionVolumeChanged {
            device_id: DeviceId::new("dev-b"),
            session_id: SessionId::new("s-spotify"),
            volume: Volume::from_percent(25),
            muted: true,
        });
        let spotify = state
            .snapshot()
            .device(&DeviceId::new("dev-b"))
            .unwrap()
            .sessions
            .iter()
            .find(|s| s.id.as_str() == "s-spotify")
            .unwrap();
        assert_eq!(spotify.volume.as_percent(), 25);
        assert!(spotify.muted);

        // If a new snapshot drops the dragged session, the stale drag lock is cleared.
        let mut dropped = sample_snapshot();
        dropped.devices[1]
            .sessions
            .retain(|s| s.id.as_str() != "s-chrome");
        state.apply_event(AudioEvent::SnapshotUpdated(dropped));
        assert!(state.active_drag().is_none());
    }

    #[test]
    fn default_device_changed_reorders_devices() {
        let mut state = FlyoutState::new();
        state.apply_event(AudioEvent::SnapshotUpdated(sample_snapshot()));
        assert_eq!(state.visible_devices()[0].id.as_str(), "dev-b");

        state.apply_event(AudioEvent::DefaultDeviceChanged {
            device_id: Some(DeviceId::new("dev-c")),
        });
        assert_eq!(state.visible_devices()[0].id.as_str(), "dev-c");
        assert!(state.visible_devices()[0].is_default);
        assert!(
            !state
                .snapshot()
                .device(&DeviceId::new("dev-b"))
                .unwrap()
                .is_default
        );
    }

    #[test]
    fn scroll_offset_clamps_safely_and_resets_on_expand_or_empty() {
        let mut state = FlyoutState::new();
        state.apply_event(AudioEvent::SnapshotUpdated(sample_snapshot()));

        state.scroll_by(50.0, 120.0);
        assert!((state.scroll_offset() - 50.0).abs() < f32::EPSILON);

        state.scroll_by(200.0, 120.0);
        assert!((state.scroll_offset() - 120.0).abs() < f32::EPSILON);

        state.scroll_by(-500.0, 120.0);
        assert!((state.scroll_offset() - 0.0).abs() < f32::EPSILON);

        state.set_scroll_offset(f32::NAN, 120.0);
        assert!((state.scroll_offset() - 0.0).abs() < f32::EPSILON);

        state.set_scroll_offset(40.0, -10.0);
        assert!((state.scroll_offset() - 0.0).abs() < f32::EPSILON);

        state.set_scroll_offset(40.0, 100.0);
        state.toggle_expanded();
        assert!((state.scroll_offset() - 0.0).abs() < f32::EPSILON);

        state.set_scroll_offset(40.0, 100.0);
        state.apply_event(AudioEvent::SnapshotUpdated(AudioSnapshot::default()));
        assert!((state.scroll_offset() - 0.0).abs() < f32::EPSILON);
        assert!(state.visible_devices().is_empty());
    }

    #[test]
    fn backend_error_is_recorded_and_cleared_on_next_snapshot() {
        let mut state = FlyoutState::new();
        state.apply_event(AudioEvent::BackendError("device invalidated".into()));
        assert_eq!(state.last_error(), Some("device invalidated"));

        state.apply_event(AudioEvent::SnapshotUpdated(sample_snapshot()));
        assert_eq!(state.last_error(), None);
    }
}

//! Pure-Rust declarative layout engine and hit-testing for the audio mixer flyout.
//!
//! Zero Win32 API calls live in this module so every geometry calculation, scroll bound,
//! and hit-test branch is deterministically unit-testable.

use crate::domain::{
    AudioDevice, AudioSession, DeviceId, FlyoutState, IconKey, SessionId, SliderTarget, Volume,
};
use crate::ui::theme::UiMetrics;

/// Axis-aligned rectangle in device-independent pixels (DIPs).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RectDip {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectDip {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn from_xywh(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn center_x(self) -> f32 {
        (self.left + self.right) * 0.5
    }

    pub fn center_y(self) -> f32 {
        (self.top + self.bottom) * 0.5
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    pub fn translate_y(self, dy: f32) -> Self {
        Self {
            left: self.left,
            top: self.top + dy,
            right: self.right,
            bottom: self.bottom + dy,
        }
    }
}

/// Top pinned header bar containing the flyout title and optional expand/collapse chevron.
#[derive(Debug, Clone, PartialEq)]
pub struct HeaderLayout {
    pub rect: RectDip,
    pub title_rect: RectDip,
    pub expand_button: Option<RectDip>,
    pub expanded: bool,
}

/// Layout geometry for a single audio session (app or System Sounds) row.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRowLayout {
    pub device_id: DeviceId,
    pub session_id: SessionId,
    pub display_name: String,
    pub icon_key: IconKey,
    pub volume: Volume,
    pub muted: bool,
    pub is_system_sounds: bool,
    pub row_rect: RectDip,
    pub icon_rect: RectDip,
    pub name_rect: RectDip,
    pub mute_button_rect: RectDip,
    pub slider_rect: RectDip,
    pub slider_track_rect: RectDip,
    pub percent_rect: RectDip,
}

/// Layout geometry for one playback device section (header + master slider + sessions).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceSectionLayout {
    pub device_id: DeviceId,
    pub device_name: String,
    pub is_default: bool,
    pub volume: Volume,
    pub muted: bool,
    pub header_rect: RectDip,
    pub name_rect: RectDip,
    pub default_badge_rect: Option<RectDip>,
    pub percent_rect: RectDip,
    pub master_row_rect: RectDip,
    pub mute_button_rect: RectDip,
    pub slider_rect: RectDip,
    pub slider_track_rect: RectDip,
    pub sessions: Vec<SessionRowLayout>,
    pub divider_rect: Option<RectDip>,
}

/// Complete declarative layout of the flyout window.
#[derive(Debug, Clone, PartialEq)]
pub struct FlyoutLayout {
    pub width_dip: f32,
    pub content_height_dip: f32,
    pub window_height_dip: f32,
    pub viewport_rect: RectDip,
    pub scrollable_content_height_dip: f32,
    pub max_scroll_dip: f32,
    pub header: HeaderLayout,
    pub empty_state_rect: Option<RectDip>,
    pub devices: Vec<DeviceSectionLayout>,
}

/// Interactive element hit by a pointer coordinate.
#[derive(Debug, Clone, PartialEq)]
pub enum HitTarget {
    ExpandToggle,
    DeviceHeader(DeviceId),
    MuteButton(SliderTarget),
    SliderTrack { target: SliderTarget, value: Volume },
    None,
}

/// Computes the complete flyout layout from the domain `FlyoutState` and maximum allowed height.
pub fn compute_layout(state: &FlyoutState, max_height_dip: f32) -> FlyoutLayout {
    let width = UiMetrics::FLYOUT_WIDTH_DIP;
    let pad = UiMetrics::OUTER_PADDING_DIP;
    let inner_left = pad;
    let inner_right = width - pad;
    let inner_width = (inner_right - inner_left).max(0.0);

    // Pinned top header bar.
    let header_rect = RectDip::from_xywh(0.0, 0.0, width, UiMetrics::HEADER_HEIGHT_DIP);
    let expand_button = if state.has_additional_devices() {
        let btn_size = UiMetrics::EXPAND_BUTTON_SIZE_DIP;
        let btn_x = inner_right - btn_size;
        let btn_y = (UiMetrics::HEADER_HEIGHT_DIP - btn_size) * 0.5;
        Some(RectDip::from_xywh(btn_x, btn_y, btn_size, btn_size))
    } else {
        None
    };

    let title_right = expand_button
        .map(|b| b.left - UiMetrics::ITEM_GAP_DIP)
        .unwrap_or(inner_right);
    let title_rect = RectDip::new(inner_left, 0.0, title_right, UiMetrics::HEADER_HEIGHT_DIP);

    let header = HeaderLayout {
        rect: header_rect,
        title_rect,
        expand_button,
        expanded: state.is_expanded(),
    };

    let viewport_top = UiMetrics::HEADER_HEIGHT_DIP;
    let mut cursor_y = viewport_top + 4.0;
    let mut empty_state_rect = None;
    let mut devices_layout = Vec::new();

    if state.snapshot().is_empty() {
        let rect = RectDip::from_xywh(
            inner_left,
            cursor_y,
            inner_width,
            UiMetrics::EMPTY_STATE_HEIGHT_DIP,
        );
        cursor_y = rect.bottom + pad;
        empty_state_rect = Some(rect);
    } else {
        let visible = state.visible_devices();
        let count = visible.len();
        for (idx, device) in visible.into_iter().enumerate() {
            let is_last = idx + 1 == count;
            let section =
                layout_device_section(device, inner_left, inner_right, &mut cursor_y, !is_last);
            devices_layout.push(section);
        }
        cursor_y += pad;
    }

    let content_height_dip = cursor_y;
    let effective_max = if max_height_dip.is_finite() && max_height_dip > 0.0 {
        max_height_dip.max(UiMetrics::MIN_FLYOUT_HEIGHT_DIP)
    } else {
        UiMetrics::MAX_FLYOUT_HEIGHT_DIP
    };
    let window_height_dip =
        content_height_dip.clamp(UiMetrics::MIN_FLYOUT_HEIGHT_DIP, effective_max);
    let viewport_rect = RectDip::new(0.0, viewport_top, width, window_height_dip);
    let scrollable_content_height_dip = (content_height_dip - viewport_top).max(0.0);
    let max_scroll_dip = (scrollable_content_height_dip - viewport_rect.height()).max(0.0);

    FlyoutLayout {
        width_dip: width,
        content_height_dip,
        window_height_dip,
        viewport_rect,
        scrollable_content_height_dip,
        max_scroll_dip,
        header,
        empty_state_rect,
        devices: devices_layout,
    }
}

fn layout_device_section(
    device: &AudioDevice,
    inner_left: f32,
    inner_right: f32,
    cursor_y: &mut f32,
    has_next_device: bool,
) -> DeviceSectionLayout {
    let inner_width = inner_right - inner_left;
    let gap = UiMetrics::ITEM_GAP_DIP;

    // 1. Device header row (device name + optional default badge + master volume percentage).
    let header_rect = RectDip::from_xywh(
        inner_left,
        *cursor_y,
        inner_width,
        UiMetrics::DEVICE_HEADER_HEIGHT_DIP,
    );
    let percent_rect = RectDip::new(
        inner_right - UiMetrics::PERCENT_LABEL_WIDTH_DIP - 4.0,
        header_rect.top,
        inner_right - 4.0,
        header_rect.bottom,
    );

    let (default_badge_rect, name_right) = if device.is_default {
        let badge_w = UiMetrics::DEFAULT_BADGE_WIDTH_DIP;
        let badge_h = UiMetrics::DEFAULT_BADGE_HEIGHT_DIP;
        let badge_right = percent_rect.left - gap;
        let badge_left = badge_right - badge_w;
        let badge_top = header_rect.top + (header_rect.height() - badge_h) * 0.5;
        let badge = RectDip::from_xywh(badge_left, badge_top, badge_w, badge_h);
        (Some(badge), badge_left - gap)
    } else {
        (None, percent_rect.left - gap)
    };

    let name_rect = RectDip::new(
        header_rect.left + 8.0,
        header_rect.top,
        name_right.max(header_rect.left + 8.0),
        header_rect.bottom,
    );
    *cursor_y = header_rect.bottom + 2.0;

    // 2. Device master slider row (mute button + Fluent slider).
    let master_row_rect = RectDip::from_xywh(
        inner_left,
        *cursor_y,
        inner_width,
        UiMetrics::DEVICE_MASTER_ROW_HEIGHT_DIP,
    );
    let mute_size = UiMetrics::MUTE_BUTTON_SIZE_DIP;
    let mute_y = master_row_rect.top + (master_row_rect.height() - mute_size) * 0.5;
    let mute_button_rect = RectDip::from_xywh(inner_left + 4.0, mute_y, mute_size, mute_size);

    let slider_left = mute_button_rect.right + gap + UiMetrics::SLIDER_THUMB_RADIUS_DIP;
    let slider_right = inner_right - 8.0 - UiMetrics::SLIDER_THUMB_RADIUS_DIP;
    let slider_cy = master_row_rect.center_y();
    let slider_rect = RectDip::new(
        slider_left,
        slider_cy - UiMetrics::SLIDER_HIT_HEIGHT_DIP * 0.5,
        slider_right.max(slider_left),
        slider_cy + UiMetrics::SLIDER_HIT_HEIGHT_DIP * 0.5,
    );
    let slider_track_rect = RectDip::new(
        slider_rect.left,
        slider_cy - UiMetrics::SLIDER_TRACK_HEIGHT_DIP * 0.5,
        slider_rect.right,
        slider_cy + UiMetrics::SLIDER_TRACK_HEIGHT_DIP * 0.5,
    );
    *cursor_y = master_row_rect.bottom + 4.0;

    // 3. Audio sessions belonging to this device.
    let mut sessions = Vec::with_capacity(device.sessions.len());
    for session in &device.sessions {
        let row = layout_session_row(session, inner_left, inner_right, *cursor_y);
        *cursor_y = row.row_rect.bottom + 2.0;
        sessions.push(row);
    }

    // 4. Optional divider between multiple expanded devices.
    let divider_rect = if has_next_device {
        *cursor_y += UiMetrics::DEVICE_SECTION_GAP_DIP * 0.5;
        let div = RectDip::from_xywh(
            inner_left + 4.0,
            *cursor_y,
            (inner_width - 8.0).max(0.0),
            UiMetrics::DIVIDER_HEIGHT_DIP,
        );
        *cursor_y = div.bottom + UiMetrics::DEVICE_SECTION_GAP_DIP * 0.5;
        Some(div)
    } else {
        None
    };

    DeviceSectionLayout {
        device_id: device.id.clone(),
        device_name: device.name.clone(),
        is_default: device.is_default,
        volume: device.volume,
        muted: device.muted,
        header_rect,
        name_rect,
        default_badge_rect,
        percent_rect,
        master_row_rect,
        mute_button_rect,
        slider_rect,
        slider_track_rect,
        sessions,
        divider_rect,
    }
}

fn layout_session_row(
    session: &AudioSession,
    inner_left: f32,
    inner_right: f32,
    top_y: f32,
) -> SessionRowLayout {
    let inner_width = inner_right - inner_left;
    let gap = UiMetrics::ITEM_GAP_DIP;
    let row_rect = RectDip::from_xywh(
        inner_left,
        top_y,
        inner_width,
        UiMetrics::SESSION_ROW_HEIGHT_DIP,
    );

    // Clickable App icon button on the left (toggles mute/unmute directly; no separate speaker icon).
    let btn_size = UiMetrics::ICON_BUTTON_SIZE_DIP;
    let btn_x = inner_left + 4.0;
    let btn_y = row_rect.top + (row_rect.height() - btn_size) * 0.5;
    let mute_button_rect = RectDip::from_xywh(btn_x, btn_y, btn_size, btn_size);

    // App icon centered inside the clickable mute button rect.
    let icon_size = UiMetrics::ICON_SIZE_DIP;
    let icon_x = mute_button_rect.left + (btn_size - icon_size) * 0.5;
    let icon_y = mute_button_rect.top + (btn_size - icon_size) * 0.5;
    let icon_rect = RectDip::from_xywh(icon_x, icon_y, icon_size, icon_size);

    // Right column: percentage label vertically centered.
    let percent_rect = RectDip::new(
        inner_right - UiMetrics::PERCENT_LABEL_WIDTH_DIP - 4.0,
        row_rect.top,
        inner_right - 4.0,
        row_rect.bottom,
    );

    // Middle column: top half = app display name, bottom half = Fluent slider.
    let middle_left = mute_button_rect.right + gap;
    let middle_right = percent_rect.left - gap;

    let name_rect = RectDip::new(
        middle_left,
        row_rect.top + 3.0,
        middle_right.max(middle_left),
        row_rect.top + 20.0,
    );

    let slider_left = middle_left + UiMetrics::SLIDER_THUMB_RADIUS_DIP;
    let slider_right = middle_right - UiMetrics::SLIDER_THUMB_RADIUS_DIP;
    let slider_cy = row_rect.top + 32.0;
    let slider_rect = RectDip::new(
        slider_left,
        slider_cy - UiMetrics::SLIDER_HIT_HEIGHT_DIP * 0.5,
        slider_right.max(slider_left),
        slider_cy + UiMetrics::SLIDER_HIT_HEIGHT_DIP * 0.5,
    );
    let slider_track_rect = RectDip::new(
        slider_rect.left,
        slider_cy - UiMetrics::SLIDER_TRACK_HEIGHT_DIP * 0.5,
        slider_rect.right,
        slider_cy + UiMetrics::SLIDER_TRACK_HEIGHT_DIP * 0.5,
    );

    SessionRowLayout {
        device_id: session.device_id.clone(),
        session_id: session.id.clone(),
        display_name: session.display_name.clone(),
        icon_key: session.icon_key.clone(),
        volume: session.volume,
        muted: session.muted,
        is_system_sounds: session.is_system_sounds,
        row_rect,
        icon_rect,
        name_rect,
        mute_button_rect,
        slider_rect,
        slider_track_rect,
        percent_rect,
    }
}

/// Maps a horizontal pointer coordinate `x_dip` within a slider track rectangle to a clamped `Volume`.
pub fn slider_value_at_x(rect: RectDip, x_dip: f32) -> Volume {
    if !x_dip.is_finite() {
        return Volume::MIN;
    }
    let width = rect.width();
    if width <= f32::EPSILON {
        return Volume::MIN;
    }
    Volume::new((x_dip - rect.left) / width)
}

/// Looks up the slider hit rectangle for a given `SliderTarget` (used during captured pointer drags).
pub fn find_slider_rect(layout: &FlyoutLayout, target: &SliderTarget) -> Option<RectDip> {
    match target {
        SliderTarget::Device(device_id) => layout
            .devices
            .iter()
            .find(|d| &d.device_id == device_id)
            .map(|d| d.slider_rect),
        SliderTarget::Session {
            device_id,
            session_id,
        } => layout
            .devices
            .iter()
            .find(|d| &d.device_id == device_id)?
            .sessions
            .iter()
            .find(|s| &s.session_id == session_id)
            .map(|s| s.slider_rect),
    }
}

/// Performs hit-testing at window DIP coordinates `(x_dip, y_dip)` given the current `scroll_offset`.
pub fn hit_test(layout: &FlyoutLayout, x_dip: f32, y_dip: f32, scroll_offset: f32) -> HitTarget {
    if !x_dip.is_finite() || !y_dip.is_finite() {
        return HitTarget::None;
    }

    // 1. Pinned header controls (never scrolled).
    if let Some(expand_rect) = layout.header.expand_button {
        if expand_rect.contains(x_dip, y_dip) {
            return HitTarget::ExpandToggle;
        }
    }

    // 2. Scrollable viewport content.
    if !layout.viewport_rect.contains(x_dip, y_dip) {
        return HitTarget::None;
    }

    let scroll = if scroll_offset.is_finite() {
        scroll_offset.max(0.0)
    } else {
        0.0
    };
    let content_y = y_dip + scroll;

    for device in &layout.devices {
        if device.header_rect.contains(x_dip, content_y) {
            return HitTarget::DeviceHeader(device.device_id.clone());
        }
        if device.mute_button_rect.contains(x_dip, content_y) {
            return HitTarget::MuteButton(SliderTarget::Device(device.device_id.clone()));
        }
        if slider_hit_expanded(device.slider_rect).contains(x_dip, content_y) {
            return HitTarget::SliderTrack {
                target: SliderTarget::Device(device.device_id.clone()),
                value: slider_value_at_x(device.slider_rect, x_dip),
            };
        }

        for session in &device.sessions {
            if session.mute_button_rect.contains(x_dip, content_y) {
                return HitTarget::MuteButton(SliderTarget::Session {
                    device_id: session.device_id.clone(),
                    session_id: session.session_id.clone(),
                });
            }
            if slider_hit_expanded(session.slider_rect).contains(x_dip, content_y) {
                return HitTarget::SliderTrack {
                    target: SliderTarget::Session {
                        device_id: session.device_id.clone(),
                        session_id: session.session_id.clone(),
                    },
                    value: slider_value_at_x(session.slider_rect, x_dip),
                };
            }
        }
    }

    HitTarget::None
}

/// Expands a slider hit rect horizontally by the thumb radius so clicking directly on the thumb
/// at `0%` or `100%` registers cleanly.
fn slider_hit_expanded(rect: RectDip) -> RectDip {
    let r = UiMetrics::SLIDER_THUMB_RADIUS_DIP;
    RectDip::new(rect.left - r, rect.top, rect.right + r, rect.bottom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AudioEvent, AudioSnapshot};

    fn make_session(dev_id: &str, sess_id: &str, name: &str, vol: u8) -> AudioSession {
        AudioSession {
            id: SessionId::new(sess_id),
            device_id: DeviceId::new(dev_id),
            process_id: 100,
            display_name: name.to_string(),
            icon_key: IconKey::DefaultApp,
            volume: Volume::from_percent(vol),
            muted: false,
            is_system_sounds: false,
            is_active: true,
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

    fn multi_device_state() -> FlyoutState {
        let mut state = FlyoutState::new();
        let snap = AudioSnapshot {
            default_device_id: Some(DeviceId::new("dev-1")),
            devices: vec![
                make_device(
                    "dev-1",
                    "Speakers",
                    60,
                    true,
                    vec![
                        make_session("dev-1", "s-1", "Chrome", 80),
                        make_session("dev-1", "s-2", "Spotify", 50),
                    ],
                ),
                make_device(
                    "dev-2",
                    "USB Headset",
                    40,
                    false,
                    vec![make_session("dev-2", "s-3", "Discord", 90)],
                ),
            ],
        };
        state.apply_event(AudioEvent::SnapshotUpdated(snap));
        state
    }

    #[test]
    fn empty_state_layout_has_no_devices_and_no_expand_button() {
        let state = FlyoutState::new();
        let layout = compute_layout(&state, UiMetrics::MAX_FLYOUT_HEIGHT_DIP);

        assert!(layout.empty_state_rect.is_some());
        assert!(layout.devices.is_empty());
        assert!(layout.header.expand_button.is_none());
        assert!((layout.max_scroll_dip - 0.0).abs() < f32::EPSILON);
        assert!(layout.window_height_dip >= UiMetrics::MIN_FLYOUT_HEIGHT_DIP);
    }

    #[test]
    fn collapsed_vs_expanded_layout_and_divider_presence() {
        let mut state = multi_device_state();

        let collapsed = compute_layout(&state, UiMetrics::MAX_FLYOUT_HEIGHT_DIP);
        assert!(collapsed.header.expand_button.is_some());
        assert!(!collapsed.header.expanded);
        assert_eq!(collapsed.devices.len(), 1);
        assert_eq!(collapsed.devices[0].device_id.as_str(), "dev-1");
        assert!(collapsed.devices[0].default_badge_rect.is_some());
        assert!(collapsed.devices[0].divider_rect.is_none());
        assert_eq!(collapsed.devices[0].sessions.len(), 2);

        state.toggle_expanded();
        let expanded = compute_layout(&state, UiMetrics::MAX_FLYOUT_HEIGHT_DIP);
        assert!(expanded.header.expanded);
        assert_eq!(expanded.devices.len(), 2);
        assert!(expanded.devices[0].divider_rect.is_some());
        assert!(expanded.devices[1].default_badge_rect.is_none());
        assert!(expanded.devices[1].divider_rect.is_none());
        assert!(expanded.content_height_dip > collapsed.content_height_dip);
    }

    #[test]
    fn scroll_clamping_when_content_exceeds_max_height() {
        let mut state = FlyoutState::new();
        let sessions = (0..15)
            .map(|i| make_session("dev-1", &format!("s-{i}"), &format!("App {i}"), 50))
            .collect();
        state.apply_event(AudioEvent::SnapshotUpdated(AudioSnapshot {
            default_device_id: Some(DeviceId::new("dev-1")),
            devices: vec![make_device("dev-1", "Speakers", 75, true, sessions)],
        }));

        let layout = compute_layout(&state, 300.0);
        assert!((layout.window_height_dip - 300.0).abs() < f32::EPSILON);
        assert!(layout.content_height_dip > 300.0);
        assert!(layout.max_scroll_dip > 0.0);
        assert!(
            ((layout.scrollable_content_height_dip - layout.viewport_rect.height())
                - layout.max_scroll_dip)
                .abs()
                < 1e-4
        );
    }

    #[test]
    fn slider_x_to_volume_mapping_and_edge_cases() {
        let rect = RectDip::from_xywh(100.0, 20.0, 200.0, 24.0);
        assert_eq!(slider_value_at_x(rect, 50.0), Volume::MIN);
        assert_eq!(slider_value_at_x(rect, 100.0), Volume::MIN);
        assert_eq!(slider_value_at_x(rect, 200.0).as_percent(), 50);
        assert_eq!(slider_value_at_x(rect, 250.0).as_percent(), 75);
        assert_eq!(slider_value_at_x(rect, 300.0), Volume::MAX);
        assert_eq!(slider_value_at_x(rect, 450.0), Volume::MAX);
        assert_eq!(slider_value_at_x(rect, f32::NAN), Volume::MIN);

        let zero_rect = RectDip::from_xywh(10.0, 10.0, 0.0, 24.0);
        assert_eq!(slider_value_at_x(zero_rect, 10.0), Volume::MIN);
    }

    #[test]
    fn hit_test_covers_all_interactive_elements_and_scrolling() {
        let mut state = multi_device_state();
        state.toggle_expanded();
        let layout = compute_layout(&state, 260.0);
        assert!(layout.max_scroll_dip > 0.0);

        // Expand button in pinned header.
        let exp = layout.header.expand_button.unwrap();
        assert_eq!(
            hit_test(&layout, exp.center_x(), exp.center_y(), 0.0),
            HitTarget::ExpandToggle
        );

        // First device header, mute button, and master slider.
        let d0 = &layout.devices[0];
        assert_eq!(
            hit_test(
                &layout,
                d0.header_rect.center_x(),
                d0.header_rect.center_y(),
                0.0
            ),
            HitTarget::DeviceHeader(DeviceId::new("dev-1"))
        );
        assert_eq!(
            hit_test(
                &layout,
                d0.mute_button_rect.center_x(),
                d0.mute_button_rect.center_y(),
                0.0
            ),
            HitTarget::MuteButton(SliderTarget::Device(DeviceId::new("dev-1")))
        );
        let hit = hit_test(
            &layout,
            d0.slider_rect.center_x(),
            d0.slider_rect.center_y(),
            0.0,
        );
        match hit {
            HitTarget::SliderTrack { target, value } => {
                assert_eq!(target, SliderTarget::Device(DeviceId::new("dev-1")));
                assert_eq!(value.as_percent(), 50);
            }
            other => panic!("expected device SliderTrack, got {other:?}"),
        }

        // First session: App icon itself is the mute/unmute target (no extra speaker column).
        let s0 = &d0.sessions[0];
        assert!(s0.mute_button_rect.left < s0.icon_rect.left);
        assert!(s0.mute_button_rect.right > s0.icon_rect.right);
        assert!(s0.mute_button_rect.top < s0.icon_rect.top);
        assert!(s0.mute_button_rect.bottom > s0.icon_rect.bottom);
        assert!((s0.mute_button_rect.center_x() - s0.icon_rect.center_x()).abs() < 1e-4);
        assert!((s0.mute_button_rect.center_y() - s0.icon_rect.center_y()).abs() < 1e-4);
        assert!(
            (s0.name_rect.left - (s0.mute_button_rect.right + UiMetrics::ITEM_GAP_DIP)).abs()
                < 1e-4
        );
        assert!(
            (s0.slider_rect.left - (s0.name_rect.left + UiMetrics::SLIDER_THUMB_RADIUS_DIP)).abs()
                < 1e-4
        );
        assert_eq!(
            hit_test(
                &layout,
                s0.icon_rect.center_x(),
                s0.icon_rect.center_y(),
                0.0
            ),
            HitTarget::MuteButton(SliderTarget::Session {
                device_id: s0.device_id.clone(),
                session_id: s0.session_id.clone(),
            })
        );
        let s_hit = hit_test(
            &layout,
            s0.slider_rect.right,
            s0.slider_rect.center_y(),
            0.0,
        );
        assert_eq!(
            s_hit,
            HitTarget::SliderTrack {
                target: SliderTarget::Session {
                    device_id: s0.device_id.clone(),
                    session_id: s0.session_id.clone(),
                },
                value: Volume::MAX,
            }
        );

        // Second device header is below viewport at scroll=0, reachable after scrolling.
        let d1 = &layout.devices[1];
        let scroll = (d1.header_rect.center_y() - layout.viewport_rect.center_y())
            .clamp(0.0, layout.max_scroll_dip);
        let screen_y = d1.header_rect.center_y() - scroll;
        assert_eq!(
            hit_test(&layout, d1.header_rect.center_x(), screen_y, scroll),
            HitTarget::DeviceHeader(DeviceId::new("dev-2"))
        );

        // find_slider_rect resolves both device and session targets.
        assert_eq!(
            find_slider_rect(&layout, &SliderTarget::Device(DeviceId::new("dev-2"))),
            Some(d1.slider_rect)
        );
        assert_eq!(
            find_slider_rect(
                &layout,
                &SliderTarget::Session {
                    device_id: s0.device_id.clone(),
                    session_id: s0.session_id.clone(),
                }
            ),
            Some(s0.slider_rect)
        );
    }
}

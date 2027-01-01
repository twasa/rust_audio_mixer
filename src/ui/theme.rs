//! Fluent Windows 11 Dark & Light color palettes, typography, and DIP layout metrics.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// Linear RGBA color in `[0.0, 1.0]` channel range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorF {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl ColorF {
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgb_u8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    pub const fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

/// Fluent Windows 11 color palette for the audio mixer flyout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiTheme {
    pub dark: bool,
    /// Subtle translucent tint composited over the DWM Acrylic/Mica backdrop.
    pub panel_tint: ColorF,
    /// Elevated subtle surface for cards / headers.
    pub card_bg: ColorF,
    /// Hover highlight for interactive rows and buttons.
    pub card_hover: ColorF,
    /// Primary label text color.
    pub text_primary: ColorF,
    /// Secondary / percentage / muted text color.
    pub text_secondary: ColorF,
    /// Accent color used for active slider fill and default indicator.
    pub accent: ColorF,
    /// Accent color when hovered or actively dragged.
    pub accent_hover: ColorF,
    /// Unfilled slider track color.
    pub slider_track: ColorF,
    /// Outer ring of the Fluent circular slider thumb.
    pub slider_thumb_outer: ColorF,
    /// Inner dot of the Fluent circular slider thumb.
    pub slider_thumb_inner: ColorF,
    /// Color used to indicate a muted device or session.
    pub muted_indicator: ColorF,
    /// Subtle hairline divider between device sections.
    pub divider: ColorF,
    /// Pill background for the active default device badge.
    pub default_badge_bg: ColorF,
    /// Text color inside the default device badge.
    pub default_badge_text: ColorF,
    /// Subtle highlight on the active default device header.
    pub default_device_highlight: ColorF,
    /// Scrollbar thumb color when content overflows.
    pub scrollbar_thumb: ColorF,
}

impl UiTheme {
    /// Windows 11 Fluent Dark palette.
    pub const fn dark() -> Self {
        Self {
            dark: true,
            panel_tint: ColorF::from_rgb_u8(32, 32, 32, 0.72),
            card_bg: ColorF::from_rgb_u8(255, 255, 255, 0.04),
            card_hover: ColorF::from_rgb_u8(255, 255, 255, 0.08),
            text_primary: ColorF::from_rgb_u8(255, 255, 255, 0.96),
            text_secondary: ColorF::from_rgb_u8(210, 210, 210, 0.72),
            accent: ColorF::from_rgb_u8(96, 205, 255, 1.0),
            accent_hover: ColorF::from_rgb_u8(122, 215, 255, 1.0),
            slider_track: ColorF::from_rgb_u8(255, 255, 255, 0.24),
            slider_thumb_outer: ColorF::from_rgb_u8(69, 69, 69, 1.0),
            slider_thumb_inner: ColorF::from_rgb_u8(96, 205, 255, 1.0),
            muted_indicator: ColorF::from_rgb_u8(255, 153, 164, 0.95),
            divider: ColorF::from_rgb_u8(255, 255, 255, 0.10),
            default_badge_bg: ColorF::from_rgb_u8(96, 205, 255, 0.18),
            default_badge_text: ColorF::from_rgb_u8(153, 224, 255, 1.0),
            default_device_highlight: ColorF::from_rgb_u8(96, 205, 255, 0.08),
            scrollbar_thumb: ColorF::from_rgb_u8(255, 255, 255, 0.30),
        }
    }

    /// Windows 11 Fluent Light palette.
    pub const fn light() -> Self {
        Self {
            dark: false,
            panel_tint: ColorF::from_rgb_u8(243, 243, 243, 0.78),
            card_bg: ColorF::from_rgb_u8(255, 255, 255, 0.55),
            card_hover: ColorF::from_rgb_u8(0, 0, 0, 0.05),
            text_primary: ColorF::from_rgb_u8(24, 24, 24, 0.95),
            text_secondary: ColorF::from_rgb_u8(92, 92, 92, 0.85),
            accent: ColorF::from_rgb_u8(0, 103, 192, 1.0),
            accent_hover: ColorF::from_rgb_u8(0, 90, 168, 1.0),
            slider_track: ColorF::from_rgb_u8(0, 0, 0, 0.22),
            slider_thumb_outer: ColorF::from_rgb_u8(255, 255, 255, 1.0),
            slider_thumb_inner: ColorF::from_rgb_u8(0, 103, 192, 1.0),
            muted_indicator: ColorF::from_rgb_u8(196, 43, 28, 0.95),
            divider: ColorF::from_rgb_u8(0, 0, 0, 0.09),
            default_badge_bg: ColorF::from_rgb_u8(0, 103, 192, 0.14),
            default_badge_text: ColorF::from_rgb_u8(0, 82, 155, 1.0),
            default_device_highlight: ColorF::from_rgb_u8(0, 103, 192, 0.07),
            scrollbar_thumb: ColorF::from_rgb_u8(0, 0, 0, 0.28),
        }
    }

    pub const fn from_dark_mode(dark: bool) -> Self {
        if dark {
            Self::dark()
        } else {
            Self::light()
        }
    }
}

/// Device-independent pixel (DIP) geometry and typography metrics for the flyout.
pub struct UiMetrics;

impl UiMetrics {
    pub const FLYOUT_WIDTH_DIP: f32 = 360.0;
    pub const MAX_FLYOUT_HEIGHT_DIP: f32 = 560.0;
    pub const MIN_FLYOUT_HEIGHT_DIP: f32 = 120.0;

    pub const OUTER_PADDING_DIP: f32 = 12.0;
    pub const HEADER_HEIGHT_DIP: f32 = 40.0;
    pub const EXPAND_BUTTON_SIZE_DIP: f32 = 28.0;

    pub const DEVICE_HEADER_HEIGHT_DIP: f32 = 34.0;
    pub const DEVICE_MASTER_ROW_HEIGHT_DIP: f32 = 38.0;
    pub const SESSION_ROW_HEIGHT_DIP: f32 = 46.0;
    pub const EMPTY_STATE_HEIGHT_DIP: f32 = 96.0;

    pub const DEVICE_SECTION_GAP_DIP: f32 = 10.0;
    pub const DIVIDER_HEIGHT_DIP: f32 = 1.0;

    pub const ICON_SIZE_DIP: f32 = 24.0;
    pub const ICON_BUTTON_SIZE_DIP: f32 = 32.0;
    pub const MUTE_BUTTON_SIZE_DIP: f32 = 28.0;
    pub const PERCENT_LABEL_WIDTH_DIP: f32 = 38.0;
    pub const DEFAULT_BADGE_WIDTH_DIP: f32 = 54.0;
    pub const DEFAULT_BADGE_HEIGHT_DIP: f32 = 18.0;
    pub const ITEM_GAP_DIP: f32 = 8.0;

    pub const SLIDER_TRACK_HEIGHT_DIP: f32 = 4.0;
    pub const SLIDER_HIT_HEIGHT_DIP: f32 = 24.0;
    pub const SLIDER_THUMB_RADIUS_DIP: f32 = 8.0;
    pub const SLIDER_THUMB_INNER_RADIUS_DIP: f32 = 4.5;
    pub const SLIDER_THUMB_HOVER_INNER_RADIUS_DIP: f32 = 5.5;

    pub const CARD_CORNER_RADIUS_DIP: f32 = 6.0;
    pub const SCROLLBAR_WIDTH_DIP: f32 = 4.0;
    pub const SCROLLBAR_MARGIN_DIP: f32 = 3.0;
    pub const SCROLL_STEP_DIP: f32 = 44.0;

    pub const FONT_FAMILY: &'static str = "Segoe UI Variable Text";
    pub const FONT_SIZE_TITLE_DIP: f32 = 13.5;
    pub const FONT_SIZE_DEVICE_DIP: f32 = 13.0;
    pub const FONT_SIZE_SESSION_DIP: f32 = 12.0;
    pub const FONT_SIZE_PERCENT_DIP: f32 = 12.0;
    pub const FONT_SIZE_BADGE_DIP: f32 = 10.5;
    pub const FONT_SIZE_EMPTY_DIP: f32 = 13.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_and_light_themes_reflect_mode_flag() {
        let dark = UiTheme::from_dark_mode(true);
        let light = UiTheme::from_dark_mode(false);
        assert!(dark.dark);
        assert!(!light.dark);
        assert!(dark.text_primary.r > 0.9);
        assert!(light.text_primary.r < 0.2);
    }

    #[test]
    fn color_converts_to_d2d() {
        let c = ColorF::from_rgb_u8(255, 0, 128, 0.5);
        let d2d = c.to_d2d();
        assert!((d2d.r - 1.0).abs() < f32::EPSILON);
        assert!((d2d.g - 0.0).abs() < f32::EPSILON);
        assert!((d2d.b - (128.0 / 255.0)).abs() < 1e-6);
        assert!((d2d.a - 0.5).abs() < f32::EPSILON);
    }
}

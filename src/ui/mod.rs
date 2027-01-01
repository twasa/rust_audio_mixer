//! Win32 HWND + Direct2D / DirectWrite / DirectComposition flyout UI and layout engine.

pub mod layout;
pub mod renderer;
pub mod theme;
pub mod window;

pub use layout::{
    compute_layout, find_slider_rect, hit_test, slider_value_at_x, DeviceSectionLayout,
    FlyoutLayout, HeaderLayout, HitTarget, RectDip, SessionRowLayout,
};
pub use renderer::{FlyoutRenderer, RenderContext, UiError, UiIconBitmap, UiResult};
pub use theme::{ColorF, UiMetrics, UiTheme};
pub use window::{
    compute_flyout_rect, FlyoutController, FlyoutWindow, UiHost, FLYOUT_WINDOW_CLASS,
};

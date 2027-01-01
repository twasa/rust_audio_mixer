//! Win32 Flyout window hosting the Direct2D/DirectComposition surface and pointer/keyboard input.

use std::cell::RefCell;
use std::pin::Pin;
use std::sync::Once;

use tracing::{debug, error, warn};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, IsWindowVisible, LoadCursorW, PostQuitMessage, RegisterClassExW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WA_INACTIVE, WHEEL_DELTA, WM_ACTIVATE, WM_DPICHANGED,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT,
    WM_SETTINGCHANGE, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

use crate::domain::{AudioCommand, AudioEvent, FlyoutState, IconKey, SliderTarget};
use crate::ui::layout::{
    compute_layout, find_slider_rect, hit_test, slider_value_at_x, FlyoutLayout, HitTarget,
};
use crate::ui::renderer::{FlyoutRenderer, RenderContext, UiError, UiIconBitmap, UiResult};
use crate::ui::theme::{UiMetrics, UiTheme};

/// Win32 window class name registered for the flyout window.
pub const FLYOUT_WINDOW_CLASS: &str = "RustAudioMixerFlyoutWindow";

const WINDOW_CLASS_NAME: PCWSTR = w!("RustAudioMixerFlyoutWindow");
const DEFAULT_MARGIN_DIP: f32 = 12.0;

/// Host callbacks injected by `src/app/` so `src/ui/` stays decoupled from `audio` and `platform`.
pub trait UiHost {
    /// Dispatches a domain `AudioCommand` to the audio worker.
    fn on_audio_command(&mut self, command: AudioCommand);

    /// Resolves an `IconKey` into a premultiplied BGRA bitmap for Direct2D rendering.
    fn resolve_icon(&mut self, key: &IconKey) -> Option<UiIconBitmap>;

    /// Applies platform DWM backdrop (Mica/Acrylic + rounded corners) to the flyout `HWND`.
    fn apply_backdrop(&mut self, hwnd: HWND, dark: bool);

    /// Returns whether Windows is currently configured for dark app mode.
    fn is_system_dark_mode(&mut self) -> bool;

    /// Handles application-defined messages delivered to the flyout `HWND` (such as tray icon
    /// notifications, `TaskbarCreated`, or `WM_APP_AUDIO_EVENT`).
    ///
    /// Return `Some(LRESULT)` if handled, or `None` to fall through to default processing.
    fn on_custom_message(
        &mut self,
        ctrl: &mut FlyoutController,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        let _ = (ctrl, msg, wparam, lparam);
        None
    }
}

/// Computes the screen-space `RECT` for the flyout near `anchor` inside `work_area` without
/// clipping off-screen, handling bottom, top, left, and right taskbar placements.
pub fn compute_flyout_rect(
    anchor: POINT,
    work_area: RECT,
    width_px: i32,
    height_px: i32,
    margin_px: i32,
) -> RECT {
    let margin = margin_px.max(0);
    let work_w = (work_area.right - work_area.left).max(1);
    let work_h = (work_area.bottom - work_area.top).max(1);
    let width = width_px.max(1).min(work_w);
    let height = height_px.max(1).min(work_h);

    let min_left = (work_area.left + margin).min(work_area.right - width);
    let max_left = (work_area.right - margin - width).max(work_area.left);
    let min_top = (work_area.top + margin).min(work_area.bottom - height);
    let max_top = (work_area.bottom - margin - height).max(work_area.top);

    let (raw_left, raw_top) = if anchor.y >= work_area.bottom {
        // Bottom taskbar (most common): right-aligned near anchor, sitting just above work_area.bottom.
        let left = anchor.x - width / 2;
        let top = work_area.bottom - margin - height;
        (left, top)
    } else if anchor.y <= work_area.top {
        // Top taskbar: below work_area.top.
        let left = anchor.x - width / 2;
        let top = work_area.top + margin;
        (left, top)
    } else if anchor.x <= work_area.left {
        // Left taskbar: to the right of work_area.left.
        let left = work_area.left + margin;
        let top = anchor.y - height / 2;
        (left, top)
    } else if anchor.x >= work_area.right {
        // Right taskbar: to the left of work_area.right.
        let left = work_area.right - margin - width;
        let top = anchor.y - height / 2;
        (left, top)
    } else {
        // Anchor inside work area: anchor near bottom-right of cursor/tray point.
        let left = anchor.x - width / 2;
        let top = anchor.y - height - margin;
        (left, top)
    };

    let left = raw_left.clamp(min_left, max_left);
    let top = raw_top.clamp(min_top, max_top);

    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

/// Controller exposed to `UiHost::on_custom_message` and `FlyoutWindow` callers to manipulate
/// flyout visibility, state, theme, and rendering.
pub struct FlyoutController {
    hwnd: HWND,
    state: FlyoutState,
    layout: FlyoutLayout,
    theme: UiTheme,
    dpi: f32,
    hover: HitTarget,
    tracking_mouse_leave: bool,
    last_anchor: Option<POINT>,
    renderer: Option<FlyoutRenderer>,
}

impl FlyoutController {
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn state(&self) -> &FlyoutState {
        &self.state
    }

    pub fn theme(&self) -> &UiTheme {
        &self.theme
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    /// Shows the flyout positioned cleanly next to `anchor` (in physical screen pixels) and focuses it.
    pub fn show_at<H: UiHost>(&mut self, anchor: POINT, host: &mut H) {
        self.last_anchor = Some(anchor);
        self.state.reset_scroll();
        self.hover = HitTarget::None;

        let raw_dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if raw_dpi > 0 {
            self.dpi = raw_dpi as f32;
        }

        self.recompute_layout_and_resize(Some(anchor));
        self.ensure_renderer();

        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.render_now(host);
    }

    /// Hides the flyout and releases any active slider drag capture.
    pub fn hide(&mut self) {
        if self.state.active_drag().is_some() {
            self.state.end_drag();
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.hover = HitTarget::None;
        self.tracking_mouse_leave = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Toggles flyout visibility at `anchor`.
    pub fn toggle_at<H: UiHost>(&mut self, anchor: POINT, host: &mut H) {
        if self.is_visible() {
            self.hide();
        } else {
            self.show_at(anchor, host);
        }
    }

    /// Applies an `AudioEvent` from the backend, recomputing layout and repainting if visible.
    pub fn apply_audio_event<H: UiHost>(&mut self, event: AudioEvent, host: &mut H) {
        self.state.apply_event(event);
        let prev_height = self.layout.window_height_dip;
        self.recompute_layout();
        if (self.layout.window_height_dip - prev_height).abs() > 0.5 && self.is_visible() {
            self.reposition_current_anchor();
        }
        if self.is_visible() {
            self.render_now(host);
        }
    }

    /// Updates the dark/light theme palette, notifies DWM backdrop, and repaints if visible.
    pub fn set_dark_mode<H: UiHost>(&mut self, dark: bool, host: &mut H) {
        if self.theme.dark == dark {
            return;
        }
        self.theme = UiTheme::from_dark_mode(dark);
        host.apply_backdrop(self.hwnd, dark);
        if self.is_visible() {
            self.render_now(host);
        }
    }

    /// Clears cached GPU icon bitmaps so subsequent renders re-resolve icons from the host.
    pub fn invalidate_icons(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            renderer.clear_icon_cache();
        }
    }

    /// Posts `WM_QUIT` to exit the UI message loop cleanly.
    pub fn request_exit(&self) {
        unsafe {
            PostQuitMessage(0);
        }
    }

    fn dpi_scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    fn px_to_dip(&self, px: i32) -> f32 {
        px as f32 / self.dpi_scale()
    }

    fn dip_to_px(&self, dip: f32) -> i32 {
        (dip * self.dpi_scale()).round() as i32
    }

    fn recompute_layout(&mut self) {
        self.layout = compute_layout(&self.state, UiMetrics::MAX_FLYOUT_HEIGHT_DIP);
        let current_scroll = self.state.scroll_offset();
        self.state
            .set_scroll_offset(current_scroll, self.layout.max_scroll_dip);
    }

    fn recompute_layout_and_resize(&mut self, anchor: Option<POINT>) {
        self.recompute_layout();
        let width_px = self.dip_to_px(self.layout.width_dip).max(1);
        let height_px = self.dip_to_px(self.layout.window_height_dip).max(1);

        if let Some(pt) = anchor.or(self.last_anchor) {
            let work_area = monitor_work_area(pt);
            let margin_px = self.dip_to_px(DEFAULT_MARGIN_DIP);
            let rect = compute_flyout_rect(pt, work_area, width_px, height_px, margin_px);
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOACTIVATE,
                );
            }
        } else {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    width_px,
                    height_px,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        if let Some(renderer) = &mut self.renderer {
            if let Err(err) = renderer.resize(width_px as u32, height_px as u32, self.dpi) {
                warn!("FlyoutRenderer::resize failed: {err}");
            }
        }
    }

    fn reposition_current_anchor(&mut self) {
        let anchor = self.last_anchor;
        self.recompute_layout_and_resize(anchor);
    }

    fn ensure_renderer(&mut self) {
        if self.renderer.is_some() {
            return;
        }
        let width_px = self.dip_to_px(self.layout.width_dip).max(1) as u32;
        let height_px = self.dip_to_px(self.layout.window_height_dip).max(1) as u32;
        match FlyoutRenderer::new(self.hwnd, width_px, height_px, self.dpi) {
            Ok(renderer) => {
                debug!(
                    "Lazily initialized FlyoutRenderer ({width_px}x{height_px}px, dpi={})",
                    self.dpi
                );
                self.renderer = Some(renderer);
            }
            Err(err) => {
                error!("Failed to initialize FlyoutRenderer: {err}");
            }
        }
    }

    fn render_now<H: UiHost>(&mut self, host: &mut H) {
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        let ctx = RenderContext {
            layout: &self.layout,
            state: &self.state,
            theme: &self.theme,
            hover: &self.hover,
        };
        if let Err(err) = renderer.render(&ctx, |key| host.resolve_icon(key)) {
            error!("FlyoutRenderer::render failed: {err}");
        }
    }

    fn handle_mouse_move<H: UiHost>(&mut self, x_px: i32, y_px: i32, host: &mut H) {
        if !self.tracking_mouse_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking_mouse_leave = true;
        }

        let x_dip = self.px_to_dip(x_px);
        let y_dip = self.px_to_dip(y_px);

        if let Some(drag) = self.state.active_drag().cloned() {
            if let Some(slider_rect) = find_slider_rect(&self.layout, &drag.target) {
                let volume = slider_value_at_x(slider_rect, x_dip);
                if let Some(cmd) = self.state.update_drag(volume) {
                    host.on_audio_command(cmd);
                    self.recompute_layout();
                    self.render_now(host);
                }
            }
            return;
        }

        let next_hover = hit_test(&self.layout, x_dip, y_dip, self.state.scroll_offset());
        if next_hover != self.hover {
            self.hover = next_hover;
            self.render_now(host);
        }
    }

    fn handle_lbutton_down<H: UiHost>(&mut self, x_px: i32, y_px: i32, host: &mut H) {
        let x_dip = self.px_to_dip(x_px);
        let y_dip = self.px_to_dip(y_px);
        let hit = hit_test(&self.layout, x_dip, y_dip, self.state.scroll_offset());

        match hit {
            HitTarget::ExpandToggle => {
                self.state.toggle_expanded();
                self.reposition_current_anchor();
                self.hover = hit_test(&self.layout, x_dip, y_dip, self.state.scroll_offset());
                self.render_now(host);
            }
            HitTarget::DeviceHeader(device_id) => {
                let already_default = self
                    .state
                    .snapshot()
                    .device(&device_id)
                    .is_some_and(|d| d.is_default);
                if !already_default {
                    host.on_audio_command(AudioCommand::SetDefaultDevice { device_id });
                }
            }
            HitTarget::MuteButton(target) => {
                if let Some(cmd) = self.toggle_mute_command(&target) {
                    host.on_audio_command(cmd);
                }
            }
            HitTarget::SliderTrack { target, value } => {
                let cmd = self.state.begin_drag(target, value);
                unsafe {
                    SetCapture(self.hwnd);
                }
                host.on_audio_command(cmd);
                self.recompute_layout();
                self.render_now(host);
            }
            HitTarget::None => {}
        }
    }

    fn handle_lbutton_up<H: UiHost>(&mut self, host: &mut H) {
        if self.state.active_drag().is_some() {
            self.state.end_drag();
            unsafe {
                let _ = ReleaseCapture();
            }
            self.render_now(host);
        }
    }

    fn handle_mouse_wheel<H: UiHost>(&mut self, wheel_delta: i16, host: &mut H) {
        if self.layout.max_scroll_dip <= 0.0 {
            return;
        }
        let steps = -(f32::from(wheel_delta) / WHEEL_DELTA as f32);
        let prev = self.state.scroll_offset();
        self.state.scroll_by(
            steps * UiMetrics::SCROLL_STEP_DIP,
            self.layout.max_scroll_dip,
        );
        if (self.state.scroll_offset() - prev).abs() > 0.01 {
            self.render_now(host);
        }
    }

    fn handle_dpi_changed<H: UiHost>(&mut self, new_dpi: f32, host: &mut H) {
        let new_dpi = new_dpi.max(96.0);
        if (self.dpi - new_dpi).abs() <= 0.01 {
            return;
        }
        self.dpi = new_dpi;
        self.reposition_current_anchor();
        if self.is_visible() {
            self.render_now(host);
        }
    }

    fn toggle_mute_command(&self, target: &SliderTarget) -> Option<AudioCommand> {
        match target {
            SliderTarget::Device(device_id) => {
                let device = self.state.snapshot().device(device_id)?;
                Some(AudioCommand::SetDeviceMute {
                    device_id: device_id.clone(),
                    muted: !device.muted,
                })
            }
            SliderTarget::Session {
                device_id,
                session_id,
            } => {
                let session = self
                    .state
                    .snapshot()
                    .device(device_id)?
                    .sessions
                    .iter()
                    .find(|s| &s.id == session_id)?;
                Some(AudioCommand::SetSessionMute {
                    device_id: device_id.clone(),
                    session_id: session_id.clone(),
                    muted: !session.muted,
                })
            }
        }
    }
}

struct WindowInner<H: UiHost> {
    host: H,
    ctrl: FlyoutController,
}

/// Owned native Win32 Flyout window.
pub struct FlyoutWindow<H: UiHost> {
    hwnd: HWND,
    inner: Pin<Box<RefCell<WindowInner<H>>>>,
}

impl<H: UiHost> FlyoutWindow<H> {
    /// Registers the window class (once) and creates the hidden Win32 Flyout window.
    ///
    /// The Direct3D11 / Direct2D / DirectComposition renderer is lazily initialized on first
    /// `show_at` to keep idle tray memory usage minimal.
    pub fn create(mut host: H) -> UiResult<Self> {
        register_window_class::<H>()?;

        let hinstance = unsafe { GetModuleHandleW(None)? };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
                WINDOW_CLASS_NAME,
                w!("Rust Audio Mixer"),
                WS_POPUP,
                0,
                0,
                UiMetrics::FLYOUT_WIDTH_DIP as i32,
                UiMetrics::MIN_FLYOUT_HEIGHT_DIP as i32,
                None,
                None,
                hinstance,
                None,
            )?
        };
        if hwnd.0.is_null() {
            return Err(UiError::InvalidWindowHandle);
        }

        let raw_dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if raw_dpi == 0 { 96.0 } else { raw_dpi as f32 };
        let dark = host.is_system_dark_mode();
        let theme = UiTheme::from_dark_mode(dark);
        host.apply_backdrop(hwnd, dark);

        let state = FlyoutState::new();
        let layout = compute_layout(&state, UiMetrics::MAX_FLYOUT_HEIGHT_DIP);

        let inner = Box::pin(RefCell::new(WindowInner {
            host,
            ctrl: FlyoutController {
                hwnd,
                state,
                layout,
                theme,
                dpi,
                hover: HitTarget::None,
                tracking_mouse_leave: false,
                last_anchor: None,
                renderer: None,
            },
        }));

        let ptr: *const RefCell<WindowInner<H>> = &*inner;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        }

        debug!(
            "Created FlyoutWindow (hwnd={:?}, dpi={dpi}, dark={dark})",
            hwnd.0
        );
        Ok(Self { hwnd, inner })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Gives mutable access to both the `UiHost` and `FlyoutController` on the UI thread.
    pub fn with_inner_mut<R>(&self, f: impl FnOnce(&mut H, &mut FlyoutController) -> R) -> R {
        let mut guard = self.inner.borrow_mut();
        let inner = &mut *guard;
        f(&mut inner.host, &mut inner.ctrl)
    }

    /// Shows the flyout positioned cleanly next to `anchor`.
    pub fn show_at(&self, anchor: POINT) {
        self.with_inner_mut(|host, ctrl| ctrl.show_at(anchor, host));
    }

    /// Hides the flyout.
    pub fn hide(&self) {
        self.with_inner_mut(|_, ctrl| ctrl.hide());
    }

    /// Toggles flyout visibility at `anchor`.
    pub fn toggle_at(&self, anchor: POINT) {
        self.with_inner_mut(|host, ctrl| ctrl.toggle_at(anchor, host));
    }

    /// Applies an `AudioEvent` from the backend worker.
    pub fn apply_audio_event(&self, event: AudioEvent) {
        self.with_inner_mut(|host, ctrl| ctrl.apply_audio_event(event, host));
    }

    /// Runs the standard Win32 STA message loop until `WM_QUIT` is received.
    pub fn run_message_loop(&self) {
        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

impl<H: UiHost> Drop for FlyoutWindow<H> {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn register_window_class<H: UiHost>() -> UiResult<()> {
    static REGISTER_ONCE: Once = Once::new();
    let mut reg_error: Option<UiError> = None;

    REGISTER_ONCE.call_once(|| {
        let result = (|| -> UiResult<()> {
            let hinstance = unsafe { GetModuleHandleW(None)? };
            let cursor = unsafe { LoadCursorW(None, IDC_ARROW)? };
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc::<H>),
                hInstance: hinstance.into(),
                hCursor: cursor,
                lpszClassName: WINDOW_CLASS_NAME,
                ..Default::default()
            };
            let atom = unsafe { RegisterClassExW(&wc) };
            if atom == 0 {
                return Err(UiError::Windows(windows::core::Error::from_win32()));
            }
            Ok(())
        })();
        if let Err(err) = result {
            reg_error = Some(err);
        }
    });

    if let Some(err) = reg_error {
        return Err(err);
    }
    Ok(())
}

unsafe extern "system" fn wnd_proc<H: UiHost>(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<WindowInner<H>>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let cell = &*ptr;
    let Ok(mut guard) = cell.try_borrow_mut() else {
        // Re-entrant synchronous Win32 callback (e.g. from ShowWindow/SetWindowPos).
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let inner = &mut *guard;

    // Allow the host to intercept app-defined messages (tray icon, audio events, TaskbarCreated).
    if let Some(result) = inner
        .host
        .on_custom_message(&mut inner.ctrl, msg, wparam, lparam)
    {
        return result;
    }

    match msg {
        WM_PAINT => {
            inner.ctrl.render_now(&mut inner.host);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let (x, y) = unpack_lparam_xy(lparam);
            inner.ctrl.handle_mouse_move(x, y, &mut inner.host);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            inner.ctrl.tracking_mouse_leave = false;
            if inner.ctrl.state.active_drag().is_none() && inner.ctrl.hover != HitTarget::None {
                inner.ctrl.hover = HitTarget::None;
                inner.ctrl.render_now(&mut inner.host);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = unpack_lparam_xy(lparam);
            inner.ctrl.handle_lbutton_down(x, y, &mut inner.host);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            inner.ctrl.handle_lbutton_up(&mut inner.host);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
            inner.ctrl.handle_mouse_wheel(delta, &mut inner.host);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let state = (wparam.0 & 0xFFFF) as u32;
            if state == WA_INACTIVE {
                inner.ctrl.hide();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                inner.ctrl.hide();
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u16 as f32;
            inner.ctrl.handle_dpi_changed(new_dpi, &mut inner.host);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if is_immersive_color_set(lparam) {
                let dark = inner.host.is_system_dark_mode();
                inner.ctrl.set_dark_mode(dark, &mut inner.host);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn unpack_lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let raw = lparam.0 as u32;
    let x = (raw & 0xFFFF) as u16 as i16 as i32;
    let y = ((raw >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

fn is_immersive_color_set(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    let ptr = lparam.0 as *const u16;
    // Compare UTF-16 null-terminated string against "ImmersiveColorSet" without allocating.
    const TARGET: &[u16] = &[
        b'I' as u16,
        b'm' as u16,
        b'm' as u16,
        b'e' as u16,
        b'r' as u16,
        b's' as u16,
        b'i' as u16,
        b'v' as u16,
        b'e' as u16,
        b'C' as u16,
        b'o' as u16,
        b'l' as u16,
        b'o' as u16,
        b'r' as u16,
        b'S' as u16,
        b'e' as u16,
        b't' as u16,
        0,
    ];
    for (idx, &expected) in TARGET.iter().enumerate() {
        let actual = unsafe { *ptr.add(idx) };
        if actual != expected {
            return false;
        }
    }
    true
}

fn monitor_work_area(point: POINT) -> RECT {
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            return info.rcWork;
        }
    }
    RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work_area_1080p() -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    }

    #[test]
    fn bottom_taskbar_positions_above_work_area_and_clamps_right_edge() {
        let wa = work_area_1080p();
        let anchor = POINT { x: 1850, y: 1060 };
        let r = compute_flyout_rect(anchor, wa, 360, 400, 12);

        assert_eq!(r.right, wa.right - 12);
        assert_eq!(r.left, r.right - 360);
        assert_eq!(r.bottom, wa.bottom - 12);
        assert_eq!(r.top, r.bottom - 400);
    }

    #[test]
    fn top_taskbar_positions_below_work_area_top() {
        let wa = RECT {
            left: 0,
            top: 40,
            right: 1920,
            bottom: 1080,
        };
        let anchor = POINT { x: 1700, y: 20 };
        let r = compute_flyout_rect(anchor, wa, 360, 300, 12);

        assert_eq!(r.top, wa.top + 12);
        assert_eq!(r.bottom, r.top + 300);
        assert_eq!(r.left, 1700 - 180);
        assert_eq!(r.right, r.left + 360);
    }

    #[test]
    fn left_and_right_taskbar_positions_inside_work_area() {
        let wa_left = RECT {
            left: 60,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let r_left = compute_flyout_rect(POINT { x: 30, y: 1020 }, wa_left, 360, 300, 12);
        assert_eq!(r_left.left, wa_left.left + 12);
        assert_eq!(r_left.bottom, wa_left.bottom - 12);

        let wa_right = RECT {
            left: 0,
            top: 0,
            right: 1860,
            bottom: 1080,
        };
        let r_right = compute_flyout_rect(POINT { x: 1890, y: 500 }, wa_right, 360, 300, 12);
        assert_eq!(r_right.right, wa_right.right - 12);
        assert_eq!(r_right.top, 500 - 150);
    }

    #[test]
    fn oversized_flyout_clamps_without_clipping_off_screen() {
        let small_wa = RECT {
            left: 100,
            top: 100,
            right: 400,
            bottom: 350,
        };
        let r = compute_flyout_rect(POINT { x: 380, y: 370 }, small_wa, 360, 500, 12);
        assert!(r.left >= small_wa.left);
        assert!(r.right <= small_wa.right);
        assert!(r.top >= small_wa.top);
        assert!(r.bottom <= small_wa.bottom);
    }
}

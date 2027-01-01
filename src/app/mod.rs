//! Application composition root wiring the STA UI loop, system tray, and MTA audio worker.

use std::sync::mpsc::Receiver;
use std::sync::Arc;

use tracing::{debug, error, info, warn};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, PostMessageW, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP, WM_RBUTTONUP,
};

use crate::audio::AudioEngineHandle;
use crate::domain::{AudioCommand, AudioEvent, IconKey};
use crate::platform::{
    apply_window_backdrop, detect_system_theme, is_autostart_enabled, notify_existing_instance,
    set_autostart_enabled, show_flyout_message, IconResolver, SingleInstanceGuard, SystemTheme,
    TrayIcon, TrayMenuAction, SINGLE_INSTANCE_MUTEX_NAME, WM_TRAY_ICON,
};
use crate::ui::{FlyoutController, FlyoutWindow, UiHost, UiIconBitmap, FLYOUT_WINDOW_CLASS};

/// Custom Win32 message posted by the audio MTA worker to wake the STA UI thread.
pub const WM_APP_AUDIO_EVENT: u32 = WM_APP + 2;

/// RAII guard ensuring `CoInitializeEx(COINIT_APARTMENTTHREADED)` is paired with `CoUninitialize`.
struct ComStaGuard {
    initialized: bool,
}

impl ComStaGuard {
    fn init() -> Result<Self, windows::core::Error> {
        // SAFETY: Called once on the main UI thread before any Win32 Shell / COM calls.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_err() {
            return Err(windows::core::Error::from(hr));
        }
        Ok(Self { initialized: true })
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Paired with successful `CoInitializeEx` on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Host bridging `src/ui/` callbacks to `src/audio/` and `src/platform/`.
struct AppHost {
    audio: Option<AudioEngineHandle>,
    audio_rx: Option<Receiver<AudioEvent>>,
    tray: Option<TrayIcon>,
    icon_resolver: IconResolver,
}

impl AppHost {
    fn new() -> Self {
        Self {
            audio: None,
            audio_rx: None,
            tray: None,
            icon_resolver: IconResolver::new(),
        }
    }

    fn drain_audio_events(&mut self, ctrl: &mut FlyoutController) {
        let mut pending = Vec::new();
        if let Some(rx) = &self.audio_rx {
            while let Ok(event) = rx.try_recv() {
                pending.push(event);
            }
        }
        for event in pending {
            ctrl.apply_audio_event(event, self);
        }
    }

    fn resolve_tray_anchor(&self) -> POINT {
        if let Some(tray) = &self.tray {
            if let Some(rect) = tray.get_tray_rect() {
                return POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2,
                };
            }
        }
        let mut pt = POINT::default();
        // SAFETY: `pt` is a valid mutable stack pointer.
        let _ = unsafe { GetCursorPos(&mut pt) };
        pt
    }

    fn handle_tray_message(&mut self, ctrl: &mut FlyoutController, lparam: LPARAM) {
        let event = (lparam.0 as u32) & 0xFFFF;
        match event {
            WM_LBUTTONUP => {
                let anchor = self.resolve_tray_anchor();
                ctrl.toggle_at(anchor, self);
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                if ctrl.is_visible() {
                    ctrl.hide();
                }
                let autostart_enabled = is_autostart_enabled();
                let menu_result = self
                    .tray
                    .as_ref()
                    .map(|tray| tray.show_context_menu(autostart_enabled));

                match menu_result {
                    Some(Ok(Some(TrayMenuAction::ToggleAutostart))) => {
                        let target = !autostart_enabled;
                        if let Err(err) = set_autostart_enabled(target) {
                            warn!(error = %err, enabled = target, "failed to toggle autostart");
                        } else {
                            info!(enabled = target, "updated Windows autostart setting");
                        }
                    }
                    Some(Ok(Some(TrayMenuAction::OpenSoundSettings))) => {
                        if let Err(err) = TrayIcon::open_sound_settings() {
                            warn!(error = %err, "failed to open Windows Sound Settings");
                        }
                    }
                    Some(Ok(Some(TrayMenuAction::Exit))) => {
                        info!("exit requested from system tray menu");
                        ctrl.request_exit();
                    }
                    Some(Ok(None)) | None => {}
                    Some(Err(err)) => {
                        warn!(error = %err, "failed to show system tray context menu");
                    }
                }
            }
            _ => {}
        }
    }
}

impl UiHost for AppHost {
    fn on_audio_command(&mut self, command: AudioCommand) {
        if let Some(audio) = &self.audio {
            if let Err(err) = audio.send(command) {
                warn!(error = %err, "failed to dispatch AudioCommand to worker");
            }
        }
    }

    fn resolve_icon(&mut self, key: &IconKey) -> Option<UiIconBitmap> {
        let bmp = self.icon_resolver.resolve(key)?;
        Some(UiIconBitmap {
            width: bmp.width,
            height: bmp.height,
            premultiplied_bgra: bmp.premultiplied_bgra.clone(),
        })
    }

    fn apply_backdrop(&mut self, hwnd: HWND, dark: bool) {
        let theme = if dark {
            SystemTheme::Dark
        } else {
            SystemTheme::Light
        };
        apply_window_backdrop(hwnd, theme);
    }

    fn is_system_dark_mode(&mut self) -> bool {
        detect_system_theme() == SystemTheme::Dark
    }

    fn on_custom_message(
        &mut self,
        ctrl: &mut FlyoutController,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        if msg == WM_APP_AUDIO_EVENT {
            self.drain_audio_events(ctrl);
            return Some(LRESULT(0));
        }

        if msg == WM_TRAY_ICON {
            self.handle_tray_message(ctrl, lparam);
            return Some(LRESULT(0));
        }

        let show_flyout_msg = show_flyout_message();
        if show_flyout_msg != 0 && msg == show_flyout_msg {
            debug!("second instance requested flyout wakeup");
            let anchor = self.resolve_tray_anchor();
            ctrl.show_at(anchor, self);
            return Some(LRESULT(0));
        }

        let taskbar_created = self
            .tray
            .as_ref()
            .map(TrayIcon::taskbar_created_message)
            .unwrap_or(0);
        if taskbar_created != 0 && msg == taskbar_created {
            debug!("TaskbarCreated broadcast received; recreating tray icon");
            if let Some(tray) = &mut self.tray {
                if let Err(err) = tray.recreate() {
                    error!(error = %err, "failed to recreate system tray icon after Explorer restart");
                }
            }
            return Some(LRESULT(0));
        }

        None
    }
}

/// Entry point for the Windows system-tray audio mixer runtime.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let Some(_single_instance) = SingleInstanceGuard::acquire(SINGLE_INSTANCE_MUTEX_NAME)? else {
        let notified = notify_existing_instance(FLYOUT_WINDOW_CLASS);
        info!(
            notified,
            "another rust_audio_mixer instance is already running; exiting duplicate instance"
        );
        return Ok(());
    };

    let _com_sta = ComStaGuard::init()?;
    info!("starting rust_audio_mixer");

    let window = FlyoutWindow::create(AppHost::new())?;
    let hwnd = window.hwnd();

    let tray = TrayIcon::new(hwnd, WM_TRAY_ICON)?;
    window.with_inner_mut(|host, _| {
        host.tray = Some(tray);
    });

    // Pass raw HWND handle value across thread boundary for PostMessageW wakeup.
    let hwnd_raw = hwnd.0 as isize;
    let wake_cb = Arc::new(move || {
        let target_hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        // SAFETY: `PostMessageW` is thread-safe and delivers an async wakeup to the UI thread.
        unsafe {
            let _ = PostMessageW(target_hwnd, WM_APP_AUDIO_EVENT, WPARAM(0), LPARAM(0));
        }
    });

    let (audio_handle, audio_rx) = AudioEngineHandle::spawn(wake_cb)?;
    window.with_inner_mut(|host, ctrl| {
        host.audio = Some(audio_handle);
        host.audio_rx = Some(audio_rx);
        host.drain_audio_events(ctrl);
    });

    info!("rust_audio_mixer ready in system tray");
    window.run_message_loop();

    info!("shutting down rust_audio_mixer");
    let (tray_to_drop, audio_to_shutdown) =
        window.with_inner_mut(|host, _| (host.tray.take(), host.audio.take()));
    drop(tray_to_drop);
    if let Some(audio) = audio_to_shutdown {
        audio.shutdown();
    }

    Ok(())
}

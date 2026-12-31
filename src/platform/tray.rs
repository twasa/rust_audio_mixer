//! Native Win32 system tray icon (`Shell_NotifyIconW`) and right-click context menu.

use std::mem::size_of;

use tracing::{debug, warn};
use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP,
    NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, LoadIconW, LoadImageW,
    PostMessageW, RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenuEx, HICON, HMENU,
    IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    SW_SHOWNORMAL, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_NULL,
};

use super::PlatformError;

/// Default Win32 callback message ID delivered to the owner window for tray events.
pub const WM_TRAY_ICON: u32 = WM_APP + 1;

/// Tooltip displayed when hovering over the system tray icon.
pub const TRAY_TOOLTIP: &str = "Rust Audio Mixer";

const TRAY_ICON_ID: u32 = 1;
const IDM_AUTOSTART: u32 = 1001;
const IDM_SOUND_SETTINGS: u32 = 1002;
const IDM_EXIT: u32 = 1003;

/// User action selected from the system tray right-click context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuAction {
    ToggleAutostart,
    OpenSoundSettings,
    Exit,
}

/// Maps a Win32 menu command ID to a [`TrayMenuAction`].
pub fn tray_menu_action_from_cmd(cmd_id: u32) -> Option<TrayMenuAction> {
    match cmd_id {
        IDM_AUTOSTART => Some(TrayMenuAction::ToggleAutostart),
        IDM_SOUND_SETTINGS => Some(TrayMenuAction::OpenSoundSettings),
        IDM_EXIT => Some(TrayMenuAction::Exit),
        _ => None,
    }
}

/// Native Win32 system tray icon wrapper with automatic `NIM_DELETE` cleanup on [`Drop`].
pub struct TrayIcon {
    hwnd: HWND,
    id: u32,
    callback_message: u32,
    taskbar_created_msg: u32,
    hicon: HICON,
    owns_icon: bool,
    added: bool,
}

impl TrayIcon {
    /// Creates and registers a system tray icon bound to `hwnd` using `callback_message`.
    pub fn new(hwnd: HWND, callback_message: u32) -> Result<Self, PlatformError> {
        let (hicon, owns_icon) = load_tray_hicon()?;

        // SAFETY: Null-terminated UTF-16 string literal.
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

        let mut tray = Self {
            hwnd,
            id: TRAY_ICON_ID,
            callback_message,
            taskbar_created_msg,
            hicon,
            owns_icon,
            added: false,
        };

        tray.add_icon()?;
        Ok(tray)
    }

    /// Returns the registered `TaskbarCreated` window message ID.
    ///
    /// When Explorer restarts and broadcasts this message, call [`TrayIcon::recreate`].
    pub fn taskbar_created_message(&self) -> u32 {
        self.taskbar_created_msg
    }

    /// Re-registers the tray icon after Explorer restarts (`TaskbarCreated`).
    pub fn recreate(&mut self) -> Result<(), PlatformError> {
        self.added = false;
        self.add_icon()?;
        debug!("Recreated system tray icon after TaskbarCreated");
        Ok(())
    }

    /// Returns the screen bounding rectangle of the tray icon via `Shell_NotifyIconGetRect`.
    pub fn get_tray_rect(&self) -> Option<RECT> {
        let ident = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: self.id,
            guidItem: GUID::zeroed(),
        };

        // SAFETY: `ident` has `cbSize` properly initialized.
        unsafe { Shell_NotifyIconGetRect(&ident) }.ok()
    }

    /// Displays the Win32 right-click context menu at the current cursor position
    /// and returns the selected [`TrayMenuAction`], if any.
    pub fn show_context_menu(
        &self,
        autostart_enabled: bool,
    ) -> Result<Option<TrayMenuAction>, PlatformError> {
        let hmenu = unsafe { CreatePopupMenu() }
            .map_err(|e| PlatformError::Tray(format!("CreatePopupMenu failed: {e}")))?;
        let menu_guard = OwnedMenu(hmenu);

        let autostart_flags = MF_STRING
            | if autostart_enabled {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };

        // SAFETY: `menu_guard.0` is a valid popup menu handle and strings are null-terminated.
        unsafe {
            AppendMenuW(
                menu_guard.0,
                autostart_flags,
                IDM_AUTOSTART as usize,
                w!("Autostart with Windows"),
            )
            .map_err(|e| PlatformError::Tray(format!("AppendMenuW(autostart) failed: {e}")))?;

            AppendMenuW(
                menu_guard.0,
                MF_STRING,
                IDM_SOUND_SETTINGS as usize,
                w!("Open Sound Settings"),
            )
            .map_err(|e| PlatformError::Tray(format!("AppendMenuW(settings) failed: {e}")))?;

            AppendMenuW(menu_guard.0, MF_SEPARATOR, 0, PCWSTR::null())
                .map_err(|e| PlatformError::Tray(format!("AppendMenuW(separator) failed: {e}")))?;

            AppendMenuW(menu_guard.0, MF_STRING, IDM_EXIT as usize, w!("Exit"))
                .map_err(|e| PlatformError::Tray(format!("AppendMenuW(exit) failed: {e}")))?;
        }

        let mut cursor = POINT::default();
        // SAFETY: `cursor` is a valid `POINT` out-parameter.
        let _ = unsafe { GetCursorPos(&mut cursor) };

        // Standard Win32 tray menu focus workaround (KB135788):
        // bring owner to foreground before TrackPopupMenuEx, then post WM_NULL afterwards.
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }

        let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0;
        // SAFETY: `menu_guard.0` and `self.hwnd` are valid; `TPM_RETURNCMD` returns chosen command ID.
        let cmd =
            unsafe { TrackPopupMenuEx(menu_guard.0, flags, cursor.x, cursor.y, self.hwnd, None) };

        unsafe {
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        }

        let cmd_id = if cmd.0 > 0 { cmd.0 as u32 } else { 0 };
        Ok(tray_menu_action_from_cmd(cmd_id))
    }

    /// Launches Windows Sound Settings (`ms-settings:sound`) via `ShellExecuteW`.
    pub fn open_sound_settings() -> Result<(), PlatformError> {
        // SAFETY: Null-terminated UTF-16 verb and URI target.
        let result = unsafe {
            ShellExecuteW(
                HWND::default(),
                w!("open"),
                w!("ms-settings:sound"),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };

        // Per Win32 documentation, `ShellExecuteW` returns an HINSTANCE > 32 on success.
        if (result.0 as isize) <= 32 {
            return Err(PlatformError::Tray(format!(
                "ShellExecuteW(ms-settings:sound) failed with code {}",
                result.0 as isize
            )));
        }
        Ok(())
    }

    fn build_notify_icon_data(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: self.id,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: self.callback_message,
            hIcon: self.hicon,
            ..Default::default()
        };

        write_wide_fixed(&mut nid.szTip, TRAY_TOOLTIP);
        nid
    }

    fn add_icon(&mut self) -> Result<(), PlatformError> {
        let nid = self.build_notify_icon_data();
        // SAFETY: `nid` has valid `cbSize`, `hWnd`, and `hIcon`.
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        if !ok {
            return Err(PlatformError::Tray(
                "Shell_NotifyIconW(NIM_ADD) failed".to_owned(),
            ));
        }
        self.added = true;
        Ok(())
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let nid = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: self.id,
                ..Default::default()
            };
            // SAFETY: Removes previously added tray icon from the taskbar.
            let removed = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) }.as_bool();
            if !removed {
                warn!("Shell_NotifyIconW(NIM_DELETE) returned false on Drop");
            }
            self.added = false;
        }

        if self.owns_icon && !self.hicon.is_invalid() {
            // SAFETY: Icon was created via `LoadImageW` without `LR_SHARED`.
            unsafe {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

struct OwnedMenu(HMENU);

impl Drop for OwnedMenu {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Menu was created by `CreatePopupMenu`.
            unsafe {
                let _ = DestroyMenu(self.0);
            }
        }
    }
}

fn load_tray_hicon() -> Result<(HICON, bool), PlatformError> {
    // Try embedded application icon (resource ID 1 set by `winres` in `build.rs`).
    if let Ok(hmodule) = unsafe { GetModuleHandleW(None) } {
        let res_id = PCWSTR(std::ptr::without_provenance::<u16>(1));
        if let Ok(handle) = unsafe {
            LoadImageW(
                HINSTANCE(hmodule.0),
                res_id,
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE,
            )
        } {
            if !handle.is_invalid() {
                return Ok((HICON(handle.0), true));
            }
        }
    }

    // Fallback to shared system default icon (`IDI_APPLICATION`).
    let fallback = unsafe { LoadIconW(HINSTANCE::default(), IDI_APPLICATION) }
        .map_err(|e| PlatformError::Tray(format!("LoadIconW(IDI_APPLICATION) failed: {e}")))?;
    Ok((fallback, false))
}

fn write_wide_fixed(dst: &mut [u16], text: &str) {
    dst.fill(0);
    if dst.is_empty() {
        return;
    }
    let max_chars = dst.len() - 1;
    for (slot, code_unit) in dst.iter_mut().take(max_chars).zip(text.encode_utf16()) {
        *slot = code_unit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_command_mapping_works() {
        assert_eq!(
            tray_menu_action_from_cmd(IDM_AUTOSTART),
            Some(TrayMenuAction::ToggleAutostart)
        );
        assert_eq!(
            tray_menu_action_from_cmd(IDM_SOUND_SETTINGS),
            Some(TrayMenuAction::OpenSoundSettings)
        );
        assert_eq!(
            tray_menu_action_from_cmd(IDM_EXIT),
            Some(TrayMenuAction::Exit)
        );
        assert_eq!(tray_menu_action_from_cmd(0), None);
        assert_eq!(tray_menu_action_from_cmd(9999), None);
    }

    #[test]
    fn write_wide_fixed_null_terminates_and_truncates_safely() {
        let mut buf = [0u16; 6];
        write_wide_fixed(&mut buf, "Rust Audio Mixer");
        assert_eq!(buf[5], 0);
        assert_eq!(String::from_utf16_lossy(&buf[..5]), "Rust ");
    }
}

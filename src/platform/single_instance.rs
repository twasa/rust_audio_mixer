//! Single-instance enforcement via a named Win32 mutex and existing-instance flyout wakeup.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, RegisterWindowMessageW};

use super::PlatformError;

/// Default per-session named mutex preventing duplicate tray instances.
pub const SINGLE_INSTANCE_MUTEX_NAME: &str = r"Local\RustAudioMixer_SingleInstance";

/// RAII guard holding a named Win32 mutex handle for the lifetime of the primary app instance.
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// Attempts to acquire a named Win32 mutex.
    ///
    /// - Returns `Ok(Some(guard))` if this process is the first instance.
    /// - Returns `Ok(None)` if another instance already holds `mutex_name`
    ///   (`GetLastError() == ERROR_ALREADY_EXISTS`), closing the duplicate handle immediately.
    /// - Returns `Err(PlatformError::SingleInstance(_))` if `CreateMutexW` fails.
    pub fn acquire(mutex_name: &str) -> Result<Option<Self>, PlatformError> {
        if mutex_name.is_empty() {
            return Err(PlatformError::SingleInstance(
                "mutex name must not be empty".to_string(),
            ));
        }

        let wide = to_wide_null(mutex_name);
        // SAFETY: `wide` is a valid null-terminated UTF-16 buffer for the duration of the call.
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
            .map_err(|err| PlatformError::SingleInstance(format!("CreateMutexW failed: {err}")))?;

        // SAFETY: `GetLastError` reads the calling thread's last-error value set by `CreateMutexW`.
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            // SAFETY: `handle` is a valid mutex handle returned by `CreateMutexW`.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }

        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` is uniquely owned by this guard and closed exactly once.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Returns the system-wide registered Win32 window message ID used to ask an existing
/// `rust_audio_mixer` instance to display its flyout.
pub fn show_flyout_message() -> u32 {
    static MSG_ID: OnceLock<u32> = OnceLock::new();
    *MSG_ID.get_or_init(|| {
        // SAFETY: Null-terminated UTF-16 string literal.
        unsafe { RegisterWindowMessageW(w!("RustAudioMixer.ShowFlyout")) }
    })
}

/// Finds an existing instance's flyout window by `window_class` and posts [`show_flyout_message`].
///
/// Returns `true` if the window was found and `PostMessageW` succeeded.
pub fn notify_existing_instance(window_class: &str) -> bool {
    let msg = show_flyout_message();
    if msg == 0 || window_class.is_empty() {
        return false;
    }

    let wide = to_wide_null(window_class);
    // SAFETY: `wide` is null-terminated UTF-16; `PCWSTR::null()` matches any window title.
    let Ok(hwnd) = (unsafe { FindWindowW(PCWSTR(wide.as_ptr()), PCWSTR::null()) }) else {
        return false;
    };
    if hwnd.0.is_null() {
        return false;
    }

    // SAFETY: `hwnd` was returned by `FindWindowW` and `PostMessageW` is asynchronous and safe.
    unsafe { PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0)).is_ok() }
}

fn to_wide_null(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_test_mutex_name() -> String {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        format!(r"Local\RustAudioMixer_SingleInstance_Test_{pid}_{seq}")
    }

    #[test]
    fn single_instance_guard_blocks_second_acquire_and_releases_on_drop() {
        let name = unique_test_mutex_name();

        let first = SingleInstanceGuard::acquire(&name).expect("first acquire should not error");
        assert!(first.is_some(), "first acquire must succeed");

        let second = SingleInstanceGuard::acquire(&name).expect("second acquire should not error");
        assert!(
            second.is_none(),
            "second acquire while first guard is held must return None"
        );

        drop(first);

        let third =
            SingleInstanceGuard::acquire(&name).expect("acquire after drop should not error");
        assert!(
            third.is_some(),
            "acquire after first guard is dropped must succeed"
        );
    }

    #[test]
    fn acquire_rejects_empty_mutex_name() {
        assert!(SingleInstanceGuard::acquire("").is_err());
    }

    #[test]
    fn show_flyout_message_is_registered_and_stable() {
        let first = show_flyout_message();
        let second = show_flyout_message();
        assert_ne!(first, 0);
        assert_eq!(first, second);
    }
}

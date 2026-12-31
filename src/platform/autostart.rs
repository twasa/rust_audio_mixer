//! Windows autostart management via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

use std::path::Path;

use tracing::{debug, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
};

use super::PlatformError;

/// Registry subkey under `HKEY_CURRENT_USER` for per-user startup applications.
pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Registry value name used by Rust Audio Mixer.
pub const AUTOSTART_VALUE_NAME: &str = "RustAudioMixer";

/// Formats an executable path as a quoted Windows `Run` registry command value.
pub fn format_autostart_command(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    let trimmed = raw.trim().trim_matches('"');
    format!("\"{trimmed}\"")
}

/// Strips surrounding whitespace and double quotes from a `Run` registry command string.
pub fn normalize_autostart_command(raw: &str) -> &str {
    raw.trim().trim_matches('"').trim()
}

/// Returns `true` if `RustAudioMixer` is currently registered under `HKCU\...\Run`
/// with a non-empty command value.
pub fn is_autostart_enabled() -> bool {
    match read_autostart_value() {
        Ok(Some(value)) => !normalize_autostart_command(&value).is_empty(),
        Ok(None) => false,
        Err(err) => {
            warn!(error = %err, "Failed to query autostart registry value");
            false
        }
    }
}

/// Enables or disables Windows autostart for the current executable.
///
/// When `enabled` is `true`, writes the quoted path of `std::env::current_exe()` to
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RustAudioMixer`.
/// When `enabled` is `false`, removes the value if present.
pub fn set_autostart_enabled(enabled: bool) -> Result<(), PlatformError> {
    if enabled {
        let exe_path = std::env::current_exe().map_err(|e| {
            PlatformError::Autostart(format!("failed to resolve current executable path: {e}"))
        })?;
        let command = format_autostart_command(&exe_path);
        write_autostart_value(&command)?;
        debug!(command = %command, "Enabled Windows autostart");
    } else {
        delete_autostart_value()?;
        debug!("Disabled Windows autostart");
    }
    Ok(())
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Handle was successfully opened by `RegOpenKeyExW` and is closed once here.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn open_run_key(
    access: windows::Win32::System::Registry::REG_SAM_FLAGS,
) -> Result<RegKeyGuard, PlatformError> {
    let subkey = to_wide_null(RUN_SUBKEY);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey` is null-terminated UTF-16; `hkey` receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            access,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(PlatformError::Registry {
            context: "RegOpenKeyExW(HKCU\\...\\Run)",
            code: status.0,
        });
    }
    Ok(RegKeyGuard(hkey))
}

fn read_autostart_value() -> Result<Option<String>, PlatformError> {
    let key = open_run_key(KEY_QUERY_VALUE)?;
    let value_name = to_wide_null(AUTOSTART_VALUE_NAME);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;

    // SAFETY: First call queries required buffer size without writing data.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        )
    };

    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(PlatformError::Registry {
            context: "RegQueryValueExW(size)",
            code: status.0,
        });
    }
    if byte_len == 0 {
        return Ok(Some(String::new()));
    }

    let word_len = (byte_len as usize).div_ceil(2);
    let mut buffer = vec![0u16; word_len];
    let mut actual_bytes = (buffer.len() * 2) as u32;

    // SAFETY: `buffer` has capacity `actual_bytes` bytes and is valid for writes.
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buffer.as_mut_ptr().cast::<u8>()),
            Some(&mut actual_bytes),
        )
    };

    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(PlatformError::Registry {
            context: "RegQueryValueExW(data)",
            code: status.0,
        });
    }

    let valid_words = (actual_bytes as usize) / 2;
    let slice = &buffer[..valid_words.min(buffer.len())];
    let trimmed_len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    Ok(Some(String::from_utf16_lossy(&slice[..trimmed_len])))
}

fn write_autostart_value(command: &str) -> Result<(), PlatformError> {
    let key = open_run_key(KEY_SET_VALUE)?;
    let value_name = to_wide_null(AUTOSTART_VALUE_NAME);
    let wide_value = to_wide_null(command);
    let bytes: &[u8] =
        // SAFETY: `wide_value` is a valid contiguous `u16` slice; reinterpreting as bytes is sound.
        unsafe { std::slice::from_raw_parts(wide_value.as_ptr().cast::<u8>(), wide_value.len() * 2) };

    // SAFETY: `value_name` is null-terminated UTF-16 and `bytes` contains null-terminated UTF-16.
    let status: WIN32_ERROR =
        unsafe { RegSetValueExW(key.0, PCWSTR(value_name.as_ptr()), 0, REG_SZ, Some(bytes)) };

    if status != ERROR_SUCCESS {
        return Err(PlatformError::Registry {
            context: "RegSetValueExW(RustAudioMixer)",
            code: status.0,
        });
    }
    Ok(())
}

fn delete_autostart_value() -> Result<(), PlatformError> {
    let key = open_run_key(KEY_SET_VALUE)?;
    let value_name = to_wide_null(AUTOSTART_VALUE_NAME);

    // SAFETY: `value_name` is null-terminated UTF-16.
    let status = unsafe { RegDeleteValueW(key.0, PCWSTR(value_name.as_ptr())) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }

    Err(PlatformError::Registry {
        context: "RegDeleteValueW(RustAudioMixer)",
        code: status.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn format_autostart_command_quotes_paths_with_spaces() {
        let path = PathBuf::from(r"C:\Program Files\Rust Audio Mixer\rust_audio_mixer.exe");
        assert_eq!(
            format_autostart_command(&path),
            r#""C:\Program Files\Rust Audio Mixer\rust_audio_mixer.exe""#
        );
    }

    #[test]
    fn format_autostart_command_does_not_double_quote() {
        let path = PathBuf::from(r#""C:\Tools\rust_audio_mixer.exe""#);
        assert_eq!(
            format_autostart_command(&path),
            r#""C:\Tools\rust_audio_mixer.exe""#
        );
    }

    #[test]
    fn normalize_autostart_command_strips_quotes_and_whitespace() {
        assert_eq!(
            normalize_autostart_command(r#"  "C:\Tools\rust_audio_mixer.exe"  "#),
            r"C:\Tools\rust_audio_mixer.exe"
        );
        assert_eq!(normalize_autostart_command("   \"\"  "), "");
    }
}

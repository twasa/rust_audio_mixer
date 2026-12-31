//! WASAPI enumeration for active render endpoints and their audio sessions.

use std::ffi::c_void;
use std::path::Path;

use windows::core::{Interface, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, S_OK,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_SERVICE_NOT_RUNNING, DEVICE_STATE_ACTIVE,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::audio::Result;
use crate::domain::{
    AudioDevice, AudioSession, AudioSnapshot, DeviceId, IconKey, SessionId, Volume,
};

/// Live COM handles plus domain data for a single enumerated audio session.
pub struct EnumeratedSession {
    pub domain: AudioSession,
    pub control: IAudioSessionControl2,
    pub simple_volume: ISimpleAudioVolume,
}

/// Live COM handles plus domain data for a single enumerated playback device.
pub struct EnumeratedDevice {
    pub domain: AudioDevice,
    pub device: IMMDevice,
    pub endpoint_volume: IAudioEndpointVolume,
    pub session_manager: Option<IAudioSessionManager2>,
    pub sessions: Vec<EnumeratedSession>,
}

/// Result of a full WASAPI enumeration pass.
pub struct EnumerationResult {
    pub snapshot: AudioSnapshot,
    pub devices: Vec<EnumeratedDevice>,
}

/// Creates a new `IMMDeviceEnumerator` COM instance on the current apartment.
pub fn create_enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: Caller runs on a COM-initialized thread.
    let enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    Ok(enumerator)
}

/// Returns the default render endpoint ID (`eRender`, `eConsole`), or `None` if no playback device is active.
pub fn get_default_render_device_id(enumerator: &IMMDeviceEnumerator) -> Option<DeviceId> {
    // SAFETY: `enumerator` is a valid COM interface on the current thread.
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
    let id = get_device_id(&device).ok()?;
    Some(id)
}

/// Enumerates all active render (`eRender`, `DEVICE_STATE_ACTIVE`) endpoints and their
/// active/inactive audio sessions.
pub fn enumerate_all(enumerator: &IMMDeviceEnumerator) -> Result<EnumerationResult> {
    let default_device_id = get_default_render_device_id(enumerator);

    // SAFETY: `enumerator` is valid on this MTA thread.
    let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
    let count = unsafe { collection.GetCount()? };

    let mut enumerated_devices = Vec::with_capacity(count as usize);
    let mut domain_devices = Vec::with_capacity(count as usize);

    for idx in 0..count {
        let device = match unsafe { collection.Item(idx) } {
            Ok(d) => d,
            Err(err) => {
                tracing::warn!(index = idx, error = %err, "failed to get audio endpoint from collection");
                continue;
            }
        };

        match inspect_device(&device, default_device_id.as_ref()) {
            Ok(enum_dev) => {
                domain_devices.push(enum_dev.domain.clone());
                enumerated_devices.push(enum_dev);
            }
            Err(err) => {
                tracing::warn!(index = idx, error = %err, "skipping audio endpoint due to inspection error");
            }
        }
    }

    let snapshot = AudioSnapshot {
        default_device_id,
        devices: domain_devices,
    };

    Ok(EnumerationResult {
        snapshot,
        devices: enumerated_devices,
    })
}

/// Returns `true` if a Windows error represents a transient device invalidation or audio service restart.
pub fn is_recoverable_audio_error(err: &windows::core::Error) -> bool {
    let code = err.code();
    code == AUDCLNT_E_DEVICE_INVALIDATED || code == AUDCLNT_E_SERVICE_NOT_RUNNING
}

/// Converts a `CoTaskMemAlloc`-allocated `PWSTR` into a Rust `String` and frees the COM buffer.
///
/// # Safety
/// `pwstr` must be either null or a valid null-terminated UTF-16 pointer allocated via `CoTaskMemAlloc`.
pub(crate) unsafe fn pwstr_to_string_and_free(pwstr: PWSTR) -> String {
    if pwstr.is_null() {
        return String::new();
    }
    let result = pwstr.to_string().unwrap_or_default();
    CoTaskMemFree(Some(pwstr.0 as *const c_void));
    result
}

fn get_device_id(device: &IMMDevice) -> Result<DeviceId> {
    // SAFETY: `GetId` allocates a `PWSTR` with `CoTaskMemAlloc` which we immediately copy and free.
    let id = unsafe {
        let raw = device.GetId()?;
        pwstr_to_string_and_free(raw)
    };
    Ok(DeviceId::new(id))
}

fn get_device_friendly_name(device: &IMMDevice) -> String {
    // SAFETY: Reading `PKEY_Device_FriendlyName` from a read-only property store.
    let name = unsafe {
        device
            .OpenPropertyStore(STGM_READ)
            .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
            .map(|prop| prop.to_string())
            .ok()
    };

    match name {
        Some(n) if !n.trim().is_empty() => n,
        _ => "Unknown Audio Device".to_string(),
    }
}

fn inspect_device(
    device: &IMMDevice,
    default_device_id: Option<&DeviceId>,
) -> Result<EnumeratedDevice> {
    let id = get_device_id(device)?;
    let name = get_device_friendly_name(device);
    let is_default = default_device_id.is_some_and(|def| def == &id);

    // SAFETY: `Activate` creates an `IAudioEndpointVolume` COM object for this device.
    let endpoint_volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None)? };
    let scalar = unsafe { endpoint_volume.GetMasterVolumeLevelScalar()? };
    let muted = unsafe { endpoint_volume.GetMute()? }.as_bool();

    let (session_manager, sessions) = match unsafe {
        device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)
    } {
        Ok(mgr) => {
            let sess = enumerate_sessions(&mgr, &id);
            (Some(mgr), sess)
        }
        Err(err) => {
            tracing::warn!(device_id = %id, error = %err, "failed to activate IAudioSessionManager2");
            (None, Vec::new())
        }
    };

    let domain_sessions = sessions.iter().map(|s| s.domain.clone()).collect();
    let domain = AudioDevice {
        id,
        name,
        volume: Volume::new(scalar),
        muted,
        is_default,
        sessions: domain_sessions,
    };

    Ok(EnumeratedDevice {
        domain,
        device: device.clone(),
        endpoint_volume,
        session_manager,
        sessions,
    })
}

fn enumerate_sessions(
    manager: &IAudioSessionManager2,
    device_id: &DeviceId,
) -> Vec<EnumeratedSession> {
    let enumerator = match unsafe { manager.GetSessionEnumerator() } {
        Ok(e) => e,
        Err(err) => {
            tracing::warn!(device_id = %device_id, error = %err, "failed to get audio session enumerator");
            return Vec::new();
        }
    };

    let count = match unsafe { enumerator.GetCount() } {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(device_id = %device_id, error = %err, "failed to get audio session count");
            return Vec::new();
        }
    };

    let mut result = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let control = match unsafe { enumerator.GetSession(idx) } {
            Ok(c) => c,
            Err(err) => {
                tracing::debug!(device_id = %device_id, index = idx, error = %err, "failed to get audio session");
                continue;
            }
        };

        let state = match unsafe { control.GetState() } {
            Ok(s) => s,
            Err(_) => continue,
        };
        if state == AudioSessionStateExpired {
            continue;
        }
        let is_active = state == AudioSessionStateActive;

        let control2: IAudioSessionControl2 = match control.cast() {
            Ok(c2) => c2,
            Err(_) => continue,
        };
        let simple_volume: ISimpleAudioVolume = match control.cast() {
            Ok(v) => v,
            Err(_) => continue,
        };

        // `IsSystemSoundsSession()` returns `S_OK` (0) for System Sounds and `S_FALSE` (1) otherwise.
        let is_system_sounds = unsafe { control2.IsSystemSoundsSession() } == S_OK;
        let process_id = unsafe { control2.GetProcessId() }.unwrap_or(0);

        let raw_session_id = unsafe {
            control2
                .GetSessionInstanceIdentifier()
                .or_else(|_| control2.GetSessionIdentifier())
                .map(|p| pwstr_to_string_and_free(p))
                .unwrap_or_default()
        };
        let session_id = if raw_session_id.is_empty() {
            SessionId::new(format!("pid:{process_id}:idx:{idx}"))
        } else {
            SessionId::new(raw_session_id)
        };

        let raw_display_name = unsafe {
            control
                .GetDisplayName()
                .map(|p| pwstr_to_string_and_free(p))
                .unwrap_or_default()
        };
        let raw_icon_path = unsafe {
            control
                .GetIconPath()
                .map(|p| pwstr_to_string_and_free(p))
                .unwrap_or_default()
        };

        let volume = unsafe { simple_volume.GetMasterVolume() }
            .map(Volume::new)
            .unwrap_or(Volume::MAX);
        let muted = unsafe { simple_volume.GetMute() }
            .map(|b| b.as_bool())
            .unwrap_or(false);

        let (exe_path, aumid) = if !is_system_sounds && process_id != 0 {
            query_process_identity(process_id)
        } else {
            (None, None)
        };

        let display_name = resolve_display_name(
            is_system_sounds,
            &raw_display_name,
            exe_path.as_deref(),
            aumid.as_deref(),
            process_id,
        );
        let icon_key = resolve_icon_key(
            is_system_sounds,
            aumid.as_deref(),
            exe_path.as_deref(),
            &raw_icon_path,
        );

        let domain = AudioSession {
            id: session_id,
            device_id: device_id.clone(),
            process_id,
            display_name,
            icon_key,
            volume,
            muted,
            is_system_sounds,
            is_active,
        };

        result.push(EnumeratedSession {
            domain,
            control: control2,
            simple_volume,
        });
    }

    result
}

/// RAII wrapper around a Win32 `HANDLE` to guarantee `CloseHandle` on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned Win32 handle opened by `OpenProcess`.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Queries the executable path and (if packaged/UWP) AUMID for a process ID.
fn query_process_identity(pid: u32) -> (Option<String>, Option<String>) {
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) if !h.is_invalid() => OwnedHandle(h),
        _ => return (None, None),
    };

    let exe_path = query_process_image_path(handle.0);
    let aumid = query_process_aumid(handle.0);
    (exe_path, aumid)
}

fn query_process_image_path(handle: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` has capacity `len` UTF-16 code units.
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    if path.trim().is_empty() {
        None
    } else {
        Some(path)
    }
}

fn query_process_aumid(handle: HANDLE) -> Option<String> {
    let mut len: u32 = 0;
    // SAFETY: First call queries required buffer length in characters (including NUL).
    let status = unsafe { GetApplicationUserModelId(handle, &mut len, PWSTR::null()) };
    if status != ERROR_INSUFFICIENT_BUFFER || len == 0 {
        return None;
    }

    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` has `len` elements as reported by the first call.
    let status = unsafe { GetApplicationUserModelId(handle, &mut len, PWSTR(buf.as_mut_ptr())) };
    if status != ERROR_SUCCESS {
        return None;
    }

    let trimmed = buf
        .iter()
        .position(|&c| c == 0)
        .map_or(&buf[..], |nul| &buf[..nul]);
    let aumid = String::from_utf16_lossy(trimmed);
    if aumid.trim().is_empty() {
        None
    } else {
        Some(aumid)
    }
}

/// Returns `true` if a WASAPI string is an indirect resource reference (e.g. `@%SystemRoot%\...,-202`).
pub(crate) fn is_indirect_resource(value: &str) -> bool {
    value.trim_start().starts_with('@')
}

/// Extracts a human-friendly executable stem from a full path (e.g. `C:\Apps\Spotify.exe` -> `Spotify`).
pub(crate) fn extract_exe_stem(exe_path: &str) -> Option<String> {
    let trimmed = exe_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Handle both Windows `\` and `/` separators cleanly regardless of platform.
    let file_name = trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())?;
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name)
        .trim();
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_string())
    }
}

/// Extracts a readable fallback name from a UWP AUMID (e.g. `Microsoft.WindowsCalculator_8wekyb3d8bbwe!App`).
pub(crate) fn extract_aumid_display_name(aumid: &str) -> Option<String> {
    let trimmed = aumid.trim();
    if trimmed.is_empty() {
        return None;
    }
    let family = trimmed.split('!').next().unwrap_or(trimmed);
    let base = family.split('_').next().unwrap_or(family);
    let short = base.rsplit('.').next().unwrap_or(base).trim();
    if short.is_empty() {
        None
    } else {
        Some(short.to_string())
    }
}

/// Resolves the display name for an audio session using a deterministic fallback chain.
pub(crate) fn resolve_display_name(
    is_system_sounds: bool,
    raw_display_name: &str,
    exe_path: Option<&str>,
    aumid: Option<&str>,
    process_id: u32,
) -> String {
    if is_system_sounds {
        return "System Sounds".to_string();
    }

    let trimmed_raw = raw_display_name.trim();
    if !trimmed_raw.is_empty() && !is_indirect_resource(trimmed_raw) {
        return trimmed_raw.to_string();
    }

    if let Some(stem) = exe_path.and_then(extract_exe_stem) {
        return stem;
    }

    if let Some(name) = aumid.and_then(extract_aumid_display_name) {
        return name;
    }

    if process_id != 0 {
        format!("App (PID {process_id})")
    } else {
        "Unknown App".to_string()
    }
}

/// Resolves the cacheable `IconKey` for an audio session.
pub(crate) fn resolve_icon_key(
    is_system_sounds: bool,
    aumid: Option<&str>,
    exe_path: Option<&str>,
    raw_icon_path: &str,
) -> IconKey {
    if is_system_sounds {
        return IconKey::SystemSounds;
    }

    if let Some(id) = aumid.map(str::trim).filter(|s| !s.is_empty()) {
        return IconKey::AppUserModelId(id.to_string());
    }

    if let Some(path) = exe_path.map(str::trim).filter(|s| !s.is_empty()) {
        return IconKey::ExecutablePath(path.to_string());
    }

    let icon = raw_icon_path.trim();
    if !icon.is_empty() {
        return IconKey::ResourcePath(icon.to_string());
    }

    IconKey::DefaultApp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_display_name_follows_fallback_chain() {
        assert_eq!(
            resolve_display_name(true, "@AudioSrv.dll,-202", None, None, 0),
            "System Sounds"
        );
        assert_eq!(
            resolve_display_name(
                false,
                "Mozilla Firefox",
                Some(r"C:\Program Files\Firefox\firefox.exe"),
                None,
                1234
            ),
            "Mozilla Firefox"
        );
        assert_eq!(
            resolve_display_name(
                false,
                "@%SystemRoot%\\System32\\AudioSrv.Dll,-202",
                Some(r"C:\Apps\Spotify.exe"),
                None,
                1234
            ),
            "Spotify"
        );
        assert_eq!(
            resolve_display_name(
                false,
                "",
                None,
                Some("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"),
                4321
            ),
            "ZuneMusic"
        );
        assert_eq!(
            resolve_display_name(false, "", None, None, 9876),
            "App (PID 9876)"
        );
        assert_eq!(
            resolve_display_name(false, "   ", None, None, 0),
            "Unknown App"
        );
    }

    #[test]
    fn resolve_icon_key_prefers_system_sounds_then_aumid_then_exe_then_resource() {
        assert_eq!(
            resolve_icon_key(true, Some("AUMID"), Some("C:\\a.exe"), "@res"),
            IconKey::SystemSounds
        );
        assert_eq!(
            resolve_icon_key(
                false,
                Some("Microsoft.WindowsStore_8wekyb3d8bbwe!App"),
                Some(r"C:\Windows\System32\ApplicationFrameHost.exe"),
                "@res"
            ),
            IconKey::AppUserModelId("Microsoft.WindowsStore_8wekyb3d8bbwe!App".into())
        );
        assert_eq!(
            resolve_icon_key(false, None, Some(r"C:\Program Files\App\app.exe"), "@res"),
            IconKey::ExecutablePath(r"C:\Program Files\App\app.exe".into())
        );
        assert_eq!(
            resolve_icon_key(
                false,
                None,
                None,
                r"@%SystemRoot%\System32\AudioSrv.Dll,-203"
            ),
            IconKey::ResourcePath(r"@%SystemRoot%\System32\AudioSrv.Dll,-203".into())
        );
        assert_eq!(
            resolve_icon_key(false, Some("  "), Some(""), ""),
            IconKey::DefaultApp
        );
    }

    #[test]
    fn recoverable_audio_error_detection() {
        assert!(is_recoverable_audio_error(&windows::core::Error::from(
            AUDCLNT_E_DEVICE_INVALIDATED
        )));
        assert!(is_recoverable_audio_error(&windows::core::Error::from(
            AUDCLNT_E_SERVICE_NOT_RUNNING
        )));
        assert!(!is_recoverable_audio_error(&windows::core::Error::from(
            windows::Win32::Foundation::E_ACCESSDENIED
        )));
    }
}

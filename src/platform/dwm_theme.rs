//! Windows system theme detection, OS build classification, and DWM backdrop application.

use std::ffi::c_void;
use std::mem::size_of;

use tracing::debug;
use windows::core::{s, w};
use windows::Win32::Foundation::{BOOL, ERROR_SUCCESS, HWND};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWMWINDOWATTRIBUTE, DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_QUERY_VALUE, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
};

/// First Windows 11 RTM build number (21H2).
pub const WIN11_MIN_BUILD: u32 = 22_000;

/// Windows 11 22H2 build number introducing `DWMWA_SYSTEMBACKDROP_TYPE`.
pub const WIN11_22H2_MIN_BUILD: u32 = 22_621;

/// Windows system UI theme derived from `AppsUseLightTheme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemTheme {
    Dark,
    Light,
}

impl SystemTheme {
    /// Returns `true` when the system prefers Dark mode.
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    /// Maps the `AppsUseLightTheme` registry DWORD (`0` = Dark, non-zero = Light).
    pub fn from_apps_use_light_theme(value: u32) -> Self {
        if value == 0 {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// Detected Windows major/minor/build version tuple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

/// Backdrop capability tier derived from the Windows build number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsBackdropTier {
    /// Windows 11 22H2+ (build >= 22621): native `DWMWA_SYSTEMBACKDROP_TYPE` Acrylic + rounded corners.
    Win11Acrylic22H2,
    /// Windows 11 21H2 (22000 <= build < 22621): native rounded corners + `SetWindowCompositionAttribute` fallback.
    Win11Legacy,
    /// Windows 10 (build < 22000): `SetWindowCompositionAttribute` Acrylic or solid D2D fallback.
    Win10,
}

/// Classifies the DWM backdrop tier based on the Windows build number.
pub fn classify_backdrop_tier(build_number: u32) -> WindowsBackdropTier {
    if build_number >= WIN11_22H2_MIN_BUILD {
        WindowsBackdropTier::Win11Acrylic22H2
    } else if build_number >= WIN11_MIN_BUILD {
        WindowsBackdropTier::Win11Legacy
    } else {
        WindowsBackdropTier::Win10
    }
}

/// Returns the ABGR (`0xAABBGGRR`) tint color used by Windows 10 `SetWindowCompositionAttribute` Acrylic.
pub fn win10_acrylic_gradient_color(theme: SystemTheme) -> u32 {
    match theme {
        // Semi-transparent deep slate dark (~86% opacity)
        SystemTheme::Dark => 0xDC20_2020,
        // Semi-transparent light frosted surface (~88% opacity)
        SystemTheme::Light => 0xE0F3_F3F3,
    }
}

/// Reads the current Windows light/dark app theme from
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`.
///
/// Defaults to [`SystemTheme::Dark`] if the key or value is unavailable.
pub fn detect_system_theme() -> SystemTheme {
    read_apps_use_light_theme()
        .map(SystemTheme::from_apps_use_light_theme)
        .unwrap_or(SystemTheme::Dark)
}

/// Detects the true Windows version (bypassing manifest version lies via `RtlGetVersion`,
/// with a registry fallback to `CurrentBuildNumber`).
pub fn detect_windows_version() -> WindowsVersion {
    if let Some(ver) = query_rtl_get_version() {
        return ver;
    }
    if let Some(build) = read_registry_build_number() {
        return WindowsVersion {
            major: 10,
            minor: 0,
            build,
        };
    }
    WindowsVersion {
        major: 10,
        minor: 0,
        build: 19_045,
    }
}

/// Applies immersive dark mode, Windows 11 rounded corners, and Acrylic/fallback backdrop
/// to the given top-level `hwnd`.
///
/// Returns the [`WindowsBackdropTier`] that was detected and targeted.
pub fn apply_window_backdrop(hwnd: HWND, theme: SystemTheme) -> WindowsBackdropTier {
    let version = detect_windows_version();
    let tier = classify_backdrop_tier(version.build);

    // 1. Immersive dark mode (attribute 20 on Win10 20H1+ / Win11, fallback 19 on older Win10).
    let dark_mode = BOOL::from(theme.is_dark());
    // SAFETY: `hwnd` is a caller-supplied window handle and `dark_mode` matches `BOOL` size.
    let dark_res = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_mode).cast::<c_void>(),
            size_of::<BOOL>() as u32,
        )
    };
    if dark_res.is_err() {
        // Legacy undocumented attribute 19 for Windows 10 1903/1909.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(19),
                (&raw const dark_mode).cast::<c_void>(),
                size_of::<BOOL>() as u32,
            )
        };
    }

    // 2. Rounded corners on Windows 11 (build >= 22000).
    if matches!(
        tier,
        WindowsBackdropTier::Win11Acrylic22H2 | WindowsBackdropTier::Win11Legacy
    ) {
        let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        // SAFETY: `corner_pref` is a valid `DWM_WINDOW_CORNER_PREFERENCE` value.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner_pref).cast::<c_void>(),
                size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            )
        };
    }

    // 3. System backdrop: Win11 22H2+ native Acrylic, otherwise Win10 SWCA fallback.
    if tier == WindowsBackdropTier::Win11Acrylic22H2 {
        let backdrop: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW;
        // SAFETY: `backdrop` is a valid `DWM_SYSTEMBACKDROP_TYPE` value.
        let res = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const backdrop).cast::<c_void>(),
                size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            )
        };
        if res.is_ok() {
            debug!(
                build = version.build,
                ?theme,
                "Applied Win11 Acrylic system backdrop"
            );
            return tier;
        }
        debug!(
            build = version.build,
            ?theme,
            "DWMWA_SYSTEMBACKDROP_TYPE failed; falling back to SetWindowCompositionAttribute"
        );
    }

    let applied = apply_win10_acrylic_composition(hwnd, theme);
    debug!(
        build = version.build,
        ?theme,
        ?tier,
        swca_applied = applied,
        "Applied legacy window backdrop"
    );
    tier
}

fn read_apps_use_light_theme() -> Option<u32> {
    let mut hkey = HKEY::default();
    // SAFETY: Subkey literal is null-terminated UTF-16.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let mut value: u32 = 0;
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut data_len = size_of::<u32>() as u32;

    // SAFETY: `value` provides 4 bytes for `REG_DWORD`.
    let query_status = unsafe {
        RegQueryValueExW(
            hkey,
            w!("AppsUseLightTheme"),
            None,
            Some(&mut reg_type),
            Some((&raw mut value).cast::<u8>()),
            Some(&mut data_len),
        )
    };

    // SAFETY: `hkey` was opened by `RegOpenKeyExW` above.
    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if query_status == ERROR_SUCCESS && reg_type == REG_DWORD {
        Some(value)
    } else {
        None
    }
}

#[repr(C)]
struct RtlOsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

fn query_rtl_get_version() -> Option<WindowsVersion> {
    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;

    // SAFETY: `ntdll.dll` is always loaded in every Windows process.
    let ntdll = unsafe { GetModuleHandleW(w!("ntdll.dll")) }.ok()?;
    let proc = unsafe { GetProcAddress(ntdll, s!("RtlGetVersion")) }?;

    // SAFETY: `RtlGetVersion` has the exact `RtlGetVersionFn` ABI.
    let rtl_get_version: RtlGetVersionFn = unsafe { std::mem::transmute(proc) };

    let mut info = RtlOsVersionInfoW {
        dw_os_version_info_size: size_of::<RtlOsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };

    let ntstatus = unsafe { rtl_get_version(&mut info) };
    if ntstatus == 0 {
        Some(WindowsVersion {
            major: info.dw_major_version,
            minor: info.dw_minor_version,
            build: info.dw_build_number,
        })
    } else {
        None
    }
}

fn read_registry_build_number() -> Option<u32> {
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let mut buf = [0u16; 32];
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut data_len = (buf.len() * 2) as u32;

    let query_status = unsafe {
        RegQueryValueExW(
            hkey,
            w!("CurrentBuildNumber"),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr().cast::<u8>()),
            Some(&mut data_len),
        )
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if query_status != ERROR_SUCCESS || reg_type != REG_SZ {
        return None;
    }

    let words = (data_len as usize) / 2;
    let slice = &buf[..words.min(buf.len())];
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len]).trim().parse().ok()
}

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

fn apply_win10_acrylic_composition(hwnd: HWND, theme: SystemTheme) -> bool {
    type SetWindowCompositionAttributeFn =
        unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> BOOL;

    // SAFETY: `user32.dll` is loaded whenever a Win32 window exists.
    let Ok(user32) = (unsafe { GetModuleHandleW(w!("user32.dll")) }) else {
        return false;
    };
    let Some(proc) = (unsafe { GetProcAddress(user32, s!("SetWindowCompositionAttribute")) })
    else {
        return false;
    };

    // SAFETY: Undocumented `user32!SetWindowCompositionAttribute` takes `(HWND, *mut WindowCompositionAttribData) -> BOOL`.
    let set_wca: SetWindowCompositionAttributeFn = unsafe { std::mem::transmute(proc) };

    let mut policy = AccentPolicy {
        accent_state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
        accent_flags: 2, // Draw all borders cleanly
        gradient_color: win10_acrylic_gradient_color(theme),
        animation_id: 0,
    };

    let mut data = WindowCompositionAttribData {
        attrib: WCA_ACCENT_POLICY,
        pv_data: (&raw mut policy).cast::<c_void>(),
        cb_data: size_of::<AccentPolicy>(),
    };

    unsafe { set_wca(hwnd, &mut data).as_bool() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_theme_maps_registry_dword() {
        assert_eq!(SystemTheme::from_apps_use_light_theme(0), SystemTheme::Dark);
        assert!(SystemTheme::from_apps_use_light_theme(0).is_dark());
        assert_eq!(
            SystemTheme::from_apps_use_light_theme(1),
            SystemTheme::Light
        );
        assert!(!SystemTheme::from_apps_use_light_theme(1).is_dark());
        assert_eq!(
            SystemTheme::from_apps_use_light_theme(42),
            SystemTheme::Light
        );
    }

    #[test]
    fn classify_backdrop_tier_handles_win10_and_win11_builds() {
        assert_eq!(classify_backdrop_tier(19_045), WindowsBackdropTier::Win10);
        assert_eq!(classify_backdrop_tier(21_999), WindowsBackdropTier::Win10);
        assert_eq!(
            classify_backdrop_tier(22_000),
            WindowsBackdropTier::Win11Legacy
        );
        assert_eq!(
            classify_backdrop_tier(22_620),
            WindowsBackdropTier::Win11Legacy
        );
        assert_eq!(
            classify_backdrop_tier(22_621),
            WindowsBackdropTier::Win11Acrylic22H2
        );
        assert_eq!(
            classify_backdrop_tier(26_100),
            WindowsBackdropTier::Win11Acrylic22H2
        );
    }

    #[test]
    fn win10_acrylic_tint_differs_between_dark_and_light() {
        let dark = win10_acrylic_gradient_color(SystemTheme::Dark);
        let light = win10_acrylic_gradient_color(SystemTheme::Light);
        assert_ne!(dark, light);
        // Alpha byte (top 8 bits) must be non-zero for visible Acrylic tint.
        assert!((dark >> 24) > 0x80);
        assert!((light >> 24) > 0x80);
    }

    #[test]
    fn detect_windows_version_returns_valid_build_on_windows() {
        let ver = detect_windows_version();
        assert!(ver.major >= 10);
        assert!(ver.build >= 10_240);
    }
}

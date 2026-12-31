//! Safe wrapper around the undocumented Windows COM `IPolicyConfig` interface
//! for switching the default audio playback endpoint across all roles.

use std::ffi::c_void;

use windows::core::{interface, GUID, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Media::Audio::{eCommunications, eConsole, eMultimedia, ERole};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use crate::audio::{AudioError, Result};

/// `CLSID_CPolicyConfigClient` = `{870AF99C-171D-4F9E-AF0D-E63DF40C2BC9}`.
pub const CLSID_POLICY_CONFIG_CLIENT: GUID =
    GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// `IID_IPolicyConfig` = `{F8679F50-850A-41CF-9C72-430F290290C8}`.
pub const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

/// The three Windows audio endpoint roles synchronized when switching default playback device.
const ALL_ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: windows::core::IUnknown {
    fn get_mix_format(&self, device_id: PCWSTR, format: *mut *mut c_void) -> HRESULT;
    fn get_device_format(
        &self,
        device_id: PCWSTR,
        default: i32,
        format: *mut *mut c_void,
    ) -> HRESULT;
    fn reset_device_format(&self, device_id: PCWSTR) -> HRESULT;
    fn set_device_format(
        &self,
        device_id: PCWSTR,
        endpoint_format: *mut c_void,
        mix_format: *mut c_void,
    ) -> HRESULT;
    fn get_processing_period(
        &self,
        device_id: PCWSTR,
        default: i32,
        default_period: *mut i64,
        min_period: *mut i64,
    ) -> HRESULT;
    fn set_processing_period(&self, device_id: PCWSTR, period: *mut i64) -> HRESULT;
    fn get_share_mode(&self, device_id: PCWSTR, mode: *mut c_void) -> HRESULT;
    fn set_share_mode(&self, device_id: PCWSTR, mode: *mut c_void) -> HRESULT;
    fn get_property_value(
        &self,
        device_id: PCWSTR,
        key: *const c_void,
        value: *mut c_void,
    ) -> HRESULT;
    fn set_property_value(
        &self,
        device_id: PCWSTR,
        key: *const c_void,
        value: *mut c_void,
    ) -> HRESULT;
    fn set_default_endpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT;
    fn set_endpoint_visibility(&self, device_id: PCWSTR, visible: i32) -> HRESULT;
}

/// Validates a WASAPI device ID before passing it to COM.
pub(crate) fn validate_device_id(device_id: &str) -> Result<()> {
    if device_id.trim().is_empty() {
        return Err(AudioError::InvalidInput(
            "device_id must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// Switches the Windows default playback endpoint to `device_id` for all three roles:
/// `eConsole`, `eMultimedia`, and `eCommunications`.
///
/// Must be called on a COM-initialized thread (MTA audio worker).
pub fn set_default_endpoint_all_roles(device_id: &str) -> Result<()> {
    validate_device_id(device_id)?;

    let wide_id = HSTRING::from(device_id);
    let pcwstr = PCWSTR(wide_id.as_ptr());

    // SAFETY: Caller runs on a COM-initialized thread; `CLSID_POLICY_CONFIG_CLIENT`
    // implements `IPolicyConfig` whose vtable matches Windows 7–11 `IPolicyConfig`.
    unsafe {
        let policy_config: IPolicyConfig =
            CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)?;

        for role in ALL_ROLES {
            policy_config.set_default_endpoint(pcwstr, role).ok()?;
        }
    }

    tracing::info!(device_id, "switched default audio endpoint for all roles");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::Interface;

    #[test]
    fn clsid_and_iid_match_documented_guids() {
        assert_eq!(
            CLSID_POLICY_CONFIG_CLIENT,
            GUID::from_values(
                0x870af99c,
                0x171d,
                0x4f9e,
                [0xaf, 0x0d, 0xe6, 0x3d, 0xf4, 0x0c, 0x2b, 0xc9],
            )
        );
        assert_eq!(
            IID_POLICY_CONFIG,
            GUID::from_values(
                0xf8679f50,
                0x850a,
                0x41cf,
                [0x9c, 0x72, 0x43, 0x0f, 0x29, 0x02, 0x90, 0xc8],
            )
        );
        assert_eq!(IPolicyConfig::IID, IID_POLICY_CONFIG);
    }

    #[test]
    fn validate_device_id_rejects_empty_and_whitespace() {
        assert!(validate_device_id("").is_err());
        assert!(validate_device_id("   ").is_err());
        assert!(validate_device_id("{0.0.0.00000000}.{1234}").is_ok());
    }
}

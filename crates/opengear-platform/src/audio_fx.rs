//! Vendor-neutral Windows Audio Endpoint FX (`FxProperties`) reader/writer.
//!
//! Uses standard Windows Core Audio (`IPolicyConfig` + `HKLM\...\MMDevices\Audio\Capture`)
//! to discover capture endpoints hosting a given APO CLSID and read/write `PROPERTYKEY` values
//! (`VT_I4` / `VT_R4`) so the Windows Audio Engine (`audiodg.exe`) notifies the APO immediately
//! via `OnPropertyValueChanged`.

#[cfg(not(windows))]
use anyhow::{Result, bail};

/// 128-bit Windows GUID decomposed as `(data1, data2, data3, data4)`.
pub type GuidParts = (u32, u16, u16, [u8; 8]);

/// `FxProperties` value names that hold effect CLSIDs: `{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},N`
/// with N = 1/2/3 (legacy pre-mix, post-mix, UI), 5/6/7 (stream, mode, endpoint effect) or
/// 13/14/15 (Windows 11 composite stream/mode/endpoint lists).
pub(crate) fn is_fx_clsid_property(name: &str) -> bool {
    const FX_FMTID: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},";
    let lower = name.trim().to_ascii_lowercase();
    lower
        .strip_prefix(FX_FMTID)
        .and_then(|pid| pid.parse::<u32>().ok())
        .is_some_and(|pid| matches!(pid, 1..=3 | 5..=7 | 13..=15))
}

/// Whether the `FxProperties` value `name` = `value` registers the APO `apo_clsid_braced`.
pub(crate) fn fx_value_references(name: &str, value: &str, apo_clsid_braced: &str) -> bool {
    is_fx_clsid_property(name)
        && value
            .to_ascii_lowercase()
            .contains(&apo_clsid_braced.to_ascii_lowercase())
}

#[cfg(windows)]
mod imp {
    use super::{GuidParts, fx_value_references, is_fx_clsid_property};
    use crate::registry::{self, to_wide};
    use anyhow::{Result, bail};
    use std::ffi::c_void;
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, REG_BINARY, REG_DWORD, REG_MULTI_SZ, REG_SZ, REG_VALUE_TYPE,
    };
    use windows::core::{GUID, HRESULT, PCWSTR};

    /// `CLSID_CPolicyConfigClient` (`{870af99c-171d-4f9e-af0d-e63df40c2bc9}`).
    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    /// `IID_IPolicyConfig` (`{f8679f50-850a-41cf-9c72-430f290290c8}`).
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

    #[repr(C)]
    struct IPolicyConfigVtbl {
        // IUnknown (0..2)
        query_interface: *const c_void,
        add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        // IPolicyConfig (3..8)
        get_mix_format: *const c_void,
        get_device_format: *const c_void,
        reset_device_format: *const c_void,
        set_device_format: *const c_void,
        get_processing_period: *const c_void,
        set_processing_period: *const c_void,
        get_share_mode: *const c_void,
        set_share_mode: *const c_void,
        // Slot 11: GetPropertyValue(LPCWSTR, BOOL, const PROPERTYKEY*, PROPVARIANT*)
        get_property_value: unsafe extern "system" fn(
            *mut c_void,
            PCWSTR,
            i32,
            *const PROPERTYKEY,
            *mut PROPVARIANT,
        ) -> HRESULT,
        // Slot 12: SetPropertyValue(LPCWSTR, BOOL, const PROPERTYKEY*, PROPVARIANT*)
        set_property_value: unsafe extern "system" fn(
            *mut c_void,
            PCWSTR,
            i32,
            *const PROPERTYKEY,
            *mut PROPVARIANT,
        ) -> HRESULT,
    }

    fn fmt_guid_braced(g: GuidParts) -> String {
        let (d1, d2, d3, d4) = g;
        format!(
            "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
            d1, d2, d3, d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]
        )
    }

    fn make_pkey(g: GuidParts, pid: u32) -> PROPERTYKEY {
        PROPERTYKEY {
            fmtid: GUID::from_values(g.0, g.1, g.2, g.3),
            pid,
        }
    }

    fn endpoint_guid_from_id(endpoint_id: &str) -> &str {
        // Endpoint IDs have the form `{0.0.1.00000000}.{<guid>}`
        endpoint_id
            .rsplit_once('.')
            .map(|(_, g)| g)
            .unwrap_or(endpoint_id)
    }

    /// Find the first Windows Capture MMDevice endpoint whose `FxProperties` references `apo_clsid_braced`.
    pub fn find_capture_endpoint_with_apo(apo_clsid_braced: &str) -> Option<String> {
        registry::subkeys(HKEY_LOCAL_MACHINE, registry::MMDEVICES_CAPTURE)
            .into_iter()
            .find(|ep_guid| {
                let fx_key = registry::capture_fx_key(ep_guid);
                registry::value_names(HKEY_LOCAL_MACHINE, &fx_key)
                    .iter()
                    // Only effect CLSID slots: OpenGear's `OpenGearBackup_*` values (and any
                    // other string) may name an APO that is not loaded on this endpoint.
                    .filter(|name| is_fx_clsid_property(name))
                    .filter_map(|name| {
                        let (vtype, data) = registry::read_raw(HKEY_LOCAL_MACHINE, &fx_key, name)?;
                        (vtype == REG_SZ || vtype == REG_MULTI_SZ).then_some((name, data))
                    })
                    .any(|(name, data)| {
                        let u16s: Vec<u16> = data
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        fx_value_references(
                            name,
                            &String::from_utf16_lossy(&u16s),
                            apo_clsid_braced,
                        )
                    })
            })
            .map(|ep_guid| format!("{{0.0.1.00000000}}.{ep_guid}"))
    }

    fn read_fx_raw_bytes(endpoint_id: &str, guid: GuidParts, pid: u32) -> Option<(u32, Vec<u8>)> {
        let fx_key = registry::capture_fx_key(endpoint_guid_from_id(endpoint_id));
        // Registry value names are case-insensitive.
        let key_name = format!("{},{}", fmt_guid_braced(guid), pid);
        registry::read_raw(HKEY_LOCAL_MACHINE, &fx_key, &key_name).map(|(t, data)| (t.0, data))
    }

    /// Read a `VT_I4` (`i32`) property from an endpoint's `FxProperties` store (read-only, no admin required).
    pub fn read_fx_i32(endpoint_id: &str, guid: GuidParts, pid: u32) -> Option<i32> {
        let (vtype, bytes) = read_fx_raw_bytes(endpoint_id, guid, pid)?;
        if REG_VALUE_TYPE(vtype) == REG_DWORD && bytes.len() >= 4 {
            return Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
        }
        // Windows serializes PROPVARIANT in FxProperties REG_BINARY as `[vt: u16, 0, 0, 0, 0, 0, 0, val: 4B]`.
        if REG_VALUE_TYPE(vtype) == REG_BINARY && bytes.len() >= 12 {
            let vt = u16::from_le_bytes([bytes[0], bytes[1]]);
            if vt == 3 {
                return Some(i32::from_le_bytes([
                    bytes[8], bytes[9], bytes[10], bytes[11],
                ]));
            }
        }
        None
    }

    /// Read a `VT_R4` (`f32`) property from an endpoint's `FxProperties` store (read-only, no admin required).
    pub fn read_fx_f32(endpoint_id: &str, guid: GuidParts, pid: u32) -> Option<f32> {
        let (vtype, bytes) = read_fx_raw_bytes(endpoint_id, guid, pid)?;
        if REG_VALUE_TYPE(vtype) == REG_BINARY && bytes.len() >= 12 {
            let vt = u16::from_le_bytes([bytes[0], bytes[1]]);
            if vt == 4 {
                return Some(f32::from_le_bytes([
                    bytes[8], bytes[9], bytes[10], bytes[11],
                ]));
            }
        }
        None
    }

    fn write_fx_propvariant(
        endpoint_id: &str,
        guid: GuidParts,
        pid: u32,
        mut pv: PROPVARIANT,
    ) -> Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut raw_ptr: *mut c_void = std::ptr::null_mut();
            #[link(name = "ole32", kind = "raw-dylib")]
            unsafe extern "system" {
                #[link_name = "CoCreateInstance"]
                fn raw_co_create_instance(
                    rclsid: *const GUID,
                    punkouter: *mut c_void,
                    dwclscontext: u32,
                    riid: *const GUID,
                    ppv: *mut *mut c_void,
                ) -> HRESULT;
            }
            let hr = raw_co_create_instance(
                &CLSID_POLICY_CONFIG,
                std::ptr::null_mut(),
                CLSCTX_ALL.0,
                &IID_POLICY_CONFIG,
                &mut raw_ptr,
            );
            if hr.is_err() || raw_ptr.is_null() {
                bail!(
                    "Impossible d'ouvrir IPolicyConfig Windows Audio (HRESULT 0x{:08X})",
                    hr.0 as u32
                );
            }
            let vtbl = *(raw_ptr as *const *const IPolicyConfigVtbl);
            let ep_w = to_wide(endpoint_id);
            let pkey = make_pkey(guid, pid);
            let set_hr = ((*vtbl).set_property_value)(
                raw_ptr,
                PCWSTR(ep_w.as_ptr()),
                1, // bFxStore = TRUE (notifies APO OnPropertyValueChanged!)
                &pkey,
                &mut pv,
            );
            ((*vtbl).release)(raw_ptr);
            if set_hr.is_err() {
                let code = set_hr.0 as u32;
                if code == 0x8007_0005 {
                    bail!(
                        "Droits administrateur requis pour modifier les effets audio APO (0x80070005)"
                    );
                }
                bail!("Échec écriture effet audio APO (HRESULT 0x{code:08X})");
            }
        }
        Ok(())
    }

    pub fn write_fx_i32(endpoint_id: &str, guid: GuidParts, pid: u32, value: i32) -> Result<()> {
        write_fx_propvariant(endpoint_id, guid, pid, PROPVARIANT::from(value))
    }

    pub fn write_fx_f32(endpoint_id: &str, guid: GuidParts, pid: u32, value: f32) -> Result<()> {
        write_fx_propvariant(endpoint_id, guid, pid, PROPVARIANT::from(value))
    }
}

#[cfg(windows)]
pub use imp::{
    find_capture_endpoint_with_apo, read_fx_f32, read_fx_i32, write_fx_f32, write_fx_i32,
};

#[cfg(not(windows))]
pub fn find_capture_endpoint_with_apo(_apo_clsid_braced: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
pub fn read_fx_i32(_endpoint_id: &str, _guid: GuidParts, _pid: u32) -> Option<i32> {
    None
}

#[cfg(not(windows))]
pub fn read_fx_f32(_endpoint_id: &str, _guid: GuidParts, _pid: u32) -> Option<f32> {
    None
}

#[cfg(not(windows))]
pub fn write_fx_i32(_endpoint_id: &str, _guid: GuidParts, _pid: u32, _value: i32) -> Result<()> {
    bail!("Effets audio APO Windows uniquement")
}

#[cfg(not(windows))]
pub fn write_fx_f32(_endpoint_id: &str, _guid: GuidParts, _pid: u32, _value: f32) -> Result<()> {
    bail!("Effets audio APO Windows uniquement")
}

#[cfg(test)]
mod tests {
    use super::*;

    const APO: &str = "{12345678-AAAA-BBBB-CCCC-1234567890AB}";

    #[test]
    fn only_effect_clsid_slots_count_as_hosting_an_apo() {
        let cases = [
            ("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},1", APO, true),
            ("{D04E05A6-594B-4FB6-A80D-01AF5EED7D1D},5", APO, true),
            (
                "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7",
                &APO.to_ascii_lowercase(),
                true,
            ),
            ("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},14", APO, true),
            // OpenGear's own backups of the slots it replaced: not a loaded APO.
            ("OpenGearBackup_LFX", APO, false),
            ("OpenGearBackup_SFX", APO, false),
            ("OpenGearBackup_EFX", APO, false),
            ("OpenGearBackup_EFX_Modes", APO, false),
            // Other properties of the same set, or another set, or another APO.
            ("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},0", APO, false),
            ("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},4", APO, false),
            ("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},30", APO, false),
            ("{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},", APO, false),
            ("{d3993a3f-99c2-4402-b5ec-a92a0367664b},5", APO, false),
            (
                "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7",
                "{11111111-2222-3333-4444-555555555555}",
                false,
            ),
        ];
        for (name, value, expected) in cases {
            assert_eq!(
                fx_value_references(name, value, APO),
                expected,
                "{name} = {value}"
            );
        }
    }
}

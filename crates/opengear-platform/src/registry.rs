//! Brand-free Windows registry helpers shared by the audio endpoint modules
//! ([`crate::audio_fx`], [`crate::voice_apo`]): typed value access, enumeration, the
//! `MMDevices` capture endpoint paths, and key security descriptors (owner + DACL as SDDL).

use anyhow::{Result, bail};
use std::ffi::c_void;
use windows::Win32::System::Registry::{
    HKEY, KEY_READ, KEY_WRITE, REG_DWORD, REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS,
    REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumKeyExW,
    RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{PCWSTR, PWSTR};

/// Capture endpoints of the Windows audio endpoint builder (one subkey per endpoint GUID).
pub(crate) const MMDEVICES_CAPTURE: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture";

/// `FxProperties` store of a capture endpoint (`HKLM`-relative).
pub(crate) fn capture_fx_key(endpoint_guid: &str) -> String {
    format!(r"{MMDEVICES_CAPTURE}\{endpoint_guid}\FxProperties")
}

pub(crate) fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Open key handle closed on drop.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open(root: HKEY, subkey: &str, access: REG_SAM_FLAGS) -> Option<Key> {
    let sub_w = to_wide(subkey);
    let mut h = HKEY::default();
    unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), access, &mut h) }
        .is_ok()
        .then_some(Key(h))
}

fn create(root: HKEY, subkey: &str) -> Result<Key> {
    let sub_w = to_wide(subkey);
    let mut h = HKEY::default();
    let rc = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut h,
            None,
        )
    };
    if rc.is_err() {
        bail!("Impossible d'ouvrir/créer la clé registre {subkey} ({rc:?})");
    }
    Ok(Key(h))
}

fn name_ptr(name: &Option<Vec<u16>>) -> PCWSTR {
    name.as_ref()
        .map(|v| PCWSTR(v.as_ptr()))
        .unwrap_or(PCWSTR::null())
}

/// Write a value of any type unchanged (`None` name: the key's default value).
pub(crate) fn set_raw(
    root: HKEY,
    subkey: &str,
    name: Option<&str>,
    vtype: REG_VALUE_TYPE,
    data: &[u8],
) -> Result<()> {
    let key = create(root, subkey)?;
    let name_w = name.map(to_wide);
    let wr = unsafe { RegSetValueExW(key.0, name_ptr(&name_w), Some(0), vtype, Some(data)) };
    if wr.is_err() {
        bail!(
            "Échec écriture registre {subkey}\\{} ({wr:?})",
            name.unwrap_or("(défaut)")
        );
    }
    Ok(())
}

fn utf16_bytes(units: &[u16]) -> Vec<u8> {
    units.iter().flat_map(|u| u.to_le_bytes()).collect()
}

pub(crate) fn set_sz(root: HKEY, subkey: &str, name: Option<&str>, val: &str) -> Result<()> {
    set_raw(root, subkey, name, REG_SZ, &utf16_bytes(&to_wide(val)))
}

pub(crate) fn set_multi_sz(root: HKEY, subkey: &str, name: &str, vals: &[&str]) -> Result<()> {
    let mut wbuf: Vec<u16> = Vec::new();
    for s in vals {
        wbuf.extend(s.encode_utf16());
        wbuf.push(0);
    }
    wbuf.push(0);
    set_raw(root, subkey, Some(name), REG_MULTI_SZ, &utf16_bytes(&wbuf))
}

pub(crate) fn set_dword(root: HKEY, subkey: &str, name: &str, val: u32) -> Result<()> {
    set_raw(root, subkey, Some(name), REG_DWORD, &val.to_le_bytes())
}

/// Read a value of any type as raw bytes (`None` when absent or unreadable).
pub(crate) fn read_raw(root: HKEY, subkey: &str, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
    let key = open(root, subkey, KEY_READ)?;
    let name_w = to_wide(name);
    let mut vtype = REG_VALUE_TYPE(0);
    let mut len = 0u32;
    // Size first, so values of any length are read whole.
    unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut vtype),
            None,
            Some(&mut len),
        )
    }
    .ok()
    .ok()?;
    let mut buf = vec![0u8; len as usize];
    unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut vtype),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
    }
    .ok()
    .ok()?;
    buf.truncate(len as usize);
    Some((vtype, buf))
}

/// First string of a `REG_SZ` / `REG_MULTI_SZ` value.
pub(crate) fn read_sz(root: HKEY, subkey: &str, name: &str) -> Option<String> {
    let (vtype, buf) = read_raw(root, subkey, name)?;
    if vtype != REG_SZ && vtype != REG_MULTI_SZ {
        return None;
    }
    let u16s: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&c| c != 0)
        .collect();
    Some(String::from_utf16_lossy(&u16s))
}

pub(crate) fn read_dword(root: HKEY, subkey: &str, name: &str) -> Option<u32> {
    let (vtype, buf) = read_raw(root, subkey, name)?;
    if vtype != REG_DWORD || buf.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))
}

pub(crate) fn delete_value(root: HKEY, subkey: &str, name: &str) {
    if let Some(key) = open(root, subkey, KEY_WRITE) {
        let name_w = to_wide(name);
        unsafe {
            let _ = RegDeleteValueW(key.0, PCWSTR(name_w.as_ptr()));
        }
    }
}

/// Names of the direct subkeys of `subkey`.
pub(crate) fn subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let Some(key) = open(root, subkey, KEY_READ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // Registry key names are at most 255 characters.
    let mut name_buf = [0u16; 256];
    for idx in 0u32.. {
        let mut len = name_buf.len() as u32;
        let res = unsafe {
            RegEnumKeyExW(
                key.0,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if res.is_err() {
            break;
        }
        out.push(String::from_utf16_lossy(&name_buf[..len as usize]));
    }
    out
}

/// Names of the values of `subkey`.
pub(crate) fn value_names(root: HKEY, subkey: &str) -> Vec<String> {
    let Some(key) = open(root, subkey, KEY_READ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // Value names are at most 16 383 characters.
    let mut name_buf = vec![0u16; 16_384];
    for idx in 0u32.. {
        let mut len = name_buf.len() as u32;
        let res = unsafe {
            RegEnumValueW(
                key.0,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if res.is_err() {
            break;
        }
        out.push(String::from_utf16_lossy(&name_buf[..len as usize]));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Key security (owner + DACL)
// ---------------------------------------------------------------------------------------------

const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const SDDL_REVISION_1: u32 = 1;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;

#[repr(C)]
#[derive(Clone, Copy)]
struct Luid {
    low_part: u32,
    high_part: i32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct LuidAndAttributes {
    luid: Luid,
    attributes: u32,
}
#[repr(C)]
struct TokenPrivileges<const N: usize> {
    privilege_count: u32,
    privileges: [LuidAndAttributes; N],
}
#[repr(C)]
struct TrusteeW {
    p_multiple_trustee: *mut c_void,
    multiple_trustee_operation: u32,
    trustee_form: u32,
    trustee_type: u32,
    ptstr_name: *mut c_void,
}
#[repr(C)]
struct ExplicitAccessW {
    grf_access_permissions: u32,
    grf_access_mode: u32,
    grf_inheritance: u32,
    trustee: TrusteeW,
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn CloseHandle(h: *mut c_void) -> i32;
    fn LocalFree(hmem: *mut c_void) -> *mut c_void;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn OpenProcessToken(
        process_handle: *mut c_void,
        desired_access: u32,
        token_handle: *mut *mut c_void,
    ) -> i32;
    fn LookupPrivilegeValueW(
        lp_system_name: *const u16,
        lp_name: *const u16,
        lp_luid: *mut Luid,
    ) -> i32;
    fn AdjustTokenPrivileges(
        token_handle: *mut c_void,
        disable_all: i32,
        new_state: *const c_void,
        buffer_length: u32,
        previous_state: *mut c_void,
        return_length: *mut u32,
    ) -> i32;
    fn ConvertStringSidToSidW(string_sid: *const u16, sid: *mut *mut c_void) -> i32;
    fn GetNamedSecurityInfoW(
        object_name: *const u16,
        object_type: u32,
        security_info: u32,
        ppsid_owner: *mut *mut c_void,
        ppsid_group: *mut *mut c_void,
        pp_dacl: *mut *mut c_void,
        pp_sacl: *mut *mut c_void,
        pp_sd: *mut *mut c_void,
    ) -> u32;
    fn SetEntriesInAclW(
        count: u32,
        explicit_entries: *const ExplicitAccessW,
        old_acl: *mut c_void,
        new_acl: *mut *mut c_void,
    ) -> u32;
    fn SetNamedSecurityInfoW(
        object_name: *mut u16,
        object_type: u32,
        security_info: u32,
        psid_owner: *mut c_void,
        psid_group: *mut c_void,
        p_dacl: *mut c_void,
        p_sacl: *mut c_void,
    ) -> u32;
    fn RegGetKeySecurity(
        hkey: *mut c_void,
        security_information: u32,
        sd: *mut c_void,
        sd_len: *mut u32,
    ) -> u32;
    fn RegSetKeySecurity(hkey: *mut c_void, security_information: u32, sd: *mut c_void) -> u32;
    fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
        sd: *const c_void,
        revision: u32,
        security_information: u32,
        string_sd: *mut *mut u16,
        string_sd_len: *mut u32,
    ) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        string_sd: *const u16,
        revision: u32,
        sd: *mut *mut c_void,
        sd_len: *mut u32,
    ) -> i32;
}

/// Enable `names` on the process token for the duration of `f`, then disable those that this
/// call enabled (privileges are process-wide, so they never stay on longer than needed).
pub(crate) fn with_privileges<T>(names: &[&str], f: impl FnOnce() -> T) -> T {
    const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
    const TOKEN_QUERY: u32 = 0x0008;
    const SE_PRIVILEGE_ENABLED: u32 = 0x0002;
    let mut token: *mut c_void = std::ptr::null_mut();
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    } == 0
    {
        return f();
    }
    let mut enabled = Vec::new();
    for name in names {
        let name_w = to_wide(name);
        let mut luid = Luid {
            low_part: 0,
            high_part: 0,
        };
        if unsafe { LookupPrivilegeValueW(std::ptr::null(), name_w.as_ptr(), &mut luid) } == 0 {
            continue;
        }
        let tp = TokenPrivileges {
            privilege_count: 1,
            privileges: [LuidAndAttributes {
                luid,
                attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // Previous state tells whether the privilege was already on (then it stays on).
        let mut prev = TokenPrivileges {
            privilege_count: 0,
            privileges: [LuidAndAttributes {
                luid,
                attributes: 0,
            }],
        };
        let mut prev_len = 0u32;
        let ok = unsafe {
            AdjustTokenPrivileges(
                token,
                0,
                (&tp as *const TokenPrivileges<1>).cast(),
                std::mem::size_of::<TokenPrivileges<1>>() as u32,
                (&mut prev as *mut TokenPrivileges<1>).cast(),
                &mut prev_len,
            )
        };
        if ok != 0 && prev.privilege_count == 1 {
            enabled.push(luid);
        }
    }
    let out = f();
    for luid in enabled {
        let tp = TokenPrivileges {
            privilege_count: 1,
            privileges: [LuidAndAttributes {
                luid,
                attributes: 0,
            }],
        };
        unsafe {
            AdjustTokenPrivileges(
                token,
                0,
                (&tp as *const TokenPrivileges<1>).cast(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }
    unsafe {
        CloseHandle(token);
    }
    out
}

/// Owner and DACL of a key as an SDDL string (`O:…D:…`).
pub(crate) fn read_key_sddl(root: HKEY, subkey: &str) -> Result<String> {
    let Some(key) = open(root, subkey, REG_SAM_FLAGS(READ_CONTROL)) else {
        bail!("Lecture des droits de {subkey} impossible");
    };
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut len = 0u32;
    unsafe { RegGetKeySecurity(key.0.0, info, std::ptr::null_mut(), &mut len) };
    if len == 0 {
        bail!("Lecture des droits de {subkey} impossible");
    }
    let mut sd = vec![0u8; len as usize];
    let rc = unsafe { RegGetKeySecurity(key.0.0, info, sd.as_mut_ptr().cast(), &mut len) };
    if rc != 0 {
        bail!("Lecture des droits de {subkey} impossible (code {rc})");
    }
    let mut s: *mut u16 = std::ptr::null_mut();
    let mut s_len = 0u32;
    if unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd.as_ptr().cast(),
            SDDL_REVISION_1,
            info,
            &mut s,
            &mut s_len,
        )
    } == 0
        || s.is_null()
    {
        bail!("Conversion des droits de {subkey} impossible");
    }
    let units = unsafe { std::slice::from_raw_parts(s, s_len as usize) };
    let sddl = String::from_utf16_lossy(units)
        .trim_end_matches('\0')
        .to_string();
    unsafe {
        LocalFree(s.cast());
    }
    Ok(sddl)
}

/// Owner part (`O:…`) and DACL part (`D:…`) of an SDDL string; `None` when either is missing or
/// the DACL is NULL (`D:NO_ACCESS_CONTROL` = everyone full access). Applying such a backup would
/// open the key to everybody, so it is refused.
pub(crate) fn sddl_owner_and_dacl(sddl: &str) -> Option<(&str, &str)> {
    let rest = sddl.trim().strip_prefix("O:")?;
    let dacl_at = rest.find("D:")?;
    let owner = &rest[..dacl_at];
    // A group (`G:`) or SACL (`S:`) part must not be smuggled in the owner field.
    if owner.is_empty() || owner.contains(':') {
        return None;
    }
    let dacl = &rest[dacl_at..];
    let body = dacl.strip_prefix("D:")?;
    if body.contains("NO_ACCESS_CONTROL") || body.contains("S:") || body.contains("G:") {
        return None;
    }
    Some((owner, dacl))
}

/// Apply owner + DACL from `sddl` exactly (no inheritance recomputation). Setting an owner other
/// than the caller (e.g. `TrustedInstaller`) needs `SeRestorePrivilege`, enabled for this call.
pub(crate) fn write_key_sddl(root: HKEY, subkey: &str, sddl: &str) -> Result<()> {
    if sddl_owner_and_dacl(sddl).is_none() {
        bail!("Sauvegarde des droits de {subkey} invalide : restauration refusée");
    }
    let sddl_w = to_wide(sddl);
    let mut sd: *mut c_void = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
        || sd.is_null()
    {
        bail!("Sauvegarde des droits de {subkey} illisible");
    }
    let rc = with_privileges(&["SeRestorePrivilege", "SeTakeOwnershipPrivilege"], || {
        let Some(key) = open(root, subkey, REG_SAM_FLAGS(WRITE_DAC | WRITE_OWNER)) else {
            return u32::MAX;
        };
        unsafe {
            RegSetKeySecurity(
                key.0.0,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                sd,
            )
        }
    });
    unsafe {
        LocalFree(sd);
    }
    match rc {
        0 => Ok(()),
        u32::MAX => bail!("Ouverture de {subkey} pour restaurer ses droits refusée"),
        code => bail!("Restauration des droits de {subkey} refusée (code {code})"),
    }
}

/// Take ownership of an `HKLM` key for `BUILTIN\Administrators` (`S-1-5-32-544`) and grant them
/// `KEY_ALL_ACCESS` (documented Win32 security API, as Equalizer APO does for `FxProperties`).
pub(crate) fn take_ownership_for_admins(hklm_subkey: &str) -> Result<()> {
    const SE_REGISTRY_KEY: u32 = 4;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const GRANT_ACCESS: u32 = 1;
    const SUB_CONTAINERS_AND_OBJECTS_INHERIT: u32 = 0x3;
    const TRUSTEE_IS_SID: u32 = 0;
    const TRUSTEE_IS_WELL_KNOWN_GROUP: u32 = 5;

    let sid_str = to_wide("S-1-5-32-544");
    let mut admin_sid: *mut c_void = std::ptr::null_mut();
    if unsafe { ConvertStringSidToSidW(sid_str.as_ptr(), &mut admin_sid) } == 0
        || admin_sid.is_null()
    {
        bail!("Impossible de résoudre le SID Administrateurs");
    }
    let mut obj_w = to_wide(&format!(r"MACHINE\{hklm_subkey}"));
    let err_owner = with_privileges(&["SeTakeOwnershipPrivilege"], || unsafe {
        SetNamedSecurityInfoW(
            obj_w.as_mut_ptr(),
            SE_REGISTRY_KEY,
            OWNER_SECURITY_INFORMATION,
            admin_sid,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    });
    if err_owner != 0 {
        unsafe {
            LocalFree(admin_sid);
        }
        bail!("Prise de propriété FxProperties refusée (code {err_owner})");
    }

    // Grant the administrators full access; every failure is reported (the owner is already
    // changed: the caller must roll back with the SDDL it saved first).
    let grant = unsafe {
        let mut old_dacl: *mut c_void = std::ptr::null_mut();
        let mut sd: *mut c_void = std::ptr::null_mut();
        let err_get = GetNamedSecurityInfoW(
            obj_w.as_ptr(),
            SE_REGISTRY_KEY,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old_dacl,
            std::ptr::null_mut(),
            &mut sd,
        );
        let res = if err_get != 0 {
            Err(format!("lecture DACL (code {err_get})"))
        } else {
            let ea = ExplicitAccessW {
                grf_access_permissions: KEY_ALL_ACCESS,
                grf_access_mode: GRANT_ACCESS,
                grf_inheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                trustee: TrusteeW {
                    p_multiple_trustee: std::ptr::null_mut(),
                    multiple_trustee_operation: 0,
                    trustee_form: TRUSTEE_IS_SID,
                    trustee_type: TRUSTEE_IS_WELL_KNOWN_GROUP,
                    ptstr_name: admin_sid,
                },
            };
            let mut new_dacl: *mut c_void = std::ptr::null_mut();
            let err_acl = SetEntriesInAclW(1, &ea, old_dacl, &mut new_dacl);
            let res = if err_acl != 0 || new_dacl.is_null() {
                Err(format!("construction DACL (code {err_acl})"))
            } else {
                match SetNamedSecurityInfoW(
                    obj_w.as_mut_ptr(),
                    SE_REGISTRY_KEY,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    new_dacl,
                    std::ptr::null_mut(),
                ) {
                    0 => Ok(()),
                    code => Err(format!("écriture DACL (code {code})")),
                }
            };
            if !new_dacl.is_null() {
                LocalFree(new_dacl);
            }
            res
        };
        if !sd.is_null() {
            LocalFree(sd);
        }
        LocalFree(admin_sid);
        res
    };
    if let Err(step) = grant {
        bail!("Accès administrateur à FxProperties refusé ({step})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RegDeleteTreeW};

    fn delete_tree(root: HKEY, subkey: &str) {
        let w = to_wide(subkey);
        unsafe {
            let _ = RegDeleteTreeW(root, PCWSTR(w.as_ptr()));
        }
    }

    #[test]
    fn sddl_parts_require_owner_and_a_real_dacl() {
        let s = "O:S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464D:P(A;CI;KR;;;BA)";
        assert_eq!(
            sddl_owner_and_dacl(s),
            Some((
                "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
                "D:P(A;CI;KR;;;BA)"
            ))
        );
        assert_eq!(
            sddl_owner_and_dacl("O:BAD:(A;;KA;;;SY)"),
            Some(("BA", "D:(A;;KA;;;SY)"))
        );
        // Missing owner, missing DACL, NULL DACL, extra group: refused.
        assert_eq!(sddl_owner_and_dacl("D:(A;;KA;;;SY)"), None);
        assert_eq!(sddl_owner_and_dacl("O:BA"), None);
        assert_eq!(sddl_owner_and_dacl("O:BAD:NO_ACCESS_CONTROL"), None);
        assert_eq!(sddl_owner_and_dacl("O:BAG:SYD:(A;;KA;;;SY)"), None);
        assert_eq!(sddl_owner_and_dacl(""), None);
    }

    #[test]
    fn values_round_trip_with_their_type() {
        let key = format!(r"Software\OpenGearTest\reg_{}", std::process::id());
        set_sz(HKEY_CURRENT_USER, &key, Some("s"), "hello").unwrap();
        set_dword(HKEY_CURRENT_USER, &key, "d", 7).unwrap();
        set_multi_sz(HKEY_CURRENT_USER, &key, "m", &["a", "b"]).unwrap();
        let big = vec![0xABu8; 10_000];
        set_raw(
            HKEY_CURRENT_USER,
            &key,
            Some("big"),
            windows::Win32::System::Registry::REG_BINARY,
            &big,
        )
        .unwrap();
        assert_eq!(
            read_sz(HKEY_CURRENT_USER, &key, "s").as_deref(),
            Some("hello")
        );
        assert_eq!(read_dword(HKEY_CURRENT_USER, &key, "d"), Some(7));
        assert_eq!(read_sz(HKEY_CURRENT_USER, &key, "m").as_deref(), Some("a"));
        assert_eq!(read_raw(HKEY_CURRENT_USER, &key, "big").unwrap().1, big);
        let mut names = value_names(HKEY_CURRENT_USER, &key);
        names.sort();
        assert_eq!(names, ["big", "d", "m", "s"]);
        delete_value(HKEY_CURRENT_USER, &key, "s");
        assert!(read_raw(HKEY_CURRENT_USER, &key, "s").is_none());
        assert!(
            subkeys(HKEY_CURRENT_USER, r"Software\OpenGearTest")
                .iter()
                .any(|k| k.eq_ignore_ascii_case(&format!("reg_{}", std::process::id())))
        );
        delete_tree(HKEY_CURRENT_USER, &key);
    }

    #[test]
    fn key_dacl_round_trips_through_sddl() {
        let key = format!(r"Software\OpenGearTest\sd_{}", std::process::id());
        set_dword(HKEY_CURRENT_USER, &key, "v", 1).unwrap();
        let original = read_key_sddl(HKEY_CURRENT_USER, &key).unwrap();
        let (owner, _) = sddl_owner_and_dacl(&original).expect("owner + DACL");

        // Change the DACL (protected, SYSTEM + owner only), keep the owner.
        let changed = format!("O:{owner}D:P(A;;KA;;;SY)(A;;KA;;;{owner})");
        write_key_sddl(HKEY_CURRENT_USER, &key, &changed).unwrap();
        assert_ne!(read_key_sddl(HKEY_CURRENT_USER, &key).unwrap(), original);

        write_key_sddl(HKEY_CURRENT_USER, &key, &original).unwrap();
        assert_eq!(read_key_sddl(HKEY_CURRENT_USER, &key).unwrap(), original);
        assert!(write_key_sddl(HKEY_CURRENT_USER, &key, "O:BAD:NO_ACCESS_CONTROL").is_err());
        delete_tree(HKEY_CURRENT_USER, &key);
    }

    /// Needs an elevated shell: creates `HKLM\SOFTWARE\OpenGearTest`, gives it to
    /// `TrustedInstaller`, takes it back like attach does, then restores `TrustedInstaller`.
    #[test]
    #[ignore = "requires administrator rights (HKLM + SeRestorePrivilege)"]
    fn owner_is_restored_to_trusted_installer() {
        const TI: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
        let key = format!(r"SOFTWARE\OpenGearTest\ti_{}", std::process::id());
        set_dword(HKEY_LOCAL_MACHINE, &key, "v", 1).unwrap();
        let ti_sddl = format!("O:{TI}D:P(A;;KA;;;{TI})(A;;KR;;;BA)(A;;KA;;;SY)");
        write_key_sddl(HKEY_LOCAL_MACHINE, &key, &ti_sddl).unwrap();
        let original = read_key_sddl(HKEY_LOCAL_MACHINE, &key).unwrap();
        assert!(original.starts_with(&format!("O:{TI}")), "{original}");

        take_ownership_for_admins(&key).unwrap();
        assert!(
            read_key_sddl(HKEY_LOCAL_MACHINE, &key)
                .unwrap()
                .starts_with("O:BA")
        );

        write_key_sddl(HKEY_LOCAL_MACHINE, &key, &original).unwrap();
        assert_eq!(read_key_sddl(HKEY_LOCAL_MACHINE, &key).unwrap(), original);

        take_ownership_for_admins(&key).unwrap();
        delete_tree(HKEY_LOCAL_MACHINE, r"SOFTWARE\OpenGearTest");
    }
}

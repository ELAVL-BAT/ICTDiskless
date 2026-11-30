//! Offline Windows registry hive wrapper (`RegLoadKeyW` / `RegUnLoadKeyW`)
//! for hostname injection and image validation (§9.8 step 7, §9.10.1 step 4).

use crate::error::WinApiError;
use crate::virtdisk::to_wide_os;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE, LUID,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_BACKUP_NAME,
    SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegFlushKey, RegLoadKeyW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, RegUnLoadKeyW, HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_CREATE_SUB_KEY,
    KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

static HIVE_SEQ: AtomicU64 = AtomicU64::new(1);

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an open Win32 handle owned by `HandleGuard`.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an open subkey handle owned by `RegKeyGuard`.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }
}

fn enable_privilege(token: HANDLE, name: PCWSTR) -> Result<(), WinApiError> {
    let mut luid = LUID::default();
    // SAFETY: `name` is a static UTF-16 privilege constant and `&mut luid` is writable.
    unsafe { LookupPrivilegeValueW(PCWSTR::null(), name, &mut luid) }
        .map_err(|e| WinApiError::from_windows_err("LookupPrivilegeValueW", e))?;

    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: `token` was opened with `TOKEN_ADJUST_PRIVILEGES` and `tp` is a valid 1-entry struct.
    unsafe { AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None) }
        .map_err(|e| WinApiError::from_windows_err("AdjustTokenPrivileges", e))?;

    // SAFETY: `GetLastError` retrieves the trailing status from `AdjustTokenPrivileges`
    // (such as `ERROR_NOT_ALL_ASSIGNED` when running unelevated).
    let last = unsafe { GetLastError() };
    if last != ERROR_SUCCESS {
        return Err(WinApiError::from_code("AdjustTokenPrivileges", last.0));
    }
    Ok(())
}

/// Enables `SeBackupPrivilege` and `SeRestorePrivilege` required by `RegLoadKeyW` / `RegUnLoadKeyW`.
fn enable_hive_privileges() -> Result<(), WinApiError> {
    let mut token = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle that does not need closing.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }
    .map_err(|e| WinApiError::from_windows_err("OpenProcessToken", e))?;
    let _guard = HandleGuard(token);

    enable_privilege(token, SE_BACKUP_NAME)?;
    enable_privilege(token, SE_RESTORE_NAME)?;
    Ok(())
}

/// RAII handle for an offline Windows registry hive loaded via `RegLoadKeyW`.
///
/// Flushes (if opened read-write), closes the handle, and unloads the hive on close/drop.
pub struct AppHive {
    root: HKEY,
    subkey_w: Vec<u16>,
    loaded: bool,
    read_only: bool,
}

impl AppHive {
    /// Loads the offline OS hive file at `hive_path` temporarily under `HKLM\ICTD_HIVE_*`.
    pub fn open(hive_path: &Path, read_only: bool) -> Result<Self, WinApiError> {
        enable_hive_privileges()?;

        let seq = HIVE_SEQ.fetch_add(1, Ordering::Relaxed);
        let subkey = format!("ICTD_HIVE_{}_{seq}", std::process::id());
        let subkey_w = to_wide_os(OsStr::new(&subkey), "RegLoadKeyW")?;
        let path_w = to_wide_os(hive_path.as_os_str(), "RegLoadKeyW")?;

        // SAFETY: `subkey_w` and `path_w` are NUL-terminated UTF-16 strings and hive privileges are enabled.
        let rc = unsafe {
            RegLoadKeyW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("RegLoadKeyW", rc.0));
        }

        let sam = if read_only { KEY_READ } else { KEY_ALL_ACCESS };
        let mut root = HKEY::default();
        // SAFETY: `subkey_w` was just mounted under `HKEY_LOCAL_MACHINE`.
        let open_rc = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey_w.as_ptr()),
                0,
                sam,
                &mut root,
            )
        };
        if open_rc != ERROR_SUCCESS {
            // SAFETY: unload the mounted hive if opening its handle failed.
            unsafe {
                let _ = RegUnLoadKeyW(HKEY_LOCAL_MACHINE, PCWSTR(subkey_w.as_ptr()));
            }
            return Err(WinApiError::from_code("RegOpenKeyExW", open_rc.0));
        }

        Ok(Self {
            root,
            subkey_w,
            loaded: true,
            read_only,
        })
    }

    /// Reads an optional `REG_DWORD` value at `subkey\value_name`, returning `Ok(None)` if the
    /// subkey or value does not exist.
    pub fn read_dword(&self, subkey: &str, value_name: &str) -> Result<Option<u32>, WinApiError> {
        let subkey_w = to_wide_os(OsStr::new(subkey), "RegOpenKeyExW")?;
        let mut hsub = HKEY::default();
        // SAFETY: `self.root` is an open `AppHive` root key and `subkey_w` is NUL-terminated.
        let rc =
            unsafe { RegOpenKeyExW(self.root, PCWSTR(subkey_w.as_ptr()), 0, KEY_READ, &mut hsub) };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("RegOpenKeyExW", rc.0));
        }
        let _guard = RegKeyGuard(hsub);

        let value_w = to_wide_os(OsStr::new(value_name), "RegQueryValueExW")?;
        let mut val_type = REG_VALUE_TYPE::default();
        let mut data = [0u8; 4];
        let mut size: u32 = 4;

        // SAFETY: `hsub` is open and `data` has capacity `size` (4 bytes).
        let rc = unsafe {
            RegQueryValueExW(
                hsub,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut val_type),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("RegQueryValueExW", rc.0));
        }
        if val_type != REG_DWORD || size != 4 {
            return Err(WinApiError::RegistryType {
                name: format!(r"{subkey}\{value_name}"),
                expected: REG_DWORD.0,
                actual: val_type.0,
            });
        }

        Ok(Some(u32::from_le_bytes(data)))
    }

    /// Writes a `REG_SZ` string value at `subkey\value_name`, creating `subkey` if necessary.
    pub fn write_sz(&self, subkey: &str, value_name: &str, value: &str) -> Result<(), WinApiError> {
        let subkey_w = to_wide_os(OsStr::new(subkey), "RegCreateKeyExW")?;
        let mut hsub = HKEY::default();

        // SAFETY: `self.root` is open and `subkey_w` is NUL-terminated UTF-16.
        let rc = unsafe {
            RegCreateKeyExW(
                self.root,
                PCWSTR(subkey_w.as_ptr()),
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_CREATE_SUB_KEY,
                None,
                &mut hsub,
                None,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("RegCreateKeyExW", rc.0));
        }
        let _guard = RegKeyGuard(hsub);

        let value_w = to_wide_os(OsStr::new(value_name), "RegSetValueExW")?;
        let data_w = to_wide_os(OsStr::new(value), "RegSetValueExW")?;
        let bytes: Vec<u8> = data_w.iter().flat_map(|u| u.to_le_bytes()).collect();

        // SAFETY: `hsub` is open, `value_w` is NUL-terminated, and `bytes` is NUL-terminated UTF-16LE.
        let rc = unsafe { RegSetValueExW(hsub, PCWSTR(value_w.as_ptr()), 0, REG_SZ, Some(&bytes)) };
        if rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("RegSetValueExW", rc.0));
        }

        Ok(())
    }

    /// Flushes modified hive keys to backing storage.
    pub fn flush(&self) -> Result<(), WinApiError> {
        // SAFETY: `self.root` is an open hive root handle.
        let rc = unsafe { RegFlushKey(self.root) };
        if rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("RegFlushKey", rc.0));
        }
        Ok(())
    }

    /// Flushes (if writable), closes, and unloads the hive explicitly, returning any Win32 error.
    pub fn close(mut self) -> Result<(), WinApiError> {
        if !self.read_only && !self.root.is_invalid() {
            self.flush()?;
        }
        let close_rc = if !self.root.is_invalid() {
            // SAFETY: `self.root` is valid and owned by `self`.
            let rc = unsafe { RegCloseKey(self.root) };
            self.root = HKEY::default();
            rc
        } else {
            ERROR_SUCCESS
        };
        let unload_rc = if self.loaded {
            self.loaded = false;
            // SAFETY: `self.subkey_w` is the temporary HKLM subkey mounted in `open`.
            unsafe { RegUnLoadKeyW(HKEY_LOCAL_MACHINE, PCWSTR(self.subkey_w.as_ptr())) }
        } else {
            ERROR_SUCCESS
        };

        if close_rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("RegCloseKey", close_rc.0));
        }
        if unload_rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("RegUnLoadKeyW", unload_rc.0));
        }
        Ok(())
    }
}

impl Drop for AppHive {
    fn drop(&mut self) {
        if !self.root.is_invalid() {
            if !self.read_only {
                // SAFETY: `self.root` is an open writable hive handle.
                let _ = unsafe { RegFlushKey(self.root) };
            }
            // SAFETY: `self.root` is an open hive handle not yet closed.
            let _ = unsafe { RegCloseKey(self.root) };
            self.root = HKEY::default();
        }
        if self.loaded {
            self.loaded = false;
            // SAFETY: `self.subkey_w` is still loaded under HKLM; ensure cleanup on Drop.
            let _ = unsafe { RegUnLoadKeyW(HKEY_LOCAL_MACHINE, PCWSTR(self.subkey_w.as_ptr())) };
        }
    }
}

/// Key Windows configuration values read from an offline `SYSTEM` hive during image validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SystemHiveInfo {
    pub msiscsi_start: Option<u32>,
    pub hiberboot_enabled: Option<u32>,
}

/// Injects `computer_name` into an offline `SYSTEM` registry hive using `Select\Current`.
pub fn inject_hostname(system_hive_path: &Path, computer_name: &str) -> Result<(), WinApiError> {
    let hive = AppHive::open(system_hive_path, false)?;
    let current =
        hive.read_dword("Select", "Current")?
            .ok_or_else(|| WinApiError::InvalidInput {
                call: "inject_hostname",
                message: r"missing Select\Current in SYSTEM hive".into(),
            })?;

    let cs = format_control_set(current);
    hive.write_sz(
        &format!(r"{cs}\Control\ComputerName\ComputerName"),
        "ComputerName",
        computer_name,
    )?;
    hive.write_sz(
        &format!(r"{cs}\Services\Tcpip\Parameters"),
        "Hostname",
        computer_name,
    )?;
    hive.write_sz(
        &format!(r"{cs}\Services\Tcpip\Parameters"),
        "NV Hostname",
        computer_name,
    )?;

    hive.close()
}

/// Inspects an offline `SYSTEM` hive read-only for `iScsiPrt\Start` (fallback `msiscsi\Start`)
/// and `HiberbootEnabled`.
pub fn inspect_system_hive(system_hive_path: &Path) -> Result<SystemHiveInfo, WinApiError> {
    let hive = AppHive::open(system_hive_path, true)?;
    let current =
        hive.read_dword("Select", "Current")?
            .ok_or_else(|| WinApiError::InvalidInput {
                call: "inspect_system_hive",
                message: r"missing Select\Current in SYSTEM hive".into(),
            })?;

    let cs = format_control_set(current);
    let msiscsi_start = match hive.read_dword(&format!(r"{cs}\Services\iScsiPrt"), "Start")? {
        Some(v) => Some(v),
        None => hive.read_dword(&format!(r"{cs}\Services\msiscsi"), "Start")?,
    };
    let hiberboot_enabled = hive.read_dword(
        &format!(r"{cs}\Control\Session Manager\Power"),
        "HiberbootEnabled",
    )?;

    hive.close()?;
    Ok(SystemHiveInfo {
        msiscsi_start,
        hiberboot_enabled,
    })
}

fn format_control_set(current: u32) -> String {
    format!("ControlSet{current:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_zero_padded_control_set() {
        assert_eq!(format_control_set(1), "ControlSet001");
        assert_eq!(format_control_set(2), "ControlSet002");
        assert_eq!(format_control_set(12), "ControlSet012");
    }

    #[test]
    fn opening_nonexistent_hive_returns_win32_error() {
        let err = AppHive::open(Path::new(r"C:\__nonexistent_ictd_hive__\SYSTEM"), true);
        assert!(err.is_err());
    }
}

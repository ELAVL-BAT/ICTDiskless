//! Security helpers (file ACL restriction for `admin.token`).

use crate::error::WinApiError;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR,
};

struct LocalSecurityDesc(PSECURITY_DESCRIPTOR);

impl Drop for LocalSecurityDesc {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe {
                let _ = LocalFree(HLOCAL(self.0 .0));
            }
        }
    }
}

/// Restricts `path` ACL so only `SYSTEM` and `Administrators` have full access.
pub fn restrict_file_to_admins(path: &Path) -> Result<(), WinApiError> {
    let sddl: Vec<u16> = OsStr::new("D:P(A;;FA;;;SY)(A;;FA;;;BA)")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut sd = PSECURITY_DESCRIPTOR::default();

    // SAFETY: valid SDDL pointer and output pointer.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .map_err(|e| WinApiError::Acl {
        path: path.to_path_buf(),
        message: format!("ConvertStringSecurityDescriptorToSecurityDescriptorW: {e}"),
    })?;

    let _guard = LocalSecurityDesc(sd);

    let mut dacl_present = windows::Win32::Foundation::BOOL(0);
    let mut dacl_defaulted = windows::Win32::Foundation::BOOL(0);
    let mut p_dacl: *mut ACL = std::ptr::null_mut();

    // SAFETY: `sd` is a valid security descriptor created above.
    unsafe { GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut p_dacl, &mut dacl_defaulted) }
        .map_err(|e| WinApiError::Acl {
        path: path.to_path_buf(),
        message: format!("GetSecurityDescriptorDacl: {e}"),
    })?;

    let path_wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `path_wide` is null-terminated and `p_dacl` is valid for the lifetime of `_guard`.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            PWSTR(path_wide.as_ptr().cast_mut()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(p_dacl),
            None,
        )
    };

    if rc != ERROR_SUCCESS {
        return Err(WinApiError::Acl {
            path: path.to_path_buf(),
            message: format!("SetNamedSecurityInfoW returned {}", rc.0),
        });
    }

    Ok(())
}

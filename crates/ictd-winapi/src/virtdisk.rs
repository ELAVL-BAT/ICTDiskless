//! Safe RAII wrappers around the Windows Virtual Disk API (`virtdisk.dll`).

use crate::error::WinApiError;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, BOOL, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, WIN32_ERROR,
};
use windows::Win32::Security::PSECURITY_DESCRIPTOR;
use windows::Win32::Storage::Vhd::{
    AttachVirtualDisk, CreateVirtualDisk, DetachVirtualDisk, GetVirtualDiskPhysicalPath,
    OpenVirtualDisk, ATTACH_VIRTUAL_DISK_FLAG_NONE, ATTACH_VIRTUAL_DISK_FLAG_NO_DRIVE_LETTER,
    ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY, ATTACH_VIRTUAL_DISK_PARAMETERS,
    ATTACH_VIRTUAL_DISK_PARAMETERS_0, ATTACH_VIRTUAL_DISK_PARAMETERS_0_0,
    ATTACH_VIRTUAL_DISK_VERSION_1, CREATE_VIRTUAL_DISK_FLAG_NONE, CREATE_VIRTUAL_DISK_PARAMETERS,
    CREATE_VIRTUAL_DISK_PARAMETERS_0, CREATE_VIRTUAL_DISK_PARAMETERS_0_1,
    CREATE_VIRTUAL_DISK_VERSION_2, DETACH_VIRTUAL_DISK_FLAG_NONE, OPEN_VIRTUAL_DISK_FLAG_NONE,
    OPEN_VIRTUAL_DISK_PARAMETERS, OPEN_VIRTUAL_DISK_PARAMETERS_0, OPEN_VIRTUAL_DISK_PARAMETERS_0_1,
    OPEN_VIRTUAL_DISK_VERSION_2, VIRTUAL_DISK_ACCESS_NONE, VIRTUAL_STORAGE_TYPE,
    VIRTUAL_STORAGE_TYPE_DEVICE_VHDX, VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
};

const LOGICAL_SECTOR_SIZE: u32 = 512;
const PHYSICAL_SECTOR_SIZE: u32 = 4096;

/// RAII handle to an open virtual disk (`.vhdx`).
///
/// Automatically detaches the virtual disk (if attached) and closes the Win32 handle on drop.
pub struct VirtualDiskHandle {
    handle: HANDLE,
    attached: bool,
}

// SAFETY: Win32 virtual disk handles are thread-agnostic kernel handles, and exclusive
// mutation (`attach`/`detach`) is enforced by `&mut self` and RAII ownership.
unsafe impl Send for VirtualDiskHandle {}

impl VirtualDiskHandle {
    /// Attaches the virtual disk to the Windows host without permanent lifetime.
    pub fn attach(&mut self, read_only: bool, no_drive_letter: bool) -> Result<(), WinApiError> {
        if self.attached {
            return Ok(());
        }

        let mut flags = ATTACH_VIRTUAL_DISK_FLAG_NONE;
        if read_only {
            flags |= ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY;
        }
        if no_drive_letter {
            flags |= ATTACH_VIRTUAL_DISK_FLAG_NO_DRIVE_LETTER;
        }

        let params = ATTACH_VIRTUAL_DISK_PARAMETERS {
            Version: ATTACH_VIRTUAL_DISK_VERSION_1,
            Anonymous: ATTACH_VIRTUAL_DISK_PARAMETERS_0 {
                Version1: ATTACH_VIRTUAL_DISK_PARAMETERS_0_0 { Reserved: 0 },
            },
        };

        // SAFETY: `self.handle` is a valid virtual disk handle and `params` uses Version 1.
        let rc = unsafe {
            AttachVirtualDisk(
                self.handle,
                PSECURITY_DESCRIPTOR::default(),
                flags,
                0,
                Some(&params),
                None,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("AttachVirtualDisk", rc.0));
        }

        self.attached = true;
        Ok(())
    }

    /// Detaches the virtual disk from the Windows host.
    pub fn detach(&mut self) -> Result<(), WinApiError> {
        if !self.attached {
            return Ok(());
        }

        // SAFETY: `self.handle` is a valid attached virtual disk handle.
        let rc = unsafe { DetachVirtualDisk(self.handle, DETACH_VIRTUAL_DISK_FLAG_NONE, 0) };
        if rc != ERROR_SUCCESS {
            return Err(WinApiError::from_code("DetachVirtualDisk", rc.0));
        }

        self.attached = false;
        Ok(())
    }

    /// Returns whether the virtual disk is currently attached via this handle.
    #[must_use]
    pub fn is_attached(&self) -> bool {
        self.attached
    }

    /// Queries the attached physical drive path (e.g. `\\.\PhysicalDrive3`).
    pub fn physical_path(&self) -> Result<String, WinApiError> {
        let mut buf = vec![0u16; 260];
        for _ in 0..3 {
            let mut size_bytes = u32::try_from(buf.len().saturating_mul(2)).map_err(|_| {
                WinApiError::InvalidInput {
                    call: "GetVirtualDiskPhysicalPath",
                    message: "buffer size overflow".into(),
                }
            })?;

            // SAFETY: `self.handle` is a valid virtual disk handle and `buf` holds `size_bytes` bytes.
            let rc = unsafe {
                GetVirtualDiskPhysicalPath(
                    self.handle,
                    &mut size_bytes,
                    windows::core::PWSTR(buf.as_mut_ptr()),
                )
            };

            if rc == ERROR_SUCCESS {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                return Ok(String::from_utf16_lossy(&buf[..len]));
            }
            if rc == ERROR_INSUFFICIENT_BUFFER {
                let needed_u16 = (size_bytes as usize).div_ceil(2).max(buf.len() * 2);
                buf.resize(needed_u16, 0);
                continue;
            }
            return Err(WinApiError::from_code("GetVirtualDiskPhysicalPath", rc.0));
        }

        Err(WinApiError::from_code(
            "GetVirtualDiskPhysicalPath",
            ERROR_INSUFFICIENT_BUFFER.0,
        ))
    }
}

impl Drop for VirtualDiskHandle {
    fn drop(&mut self) {
        if self.attached {
            // SAFETY: `self.handle` is an open, attached virtual disk handle.
            let _ = unsafe { DetachVirtualDisk(self.handle, DETACH_VIRTUAL_DISK_FLAG_NONE, 0) };
            self.attached = false;
        }
        if !self.handle.is_invalid() && !self.handle.0.is_null() {
            // SAFETY: `self.handle` is owned by `VirtualDiskHandle` and not yet closed.
            let _ = unsafe { CloseHandle(self.handle) };
            self.handle = HANDLE::default();
        }
    }
}

/// Creates a new dynamic VHDX file of `virtual_size` bytes (512-byte logical / 4096-byte physical).
pub fn create_dynamic_vhdx(path: &Path, virtual_size: u64) -> Result<(), WinApiError> {
    validate_virtual_size(virtual_size)?;

    let path_w = to_wide_os(path.as_os_str(), "CreateVirtualDisk")?;
    let storage_type = vhdx_storage_type();

    let params = CREATE_VIRTUAL_DISK_PARAMETERS {
        Version: CREATE_VIRTUAL_DISK_VERSION_2,
        Anonymous: CREATE_VIRTUAL_DISK_PARAMETERS_0 {
            Version2: CREATE_VIRTUAL_DISK_PARAMETERS_0_1 {
                MaximumSize: virtual_size,
                BlockSizeInBytes: 0,
                SectorSizeInBytes: LOGICAL_SECTOR_SIZE,
                PhysicalSectorSizeInBytes: PHYSICAL_SECTOR_SIZE,
                ParentPath: PCWSTR::null(),
                SourcePath: PCWSTR::null(),
                OpenFlags: OPEN_VIRTUAL_DISK_FLAG_NONE,
                ..Default::default()
            },
        },
    };

    let mut handle = HANDLE::default();
    // SAFETY: `storage_type`, `path_w`, `params`, and `&mut handle` are valid for the call.
    // `CREATE_VIRTUAL_DISK_VERSION_2` requires `VIRTUAL_DISK_ACCESS_NONE`.
    let rc: WIN32_ERROR = unsafe {
        CreateVirtualDisk(
            &storage_type,
            PCWSTR(path_w.as_ptr()),
            VIRTUAL_DISK_ACCESS_NONE,
            PSECURITY_DESCRIPTOR::default(),
            CREATE_VIRTUAL_DISK_FLAG_NONE,
            0,
            &params,
            None,
            &mut handle,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(WinApiError::from_code("CreateVirtualDisk", rc.0));
    }

    let _guard = VirtualDiskHandle {
        handle,
        attached: false,
    };
    Ok(())
}

/// Creates a differencing VHDX file at `child` backed by `parent`.
pub fn create_differencing_vhdx(parent: &Path, child: &Path) -> Result<(), WinApiError> {
    let parent_w = to_wide_os(parent.as_os_str(), "CreateVirtualDisk")?;
    let child_w = to_wide_os(child.as_os_str(), "CreateVirtualDisk")?;
    let storage_type = vhdx_storage_type();

    let params = CREATE_VIRTUAL_DISK_PARAMETERS {
        Version: CREATE_VIRTUAL_DISK_VERSION_2,
        Anonymous: CREATE_VIRTUAL_DISK_PARAMETERS_0 {
            Version2: CREATE_VIRTUAL_DISK_PARAMETERS_0_1 {
                MaximumSize: 0,
                BlockSizeInBytes: 0,
                SectorSizeInBytes: 0,
                PhysicalSectorSizeInBytes: 0,
                ParentPath: PCWSTR(parent_w.as_ptr()),
                SourcePath: PCWSTR::null(),
                OpenFlags: OPEN_VIRTUAL_DISK_FLAG_NONE,
                ParentVirtualStorageType: storage_type,
                ..Default::default()
            },
        },
    };

    let mut handle = HANDLE::default();
    // SAFETY: `storage_type`, `child_w`, `parent_w`, `params`, and `&mut handle` remain valid
    // throughout the synchronous `CreateVirtualDisk` call.
    let rc = unsafe {
        CreateVirtualDisk(
            &storage_type,
            PCWSTR(child_w.as_ptr()),
            VIRTUAL_DISK_ACCESS_NONE,
            PSECURITY_DESCRIPTOR::default(),
            CREATE_VIRTUAL_DISK_FLAG_NONE,
            0,
            &params,
            None,
            &mut handle,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(WinApiError::from_code("CreateVirtualDisk", rc.0));
    }

    let _guard = VirtualDiskHandle {
        handle,
        attached: false,
    };
    Ok(())
}

/// Opens an existing VHDX file for attach/query operations.
pub fn open_vhdx(path: &Path, read_only: bool) -> Result<VirtualDiskHandle, WinApiError> {
    let path_w = to_wide_os(path.as_os_str(), "OpenVirtualDisk")?;
    let storage_type = vhdx_storage_type();

    let params = OPEN_VIRTUAL_DISK_PARAMETERS {
        Version: OPEN_VIRTUAL_DISK_VERSION_2,
        Anonymous: OPEN_VIRTUAL_DISK_PARAMETERS_0 {
            Version2: OPEN_VIRTUAL_DISK_PARAMETERS_0_1 {
                GetInfoOnly: BOOL(0),
                ReadOnly: BOOL::from(read_only),
                ..Default::default()
            },
        },
    };

    let mut handle = HANDLE::default();
    // SAFETY: `storage_type`, `path_w`, `params`, and `&mut handle` are valid for `OpenVirtualDisk`.
    // `OPEN_VIRTUAL_DISK_VERSION_2` requires `VIRTUAL_DISK_ACCESS_NONE`.
    let rc = unsafe {
        OpenVirtualDisk(
            &storage_type,
            PCWSTR(path_w.as_ptr()),
            VIRTUAL_DISK_ACCESS_NONE,
            OPEN_VIRTUAL_DISK_FLAG_NONE,
            Some(&params),
            &mut handle,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(WinApiError::from_code("OpenVirtualDisk", rc.0));
    }

    Ok(VirtualDiskHandle {
        handle,
        attached: false,
    })
}

/// Replays any pending VHDX log by attaching read-write without a drive letter and detaching cleanly,
/// leaving `LogGuid = 0`.
pub fn normalize_vhdx_log(path: &Path) -> Result<(), WinApiError> {
    let mut vhd = open_vhdx(path, false)?;
    vhd.attach(false, true)?;
    vhd.detach()?;
    Ok(())
}

fn vhdx_storage_type() -> VIRTUAL_STORAGE_TYPE {
    VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    }
}

fn validate_virtual_size(virtual_size: u64) -> Result<(), WinApiError> {
    if virtual_size == 0 || !virtual_size.is_multiple_of(u64::from(LOGICAL_SECTOR_SIZE)) {
        return Err(WinApiError::InvalidInput {
            call: "create_dynamic_vhdx",
            message: format!(
                "virtual_size ({virtual_size}) must be a non-zero multiple of {LOGICAL_SECTOR_SIZE}"
            ),
        });
    }
    Ok(())
}

pub(crate) fn to_wide_os(s: &OsStr, call: &'static str) -> Result<Vec<u16>, WinApiError> {
    let wide: Vec<u16> = s.encode_wide().collect();
    if wide.contains(&0) {
        return Err(WinApiError::InvalidInput {
            call,
            message: "string contains an interior NUL character".into(),
        });
    }
    let mut out = Vec::with_capacity(wide.len() + 1);
    out.extend_from_slice(&wide);
    out.push(0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk_ioctl::{bring_disk_online, get_disk_number, RawDiskReader};
    use std::io::Read;
    use tempfile::tempdir;

    #[test]
    fn rejects_invalid_virtual_sizes() {
        assert!(validate_virtual_size(0).is_err());
        assert!(validate_virtual_size(513).is_err());
        assert!(validate_virtual_size(64 * 1024 * 1024).is_ok());
    }

    #[test]
    fn wide_encoding_rejects_interior_nul() {
        assert!(to_wide_os(OsStr::new("bad\0path"), "test").is_err());
        let w = to_wide_os(OsStr::new("ok"), "test").unwrap();
        assert_eq!(w, vec![b'o' as u16, b'k' as u16, 0]);
    }

    #[test]
    #[ignore = "requires admin"]
    fn admin_create_attach_differencing_vhdx_and_parent_immutability() {
        let dir = tempdir().unwrap();
        let parent = dir.path().join("parent.vhdx");
        let child = dir.path().join("child.vhdx");
        let disk_size = 64 * 1024 * 1024;

        create_dynamic_vhdx(&parent, disk_size).unwrap();
        let parent_before = std::fs::read(&parent).unwrap();

        create_differencing_vhdx(&parent, &child).unwrap();
        {
            let mut vhd = open_vhdx(&child, false).unwrap();
            vhd.attach(false, true).unwrap();
            assert!(vhd.is_attached());

            let phys = vhd.physical_path().unwrap();
            assert!(
                phys.starts_with(r"\\.\PhysicalDrive"),
                "unexpected physical path: {phys}"
            );

            let disk_num = get_disk_number(&phys).unwrap();
            let _ = disk_num;
            bring_disk_online(&phys).unwrap();

            let mut reader = RawDiskReader::open(&phys, 1024 * 1024).unwrap();
            let mut buf = vec![0u8; 4096];
            reader.read_exact(&mut buf).unwrap();
            assert!(buf.iter().all(|&b| b == 0));

            vhd.detach().unwrap();
            assert!(!vhd.is_attached());
        }

        let parent_after = std::fs::read(&parent).unwrap();
        assert_eq!(
            parent_before, parent_after,
            "parent VHDX was modified during child attach/detach"
        );
    }

    #[test]
    #[ignore = "requires admin"]
    fn admin_normalize_vhdx_log_succeeds() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("norm.vhdx");
        create_dynamic_vhdx(&path, 32 * 1024 * 1024).unwrap();
        normalize_vhdx_log(&path).unwrap();
    }
}

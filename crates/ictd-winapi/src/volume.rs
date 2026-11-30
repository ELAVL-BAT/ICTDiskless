//! Volume enumeration and Windows system volume discovery (`FindFirstVolumeW`,
//! `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`).

use crate::disk_ioctl::open_device;
use crate::error::WinApiError;
use std::ffi::c_void;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, FILE_ATTRIBUTE_NORMAL,
    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
};
use windows::Win32::System::Ioctl::{DISK_EXTENT, VOLUME_DISK_EXTENTS};
use windows::Win32::System::IO::DeviceIoControl;

const VOLUME_POLL_INTERVAL: Duration = Duration::from_millis(150);

struct FindVolumeGuard(HANDLE);

impl Drop for FindVolumeGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            // SAFETY: `self.0` was returned by `FindFirstVolumeW` and not yet closed.
            let _ = unsafe { FindVolumeClose(self.0) };
        }
    }
}

/// Enumerates volume GUID paths (`\\?\Volume{...}\`) whose disk extents reside on `disk_number`.
pub fn find_volumes_on_disk(disk_number: u32) -> Result<Vec<String>, WinApiError> {
    let mut buf = vec![0u16; 260];
    // SAFETY: `buf` is a mutable UTF-16 buffer for `FindFirstVolumeW`.
    let handle = unsafe { FindFirstVolumeW(&mut buf) }
        .map_err(|e| WinApiError::from_windows_err("FindFirstVolumeW", e))?;
    let _guard = FindVolumeGuard(handle);

    let mut matching = Vec::new();
    loop {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let volume_guid = String::from_utf16_lossy(&buf[..len]);
        if !volume_guid.is_empty() && volume_is_on_disk(&volume_guid, disk_number) {
            matching.push(volume_guid);
        }

        buf.fill(0);
        // SAFETY: `handle` is an active `FindFirstVolumeW` search handle and `buf` is valid.
        match unsafe { FindNextVolumeW(handle, &mut buf) } {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_MORE_FILES.to_hresult() => break,
            Err(e) => return Err(WinApiError::from_windows_err("FindNextVolumeW", e)),
        }
    }

    Ok(matching)
}

/// Polls up to `timeout` for a volume on `disk_number` containing `\Windows\System32\config\SYSTEM`.
///
/// Returns the volume GUID root path with trailing backslash (e.g. `\\?\Volume{...}\`).
pub fn find_windows_volume(disk_number: u32, timeout: Duration) -> Result<String, WinApiError> {
    let deadline = Instant::now() + timeout;

    loop {
        let volumes = find_volumes_on_disk(disk_number)?;
        for vol in volumes {
            if is_windows_volume(&vol) {
                return Ok(vol);
            }
        }

        let now = Instant::now();
        if now >= deadline {
            return Err(WinApiError::Timeout {
                what: format!("Windows system volume on disk {disk_number}"),
            });
        }
        let sleep_for = (deadline - now).min(VOLUME_POLL_INTERVAL);
        std::thread::sleep(sleep_for);
    }
}

fn is_windows_volume(volume_root: &str) -> bool {
    Path::new(volume_root)
        .join(r"Windows\System32\config\SYSTEM")
        .is_file()
}

fn volume_is_on_disk(volume_guid_path: &str, target_disk: u32) -> bool {
    // Strip trailing backslash so CreateFileW opens the volume device rather than root directory.
    let device_path = volume_guid_path.trim_end_matches('\\');
    let Ok(handle) = open_device(device_path, 0, FILE_ATTRIBUTE_NORMAL) else {
        return false;
    };

    let mut capacity_extents = 4usize;
    for _ in 0..5 {
        let buf_len = std::mem::size_of::<VOLUME_DISK_EXTENTS>()
            + capacity_extents * std::mem::size_of::<DISK_EXTENT>();
        // Allocate as u64-aligned storage to satisfy `VOLUME_DISK_EXTENTS` alignment.
        let mut aligned = vec![0u64; buf_len.div_ceil(std::mem::size_of::<u64>())];
        let byte_cap = aligned.len() * std::mem::size_of::<u64>();
        let mut bytes_returned: u32 = 0;

        // SAFETY: `aligned` is 8-byte aligned and `byte_cap` bytes long.
        let res = unsafe {
            DeviceIoControl(
                handle.0,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                None,
                0,
                Some(aligned.as_mut_ptr().cast::<c_void>()),
                byte_cap as u32,
                Some(&mut bytes_returned),
                None,
            )
        };

        match res {
            Ok(()) => {
                if (bytes_returned as usize) < std::mem::size_of::<u32>() {
                    return false;
                }
                let vde_ptr = aligned.as_ptr().cast::<VOLUME_DISK_EXTENTS>();
                // SAFETY: `bytes_returned >= size_of::<u32>()`, so `NumberOfDiskExtents` was written.
                let count = unsafe { (*vde_ptr).NumberOfDiskExtents } as usize;
                let extents_offset = std::mem::offset_of!(VOLUME_DISK_EXTENTS, Extents);
                let required =
                    extents_offset + count.saturating_mul(std::mem::size_of::<DISK_EXTENT>());
                if (bytes_returned as usize) < required {
                    return false;
                }
                // SAFETY: `bytes_returned >= required` guarantees all `count` extents are initialized.
                let extents = unsafe {
                    let base = (aligned.as_ptr().cast::<u8>())
                        .add(extents_offset)
                        .cast::<DISK_EXTENT>();
                    std::slice::from_raw_parts(base, count)
                };
                return extents.iter().any(|ext| ext.DiskNumber == target_disk);
            }
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => {
                capacity_extents *= 2;
                continue;
            }
            Err(_) => return false,
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_enumeration_does_not_fail_on_host() {
        // Disk u32::MAX does not exist, so enumeration should succeed with empty list.
        let vols = find_volumes_on_disk(u32::MAX).expect("FindFirstVolumeW should succeed");
        assert!(vols.is_empty());
    }
}

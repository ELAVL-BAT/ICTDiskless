//! Physical disk IOCTLs (`bring_disk_online`, `get_disk_number`) and streaming raw disk reader.

use crate::error::WinApiError;
use crate::virtdisk::to_wide_os;
use std::ffi::{c_void, OsStr};
use std::io::{self, Read};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, BOOLEAN, ERROR_ACCESS_DENIED, ERROR_WRITE_PROTECT, GENERIC_READ, GENERIC_WRITE,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    DISK_ATTRIBUTE_OFFLINE, DISK_ATTRIBUTE_READ_ONLY, IOCTL_DISK_SET_DISK_ATTRIBUTES,
    IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_GET_DEVICE_NUMBER, SET_DISK_ATTRIBUTES,
    STORAGE_DEVICE_NUMBER,
};
use windows::Win32::System::IO::DeviceIoControl;

const SECTOR_SIZE: usize = 512;
const DEFAULT_CHUNK_SIZE: usize = 1024 * 1024;

pub(crate) struct OwnedHandle(pub(crate) HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            // SAFETY: `self.0` is an open Win32 handle owned by `OwnedHandle`.
            let _ = unsafe { CloseHandle(self.0) };
            self.0 = HANDLE::default();
        }
    }
}

pub(crate) fn open_device(
    device_path: &str,
    desired_access: u32,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
) -> Result<OwnedHandle, WinApiError> {
    let path_w = to_wide_os(OsStr::new(device_path), "CreateFileW")?;
    // SAFETY: `path_w` is NUL-terminated UTF-16 and no security attributes or template file are passed.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map_err(|e| WinApiError::from_windows_err("CreateFileW", e))?;

    if handle == INVALID_HANDLE_VALUE {
        return Err(WinApiError::InvalidInput {
            call: "CreateFileW",
            message: format!("invalid handle returned for {device_path}"),
        });
    }

    Ok(OwnedHandle(handle))
}

/// Clears `DISK_ATTRIBUTE_OFFLINE` (and `DISK_ATTRIBUTE_READ_ONLY` when writable) on `physical_path`
/// and refreshes the disk properties (`IOCTL_DISK_UPDATE_PROPERTIES`).
pub fn bring_disk_online(physical_path: &str) -> Result<(), WinApiError> {
    let handle = open_device(
        physical_path,
        GENERIC_READ.0 | GENERIC_WRITE.0,
        FILE_ATTRIBUTE_NORMAL,
    )?;

    if let Err(err) =
        set_disk_attributes(handle.0, DISK_ATTRIBUTE_OFFLINE | DISK_ATTRIBUTE_READ_ONLY)
    {
        let should_retry_offline_only = matches!(
            &err,
            WinApiError::Win32 { code, .. }
                if (*code & 0xFFFF) == ERROR_WRITE_PROTECT.0
                    || (*code & 0xFFFF) == ERROR_ACCESS_DENIED.0
        );
        if should_retry_offline_only {
            set_disk_attributes(handle.0, DISK_ATTRIBUTE_OFFLINE)?;
        } else {
            return Err(err);
        }
    }

    let mut bytes_returned: u32 = 0;
    // SAFETY: `handle.0` is an open disk device handle and `IOCTL_DISK_UPDATE_PROPERTIES` takes no buffers.
    unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_DISK_UPDATE_PROPERTIES,
            None,
            0,
            None,
            0,
            Some(&mut bytes_returned),
            None,
        )
    }
    .map_err(|e| {
        WinApiError::from_windows_err("DeviceIoControl(IOCTL_DISK_UPDATE_PROPERTIES)", e)
    })?;

    Ok(())
}

fn set_disk_attributes(handle: HANDLE, clear_mask: u64) -> Result<(), WinApiError> {
    let attrs = SET_DISK_ATTRIBUTES {
        Version: std::mem::size_of::<SET_DISK_ATTRIBUTES>() as u32,
        Persist: BOOLEAN(0),
        Reserved1: [0; 3],
        Attributes: 0,
        AttributesMask: clear_mask,
        Reserved2: [0; 4],
    };

    let mut bytes_returned: u32 = 0;
    // SAFETY: `attrs` is stack-allocated with `Version == size_of::<SET_DISK_ATTRIBUTES>()`.
    unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_SET_DISK_ATTRIBUTES,
            Some((&attrs as *const SET_DISK_ATTRIBUTES).cast::<c_void>()),
            std::mem::size_of::<SET_DISK_ATTRIBUTES>() as u32,
            None,
            0,
            Some(&mut bytes_returned),
            None,
        )
    }
    .map_err(|e| {
        WinApiError::from_windows_err("DeviceIoControl(IOCTL_DISK_SET_DISK_ATTRIBUTES)", e)
    })
}

/// Queries the Win32 storage device number (`N` in `PhysicalDriveN`) for `physical_path`.
pub fn get_disk_number(physical_path: &str) -> Result<u32, WinApiError> {
    let handle = open_device(physical_path, GENERIC_READ.0, FILE_ATTRIBUTE_NORMAL)?;
    let mut sdn = STORAGE_DEVICE_NUMBER::default();
    let mut bytes_returned: u32 = 0;

    // SAFETY: `sdn` is a valid mutable `STORAGE_DEVICE_NUMBER` buffer of its exact byte size.
    unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            None,
            0,
            Some((&mut sdn as *mut STORAGE_DEVICE_NUMBER).cast::<c_void>()),
            std::mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            Some(&mut bytes_returned),
            None,
        )
    }
    .map_err(|e| {
        WinApiError::from_windows_err("DeviceIoControl(IOCTL_STORAGE_GET_DEVICE_NUMBER)", e)
    })?;

    Ok(sdn.DeviceNumber)
}

/// Sequential sector-aligned reader over a raw physical disk (`\\.\PhysicalDriveN`).
///
/// Implements [`std::io::Read`] using an internal 1 MiB sector-aligned scratch buffer so callers
/// can read with arbitrary buffer sizes (e.g. streaming into a SHA-256 hasher).
pub struct RawDiskReader {
    handle: OwnedHandle,
    virtual_size: u64,
    position: u64,
    scratch: Vec<u8>,
    scratch_pos: usize,
    scratch_len: usize,
}

impl RawDiskReader {
    /// Opens `physical_path` for sequential reading up to `virtual_size` bytes.
    pub fn open(physical_path: &str, virtual_size: u64) -> Result<Self, WinApiError> {
        let handle = open_device(
            physical_path,
            GENERIC_READ.0,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_SEQUENTIAL_SCAN,
        )?;
        Ok(Self {
            handle,
            virtual_size,
            position: 0,
            scratch: vec![0u8; DEFAULT_CHUNK_SIZE],
            scratch_pos: 0,
            scratch_len: 0,
        })
    }

    /// Returns the number of unread bytes remaining up to `virtual_size`.
    #[must_use]
    pub fn remaining(&self) -> u64 {
        self.virtual_size.saturating_sub(self.position)
    }
}

impl Read for RawDiskReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.remaining() == 0 {
            return Ok(0);
        }

        if self.scratch_pos < self.scratch_len {
            let avail = self.scratch_len - self.scratch_pos;
            let n = avail.min(buf.len());
            buf[..n].copy_from_slice(&self.scratch[self.scratch_pos..self.scratch_pos + n]);
            self.scratch_pos += n;
            self.position += n as u64;
            return Ok(n);
        }

        let remaining = self.remaining();
        let wanted = (remaining as usize).min(self.scratch.len());
        let aligned_read = wanted.div_ceil(SECTOR_SIZE) * SECTOR_SIZE;
        let read_len = aligned_read.min(self.scratch.len());

        let mut bytes_read: u32 = 0;
        // SAFETY: `self.handle.0` is valid and `self.scratch[..read_len]` is uniquely borrowed.
        unsafe {
            ReadFile(
                self.handle.0,
                Some(&mut self.scratch[..read_len]),
                Some(&mut bytes_read),
                None,
            )
        }
        .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;

        let valid = (bytes_read as usize).min(wanted);
        if valid == 0 {
            return Ok(0);
        }

        let n = valid.min(buf.len());
        buf[..n].copy_from_slice(&self.scratch[..n]);
        self.scratch_pos = n;
        self.scratch_len = valid;
        self.position += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_disk_attributes_size_matches_expected_win32_layout() {
        assert_eq!(std::mem::size_of::<SET_DISK_ATTRIBUTES>(), 40);
    }

    #[test]
    fn invalid_device_path_errors() {
        let err = get_disk_number(r"\\.\ICTD_NONEXISTENT_DRIVE_9999");
        assert!(err.is_err());
    }
}

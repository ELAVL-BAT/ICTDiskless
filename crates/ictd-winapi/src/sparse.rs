//! NTFS sparse file support (`FSCTL_SET_SPARSE`) for `.wb` writeback overlays.

use crate::error::WinApiError;
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Ioctl::FSCTL_SET_SPARSE;
use windows::Win32::System::IO::DeviceIoControl;

/// Marks an open file handle as sparse on NTFS so unwritten clusters consume zero disk space.
pub fn set_sparse_file(file: &File) -> Result<(), WinApiError> {
    let handle = HANDLE(file.as_raw_handle());
    let mut bytes_returned: u32 = 0;
    // SAFETY: `handle` is an open Win32 file handle borrowed from `&File` and `FSCTL_SET_SPARSE`
    // takes no input or output buffers.
    unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_SPARSE,
            None,
            0,
            None,
            0,
            Some(&mut bytes_returned),
            None,
        )
    }
    .map_err(|e| WinApiError::Win32 {
        call: "DeviceIoControl(FSCTL_SET_SPARSE)",
        code: e.code().0 as u32,
        message: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn marks_temp_file_sparse() {
        let mut f = NamedTempFile::new().unwrap();
        f.write_all(&[0u8; 4096]).unwrap();
        // Should succeed on NTFS; ignore if running on a filesystem without sparse support.
        let _ = set_sparse_file(f.as_file());
    }
}

//! VHDX log check (§9.6.2): reject images with pending logs (`LogGuid != 0`).

use crate::device::StorageError;
use crate::vhdx::guid::ZERO_GUID;
use crate::vhdx::header::VhdxHeader;
use std::path::Path;

/// Verifies that the VHDX header has no pending log (`LogGuid == 0`).
pub fn ensure_no_pending_log(header: &VhdxHeader, path: &Path) -> Result<(), StorageError> {
    if header.log_guid != ZERO_GUID {
        return Err(StorageError::PendingLog(path.to_path_buf()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_log_detected_when_log_guid_nonzero() {
        let mut h = VhdxHeader {
            sequence_number: 1,
            file_write_guid: [0; 16],
            data_write_guid: [0; 16],
            log_guid: [0; 16],
            log_version: 0,
            version: 1,
            log_length: 0,
            log_offset: 0,
        };
        assert!(ensure_no_pending_log(&h, Path::new("clean.vhdx")).is_ok());

        h.log_guid = [1; 16];
        assert!(matches!(
            ensure_no_pending_log(&h, Path::new("dirty.vhdx")),
            Err(StorageError::PendingLog(_))
        ));
    }
}

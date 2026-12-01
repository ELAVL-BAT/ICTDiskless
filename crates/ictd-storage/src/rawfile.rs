//! Raw file-backed `BlockDevice` (used for testing raw `.img` files, §9.6.1).

use crate::device::{seek_read_exact, seek_write_all, validate_io, BlockDevice, StorageError};
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

const FILE_SHARE_READ: u32 = 1;
const DEFAULT_LOGICAL_BLOCK_SIZE: u32 = 512;
const DEFAULT_PHYSICAL_BLOCK_SIZE: u32 = 4096;

/// Positional-IO raw file block device.
#[derive(Debug)]
pub struct RawFileDevice {
    file: File,
    size: u64,
    read_only: bool,
    logical_block_size: u32,
    physical_block_size: u32,
}

impl RawFileDevice {
    /// Opens an existing raw disk image with default 512/4096 sector geometry.
    pub fn open(path: &Path, read_only: bool) -> Result<Self, StorageError> {
        Self::open_with_block_sizes(
            path,
            read_only,
            DEFAULT_LOGICAL_BLOCK_SIZE,
            DEFAULT_PHYSICAL_BLOCK_SIZE,
        )
    }

    /// Opens an existing raw disk image with explicit logical/physical sector sizes.
    pub fn open_with_block_sizes(
        path: &Path,
        read_only: bool,
        logical_block_size: u32,
        physical_block_size: u32,
    ) -> Result<Self, StorageError> {
        if logical_block_size == 0 || physical_block_size == 0 {
            return Err(StorageError::Unsupported(
                "block sizes must be non-zero".into(),
            ));
        }

        let mut opts = OpenOptions::new();
        opts.read(true);
        if read_only {
            opts.share_mode(FILE_SHARE_READ);
        } else {
            opts.write(true);
        }
        let file = opts.open(path)?;
        let size = file.metadata()?.len();

        Ok(Self {
            file,
            size,
            read_only,
            logical_block_size,
            physical_block_size,
        })
    }
}

impl BlockDevice for RawFileDevice {
    fn logical_block_size(&self) -> u32 {
        self.logical_block_size
    }

    fn physical_block_size(&self) -> u32 {
        self.physical_block_size
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), StorageError> {
        validate_io(offset, buf.len(), self.size, self.logical_block_size)?;
        seek_read_exact(&self.file, offset, buf)?;
        Ok(())
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), StorageError> {
        if self.read_only {
            return Err(StorageError::ReadOnly);
        }
        validate_io(offset, buf.len(), self.size, self.logical_block_size)?;
        seek_write_all(&self.file, offset, buf)?;
        Ok(())
    }

    fn flush(&self) -> Result<(), StorageError> {
        if self.read_only {
            return Ok(());
        }
        self.file.sync_all()?;
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        self.read_only
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn raw_file_read_write_and_read_only() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("disk.img");
        File::create(&path).unwrap().set_len(8192).unwrap();

        let rw = RawFileDevice::open(&path, false).unwrap();
        assert!(!rw.is_read_only());
        assert_eq!(rw.size(), 8192);

        let pattern = vec![0x5Au8; 1024];
        rw.write_at(1024, &pattern).unwrap();
        rw.flush().unwrap();

        let mut read_back = vec![0u8; 1024];
        rw.read_at(1024, &mut read_back).unwrap();
        assert_eq!(read_back, pattern);
        drop(rw);

        let ro = RawFileDevice::open(&path, true).unwrap();
        assert!(ro.is_read_only());
        let mut ro_buf = vec![0u8; 1024];
        ro.read_at(1024, &mut ro_buf).unwrap();
        assert_eq!(ro_buf, pattern);
        assert!(matches!(
            ro.write_at(0, &[0u8; 512]),
            Err(StorageError::ReadOnly)
        ));
    }
}

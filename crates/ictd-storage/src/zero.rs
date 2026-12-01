//! Zero-filled read-only virtual block device (used as lower layer for install mode, §9.6.1).

use crate::device::{validate_io, BlockDevice, StorageError};

/// Read-only block device whose reads always return zeros.
#[derive(Debug, Clone)]
pub struct ZeroDevice {
    size: u64,
    logical_block_size: u32,
    physical_block_size: u32,
}

impl ZeroDevice {
    /// Creates a new `ZeroDevice` with the given byte size and sector geometry.
    #[must_use]
    pub fn new(size: u64, logical_block_size: u32, physical_block_size: u32) -> Self {
        Self {
            size,
            logical_block_size,
            physical_block_size,
        }
    }
}

impl BlockDevice for ZeroDevice {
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
        buf.fill(0);
        Ok(())
    }

    fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<(), StorageError> {
        Err(StorageError::ReadOnly)
    }

    fn flush(&self) -> Result<(), StorageError> {
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_device_reads_zeros_and_rejects_writes() {
        let dev = ZeroDevice::new(8192, 512, 4096);
        assert!(dev.is_read_only());
        assert_eq!(dev.logical_block_size(), 512);
        assert_eq!(dev.physical_block_size(), 4096);
        assert_eq!(dev.size(), 8192);

        let mut buf = vec![0xAAu8; 1024];
        dev.read_at(512, &mut buf).unwrap();
        assert!(buf.iter().all(|&b| b == 0));

        assert!(matches!(
            dev.write_at(0, &[0u8; 512]),
            Err(StorageError::ReadOnly)
        ));
        dev.flush().unwrap();
    }
}

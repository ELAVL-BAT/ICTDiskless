//! SBC-3 §5.15 / §5.16 READ CAPACITY (10/16) handlers.

use ictd_storage::BlockDevice;

/// Builds the 8-byte READ CAPACITY (10) response (`0x25`).
#[must_use]
pub fn handle_read_capacity_10(device: &dyn BlockDevice) -> Vec<u8> {
    let logical = device.logical_block_size().max(512);
    let total_blocks = device.size() / u64::from(logical);
    let last_lba = total_blocks.saturating_sub(1);
    let returned_lba = if last_lba > u64::from(u32::MAX) {
        u32::MAX
    } else {
        last_lba as u32
    };

    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&returned_lba.to_be_bytes());
    out.extend_from_slice(&logical.to_be_bytes());
    out
}

/// Builds the 32-byte READ CAPACITY (16) response (`0x9E/0x10`), truncated to `alloc_len`.
#[must_use]
pub fn handle_read_capacity_16(device: &dyn BlockDevice, alloc_len: u32) -> Vec<u8> {
    let logical = device.logical_block_size().max(512);
    let physical = device.physical_block_size().max(logical);
    let total_blocks = device.size() / u64::from(logical);
    let last_lba = total_blocks.saturating_sub(1);
    let ratio = (physical / logical).max(1);
    let exponent = ratio.trailing_zeros().min(15) as u8;

    let mut out = vec![0u8; 32];
    out[0..8].copy_from_slice(&last_lba.to_be_bytes());
    out[8..12].copy_from_slice(&logical.to_be_bytes());
    out[12] = 0; // PROT_EN = 0
    out[13] = exponent & 0x0F; // LOGICAL BLOCKS PER PHYSICAL BLOCK EXPONENT
    out[14] = 0; // LBPME = 0
    out.truncate(alloc_len as usize);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ictd_storage::StorageError;

    struct DummyDev {
        size: u64,
        logical: u32,
        physical: u32,
    }
    impl BlockDevice for DummyDev {
        fn logical_block_size(&self) -> u32 {
            self.logical
        }
        fn physical_block_size(&self) -> u32 {
            self.physical
        }
        fn size(&self) -> u64 {
            self.size
        }
        fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<(), StorageError> {
            Ok(())
        }
        fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<(), StorageError> {
            Ok(())
        }
        fn flush(&self) -> Result<(), StorageError> {
            Ok(())
        }
        fn is_read_only(&self) -> bool {
            false
        }
    }

    #[test]
    fn capacity_10_and_16_values() {
        let dev = DummyDev {
            size: 1024 * 512,
            logical: 512,
            physical: 4096,
        };
        let c10 = handle_read_capacity_10(&dev);
        assert_eq!(u32::from_be_bytes([c10[0], c10[1], c10[2], c10[3]]), 1023);
        assert_eq!(u32::from_be_bytes([c10[4], c10[5], c10[6], c10[7]]), 512);

        let c16 = handle_read_capacity_16(&dev, 32);
        assert_eq!(u64::from_be_bytes(c16[0..8].try_into().unwrap()), 1023);
        assert_eq!(u32::from_be_bytes(c16[8..12].try_into().unwrap()), 512);
        assert_eq!(c16[13], 3); // 2^3 * 512 = 4096
    }

    #[test]
    fn capacity_10_saturates_over_2tb() {
        let dev = DummyDev {
            size: 3u64 * 1024 * 1024 * 1024 * 1024,
            logical: 512,
            physical: 4096,
        };
        let c10 = handle_read_capacity_10(&dev);
        assert_eq!(
            u32::from_be_bytes([c10[0], c10[1], c10[2], c10[3]]),
            u32::MAX
        );
    }
}

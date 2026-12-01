//! MS-VHDX Block Allocation Table (BAT) index math and entry decoding (§2.2.5, §2.5).

pub const PAYLOAD_BLOCK_NOT_PRESENT: u8 = 0;
pub const PAYLOAD_BLOCK_UNDEFINED: u8 = 1;
pub const PAYLOAD_BLOCK_ZERO: u8 = 2;
pub const PAYLOAD_BLOCK_UNMAPPED: u8 = 3;
pub const PAYLOAD_BLOCK_FULLY_PRESENT: u8 = 6;
pub const PAYLOAD_BLOCK_PARTIALLY_PRESENT: u8 = 7;

pub const SB_BLOCK_NOT_PRESENT: u8 = 0;
pub const SB_BLOCK_PRESENT: u8 = 6;

pub const ONE_MIB: u64 = 1024 * 1024;

/// Decoded 64-bit VHDX BAT entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatEntry {
    pub state: u8,
    pub file_offset_mb: u64,
}

impl BatEntry {
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self {
            state: (raw & 0x07) as u8,
            file_offset_mb: raw >> 20,
        }
    }

    #[must_use]
    pub const fn to_raw(self) -> u64 {
        (self.file_offset_mb << 20) | ((self.state & 0x07) as u64)
    }

    #[must_use]
    pub const fn file_offset_bytes(self) -> u64 {
        self.file_offset_mb * ONE_MIB
    }
}

/// Number of payload blocks covered by one 1 MiB sector bitmap block.
#[must_use]
pub const fn chunk_ratio(logical_sector_size: u32, block_size: u32) -> u64 {
    ((1u64 << 23) * (logical_sector_size as u64)) / (block_size as u64)
}

/// Total number of payload data blocks for `virtual_disk_size`.
#[must_use]
pub const fn data_blocks(virtual_disk_size: u64, block_size: u32) -> u64 {
    virtual_disk_size.div_ceil(block_size as u64)
}

/// BAT index for payload block `block_index`.
#[must_use]
pub const fn payload_bat_index(block_index: u64, chunk_ratio: u64) -> u64 {
    block_index + (block_index / chunk_ratio)
}

/// BAT index for the sector bitmap block of `chunk_index` (differencing disks).
#[must_use]
pub const fn bitmap_bat_index(chunk_index: u64, chunk_ratio: u64) -> u64 {
    chunk_index * (chunk_ratio + 1) + chunk_ratio
}

/// Minimum number of 64-bit entries required in the BAT region per MS-VHDX §2.2.5.
#[must_use]
pub const fn min_bat_entries(data_blocks: u64, chunk_ratio: u64, has_parent: bool) -> u64 {
    if data_blocks == 0 {
        return 0;
    }
    if has_parent {
        data_blocks.div_ceil(chunk_ratio) * (chunk_ratio + 1)
    } else {
        data_blocks + (data_blocks - 1) / chunk_ratio
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bat_math_matches_ms_vhdx_spec() {
        // 512B logical sector, 32 MiB block => chunk_ratio = 128
        let cr32 = chunk_ratio(512, 32 * 1024 * 1024);
        assert_eq!(cr32, 128);
        assert_eq!(payload_bat_index(0, cr32), 0);
        assert_eq!(payload_bat_index(127, cr32), 127);
        assert_eq!(bitmap_bat_index(0, cr32), 128);
        assert_eq!(payload_bat_index(128, cr32), 129);
        assert_eq!(bitmap_bat_index(1, cr32), 257);

        // 512B logical sector, 2 MiB block => chunk_ratio = 2048
        let cr2 = chunk_ratio(512, 2 * 1024 * 1024);
        assert_eq!(cr2, 2048);
        assert_eq!(payload_bat_index(2047, cr2), 2047);
        assert_eq!(bitmap_bat_index(0, cr2), 2048);
        assert_eq!(payload_bat_index(2048, cr2), 2049);

        // Data blocks & min_bat_entries
        assert_eq!(data_blocks(0, 32 * 1024 * 1024), 0);
        assert_eq!(data_blocks(128 * 32 * 1024 * 1024, 32 * 1024 * 1024), 128);
        assert_eq!(
            data_blocks(128 * 32 * 1024 * 1024 + 512, 32 * 1024 * 1024),
            129
        );
        assert_eq!(min_bat_entries(128, 128, false), 128);
        assert_eq!(min_bat_entries(129, 128, false), 130);
        assert_eq!(min_bat_entries(128, 128, true), 129);
        assert_eq!(min_bat_entries(129, 128, true), 258);
    }

    #[test]
    fn bat_entry_bit_packing() {
        let e = BatEntry {
            state: PAYLOAD_BLOCK_PARTIALLY_PRESENT,
            file_offset_mb: 42,
        };
        let raw = e.to_raw();
        assert_eq!(raw & 0x07, 7);
        assert_eq!(raw >> 20, 42);
        let decoded = BatEntry::from_raw(raw);
        assert_eq!(decoded, e);
        assert_eq!(decoded.file_offset_bytes(), 42 * ONE_MIB);
    }
}

//! MS-VHDX Region Table 1 & 2 parsing and encoding (§2.2.3).

use crate::device::StorageError;
use crate::vhdx::guid::{format_guid_le, REGION_BAT, REGION_METADATA};
use std::collections::HashSet;

pub const VHDX_REGION_SIGNATURE: &[u8; 4] = b"regi";
pub const REGION_TABLE1_OFFSET: u64 = 192 * 1024;
pub const REGION_TABLE2_OFFSET: u64 = 256 * 1024;
pub const REGION_TABLE_SIZE: usize = 64 * 1024;
pub const MAX_REGION_ENTRIES: usize = 2047;
const ONE_MIB: u64 = 1024 * 1024;

/// A single entry in the VHDX Region Table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionEntry {
    pub guid: [u8; 16],
    pub file_offset: u64,
    pub length: u32,
    pub required: u32,
}

/// Located BAT and Metadata regions from a validated VHDX Region Table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VhdxRegions {
    pub bat: RegionEntry,
    pub metadata: RegionEntry,
    pub entries: Vec<RegionEntry>,
}

/// Computes CRC32C over a 64 KiB Region Table with bytes `4..8` zeroed.
#[must_use]
pub fn compute_region_checksum(buf: &[u8; REGION_TABLE_SIZE]) -> u32 {
    let mut copy = *buf;
    copy[4..8].fill(0);
    crc32c::crc32c(&copy)
}

/// Parses and validates a single 64 KiB Region Table.
pub fn parse_region_table(buf: &[u8]) -> Result<VhdxRegions, StorageError> {
    let arr: &[u8; REGION_TABLE_SIZE] = buf.try_into().map_err(|_| {
        StorageError::InvalidVhdx(format!(
            "region table length {} != {REGION_TABLE_SIZE}",
            buf.len()
        ))
    })?;

    if &arr[0..4] != VHDX_REGION_SIGNATURE {
        return Err(StorageError::InvalidVhdx(
            "missing 'regi' signature in region table".into(),
        ));
    }

    let expected_crc = u32::from_le_bytes([arr[4], arr[5], arr[6], arr[7]]);
    let actual_crc = compute_region_checksum(arr);
    if actual_crc != expected_crc {
        return Err(StorageError::InvalidVhdx(format!(
            "region table CRC32C mismatch: expected {expected_crc:#010x}, got {actual_crc:#010x}"
        )));
    }

    let entry_count = u32::from_le_bytes([arr[8], arr[9], arr[10], arr[11]]) as usize;
    if entry_count > MAX_REGION_ENTRIES {
        return Err(StorageError::InvalidVhdx(format!(
            "region table entry count {entry_count} exceeds maximum {MAX_REGION_ENTRIES}"
        )));
    }

    let mut seen_guids = HashSet::with_capacity(entry_count);
    let mut entries = Vec::with_capacity(entry_count);
    let mut bat: Option<RegionEntry> = None;
    let mut metadata: Option<RegionEntry> = None;

    for i in 0..entry_count {
        let off = 16 + i * 32;
        let mut guid = [0u8; 16];
        guid.copy_from_slice(&arr[off..off + 16]);
        let file_offset = u64::from_le_bytes(arr[off + 16..off + 24].try_into().unwrap_or([0; 8]));
        let length =
            u32::from_le_bytes([arr[off + 24], arr[off + 25], arr[off + 26], arr[off + 27]]);
        let required =
            u32::from_le_bytes([arr[off + 28], arr[off + 29], arr[off + 30], arr[off + 31]]);

        if !seen_guids.insert(guid) {
            return Err(StorageError::InvalidVhdx(format!(
                "duplicate region GUID {}",
                format_guid_le(guid)
            )));
        }

        if file_offset < ONE_MIB
            || !file_offset.is_multiple_of(ONE_MIB)
            || !u64::from(length).is_multiple_of(ONE_MIB)
        {
            return Err(StorageError::InvalidVhdx(format!(
                "region {} has unaligned offset/length ({file_offset:#x}, {length:#x})",
                format_guid_le(guid)
            )));
        }

        let entry = RegionEntry {
            guid,
            file_offset,
            length,
            required,
        };

        if guid == REGION_BAT {
            bat = Some(entry.clone());
        } else if guid == REGION_METADATA {
            metadata = Some(entry.clone());
        } else if (required & 1) != 0 || required != 0 {
            return Err(StorageError::Unsupported(format!(
                "unknown required VHDX region {}",
                format_guid_le(guid)
            )));
        }

        entries.push(entry);
    }

    let bat =
        bat.ok_or_else(|| StorageError::InvalidVhdx("missing BAT region in region table".into()))?;
    let metadata = metadata.ok_or_else(|| {
        StorageError::InvalidVhdx("missing Metadata region in region table".into())
    })?;

    Ok(VhdxRegions {
        bat,
        metadata,
        entries,
    })
}

/// Parses Region Table 1, falling back to Region Table 2 if Table 1 has signature/CRC corruption.
/// Note: unknown required regions are never masked by fallback if Table 1 itself is checksum-valid.
pub fn select_region_table(rt1: &[u8], rt2: &[u8]) -> Result<VhdxRegions, StorageError> {
    match parse_region_table(rt1) {
        Ok(r) => Ok(r),
        Err(StorageError::Unsupported(msg)) => Err(StorageError::Unsupported(msg)),
        Err(e1) => match parse_region_table(rt2) {
            Ok(r) => Ok(r),
            Err(StorageError::Unsupported(msg)) => Err(StorageError::Unsupported(msg)),
            Err(e2) => Err(StorageError::InvalidVhdx(format!(
                "both VHDX region tables invalid: rt1=({e1}), rt2=({e2})"
            ))),
        },
    }
}

/// Encodes region entries into a 64 KiB Region Table with valid CRC32C checksum.
#[must_use]
pub fn encode_region_table(entries: &[RegionEntry]) -> Vec<u8> {
    let mut buf = [0u8; REGION_TABLE_SIZE];
    buf[0..4].copy_from_slice(VHDX_REGION_SIGNATURE);
    let count = entries.len().min(MAX_REGION_ENTRIES);
    buf[8..12].copy_from_slice(&(count as u32).to_le_bytes());

    for (i, entry) in entries.iter().take(count).enumerate() {
        let off = 16 + i * 32;
        buf[off..off + 16].copy_from_slice(&entry.guid);
        buf[off + 16..off + 24].copy_from_slice(&entry.file_offset.to_le_bytes());
        buf[off + 24..off + 28].copy_from_slice(&entry.length.to_le_bytes());
        buf[off + 28..off + 32].copy_from_slice(&entry.required.to_le_bytes());
    }

    let crc = compute_region_checksum(&buf);
    buf[4..8].copy_from_slice(&crc.to_le_bytes());
    buf.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_table_roundtrip_and_fallback() {
        let entries = vec![
            RegionEntry {
                guid: REGION_METADATA,
                file_offset: 2 * ONE_MIB,
                length: ONE_MIB as u32,
                required: 1,
            },
            RegionEntry {
                guid: REGION_BAT,
                file_offset: 3 * ONE_MIB,
                length: ONE_MIB as u32,
                required: 1,
            },
        ];
        let rt1 = encode_region_table(&entries);
        let rt2 = rt1.clone();
        let parsed = select_region_table(&rt1, &rt2).unwrap();
        assert_eq!(parsed.bat.file_offset, 3 * ONE_MIB);
        assert_eq!(parsed.metadata.file_offset, 2 * ONE_MIB);

        // Corrupt rt1 -> fallback to rt2
        let mut bad_rt1 = rt1;
        bad_rt1[20] ^= 0xFF;
        let parsed = select_region_table(&bad_rt1, &rt2).unwrap();
        assert_eq!(parsed.bat.file_offset, 3 * ONE_MIB);
    }

    #[test]
    fn rejects_unknown_required_region() {
        let entries = vec![
            RegionEntry {
                guid: REGION_METADATA,
                file_offset: 2 * ONE_MIB,
                length: ONE_MIB as u32,
                required: 1,
            },
            RegionEntry {
                guid: REGION_BAT,
                file_offset: 3 * ONE_MIB,
                length: ONE_MIB as u32,
                required: 1,
            },
            RegionEntry {
                guid: [0x99u8; 16],
                file_offset: 4 * ONE_MIB,
                length: ONE_MIB as u32,
                required: 1,
            },
        ];
        let rt = encode_region_table(&entries);
        assert!(matches!(
            parse_region_table(&rt),
            Err(StorageError::Unsupported(_))
        ));
    }
}

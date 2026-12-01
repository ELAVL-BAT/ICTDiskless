//! MS-VHDX File Type Identifier and Header 1 / Header 2 parsing and encoding (§2.2.1–§2.2.2).

use crate::device::StorageError;

pub const VHDX_FILE_ID_SIGNATURE: &[u8; 8] = b"vhdxfile";
pub const VHDX_HEADER_SIGNATURE: &[u8; 4] = b"head";

pub const HEADER1_OFFSET: u64 = 64 * 1024;
pub const HEADER2_OFFSET: u64 = 128 * 1024;
pub const HEADER_SIZE: usize = 4096;
pub const FILE_ID_SIZE: usize = 64 * 1024;

/// Parsed MS-VHDX header (4 KiB structure at 64 KiB and 128 KiB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VhdxHeader {
    pub sequence_number: u64,
    pub file_write_guid: [u8; 16],
    pub data_write_guid: [u8; 16],
    pub log_guid: [u8; 16],
    pub log_version: u16,
    pub version: u16,
    pub log_length: u32,
    pub log_offset: u64,
}

/// Parses and validates the File Type Identifier at offset 0 (at least 520 bytes).
/// Returns the creator string.
pub fn parse_file_identifier(buf: &[u8]) -> Result<String, StorageError> {
    if buf.len() < 8 {
        return Err(StorageError::InvalidVhdx(
            "file too small for VHDX file identifier".into(),
        ));
    }
    if &buf[0..8] != VHDX_FILE_ID_SIGNATURE {
        return Err(StorageError::InvalidVhdx(
            "missing 'vhdxfile' signature".into(),
        ));
    }
    let creator_end = buf.len().min(520);
    let creator_bytes = &buf[8..creator_end];
    let mut code_units = Vec::with_capacity(creator_bytes.len() / 2);
    for &pair in creator_bytes.as_chunks::<2>().0 {
        let cu = u16::from_le_bytes(pair);
        if cu == 0 {
            break;
        }
        code_units.push(cu);
    }
    Ok(String::from_utf16_lossy(&code_units))
}

/// Encodes a 64 KiB VHDX File Type Identifier block.
#[must_use]
pub fn encode_file_identifier(creator: &str) -> Vec<u8> {
    let mut buf = vec![0u8; FILE_ID_SIZE];
    buf[0..8].copy_from_slice(VHDX_FILE_ID_SIGNATURE);
    let mut pos = 8;
    for cu in creator.encode_utf16() {
        if pos + 2 > 520 {
            break;
        }
        buf[pos..pos + 2].copy_from_slice(&cu.to_le_bytes());
        pos += 2;
    }
    buf
}

/// Computes the CRC32C checksum over a 4096-byte VHDX header with bytes `4..8` zeroed.
#[must_use]
pub fn compute_header_checksum(buf: &[u8; HEADER_SIZE]) -> u32 {
    let mut copy = *buf;
    copy[4..8].fill(0);
    crc32c::crc32c(&copy)
}

/// Parses and validates a single 4096-byte VHDX header.
pub fn parse_header(buf: &[u8]) -> Result<VhdxHeader, StorageError> {
    let arr: &[u8; HEADER_SIZE] = buf.try_into().map_err(|_| {
        StorageError::InvalidVhdx(format!("header length {} != {HEADER_SIZE}", buf.len()))
    })?;

    if &arr[0..4] != VHDX_HEADER_SIGNATURE {
        return Err(StorageError::InvalidVhdx(
            "missing 'head' signature in header".into(),
        ));
    }

    let expected_crc = u32::from_le_bytes([arr[4], arr[5], arr[6], arr[7]]);
    let actual_crc = compute_header_checksum(arr);
    if actual_crc != expected_crc {
        return Err(StorageError::InvalidVhdx(format!(
            "header CRC32C mismatch: expected {expected_crc:#010x}, got {actual_crc:#010x}"
        )));
    }

    let sequence_number = u64::from_le_bytes(arr[8..16].try_into().unwrap_or([0; 8]));
    let mut file_write_guid = [0u8; 16];
    file_write_guid.copy_from_slice(&arr[16..32]);
    let mut data_write_guid = [0u8; 16];
    data_write_guid.copy_from_slice(&arr[32..48]);
    let mut log_guid = [0u8; 16];
    log_guid.copy_from_slice(&arr[48..64]);

    let log_version = u16::from_le_bytes([arr[64], arr[65]]);
    let version = u16::from_le_bytes([arr[66], arr[67]]);
    let log_length = u32::from_le_bytes([arr[68], arr[69], arr[70], arr[71]]);
    let log_offset = u64::from_le_bytes(arr[72..80].try_into().unwrap_or([0; 8]));

    if version != 1 {
        return Err(StorageError::InvalidVhdx(format!(
            "unsupported VHDX header version {version} (expected 1)"
        )));
    }

    if log_guid != [0u8; 16] && log_version != 0 {
        return Err(StorageError::Unsupported(format!(
            "unsupported VHDX log version {log_version}"
        )));
    }

    Ok(VhdxHeader {
        sequence_number,
        file_write_guid,
        data_write_guid,
        log_guid,
        log_version,
        version,
        log_length,
        log_offset,
    })
}

/// Validates both headers and returns the valid header with the highest `sequence_number`.
pub fn select_current_header(h1: &[u8], h2: &[u8]) -> Result<VhdxHeader, StorageError> {
    match (parse_header(h1), parse_header(h2)) {
        (Ok(a), Ok(b)) => {
            if b.sequence_number >= a.sequence_number {
                Ok(b)
            } else {
                Ok(a)
            }
        }
        (Ok(a), Err(_)) => Ok(a),
        (Err(_), Ok(b)) => Ok(b),
        (Err(e1), Err(e2)) => Err(StorageError::InvalidVhdx(format!(
            "both VHDX headers invalid: header1=({e1}), header2=({e2})"
        ))),
    }
}

/// Encodes a `VhdxHeader` into a 4096-byte buffer with valid CRC32C checksum.
#[must_use]
pub fn encode_header(h: &VhdxHeader) -> [u8; HEADER_SIZE] {
    let mut buf = [0u8; HEADER_SIZE];
    buf[0..4].copy_from_slice(VHDX_HEADER_SIGNATURE);
    buf[8..16].copy_from_slice(&h.sequence_number.to_le_bytes());
    buf[16..32].copy_from_slice(&h.file_write_guid);
    buf[32..48].copy_from_slice(&h.data_write_guid);
    buf[48..64].copy_from_slice(&h.log_guid);
    buf[64..66].copy_from_slice(&h.log_version.to_le_bytes());
    buf[66..68].copy_from_slice(&h.version.to_le_bytes());
    buf[68..72].copy_from_slice(&h.log_length.to_le_bytes());
    buf[72..80].copy_from_slice(&h.log_offset.to_le_bytes());

    let crc = compute_header_checksum(&buf);
    buf[4..8].copy_from_slice(&crc.to_le_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_header(seq: u64) -> VhdxHeader {
        VhdxHeader {
            sequence_number: seq,
            file_write_guid: [1u8; 16],
            data_write_guid: [2u8; 16],
            log_guid: [0u8; 16],
            log_version: 0,
            version: 1,
            log_length: 1024 * 1024,
            log_offset: 1024 * 1024,
        }
    }

    #[test]
    fn dual_header_selects_highest_seq_and_falls_back_on_corrupt() {
        let h1 = encode_header(&sample_header(10));
        let h2 = encode_header(&sample_header(15));
        let selected = select_current_header(&h1, &h2).unwrap();
        assert_eq!(selected.sequence_number, 15);

        // Corrupt h2 checksum -> falls back to h1
        let mut bad_h2 = h2;
        bad_h2[10] ^= 0xFF;
        let selected = select_current_header(&h1, &bad_h2).unwrap();
        assert_eq!(selected.sequence_number, 10);

        // Corrupt h1 signature -> falls back to h2
        let mut bad_h1 = h1;
        bad_h1[0] = b'X';
        let selected = select_current_header(&bad_h1, &h2).unwrap();
        assert_eq!(selected.sequence_number, 15);

        // Both corrupt -> error
        assert!(select_current_header(&bad_h1, &bad_h2).is_err());
    }

    #[test]
    fn rejects_non_v1_header() {
        let mut h = sample_header(1);
        h.version = 2;
        let raw = encode_header(&h);
        assert!(parse_header(&raw).is_err());
    }

    #[test]
    fn file_identifier_roundtrip() {
        let raw = encode_file_identifier("ICTDiskless Test");
        assert_eq!(parse_file_identifier(&raw).unwrap(), "ICTDiskless Test");
    }
}

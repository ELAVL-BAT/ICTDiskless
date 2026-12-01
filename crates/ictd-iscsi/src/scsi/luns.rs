//! SPC-4 §6.33 REPORT LUNS (`0xA0`) handler.

/// Builds the REPORT LUNS response containing a single LUN 0, truncated to `alloc_len`.
#[must_use]
pub fn handle_report_luns(alloc_len: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    // LUN LIST LENGTH = 8 bytes (1 LUN * 8 bytes)
    out.extend_from_slice(&8u32.to_be_bytes());
    // Reserved
    out.extend_from_slice(&0u32.to_be_bytes());
    // LUN 0 (SAM-5 8-byte representation)
    out.extend_from_slice(&0u64.to_be_bytes());
    out.truncate(alloc_len as usize);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_luns_single_lun0() {
        let data = handle_report_luns(16);
        assert_eq!(data.len(), 16);
        assert_eq!(u32::from_be_bytes([data[0], data[1], data[2], data[3]]), 8);
        assert_eq!(&data[8..16], &[0u8; 8]);
    }
}

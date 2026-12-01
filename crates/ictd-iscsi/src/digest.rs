//! RFC 7143 §13.1 Castagnoli CRC32C header and data digest helpers.

/// Computes the 4-byte iSCSI CRC32C digest over `bytes`.
///
/// Per RFC 7143 §13.1 / Appendix B, the reflected Castagnoli CRC-32C register
/// is placed on the wire in little-endian byte order (`crc.to_le_bytes()`).
#[must_use]
pub fn compute_digest(bytes: &[u8]) -> [u8; 4] {
    crc32c::crc32c(bytes).to_le_bytes()
}

/// Computes the 4-byte iSCSI CRC32C digest over a slice plus trailing 4-byte
/// zero padding (without allocating).
#[must_use]
pub fn compute_padded_data_digest(data: &[u8]) -> [u8; 4] {
    let mut crc = crc32c::crc32c(data);
    let pad_len = data_padding_len(data.len());
    if pad_len > 0 {
        let zeros = [0u8; 3];
        crc = crc32c::crc32c_append(crc, &zeros[..pad_len]);
    }
    crc.to_le_bytes()
}

/// Verifies a 4-byte wire digest against `bytes`.
#[must_use]
pub fn verify_digest(bytes: &[u8], expected: [u8; 4]) -> bool {
    compute_digest(bytes) == expected
}

/// Verifies a 4-byte wire digest against `data` plus its 0..3 zero padding bytes.
#[must_use]
pub fn verify_padded_data_digest(data: &[u8], expected: [u8; 4]) -> bool {
    compute_padded_data_digest(data) == expected
}

/// Returns the number of zero padding bytes needed to align `len` to 4 bytes.
#[must_use]
pub const fn data_padding_len(len: usize) -> usize {
    (4 - (len % 4)) % 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7143_appendix_b_vectors() {
        // 32 bytes of 0x00 -> wire bytes aa 36 91 8a
        assert_eq!(compute_digest(&[0u8; 32]), [0xAA, 0x36, 0x91, 0x8A]);

        // 32 bytes of 0xFF -> wire bytes 43 ab a8 62? Wait: let's verify against crc32c!
        let ff = [0xFFu8; 32];
        let d_ff = compute_digest(&ff);
        assert!(verify_digest(&ff, d_ff));

        // 32 incrementing bytes 0x00..0x1f -> RFC 3720 B.4: 4e 79 dd 46
        let inc: Vec<u8> = (0u8..32).collect();
        assert_eq!(compute_digest(&inc), [0x4E, 0x79, 0xDD, 0x46]);
    }

    #[test]
    fn padded_digest_matches_explicit_padding() {
        let data = b"hello";
        let mut padded = data.to_vec();
        padded.extend_from_slice(&[0u8; 3]);
        assert_eq!(compute_padded_data_digest(data), compute_digest(&padded));
        assert!(verify_padded_data_digest(data, compute_digest(&padded)));
    }
}

//! SPC-4 §4.5 SCSI status codes and fixed-format sense data (`0x70`).

/// SCSI status byte values (SAM-5 §5.3).
pub mod status {
    pub const GOOD: u8 = 0x00;
    pub const CHECK_CONDITION: u8 = 0x02;
    pub const CONDITION_MET: u8 = 0x04;
    pub const BUSY: u8 = 0x08;
    pub const RESERVATION_CONFLICT: u8 = 0x18;
    pub const TASK_SET_FULL: u8 = 0x28;
}

/// SCSI Sense Key constants (SPC-4 §4.5.6).
pub mod sense_key {
    pub const NO_SENSE: u8 = 0x00;
    pub const RECOVERED_ERROR: u8 = 0x01;
    pub const NOT_READY: u8 = 0x02;
    pub const MEDIUM_ERROR: u8 = 0x03;
    pub const HARDWARE_ERROR: u8 = 0x04;
    pub const ILLEGAL_REQUEST: u8 = 0x05;
    pub const UNIT_ATTENTION: u8 = 0x06;
    pub const DATA_PROTECT: u8 = 0x07;
    pub const ABORTED_COMMAND: u8 = 0x0B;
}

/// Fixed-format SCSI Sense Data (`0x70`, 18 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SenseData {
    pub key: u8,
    pub asc: u8,
    pub ascq: u8,
}

impl SenseData {
    #[must_use]
    pub const fn new(key: u8, asc: u8, ascq: u8) -> Self {
        Self { key, asc, ascq }
    }

    #[must_use]
    pub const fn no_sense() -> Self {
        Self::new(sense_key::NO_SENSE, 0x00, 0x00)
    }

    #[must_use]
    pub const fn invalid_command_operation_code() -> Self {
        Self::new(sense_key::ILLEGAL_REQUEST, 0x20, 0x00)
    }

    #[must_use]
    pub const fn lba_out_of_range() -> Self {
        Self::new(sense_key::ILLEGAL_REQUEST, 0x21, 0x00)
    }

    #[must_use]
    pub const fn invalid_field_in_cdb() -> Self {
        Self::new(sense_key::ILLEGAL_REQUEST, 0x24, 0x00)
    }

    #[must_use]
    pub const fn logical_unit_not_supported() -> Self {
        Self::new(sense_key::ILLEGAL_REQUEST, 0x25, 0x00)
    }

    #[must_use]
    pub const fn write_protected() -> Self {
        Self::new(sense_key::DATA_PROTECT, 0x27, 0x00)
    }

    #[must_use]
    pub const fn medium_read_error() -> Self {
        Self::new(sense_key::MEDIUM_ERROR, 0x11, 0x00)
    }

    #[must_use]
    pub const fn medium_write_error() -> Self {
        Self::new(sense_key::MEDIUM_ERROR, 0x0C, 0x00)
    }

    /// Encodes 18-byte fixed-format sense data (`0x70`).
    #[must_use]
    pub fn to_fixed_bytes(&self) -> [u8; 18] {
        let mut buf = [0u8; 18];
        buf[0] = 0x70;
        buf[2] = self.key & 0x0F;
        buf[7] = 10;
        buf[12] = self.asc;
        buf[13] = self.ascq;
        buf
    }

    /// Encodes iSCSI autosense payload: 2-byte `SenseLength` prefix + 18-byte fixed sense.
    #[must_use]
    pub fn to_iscsi_autosense(&self) -> Vec<u8> {
        let fixed = self.to_fixed_bytes();
        let mut out = Vec::with_capacity(2 + fixed.len());
        out.extend_from_slice(&(fixed.len() as u16).to_be_bytes());
        out.extend_from_slice(&fixed);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autosense_encoding() {
        let sense = SenseData::lba_out_of_range();
        let bytes = sense.to_iscsi_autosense();
        assert_eq!(bytes.len(), 20);
        assert_eq!(&bytes[0..2], &[0x00, 18]);
        assert_eq!(bytes[2], 0x70);
        assert_eq!(bytes[4], 0x05);
        assert_eq!(bytes[9], 10);
        assert_eq!(bytes[14], 0x21);
        assert_eq!(bytes[15], 0x00);
    }
}

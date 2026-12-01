//! SPC-4 / SBC-3 Command Descriptor Block (CDB) parser (§9.7.4).

/// Parsed SCSI Command Descriptor Block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScsiCdb {
    TestUnitReady,
    RequestSense {
        desc: bool,
        alloc_len: u8,
    },
    Inquiry {
        evpd: bool,
        page_code: u8,
        alloc_len: u16,
    },
    ModeSelect6 {
        pf: bool,
        sp: bool,
        param_list_len: u8,
    },
    ModeSelect10 {
        pf: bool,
        sp: bool,
        param_list_len: u16,
    },
    ModeSense6 {
        dbd: bool,
        pc: u8,
        page_code: u8,
        subpage_code: u8,
        alloc_len: u8,
    },
    ModeSense10 {
        llbaa: bool,
        dbd: bool,
        pc: u8,
        page_code: u8,
        subpage_code: u8,
        alloc_len: u16,
    },
    StartStopUnit {
        immed: bool,
        start: bool,
        loej: bool,
    },
    PreventAllowMediumRemoval {
        prevent: u8,
    },
    ReadCapacity10,
    ReadCapacity16 {
        alloc_len: u32,
    },
    Read10 {
        fua: bool,
        lba: u32,
        transfer_blocks: u16,
    },
    Read16 {
        fua: bool,
        lba: u64,
        transfer_blocks: u32,
    },
    Write10 {
        fua: bool,
        lba: u32,
        transfer_blocks: u16,
    },
    Write16 {
        fua: bool,
        lba: u64,
        transfer_blocks: u32,
    },
    Verify10 {
        lba: u32,
        verification_len: u16,
    },
    Verify16 {
        lba: u64,
        verification_len: u32,
    },
    SynchronizeCache10 {
        lba: u32,
        num_blocks: u16,
    },
    SynchronizeCache16 {
        lba: u64,
        num_blocks: u32,
    },
    ReportLuns {
        select_report: u8,
        alloc_len: u32,
    },
    /// `0x9E` with unsupported service action -> invalid field in CDB (`0x24/0x00`).
    InvalidServiceAction {
        opcode: u8,
        service_action: u8,
    },
    /// Any unsupported SCSI opcode -> invalid command operation code (`0x20/0x00`).
    Unsupported(u8),
}

impl ScsiCdb {
    /// Parses a 16-byte CDB from an iSCSI `SCSI Command` BHS.
    #[must_use]
    pub fn parse(cdb: &[u8; 16]) -> Self {
        match cdb[0] {
            0x00 => Self::TestUnitReady,
            0x03 => Self::RequestSense {
                desc: (cdb[1] & 0x01) != 0,
                alloc_len: cdb[4],
            },
            0x12 => Self::Inquiry {
                evpd: (cdb[1] & 0x01) != 0,
                page_code: cdb[2],
                alloc_len: u16::from_be_bytes([cdb[3], cdb[4]]),
            },
            0x15 => Self::ModeSelect6 {
                pf: (cdb[1] & 0x10) != 0,
                sp: (cdb[1] & 0x01) != 0,
                param_list_len: cdb[4],
            },
            0x55 => Self::ModeSelect10 {
                pf: (cdb[1] & 0x10) != 0,
                sp: (cdb[1] & 0x01) != 0,
                param_list_len: u16::from_be_bytes([cdb[7], cdb[8]]),
            },
            0x1A => Self::ModeSense6 {
                dbd: (cdb[1] & 0x08) != 0,
                pc: (cdb[2] >> 6) & 0x03,
                page_code: cdb[2] & 0x3F,
                subpage_code: cdb[3],
                alloc_len: cdb[4],
            },
            0x5A => Self::ModeSense10 {
                llbaa: (cdb[1] & 0x10) != 0,
                dbd: (cdb[1] & 0x08) != 0,
                pc: (cdb[2] >> 6) & 0x03,
                page_code: cdb[2] & 0x3F,
                subpage_code: cdb[3],
                alloc_len: u16::from_be_bytes([cdb[7], cdb[8]]),
            },
            0x1B => Self::StartStopUnit {
                immed: (cdb[1] & 0x01) != 0,
                start: (cdb[4] & 0x01) != 0,
                loej: (cdb[4] & 0x02) != 0,
            },
            0x1E => Self::PreventAllowMediumRemoval {
                prevent: cdb[4] & 0x03,
            },
            0x25 => Self::ReadCapacity10,
            0x9E => {
                let sa = cdb[1] & 0x1F;
                if sa == 0x10 {
                    Self::ReadCapacity16 {
                        alloc_len: u32::from_be_bytes([cdb[10], cdb[11], cdb[12], cdb[13]]),
                    }
                } else {
                    Self::InvalidServiceAction {
                        opcode: 0x9E,
                        service_action: sa,
                    }
                }
            }
            0x28 => Self::Read10 {
                fua: (cdb[1] & 0x08) != 0,
                lba: u32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]]),
                transfer_blocks: u16::from_be_bytes([cdb[7], cdb[8]]),
            },
            0x88 => Self::Read16 {
                fua: (cdb[1] & 0x08) != 0,
                lba: u64::from_be_bytes([
                    cdb[2], cdb[3], cdb[4], cdb[5], cdb[6], cdb[7], cdb[8], cdb[9],
                ]),
                transfer_blocks: u32::from_be_bytes([cdb[10], cdb[11], cdb[12], cdb[13]]),
            },
            0x2A => Self::Write10 {
                fua: (cdb[1] & 0x08) != 0,
                lba: u32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]]),
                transfer_blocks: u16::from_be_bytes([cdb[7], cdb[8]]),
            },
            0x8A => Self::Write16 {
                fua: (cdb[1] & 0x08) != 0,
                lba: u64::from_be_bytes([
                    cdb[2], cdb[3], cdb[4], cdb[5], cdb[6], cdb[7], cdb[8], cdb[9],
                ]),
                transfer_blocks: u32::from_be_bytes([cdb[10], cdb[11], cdb[12], cdb[13]]),
            },
            0x2F => Self::Verify10 {
                lba: u32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]]),
                verification_len: u16::from_be_bytes([cdb[7], cdb[8]]),
            },
            0x8F => Self::Verify16 {
                lba: u64::from_be_bytes([
                    cdb[2], cdb[3], cdb[4], cdb[5], cdb[6], cdb[7], cdb[8], cdb[9],
                ]),
                verification_len: u32::from_be_bytes([cdb[10], cdb[11], cdb[12], cdb[13]]),
            },
            0x35 => Self::SynchronizeCache10 {
                lba: u32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]]),
                num_blocks: u16::from_be_bytes([cdb[7], cdb[8]]),
            },
            0x91 => Self::SynchronizeCache16 {
                lba: u64::from_be_bytes([
                    cdb[2], cdb[3], cdb[4], cdb[5], cdb[6], cdb[7], cdb[8], cdb[9],
                ]),
                num_blocks: u32::from_be_bytes([cdb[10], cdb[11], cdb[12], cdb[13]]),
            },
            0xA0 => Self::ReportLuns {
                select_report: cdb[2],
                alloc_len: u32::from_be_bytes([cdb[6], cdb[7], cdb[8], cdb[9]]),
            },
            other => Self::Unsupported(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_key_cdbs() {
        let mut cdb = [0u8; 16];
        cdb[0] = 0x2A;
        cdb[1] = 0x08; // FUA
        cdb[2..6].copy_from_slice(&0x0001_0203u32.to_be_bytes());
        cdb[7..9].copy_from_slice(&16u16.to_be_bytes());
        assert_eq!(
            ScsiCdb::parse(&cdb),
            ScsiCdb::Write10 {
                fua: true,
                lba: 0x0001_0203,
                transfer_blocks: 16
            }
        );

        let mut cdb16 = [0u8; 16];
        cdb16[0] = 0x9E;
        cdb16[1] = 0x10;
        cdb16[10..14].copy_from_slice(&32u32.to_be_bytes());
        assert_eq!(
            ScsiCdb::parse(&cdb16),
            ScsiCdb::ReadCapacity16 { alloc_len: 32 }
        );
    }
}

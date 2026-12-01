//! RFC 7143 §11 iSCSI PDU framing, serialization, and typed PDU codecs.

use crate::digest::{
    compute_digest, compute_padded_data_digest, data_padding_len, verify_digest,
    verify_padded_data_digest,
};
use crate::opcodes::{
    InitiatorOpcode, LoginStage, LoginStatus, TargetOpcode, CONTINUE_BIT, FINAL_BIT, IMMEDIATE_BIT,
    OPCODE_MASK, TAG_RESERVED,
};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum iSCSI DataSegmentLength (24-bit field: `2^24 - 1`).
pub const MAX_DATA_SEGMENT_LEN: usize = 0x00FF_FFFF;

/// Maximum AHS byte length (`255 * 4`).
pub const MAX_AHS_LEN: usize = 255 * 4;

/// Errors returned while encoding, decoding, or reading/writing iSCSI PDUs.
#[derive(Debug, Error)]
pub enum PduError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("truncated PDU buffer: needed {needed} bytes, got {actual}")]
    Truncated { needed: usize, actual: usize },
    #[error("AHS length {0} is not a 4-byte multiple or exceeds {MAX_AHS_LEN}")]
    InvalidAhsLength(usize),
    #[error("data segment length {0} exceeds allowed maximum {1}")]
    DataSegmentTooLarge(usize, usize),
    #[error("header CRC32C digest mismatch")]
    HeaderDigestMismatch,
    #[error("data CRC32C digest mismatch")]
    DataDigestMismatch,
    #[error("unexpected opcode 0x{0:02x}")]
    UnexpectedOpcode(u8),
    #[error("invalid login stage bits 0x{0:02x}")]
    InvalidLoginStage(u8),
}

/// Raw iSCSI Protocol Data Unit (48-byte BHS + optional AHS + optional Data Segment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPdu {
    pub bhs: [u8; 48],
    pub ahs: Vec<u8>,
    pub data: Vec<u8>,
}

impl RawPdu {
    /// Creates a zeroed `RawPdu` with the given opcode and immediate bit.
    #[must_use]
    pub fn new(opcode: u8, immediate: bool) -> Self {
        let mut bhs = [0u8; 48];
        bhs[0] = (opcode & OPCODE_MASK) | if immediate { IMMEDIATE_BIT } else { 0 };
        Self {
            bhs,
            ahs: Vec::new(),
            data: Vec::new(),
        }
    }

    #[must_use]
    pub const fn opcode_raw(&self) -> u8 {
        self.bhs[0] & OPCODE_MASK
    }

    #[must_use]
    pub const fn immediate(&self) -> bool {
        (self.bhs[0] & IMMEDIATE_BIT) != 0
    }

    #[must_use]
    pub const fn flags(&self) -> u8 {
        self.bhs[1]
    }

    #[must_use]
    pub const fn final_bit(&self) -> bool {
        (self.bhs[1] & FINAL_BIT) != 0
    }

    #[must_use]
    pub const fn total_ahs_words(&self) -> u8 {
        self.bhs[4]
    }

    #[must_use]
    pub const fn data_segment_length(&self) -> usize {
        ((self.bhs[5] as usize) << 16) | ((self.bhs[6] as usize) << 8) | (self.bhs[7] as usize)
    }

    #[must_use]
    pub fn lun(&self) -> u64 {
        u64::from_be_bytes([
            self.bhs[8],
            self.bhs[9],
            self.bhs[10],
            self.bhs[11],
            self.bhs[12],
            self.bhs[13],
            self.bhs[14],
            self.bhs[15],
        ])
    }

    pub fn set_lun(&mut self, lun: u64) {
        self.bhs[8..16].copy_from_slice(&lun.to_be_bytes());
    }

    #[must_use]
    pub fn itt(&self) -> u32 {
        u32::from_be_bytes([self.bhs[16], self.bhs[17], self.bhs[18], self.bhs[19]])
    }

    pub fn set_itt(&mut self, itt: u32) {
        self.bhs[16..20].copy_from_slice(&itt.to_be_bytes());
    }

    /// Updates `TotalAHSLength` in the BHS and sets `self.ahs`.
    pub fn set_ahs(&mut self, ahs: Vec<u8>) -> Result<(), PduError> {
        if !ahs.len().is_multiple_of(4) || ahs.len() > MAX_AHS_LEN {
            return Err(PduError::InvalidAhsLength(ahs.len()));
        }
        self.bhs[4] = (ahs.len() / 4) as u8;
        self.ahs = ahs;
        Ok(())
    }

    /// Updates `DataSegmentLength` in the BHS and sets `self.data`.
    pub fn set_data(&mut self, data: Vec<u8>) -> Result<(), PduError> {
        if data.len() > MAX_DATA_SEGMENT_LEN {
            return Err(PduError::DataSegmentTooLarge(
                data.len(),
                MAX_DATA_SEGMENT_LEN,
            ));
        }
        let len = data.len();
        self.bhs[5] = ((len >> 16) & 0xFF) as u8;
        self.bhs[6] = ((len >> 8) & 0xFF) as u8;
        self.bhs[7] = (len & 0xFF) as u8;
        self.data = data;
        Ok(())
    }

    /// Synchronizes `TotalAHSLength` and `DataSegmentLength` in `bhs` before encoding.
    pub fn sync_lengths(&mut self) -> Result<(), PduError> {
        if !self.ahs.len().is_multiple_of(4) || self.ahs.len() > MAX_AHS_LEN {
            return Err(PduError::InvalidAhsLength(self.ahs.len()));
        }
        if self.data.len() > MAX_DATA_SEGMENT_LEN {
            return Err(PduError::DataSegmentTooLarge(
                self.data.len(),
                MAX_DATA_SEGMENT_LEN,
            ));
        }
        self.bhs[4] = (self.ahs.len() / 4) as u8;
        let len = self.data.len();
        self.bhs[5] = ((len >> 16) & 0xFF) as u8;
        self.bhs[6] = ((len >> 8) & 0xFF) as u8;
        self.bhs[7] = (len & 0xFF) as u8;
        Ok(())
    }

    /// Encodes the PDU to wire bytes (BHS + AHS + optional HeaderDigest + Data + padding + optional DataDigest).
    pub fn encode(&self, header_digest: bool, data_digest: bool) -> Result<Vec<u8>, PduError> {
        let mut pdu = self.clone();
        pdu.sync_lengths()?;

        let pad_len = data_padding_len(pdu.data.len());
        let has_data_digest = data_digest && !pdu.data.is_empty();
        let total = 48
            + pdu.ahs.len()
            + if header_digest { 4 } else { 0 }
            + pdu.data.len()
            + pad_len
            + if has_data_digest { 4 } else { 0 };

        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&pdu.bhs);
        out.extend_from_slice(&pdu.ahs);
        if header_digest {
            let hdr_crc = compute_digest(&out);
            out.extend_from_slice(&hdr_crc);
        }
        if !pdu.data.is_empty() {
            out.extend_from_slice(&pdu.data);
            out.resize(out.len() + pad_len, 0);
            if has_data_digest {
                let data_crc = compute_padded_data_digest(&pdu.data);
                out.extend_from_slice(&data_crc);
            }
        }
        Ok(out)
    }

    /// Pure byte-slice decoder returning `(RawPdu, bytes_consumed)`.
    pub fn decode_from_slice(
        buf: &[u8],
        header_digest: bool,
        data_digest: bool,
        max_data_len: usize,
    ) -> Result<(Self, usize), PduError> {
        if buf.len() < 48 {
            return Err(PduError::Truncated {
                needed: 48,
                actual: buf.len(),
            });
        }

        let mut bhs = [0u8; 48];
        bhs.copy_from_slice(&buf[..48]);

        let ahs_len = usize::from(bhs[4]) * 4;
        let data_len = ((bhs[5] as usize) << 16) | ((bhs[6] as usize) << 8) | (bhs[7] as usize);
        if data_len > max_data_len {
            return Err(PduError::DataSegmentTooLarge(data_len, max_data_len));
        }

        let hdr_digest_len = if header_digest { 4 } else { 0 };
        let header_total = 48 + ahs_len;
        let pad_len = data_padding_len(data_len);
        let data_digest_len = if data_digest && data_len > 0 { 4 } else { 0 };
        let total_needed = header_total + hdr_digest_len + data_len + pad_len + data_digest_len;

        if buf.len() < total_needed {
            return Err(PduError::Truncated {
                needed: total_needed,
                actual: buf.len(),
            });
        }

        let ahs = buf[48..header_total].to_vec();
        if header_digest {
            let mut expected = [0u8; 4];
            expected.copy_from_slice(&buf[header_total..header_total + 4]);
            if !verify_digest(&buf[..header_total], expected) {
                return Err(PduError::HeaderDigestMismatch);
            }
        }

        let data_start = header_total + hdr_digest_len;
        let data = buf[data_start..data_start + data_len].to_vec();
        if data_digest && data_len > 0 {
            let digest_start = data_start + data_len + pad_len;
            let mut expected = [0u8; 4];
            expected.copy_from_slice(&buf[digest_start..digest_start + 4]);
            if !verify_padded_data_digest(&data, expected) {
                return Err(PduError::DataDigestMismatch);
            }
        }

        Ok((Self { bhs, ahs, data }, total_needed))
    }

    /// Reads one iSCSI PDU asynchronously from `reader`.
    pub async fn read_from<R: AsyncRead + Unpin>(
        reader: &mut R,
        header_digest: bool,
        data_digest: bool,
        max_data_len: usize,
    ) -> Result<Self, PduError> {
        let mut bhs = [0u8; 48];
        reader.read_exact(&mut bhs).await?;

        let ahs_len = usize::from(bhs[4]) * 4;
        let data_len = ((bhs[5] as usize) << 16) | ((bhs[6] as usize) << 8) | (bhs[7] as usize);
        if data_len > max_data_len {
            return Err(PduError::DataSegmentTooLarge(data_len, max_data_len));
        }

        let mut ahs = vec![0u8; ahs_len];
        if ahs_len > 0 {
            reader.read_exact(&mut ahs).await?;
        }

        if header_digest {
            let mut expected = [0u8; 4];
            reader.read_exact(&mut expected).await?;
            let mut crc = crc32c::crc32c(&bhs);
            if !ahs.is_empty() {
                crc = crc32c::crc32c_append(crc, &ahs);
            }
            if crc.to_le_bytes() != expected {
                return Err(PduError::HeaderDigestMismatch);
            }
        }

        let pad_len = data_padding_len(data_len);
        let mut data = vec![0u8; data_len];
        if data_len > 0 {
            let mut padded = vec![0u8; data_len + pad_len];
            reader.read_exact(&mut padded).await?;
            data.copy_from_slice(&padded[..data_len]);

            if data_digest {
                let mut expected = [0u8; 4];
                reader.read_exact(&mut expected).await?;
                if !verify_digest(&padded, expected) {
                    return Err(PduError::DataDigestMismatch);
                }
            }
        }

        Ok(Self { bhs, ahs, data })
    }

    /// Writes this iSCSI PDU asynchronously to `writer` and flushes.
    pub async fn write_to<W: AsyncWrite + Unpin>(
        &self,
        writer: &mut W,
        header_digest: bool,
        data_digest: bool,
    ) -> Result<(), PduError> {
        self.write_unflushed(writer, header_digest, data_digest)
            .await?;
        writer.flush().await?;
        Ok(())
    }

    /// Writes this iSCSI PDU asynchronously to `writer` without flushing (for batched PDUs).
    pub async fn write_unflushed<W: AsyncWrite + Unpin>(
        &self,
        writer: &mut W,
        header_digest: bool,
        data_digest: bool,
    ) -> Result<(), PduError> {
        let encoded = self.encode(header_digest, data_digest)?;
        writer.write_all(&encoded).await?;
        Ok(())
    }
}

fn read_u16(bhs: &[u8; 48], off: usize) -> u16 {
    u16::from_be_bytes([bhs[off], bhs[off + 1]])
}

fn write_u16(bhs: &mut [u8; 48], off: usize, val: u16) {
    bhs[off..off + 2].copy_from_slice(&val.to_be_bytes());
}

fn read_u32(bhs: &[u8; 48], off: usize) -> u32 {
    u32::from_be_bytes([bhs[off], bhs[off + 1], bhs[off + 2], bhs[off + 3]])
}

fn write_u32(bhs: &mut [u8; 48], off: usize, val: u32) {
    bhs[off..off + 4].copy_from_slice(&val.to_be_bytes());
}

/// NOP-Out PDU (`0x00`, RFC 7143 §11.18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NopOutPdu {
    pub immediate: bool,
    pub lun: u64,
    pub itt: u32,
    pub ttt: u32,
    pub cmd_sn: u32,
    pub exp_stat_sn: u32,
    pub data: Vec<u8>,
}

impl NopOutPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != InitiatorOpcode::NopOut as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            immediate: raw.immediate(),
            lun: raw.lun(),
            itt: raw.itt(),
            ttt: read_u32(&raw.bhs, 20),
            cmd_sn: read_u32(&raw.bhs, 24),
            exp_stat_sn: read_u32(&raw.bhs, 28),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(InitiatorOpcode::NopOut as u8, self.immediate);
        raw.bhs[1] = FINAL_BIT;
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.ttt);
        write_u32(&mut raw.bhs, 24, self.cmd_sn);
        write_u32(&mut raw.bhs, 28, self.exp_stat_sn);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// NOP-In PDU (`0x20`, RFC 7143 §11.19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NopInPdu {
    pub lun: u64,
    pub itt: u32,
    pub ttt: u32,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub data: Vec<u8>,
}

impl NopInPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::NopIn as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            lun: raw.lun(),
            itt: raw.itt(),
            ttt: read_u32(&raw.bhs, 20),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::NopIn as u8, false);
        raw.bhs[1] = FINAL_BIT;
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.ttt);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// SCSI Command PDU (`0x01`, RFC 7143 §11.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScsiCommandPdu {
    pub immediate: bool,
    pub final_bit: bool,
    pub read: bool,
    pub write: bool,
    pub attr: u8,
    pub lun: u64,
    pub itt: u32,
    pub expected_data_transfer_length: u32,
    pub cmd_sn: u32,
    pub exp_stat_sn: u32,
    pub cdb: [u8; 16],
    pub data: Vec<u8>,
}

impl ScsiCommandPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != InitiatorOpcode::ScsiCommand as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        let mut cdb = [0u8; 16];
        cdb.copy_from_slice(&raw.bhs[32..48]);
        Ok(Self {
            immediate: raw.immediate(),
            final_bit: (raw.bhs[1] & FINAL_BIT) != 0,
            read: (raw.bhs[1] & 0x40) != 0,
            write: (raw.bhs[1] & 0x20) != 0,
            attr: raw.bhs[1] & 0x07,
            lun: raw.lun(),
            itt: raw.itt(),
            expected_data_transfer_length: read_u32(&raw.bhs, 20),
            cmd_sn: read_u32(&raw.bhs, 24),
            exp_stat_sn: read_u32(&raw.bhs, 28),
            cdb,
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(InitiatorOpcode::ScsiCommand as u8, self.immediate);
        raw.bhs[1] = (if self.final_bit { FINAL_BIT } else { 0 })
            | (if self.read { 0x40 } else { 0 })
            | (if self.write { 0x20 } else { 0 })
            | (self.attr & 0x07);
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.expected_data_transfer_length);
        write_u32(&mut raw.bhs, 24, self.cmd_sn);
        write_u32(&mut raw.bhs, 28, self.exp_stat_sn);
        raw.bhs[32..48].copy_from_slice(&self.cdb);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// SCSI Response PDU (`0x21`, RFC 7143 §11.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScsiResponsePdu {
    pub overflow: bool,
    pub underflow: bool,
    pub response: u8,
    pub status: u8,
    pub itt: u32,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub exp_data_sn: u32,
    pub residual_count: u32,
    pub data: Vec<u8>,
}

impl ScsiResponsePdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::ScsiResponse as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            overflow: (raw.bhs[1] & 0x04) != 0,
            underflow: (raw.bhs[1] & 0x02) != 0,
            response: raw.bhs[2],
            status: raw.bhs[3],
            itt: raw.itt(),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            exp_data_sn: read_u32(&raw.bhs, 36),
            residual_count: read_u32(&raw.bhs, 44),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::ScsiResponse as u8, false);
        raw.bhs[1] = FINAL_BIT
            | (if self.overflow { 0x04 } else { 0 })
            | (if self.underflow { 0x02 } else { 0 });
        raw.bhs[2] = self.response;
        raw.bhs[3] = self.status;
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        write_u32(&mut raw.bhs, 36, self.exp_data_sn);
        write_u32(&mut raw.bhs, 44, self.residual_count);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// Task Management Function Request PDU (`0x02`, RFC 7143 §11.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskMgmtReqPdu {
    pub immediate: bool,
    pub function: u8,
    pub lun: u64,
    pub itt: u32,
    pub referenced_task_tag: u32,
    pub cmd_sn: u32,
    pub exp_stat_sn: u32,
    pub ref_cmd_sn: u32,
    pub exp_data_sn: u32,
}

impl TaskMgmtReqPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != InitiatorOpcode::ScsiTaskMgmt as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            immediate: raw.immediate(),
            function: raw.bhs[1] & 0x7F,
            lun: raw.lun(),
            itt: raw.itt(),
            referenced_task_tag: read_u32(&raw.bhs, 20),
            cmd_sn: read_u32(&raw.bhs, 24),
            exp_stat_sn: read_u32(&raw.bhs, 28),
            ref_cmd_sn: read_u32(&raw.bhs, 32),
            exp_data_sn: read_u32(&raw.bhs, 36),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(InitiatorOpcode::ScsiTaskMgmt as u8, self.immediate);
        raw.bhs[1] = FINAL_BIT | (self.function & 0x7F);
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.referenced_task_tag);
        write_u32(&mut raw.bhs, 24, self.cmd_sn);
        write_u32(&mut raw.bhs, 28, self.exp_stat_sn);
        write_u32(&mut raw.bhs, 32, self.ref_cmd_sn);
        write_u32(&mut raw.bhs, 36, self.exp_data_sn);
        Ok(raw)
    }
}

/// Task Management Function Response PDU (`0x22`, RFC 7143 §11.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskMgmtRespPdu {
    pub response: u8,
    pub itt: u32,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
}

impl TaskMgmtRespPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::ScsiTaskMgmtResponse as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            response: raw.bhs[2],
            itt: raw.itt(),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::ScsiTaskMgmtResponse as u8, false);
        raw.bhs[1] = FINAL_BIT;
        raw.bhs[2] = self.response;
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        Ok(raw)
    }
}

/// Login Request PDU (`0x03`, RFC 7143 §11.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginReqPdu {
    pub immediate: bool,
    pub transit: bool,
    pub cont: bool,
    pub csg: LoginStage,
    pub nsg: LoginStage,
    pub version_max: u8,
    pub version_min: u8,
    pub isid: [u8; 6],
    pub tsih: u16,
    pub itt: u32,
    pub cid: u16,
    pub cmd_sn: u32,
    pub exp_stat_sn: u32,
    pub data: Vec<u8>,
}

impl LoginReqPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != InitiatorOpcode::LoginRequest as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        let csg_bits = (raw.bhs[1] >> 2) & 0x03;
        let nsg_bits = raw.bhs[1] & 0x03;
        let csg = LoginStage::from_bits(csg_bits).ok_or(PduError::InvalidLoginStage(csg_bits))?;
        let transit = (raw.bhs[1] & FINAL_BIT) != 0;
        let nsg = if transit {
            LoginStage::from_bits(nsg_bits).ok_or(PduError::InvalidLoginStage(nsg_bits))?
        } else {
            csg
        };
        let mut isid = [0u8; 6];
        isid.copy_from_slice(&raw.bhs[8..14]);
        Ok(Self {
            immediate: raw.immediate(),
            transit,
            cont: (raw.bhs[1] & CONTINUE_BIT) != 0,
            csg,
            nsg,
            version_max: raw.bhs[2],
            version_min: raw.bhs[3],
            isid,
            tsih: read_u16(&raw.bhs, 14),
            itt: raw.itt(),
            cid: read_u16(&raw.bhs, 20),
            cmd_sn: read_u32(&raw.bhs, 24),
            exp_stat_sn: read_u32(&raw.bhs, 28),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(InitiatorOpcode::LoginRequest as u8, self.immediate);
        let nsg_bits = if self.transit {
            (self.nsg as u8) & 0x03
        } else {
            0
        };
        raw.bhs[1] = (if self.transit { FINAL_BIT } else { 0 })
            | (if self.cont { CONTINUE_BIT } else { 0 })
            | (((self.csg as u8) & 0x03) << 2)
            | nsg_bits;
        raw.bhs[2] = self.version_max;
        raw.bhs[3] = self.version_min;
        raw.bhs[8..14].copy_from_slice(&self.isid);
        write_u16(&mut raw.bhs, 14, self.tsih);
        raw.set_itt(self.itt);
        write_u16(&mut raw.bhs, 20, self.cid);
        write_u32(&mut raw.bhs, 24, self.cmd_sn);
        write_u32(&mut raw.bhs, 28, self.exp_stat_sn);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// Login Response PDU (`0x23`, RFC 7143 §11.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRespPdu {
    pub transit: bool,
    pub cont: bool,
    pub csg: LoginStage,
    pub nsg: LoginStage,
    pub version_max: u8,
    pub version_active: u8,
    pub isid: [u8; 6],
    pub tsih: u16,
    pub itt: u32,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub status: LoginStatus,
    pub data: Vec<u8>,
}

impl LoginRespPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::LoginResponse as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        let csg_bits = (raw.bhs[1] >> 2) & 0x03;
        let nsg_bits = raw.bhs[1] & 0x03;
        let csg = LoginStage::from_bits(csg_bits).ok_or(PduError::InvalidLoginStage(csg_bits))?;
        let transit = (raw.bhs[1] & FINAL_BIT) != 0;
        let nsg = if transit {
            LoginStage::from_bits(nsg_bits).ok_or(PduError::InvalidLoginStage(nsg_bits))?
        } else {
            csg
        };
        let mut isid = [0u8; 6];
        isid.copy_from_slice(&raw.bhs[8..14]);
        Ok(Self {
            transit,
            cont: (raw.bhs[1] & CONTINUE_BIT) != 0,
            csg,
            nsg,
            version_max: raw.bhs[2],
            version_active: raw.bhs[3],
            isid,
            tsih: read_u16(&raw.bhs, 14),
            itt: raw.itt(),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            status: LoginStatus {
                class: raw.bhs[36],
                detail: raw.bhs[37],
            },
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::LoginResponse as u8, false);
        let nsg_bits = if self.transit {
            (self.nsg as u8) & 0x03
        } else {
            0
        };
        raw.bhs[1] = (if self.transit { FINAL_BIT } else { 0 })
            | (if self.cont { CONTINUE_BIT } else { 0 })
            | (((self.csg as u8) & 0x03) << 2)
            | nsg_bits;
        raw.bhs[2] = self.version_max;
        raw.bhs[3] = self.version_active;
        raw.bhs[8..14].copy_from_slice(&self.isid);
        write_u16(&mut raw.bhs, 14, self.tsih);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        raw.bhs[36] = self.status.class;
        raw.bhs[37] = self.status.detail;
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// Text Request PDU (`0x04`, RFC 7143 §11.12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextReqPdu {
    pub immediate: bool,
    pub final_bit: bool,
    pub cont: bool,
    pub lun: u64,
    pub itt: u32,
    pub ttt: u32,
    pub cmd_sn: u32,
    pub exp_stat_sn: u32,
    pub data: Vec<u8>,
}

impl TextReqPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != InitiatorOpcode::TextRequest as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            immediate: raw.immediate(),
            final_bit: (raw.bhs[1] & FINAL_BIT) != 0,
            cont: (raw.bhs[1] & CONTINUE_BIT) != 0,
            lun: raw.lun(),
            itt: raw.itt(),
            ttt: read_u32(&raw.bhs, 20),
            cmd_sn: read_u32(&raw.bhs, 24),
            exp_stat_sn: read_u32(&raw.bhs, 28),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(InitiatorOpcode::TextRequest as u8, self.immediate);
        raw.bhs[1] = (if self.final_bit { FINAL_BIT } else { 0 })
            | (if self.cont { CONTINUE_BIT } else { 0 });
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.ttt);
        write_u32(&mut raw.bhs, 24, self.cmd_sn);
        write_u32(&mut raw.bhs, 28, self.exp_stat_sn);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// Text Response PDU (`0x24`, RFC 7143 §11.13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRespPdu {
    pub final_bit: bool,
    pub cont: bool,
    pub lun: u64,
    pub itt: u32,
    pub ttt: u32,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub data: Vec<u8>,
}

impl TextRespPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::TextResponse as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            final_bit: (raw.bhs[1] & FINAL_BIT) != 0,
            cont: (raw.bhs[1] & CONTINUE_BIT) != 0,
            lun: raw.lun(),
            itt: raw.itt(),
            ttt: read_u32(&raw.bhs, 20),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::TextResponse as u8, false);
        raw.bhs[1] = (if self.final_bit { FINAL_BIT } else { 0 })
            | (if self.cont { CONTINUE_BIT } else { 0 });
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.ttt);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// SCSI Data-Out PDU (`0x05`, RFC 7143 §11.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataOutPdu {
    pub final_bit: bool,
    pub lun: u64,
    pub itt: u32,
    pub ttt: u32,
    pub exp_stat_sn: u32,
    pub data_sn: u32,
    pub buffer_offset: u32,
    pub data: Vec<u8>,
}

impl DataOutPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != InitiatorOpcode::ScsiDataOut as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            final_bit: (raw.bhs[1] & FINAL_BIT) != 0,
            lun: raw.lun(),
            itt: raw.itt(),
            ttt: read_u32(&raw.bhs, 20),
            exp_stat_sn: read_u32(&raw.bhs, 28),
            data_sn: read_u32(&raw.bhs, 36),
            buffer_offset: read_u32(&raw.bhs, 40),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(InitiatorOpcode::ScsiDataOut as u8, false);
        raw.bhs[1] = if self.final_bit { FINAL_BIT } else { 0 };
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.ttt);
        write_u32(&mut raw.bhs, 28, self.exp_stat_sn);
        write_u32(&mut raw.bhs, 36, self.data_sn);
        write_u32(&mut raw.bhs, 40, self.buffer_offset);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// SCSI Data-In PDU (`0x25`, RFC 7143 §11.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataInPdu {
    pub final_bit: bool,
    pub acknowledge: bool,
    pub overflow: bool,
    pub underflow: bool,
    pub status_valid: bool,
    pub status: u8,
    pub lun: u64,
    pub itt: u32,
    pub ttt: u32,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub data_sn: u32,
    pub buffer_offset: u32,
    pub residual_count: u32,
    pub data: Vec<u8>,
}

impl DataInPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::ScsiDataIn as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            final_bit: (raw.bhs[1] & FINAL_BIT) != 0,
            acknowledge: (raw.bhs[1] & 0x40) != 0,
            overflow: (raw.bhs[1] & 0x04) != 0,
            underflow: (raw.bhs[1] & 0x02) != 0,
            status_valid: (raw.bhs[1] & 0x01) != 0,
            status: raw.bhs[3],
            lun: raw.lun(),
            itt: raw.itt(),
            ttt: read_u32(&raw.bhs, 20),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            data_sn: read_u32(&raw.bhs, 36),
            buffer_offset: read_u32(&raw.bhs, 40),
            residual_count: read_u32(&raw.bhs, 44),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::ScsiDataIn as u8, false);
        raw.bhs[1] = (if self.final_bit { FINAL_BIT } else { 0 })
            | (if self.acknowledge { 0x40 } else { 0 })
            | (if self.overflow { 0x04 } else { 0 })
            | (if self.underflow { 0x02 } else { 0 })
            | (if self.status_valid { 0x01 } else { 0 });
        raw.bhs[3] = self.status;
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.ttt);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        write_u32(&mut raw.bhs, 36, self.data_sn);
        write_u32(&mut raw.bhs, 40, self.buffer_offset);
        write_u32(&mut raw.bhs, 44, self.residual_count);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// Logout Request PDU (`0x06`, RFC 7143 §11.14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogoutReqPdu {
    pub immediate: bool,
    pub reason_code: u8,
    pub itt: u32,
    pub cid: u16,
    pub cmd_sn: u32,
    pub exp_stat_sn: u32,
}

impl LogoutReqPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != InitiatorOpcode::LogoutRequest as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            immediate: raw.immediate(),
            reason_code: raw.bhs[1] & 0x7F,
            itt: raw.itt(),
            cid: read_u16(&raw.bhs, 20),
            cmd_sn: read_u32(&raw.bhs, 24),
            exp_stat_sn: read_u32(&raw.bhs, 28),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(InitiatorOpcode::LogoutRequest as u8, self.immediate);
        raw.bhs[1] = FINAL_BIT | (self.reason_code & 0x7F);
        raw.set_itt(self.itt);
        write_u16(&mut raw.bhs, 20, self.cid);
        write_u32(&mut raw.bhs, 24, self.cmd_sn);
        write_u32(&mut raw.bhs, 28, self.exp_stat_sn);
        Ok(raw)
    }
}

/// Logout Response PDU (`0x26`, RFC 7143 §11.15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogoutRespPdu {
    pub response: u8,
    pub itt: u32,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub time2wait: u16,
    pub time2retain: u16,
}

impl LogoutRespPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::LogoutResponse as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            response: raw.bhs[2],
            itt: raw.itt(),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            time2wait: read_u16(&raw.bhs, 40),
            time2retain: read_u16(&raw.bhs, 42),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::LogoutResponse as u8, false);
        raw.bhs[1] = FINAL_BIT;
        raw.bhs[2] = self.response;
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        write_u16(&mut raw.bhs, 40, self.time2wait);
        write_u16(&mut raw.bhs, 42, self.time2retain);
        Ok(raw)
    }
}

/// Ready To Transfer (R2T) PDU (`0x31`, RFC 7143 §11.8/§11.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct R2tPdu {
    pub lun: u64,
    pub itt: u32,
    pub ttt: u32,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub r2t_sn: u32,
    pub buffer_offset: u32,
    pub desired_data_transfer_length: u32,
}

impl R2tPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::ReadyToTransfer as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            lun: raw.lun(),
            itt: raw.itt(),
            ttt: read_u32(&raw.bhs, 20),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            r2t_sn: read_u32(&raw.bhs, 36),
            buffer_offset: read_u32(&raw.bhs, 40),
            desired_data_transfer_length: read_u32(&raw.bhs, 44),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::ReadyToTransfer as u8, false);
        raw.bhs[1] = FINAL_BIT;
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.ttt);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        write_u32(&mut raw.bhs, 36, self.r2t_sn);
        write_u32(&mut raw.bhs, 40, self.buffer_offset);
        write_u32(&mut raw.bhs, 44, self.desired_data_transfer_length);
        Ok(raw)
    }
}

/// Asynchronous Message PDU (`0x32`, RFC 7143 §11.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsyncMsgPdu {
    pub lun: u64,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub async_event: u8,
    pub async_vcode: u8,
    pub param1: u16,
    pub param2: u16,
    pub param3: u16,
    pub data: Vec<u8>,
}

impl AsyncMsgPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::AsyncMessage as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            lun: raw.lun(),
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            async_event: raw.bhs[36],
            async_vcode: raw.bhs[37],
            param1: read_u16(&raw.bhs, 38),
            param2: read_u16(&raw.bhs, 40),
            param3: read_u16(&raw.bhs, 42),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::AsyncMessage as u8, false);
        raw.bhs[1] = FINAL_BIT;
        raw.set_lun(self.lun);
        raw.set_itt(TAG_RESERVED);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        raw.bhs[36] = self.async_event;
        raw.bhs[37] = self.async_vcode;
        write_u16(&mut raw.bhs, 38, self.param1);
        write_u16(&mut raw.bhs, 40, self.param2);
        write_u16(&mut raw.bhs, 42, self.param3);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// Reject PDU (`0x3F`, RFC 7143 §11.17).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectPdu {
    pub reason: u8,
    pub stat_sn: u32,
    pub exp_cmd_sn: u32,
    pub max_cmd_sn: u32,
    pub data_sn_or_r2t_sn: u32,
    pub data: Vec<u8>,
}

impl RejectPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != TargetOpcode::Reject as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            reason: raw.bhs[2],
            stat_sn: read_u32(&raw.bhs, 24),
            exp_cmd_sn: read_u32(&raw.bhs, 28),
            max_cmd_sn: read_u32(&raw.bhs, 32),
            data_sn_or_r2t_sn: read_u32(&raw.bhs, 36),
            data: raw.data.clone(),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(TargetOpcode::Reject as u8, false);
        raw.bhs[1] = FINAL_BIT;
        raw.bhs[2] = self.reason;
        raw.set_itt(TAG_RESERVED);
        write_u32(&mut raw.bhs, 24, self.stat_sn);
        write_u32(&mut raw.bhs, 28, self.exp_cmd_sn);
        write_u32(&mut raw.bhs, 32, self.max_cmd_sn);
        write_u32(&mut raw.bhs, 36, self.data_sn_or_r2t_sn);
        raw.set_data(self.data.clone())?;
        Ok(raw)
    }
}

/// SNACK Request PDU (`0x10`, RFC 7143 §11.16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnackReqPdu {
    pub snack_type: u8,
    pub lun: u64,
    pub itt: u32,
    pub ttt: u32,
    pub exp_stat_sn: u32,
    pub beg_run: u32,
    pub run_length: u32,
}

impl SnackReqPdu {
    pub fn from_raw(raw: &RawPdu) -> Result<Self, PduError> {
        if raw.opcode_raw() != InitiatorOpcode::SnackRequest as u8 {
            return Err(PduError::UnexpectedOpcode(raw.opcode_raw()));
        }
        Ok(Self {
            snack_type: raw.bhs[1] & 0x0F,
            lun: raw.lun(),
            itt: raw.itt(),
            ttt: read_u32(&raw.bhs, 20),
            exp_stat_sn: read_u32(&raw.bhs, 28),
            beg_run: read_u32(&raw.bhs, 36),
            run_length: read_u32(&raw.bhs, 40),
        })
    }

    pub fn to_raw(&self) -> Result<RawPdu, PduError> {
        let mut raw = RawPdu::new(InitiatorOpcode::SnackRequest as u8, false);
        raw.bhs[1] = FINAL_BIT | (self.snack_type & 0x0F);
        raw.set_lun(self.lun);
        raw.set_itt(self.itt);
        write_u32(&mut raw.bhs, 20, self.ttt);
        write_u32(&mut raw.bhs, 28, self.exp_stat_sn);
        write_u32(&mut raw.bhs, 36, self.beg_run);
        write_u32(&mut raw.bhs, 40, self.run_length);
        Ok(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn round_trip_raw(pdu: &RawPdu, hdr_digest: bool, data_digest: bool) {
        let bytes = pdu.encode(hdr_digest, data_digest).unwrap();
        let (decoded, consumed) =
            RawPdu::decode_from_slice(&bytes, hdr_digest, data_digest, MAX_DATA_SEGMENT_LEN)
                .unwrap();
        assert_eq!(consumed, bytes.len());
        let mut expected = pdu.clone();
        expected.sync_lengths().unwrap();
        assert_eq!(decoded, expected);
    }

    fn stage_strategy() -> impl Strategy<Value = LoginStage> {
        prop_oneof![
            Just(LoginStage::SecurityNegotiation),
            Just(LoginStage::LoginOperationalNegotiation),
            Just(LoginStage::FullFeaturePhase),
        ]
    }

    proptest! {
        #[test]
        fn raw_pdu_roundtrip(
            bhs in prop::array::uniform32(any::<u8>()),
            bhs_tail in prop::array::uniform16(any::<u8>()),
            ahs_words in 0usize..8,
            data in prop::collection::vec(any::<u8>(), 0..512),
            hdr_digest in any::<bool>(),
            data_digest in any::<bool>(),
        ) {
            let mut full_bhs = [0u8; 48];
            full_bhs[..32].copy_from_slice(&bhs);
            full_bhs[32..48].copy_from_slice(&bhs_tail);
            let ahs = vec![0xABu8; ahs_words * 4];
            let mut pdu = RawPdu { bhs: full_bhs, ahs, data };
            pdu.sync_lengths().unwrap();
            round_trip_raw(&pdu, hdr_digest, data_digest);
        }

        #[test]
        fn nop_out_and_in_roundtrip(
            immediate in any::<bool>(),
            lun in any::<u64>(),
            itt in any::<u32>(),
            ttt in any::<u32>(),
            sn1 in any::<u32>(),
            sn2 in any::<u32>(),
            sn3 in any::<u32>(),
            data in prop::collection::vec(any::<u8>(), 0..128),
            digest in any::<bool>(),
        ) {
            let out_pdu = NopOutPdu {
                immediate,
                lun,
                itt,
                ttt,
                cmd_sn: sn1,
                exp_stat_sn: sn2,
                data: data.clone(),
            };
            let raw = out_pdu.to_raw().unwrap();
            let bytes = raw.encode(digest, digest).unwrap();
            let (dec, _) = RawPdu::decode_from_slice(&bytes, digest, digest, MAX_DATA_SEGMENT_LEN).unwrap();
            assert_eq!(NopOutPdu::from_raw(&dec).unwrap(), out_pdu);

            let in_pdu = NopInPdu {
                lun,
                itt,
                ttt,
                stat_sn: sn1,
                exp_cmd_sn: sn2,
                max_cmd_sn: sn3,
                data,
            };
            let raw = in_pdu.to_raw().unwrap();
            let bytes = raw.encode(digest, digest).unwrap();
            let (dec, _) = RawPdu::decode_from_slice(&bytes, digest, digest, MAX_DATA_SEGMENT_LEN).unwrap();
            assert_eq!(NopInPdu::from_raw(&dec).unwrap(), in_pdu);
        }

        #[test]
        fn scsi_cmd_and_resp_roundtrip(
            immediate in any::<bool>(),
            final_bit in any::<bool>(),
            read in any::<bool>(),
            write in any::<bool>(),
            attr in 0u8..8,
            lun in any::<u64>(),
            itt in any::<u32>(),
            edtl in any::<u32>(),
            cmd_sn in any::<u32>(),
            exp_stat_sn in any::<u32>(),
            cdb in prop::array::uniform16(any::<u8>()),
            data in prop::collection::vec(any::<u8>(), 0..128),
        ) {
            let cmd = ScsiCommandPdu {
                immediate,
                final_bit,
                read,
                write,
                attr,
                lun,
                itt,
                expected_data_transfer_length: edtl,
                cmd_sn,
                exp_stat_sn,
                cdb,
                data: data.clone(),
            };
            let dec = ScsiCommandPdu::from_raw(&cmd.to_raw().unwrap()).unwrap();
            assert_eq!(dec, cmd);

            let resp = ScsiResponsePdu {
                overflow: read,
                underflow: write,
                response: 0,
                status: attr,
                itt,
                stat_sn: cmd_sn,
                exp_cmd_sn: exp_stat_sn,
                max_cmd_sn: edtl,
                exp_data_sn: 1,
                residual_count: 16,
                data,
            };
            let dec_resp = ScsiResponsePdu::from_raw(&resp.to_raw().unwrap()).unwrap();
            assert_eq!(dec_resp, resp);
        }

        #[test]
        fn login_req_and_resp_roundtrip(
            immediate in any::<bool>(),
            transit in any::<bool>(),
            cont in any::<bool>(),
            csg in stage_strategy(),
            nsg in stage_strategy(),
            isid in prop::array::uniform6(any::<u8>()),
            tsih in any::<u16>(),
            itt in any::<u32>(),
            cid in any::<u16>(),
            sn1 in any::<u32>(),
            sn2 in any::<u32>(),
            sn3 in any::<u32>(),
            data in prop::collection::vec(any::<u8>(), 0..128),
        ) {
            let effective_nsg = if transit { nsg } else { csg };
            let req = LoginReqPdu {
                immediate,
                transit,
                cont,
                csg,
                nsg: effective_nsg,
                version_max: 0,
                version_min: 0,
                isid,
                tsih,
                itt,
                cid,
                cmd_sn: sn1,
                exp_stat_sn: sn2,
                data: data.clone(),
            };
            assert_eq!(LoginReqPdu::from_raw(&req.to_raw().unwrap()).unwrap(), req);

            let resp = LoginRespPdu {
                transit,
                cont,
                csg,
                nsg: effective_nsg,
                version_max: 0,
                version_active: 0,
                isid,
                tsih,
                itt,
                stat_sn: sn1,
                exp_cmd_sn: sn2,
                max_cmd_sn: sn3,
                status: LoginStatus::SUCCESS,
                data,
            };
            assert_eq!(LoginRespPdu::from_raw(&resp.to_raw().unwrap()).unwrap(), resp);
        }

        #[test]
        fn text_data_logout_r2t_tmf_async_reject_snack_roundtrip(
            lun in any::<u64>(),
            itt in any::<u32>(),
            ttt in any::<u32>(),
            sn1 in any::<u32>(),
            sn2 in any::<u32>(),
            sn3 in any::<u32>(),
            data in prop::collection::vec(any::<u8>(), 0..64),
        ) {
            let treq = TextReqPdu { immediate: true, final_bit: true, cont: false, lun, itt, ttt, cmd_sn: sn1, exp_stat_sn: sn2, data: data.clone() };
            assert_eq!(TextReqPdu::from_raw(&treq.to_raw().unwrap()).unwrap(), treq);

            let tresp = TextRespPdu { final_bit: true, cont: false, lun, itt, ttt, stat_sn: sn1, exp_cmd_sn: sn2, max_cmd_sn: sn3, data: data.clone() };
            assert_eq!(TextRespPdu::from_raw(&tresp.to_raw().unwrap()).unwrap(), tresp);

            let dout = DataOutPdu { final_bit: true, lun, itt, ttt, exp_stat_sn: sn1, data_sn: sn2, buffer_offset: sn3, data: data.clone() };
            assert_eq!(DataOutPdu::from_raw(&dout.to_raw().unwrap()).unwrap(), dout);

            let din = DataInPdu { final_bit: true, acknowledge: false, overflow: false, underflow: true, status_valid: true, status: 0, lun, itt, ttt, stat_sn: sn1, exp_cmd_sn: sn2, max_cmd_sn: sn3, data_sn: 0, buffer_offset: 0, residual_count: 8, data: data.clone() };
            assert_eq!(DataInPdu::from_raw(&din.to_raw().unwrap()).unwrap(), din);

            let lreq = LogoutReqPdu { immediate: true, reason_code: 0, itt, cid: 1, cmd_sn: sn1, exp_stat_sn: sn2 };
            assert_eq!(LogoutReqPdu::from_raw(&lreq.to_raw().unwrap()).unwrap(), lreq);

            let lresp = LogoutRespPdu { response: 0, itt, stat_sn: sn1, exp_cmd_sn: sn2, max_cmd_sn: sn3, time2wait: 2, time2retain: 20 };
            assert_eq!(LogoutRespPdu::from_raw(&lresp.to_raw().unwrap()).unwrap(), lresp);

            let r2t = R2tPdu { lun, itt, ttt, stat_sn: sn1, exp_cmd_sn: sn2, max_cmd_sn: sn3, r2t_sn: 0, buffer_offset: 512, desired_data_transfer_length: 4096 };
            assert_eq!(R2tPdu::from_raw(&r2t.to_raw().unwrap()).unwrap(), r2t);

            let tmf_req = TaskMgmtReqPdu { immediate: true, function: 1, lun, itt, referenced_task_tag: ttt, cmd_sn: sn1, exp_stat_sn: sn2, ref_cmd_sn: sn3, exp_data_sn: 0 };
            assert_eq!(TaskMgmtReqPdu::from_raw(&tmf_req.to_raw().unwrap()).unwrap(), tmf_req);

            let tmf_resp = TaskMgmtRespPdu { response: 0, itt, stat_sn: sn1, exp_cmd_sn: sn2, max_cmd_sn: sn3 };
            assert_eq!(TaskMgmtRespPdu::from_raw(&tmf_resp.to_raw().unwrap()).unwrap(), tmf_resp);

            let async_msg = AsyncMsgPdu { lun, stat_sn: sn1, exp_cmd_sn: sn2, max_cmd_sn: sn3, async_event: 1, async_vcode: 0, param1: 1, param2: 2, param3: 3, data: data.clone() };
            assert_eq!(AsyncMsgPdu::from_raw(&async_msg.to_raw().unwrap()).unwrap(), async_msg);

            let rej = RejectPdu { reason: 0x03, stat_sn: sn1, exp_cmd_sn: sn2, max_cmd_sn: sn3, data_sn_or_r2t_sn: 0, data };
            assert_eq!(RejectPdu::from_raw(&rej.to_raw().unwrap()).unwrap(), rej);

            let snack = SnackReqPdu { snack_type: 0, lun, itt, ttt, exp_stat_sn: sn1, beg_run: sn2, run_length: sn3 };
            assert_eq!(SnackReqPdu::from_raw(&snack.to_raw().unwrap()).unwrap(), snack);
        }
    }

    #[test]
    fn corrupt_digest_is_rejected() {
        let pdu = NopInPdu {
            lun: 0,
            itt: 42,
            ttt: TAG_RESERVED,
            stat_sn: 1,
            exp_cmd_sn: 1,
            max_cmd_sn: 32,
            data: b"abc".to_vec(),
        }
        .to_raw()
        .unwrap();
        let mut bytes = pdu.encode(true, true).unwrap();
        bytes[10] ^= 0x01;
        assert!(matches!(
            RawPdu::decode_from_slice(&bytes, true, true, MAX_DATA_SEGMENT_LEN),
            Err(PduError::HeaderDigestMismatch)
        ));

        let mut bytes = pdu.encode(true, true).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        assert!(matches!(
            RawPdu::decode_from_slice(&bytes, true, true, MAX_DATA_SEGMENT_LEN),
            Err(PduError::DataDigestMismatch)
        ));
    }
}

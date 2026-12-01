//! SPC-4 / SBC-3 SCSI command dispatch for LUN 0 (§9.7.4).

pub mod capacity;
pub mod cdb;
pub mod inquiry;
pub mod luns;
pub mod mode;
pub mod rw;
pub mod sense;

use crate::scsi::cdb::ScsiCdb;
use crate::scsi::inquiry::{handle_inquiry, InquiryContext};
use crate::scsi::sense::SenseData;
use ictd_storage::BlockDevice;
use std::sync::Arc;

/// Outcome of executing a SCSI command (after any Data-Out payload has been collected).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScsiOutcome {
    /// Command completed with GOOD (`0x00`) and optional Data-In payload.
    GoodData(Vec<u8>),
    /// Command failed with CHECK CONDITION (`0x02`) and fixed sense data.
    CheckCondition(SenseData),
}

/// Pre-flight classification of a SCSI command before R2T / Data-Out collection.
pub enum ScsiPreflight {
    /// Command needs `WritePlan` bytes of Data-Out before execution.
    NeedsWriteData {
        offset: u64,
        byte_len: usize,
        fua: bool,
        ignore_payload: bool,
    },
    /// Command is ready to execute immediately (no Data-Out required).
    Immediate(ScsiCdb),
}

/// Checks LUN and CDB before initiating Data-Out/R2T.
pub fn preflight_command(
    device: &dyn BlockDevice,
    lun: u64,
    cdb_bytes: &[u8; 16],
) -> Result<ScsiPreflight, SenseData> {
    let cdb = ScsiCdb::parse(cdb_bytes);

    // Non-zero LUNs: only REPORT LUNS / INQUIRY / REQUEST SENSE have special rules,
    // all other commands return LOGICAL UNIT NOT SUPPORTED (0x05 / 0x25 / 0x00).
    if lun != 0 {
        return match cdb {
            ScsiCdb::Inquiry { .. } | ScsiCdb::ReportLuns { .. } | ScsiCdb::RequestSense { .. } => {
                Ok(ScsiPreflight::Immediate(cdb))
            }
            _ => Err(SenseData::logical_unit_not_supported()),
        };
    }

    match cdb {
        ScsiCdb::Write10 {
            fua,
            lba,
            transfer_blocks,
        } => {
            let (offset, byte_len) =
                rw::validate_write(device, u64::from(lba), u64::from(transfer_blocks))?;
            if byte_len == 0 {
                Ok(ScsiPreflight::Immediate(cdb))
            } else {
                Ok(ScsiPreflight::NeedsWriteData {
                    offset,
                    byte_len,
                    fua,
                    ignore_payload: false,
                })
            }
        }
        ScsiCdb::Write16 {
            fua,
            lba,
            transfer_blocks,
        } => {
            let (offset, byte_len) = rw::validate_write(device, lba, u64::from(transfer_blocks))?;
            if byte_len == 0 {
                Ok(ScsiPreflight::Immediate(cdb))
            } else {
                Ok(ScsiPreflight::NeedsWriteData {
                    offset,
                    byte_len,
                    fua,
                    ignore_payload: false,
                })
            }
        }
        ScsiCdb::ModeSelect6 { param_list_len, .. } => {
            let byte_len = usize::from(param_list_len);
            if byte_len == 0 {
                Ok(ScsiPreflight::Immediate(cdb))
            } else {
                Ok(ScsiPreflight::NeedsWriteData {
                    offset: 0,
                    byte_len,
                    fua: false,
                    ignore_payload: true,
                })
            }
        }
        ScsiCdb::ModeSelect10 { param_list_len, .. } => {
            let byte_len = usize::from(param_list_len);
            if byte_len == 0 {
                Ok(ScsiPreflight::Immediate(cdb))
            } else {
                Ok(ScsiPreflight::NeedsWriteData {
                    offset: 0,
                    byte_len,
                    fua: false,
                    ignore_payload: true,
                })
            }
        }
        other => Ok(ScsiPreflight::Immediate(other)),
    }
}

/// Executes an immediate SCSI command (no Data-Out phase).
pub async fn execute_immediate(
    device: Arc<dyn BlockDevice>,
    lun: u64,
    cdb: ScsiCdb,
    target_iqn: &str,
    client_id: Option<i64>,
    tsih: u16,
    max_burst_length: u32,
) -> (ScsiOutcome, u64) {
    if lun != 0 {
        return match cdb {
            ScsiCdb::Inquiry {
                evpd: false,
                page_code: 0,
                alloc_len,
            } => {
                // SPC-4 §6.4.2: INQUIRY to unsupported LUN returns PQ=011b (0x7F)
                let ctx = InquiryContext {
                    target_iqn,
                    client_id,
                    tsih,
                    max_burst_length,
                    device: device.as_ref(),
                };
                match handle_inquiry(&ctx, false, 0, alloc_len) {
                    Ok(mut data) => {
                        if let Some(first) = data.first_mut() {
                            *first = 0x7F;
                        }
                        (ScsiOutcome::GoodData(data), 0)
                    }
                    Err(s) => (ScsiOutcome::CheckCondition(s), 0),
                }
            }
            ScsiCdb::ReportLuns { alloc_len, .. } => (
                ScsiOutcome::GoodData(luns::handle_report_luns(alloc_len)),
                0,
            ),
            ScsiCdb::RequestSense { alloc_len, .. } => {
                let mut sense = SenseData::no_sense().to_fixed_bytes().to_vec();
                sense.truncate(usize::from(alloc_len));
                (ScsiOutcome::GoodData(sense), 0)
            }
            _ => (
                ScsiOutcome::CheckCondition(SenseData::logical_unit_not_supported()),
                0,
            ),
        };
    }

    match cdb {
        ScsiCdb::TestUnitReady
        | ScsiCdb::StartStopUnit { .. }
        | ScsiCdb::PreventAllowMediumRemoval { .. }
        | ScsiCdb::ModeSelect6 { .. }
        | ScsiCdb::ModeSelect10 { .. } => (ScsiOutcome::GoodData(Vec::new()), 0),

        ScsiCdb::RequestSense { alloc_len, .. } => {
            let mut sense = SenseData::no_sense().to_fixed_bytes().to_vec();
            sense.truncate(usize::from(alloc_len));
            (ScsiOutcome::GoodData(sense), 0)
        }

        ScsiCdb::Inquiry {
            evpd,
            page_code,
            alloc_len,
        } => {
            let ctx = InquiryContext {
                target_iqn,
                client_id,
                tsih,
                max_burst_length,
                device: device.as_ref(),
            };
            match handle_inquiry(&ctx, evpd, page_code, alloc_len) {
                Ok(data) => (ScsiOutcome::GoodData(data), 0),
                Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
            }
        }

        ScsiCdb::ModeSense6 {
            dbd,
            pc,
            page_code,
            alloc_len,
            ..
        } => match mode::handle_mode_sense_6(device.as_ref(), dbd, pc, page_code, alloc_len) {
            Ok(data) => (ScsiOutcome::GoodData(data), 0),
            Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
        },

        ScsiCdb::ModeSense10 {
            dbd,
            pc,
            page_code,
            alloc_len,
            ..
        } => match mode::handle_mode_sense_10(device.as_ref(), dbd, pc, page_code, alloc_len) {
            Ok(data) => (ScsiOutcome::GoodData(data), 0),
            Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
        },

        ScsiCdb::ReadCapacity10 => (
            ScsiOutcome::GoodData(capacity::handle_read_capacity_10(device.as_ref())),
            0,
        ),

        ScsiCdb::ReadCapacity16 { alloc_len } => (
            ScsiOutcome::GoodData(capacity::handle_read_capacity_16(
                device.as_ref(),
                alloc_len,
            )),
            0,
        ),

        ScsiCdb::Read10 {
            lba,
            transfer_blocks,
            ..
        } => match rw::check_lba_range(device.as_ref(), u64::from(lba), u64::from(transfer_blocks))
        {
            Ok((offset, len)) => match rw::exec_read(device, offset, len).await {
                Ok(buf) => (ScsiOutcome::GoodData(buf), len as u64),
                Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
            },
            Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
        },

        ScsiCdb::Read16 {
            lba,
            transfer_blocks,
            ..
        } => match rw::check_lba_range(device.as_ref(), lba, u64::from(transfer_blocks)) {
            Ok((offset, len)) => match rw::exec_read(device, offset, len).await {
                Ok(buf) => (ScsiOutcome::GoodData(buf), len as u64),
                Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
            },
            Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
        },

        ScsiCdb::Write10 { fua, .. } | ScsiCdb::Write16 { fua, .. } => {
            // Only reaches here when transfer_blocks == 0
            if fua {
                match rw::exec_flush(device).await {
                    Ok(()) => (ScsiOutcome::GoodData(Vec::new()), 0),
                    Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
                }
            } else {
                (ScsiOutcome::GoodData(Vec::new()), 0)
            }
        }

        ScsiCdb::Verify10 {
            lba,
            verification_len,
        } => {
            match rw::check_lba_range(device.as_ref(), u64::from(lba), u64::from(verification_len))
            {
                Ok(_) => (ScsiOutcome::GoodData(Vec::new()), 0),
                Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
            }
        }

        ScsiCdb::Verify16 {
            lba,
            verification_len,
        } => match rw::check_lba_range(device.as_ref(), lba, u64::from(verification_len)) {
            Ok(_) => (ScsiOutcome::GoodData(Vec::new()), 0),
            Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
        },

        ScsiCdb::SynchronizeCache10 { lba, num_blocks } => {
            if num_blocks > 0
                && rw::check_lba_range(device.as_ref(), u64::from(lba), u64::from(num_blocks))
                    .is_err()
            {
                return (
                    ScsiOutcome::CheckCondition(SenseData::lba_out_of_range()),
                    0,
                );
            }
            match rw::exec_flush(device).await {
                Ok(()) => (ScsiOutcome::GoodData(Vec::new()), 0),
                Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
            }
        }

        ScsiCdb::SynchronizeCache16 { lba, num_blocks } => {
            if num_blocks > 0
                && rw::check_lba_range(device.as_ref(), lba, u64::from(num_blocks)).is_err()
            {
                return (
                    ScsiOutcome::CheckCondition(SenseData::lba_out_of_range()),
                    0,
                );
            }
            match rw::exec_flush(device).await {
                Ok(()) => (ScsiOutcome::GoodData(Vec::new()), 0),
                Err(sense) => (ScsiOutcome::CheckCondition(sense), 0),
            }
        }

        ScsiCdb::ReportLuns { alloc_len, .. } => (
            ScsiOutcome::GoodData(luns::handle_report_luns(alloc_len)),
            0,
        ),

        ScsiCdb::InvalidServiceAction { .. } => (
            ScsiOutcome::CheckCondition(SenseData::invalid_field_in_cdb()),
            0,
        ),

        ScsiCdb::Unsupported(_) => (
            ScsiOutcome::CheckCondition(SenseData::invalid_command_operation_code()),
            0,
        ),
    }
}

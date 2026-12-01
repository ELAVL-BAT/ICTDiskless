//! SBC-3 READ (10/16), WRITE (10/16), VERIFY (10/16), and SYNCHRONIZE CACHE (10/16) helpers.

use crate::scsi::sense::SenseData;
use ictd_storage::{BlockDevice, StorageError};
use std::sync::Arc;

/// Computes byte `(offset, len)` for `(lba, blocks)` and validates against `device.size()`.
pub fn check_lba_range(
    device: &dyn BlockDevice,
    lba: u64,
    blocks: u64,
) -> Result<(u64, usize), SenseData> {
    let lbs = u64::from(device.logical_block_size().max(512));
    let offset = lba
        .checked_mul(lbs)
        .ok_or_else(SenseData::lba_out_of_range)?;
    let byte_len_u64 = blocks
        .checked_mul(lbs)
        .ok_or_else(SenseData::lba_out_of_range)?;
    let end = offset
        .checked_add(byte_len_u64)
        .ok_or_else(SenseData::lba_out_of_range)?;
    if end > device.size() {
        return Err(SenseData::lba_out_of_range());
    }
    let byte_len = usize::try_from(byte_len_u64).map_err(|_| SenseData::lba_out_of_range())?;
    Ok((offset, byte_len))
}

/// Validates a WRITE request before transferring Data-Out (read-only + LBA bounds).
pub fn validate_write(
    device: &dyn BlockDevice,
    lba: u64,
    blocks: u64,
) -> Result<(u64, usize), SenseData> {
    if device.is_read_only() {
        return Err(SenseData::write_protected());
    }
    check_lba_range(device, lba, blocks)
}

/// Executes `BlockDevice::read_at` on `tokio::task::spawn_blocking`.
pub async fn exec_read(
    device: Arc<dyn BlockDevice>,
    offset: u64,
    len: usize,
) -> Result<Vec<u8>, SenseData> {
    if len == 0 {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || {
        let mut buf = vec![0u8; len];
        device.read_at(offset, &mut buf).map_err(|e| match e {
            StorageError::OutOfBounds { .. } => SenseData::lba_out_of_range(),
            _ => SenseData::medium_read_error(),
        })?;
        Ok(buf)
    })
    .await
    .map_err(|_| SenseData::medium_read_error())?
}

/// Executes `BlockDevice::write_at` (and `flush` when `fua` is true) on `tokio::task::spawn_blocking`.
pub async fn exec_write(
    device: Arc<dyn BlockDevice>,
    offset: u64,
    data: Vec<u8>,
    fua: bool,
) -> Result<(), SenseData> {
    if data.is_empty() {
        if fua {
            return exec_flush(device).await;
        }
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        device.write_at(offset, &data).map_err(|e| match e {
            StorageError::ReadOnly => SenseData::write_protected(),
            StorageError::OutOfBounds { .. } => SenseData::lba_out_of_range(),
            _ => SenseData::medium_write_error(),
        })?;
        if fua {
            device
                .flush()
                .map_err(|_| SenseData::medium_write_error())?;
        }
        Ok(())
    })
    .await
    .map_err(|_| SenseData::medium_write_error())?
}

/// Executes `BlockDevice::flush` on `tokio::task::spawn_blocking`.
pub async fn exec_flush(device: Arc<dyn BlockDevice>) -> Result<(), SenseData> {
    tokio::task::spawn_blocking(move || device.flush().map_err(|_| SenseData::medium_write_error()))
        .await
        .map_err(|_| SenseData::medium_write_error())?
}

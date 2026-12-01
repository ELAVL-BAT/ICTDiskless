//! Core `BlockDevice` trait, `StorageError`, and positional IO helpers (§9.6.1).

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::windows::fs::FileExt;
use std::path::PathBuf;
use thiserror::Error;

/// Storage engine errors.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("device is read-only")]
    ReadOnly,
    #[error("IO out of bounds: offset={offset}, len={len}")]
    OutOfBounds { offset: u64, len: usize },
    #[error("unaligned IO: offset={offset}, len={len}")]
    Unaligned { offset: u64, len: usize },
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("invalid VHDX image: {0}")]
    InvalidVhdx(String),
    #[error("VHDX has pending log and needs normalization: {0}")]
    PendingLog(PathBuf),
    #[error("VHDX chain broken at {child}: {reason}")]
    ChainBroken { child: PathBuf, reason: String },
    #[error("unsupported storage feature: {0}")]
    Unsupported(String),
    #[error("corrupt writeback overlay: {0}")]
    CorruptOverlay(String),
    #[error("Win32 API error: {0}")]
    WinApi(#[from] ictd_winapi::WinApiError),
}

/// Synchronous block device abstraction (§9.6.1).
pub trait BlockDevice: Send + Sync {
    /// Logical block size exposed over SCSI (MVP: always 512).
    fn logical_block_size(&self) -> u32;
    /// Physical block size hint (4096 typical).
    fn physical_block_size(&self) -> u32;
    /// Size of the virtual disk in bytes (multiple of logical_block_size).
    fn size(&self) -> u64;
    /// Read exactly `buf.len()` bytes at byte `offset`. Offset/len must be aligned to `logical_block_size`.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), StorageError>;
    /// Write exactly `buf.len()` bytes at byte `offset`. Returns `Err(StorageError::ReadOnly)` for read-only devices.
    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), StorageError>;
    /// Make previous writes durable (honored per device policy).
    fn flush(&self) -> Result<(), StorageError>;
    /// Returns `true` if this device rejects writes.
    fn is_read_only(&self) -> bool;
}

/// Computes the SHA-256 digest over the entire virtual disk in 1 MiB chunks.
pub fn sha256_device(dev: &dyn BlockDevice) -> Result<[u8; 32], StorageError> {
    const ONE_MIB: usize = 1024 * 1024;
    let lbs = dev.logical_block_size().max(1) as usize;
    let chunk_size = if ONE_MIB >= lbs {
        (ONE_MIB / lbs) * lbs
    } else {
        lbs
    };

    let total_size = dev.size();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; chunk_size];
    let mut offset = 0u64;

    while offset < total_size {
        let remaining = (total_size - offset) as usize;
        let to_read = remaining.min(chunk_size);
        let slice = &mut buf[..to_read];
        dev.read_at(offset, slice)?;
        hasher.update(slice);
        offset += to_read as u64;
    }

    Ok(hasher.finalize().into())
}

/// Validates alignment to `logical_block_size` and bounds against `size`.
pub(crate) fn validate_io(
    offset: u64,
    len: usize,
    size: u64,
    logical_block_size: u32,
) -> Result<(), StorageError> {
    let lbs = u64::from(logical_block_size);
    if lbs == 0 {
        return Err(StorageError::Unsupported(
            "logical block size cannot be zero".into(),
        ));
    }
    if !offset.is_multiple_of(lbs) || !(len as u64).is_multiple_of(lbs) {
        return Err(StorageError::Unaligned { offset, len });
    }
    let Some(end) = offset.checked_add(len as u64) else {
        return Err(StorageError::OutOfBounds { offset, len });
    };
    if end > size {
        return Err(StorageError::OutOfBounds { offset, len });
    }
    Ok(())
}

/// Reads `buf.len()` bytes from `file` starting at `offset` using Windows `seek_read`.
pub(crate) fn seek_read_exact(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "unexpected EOF during seek_read",
                ));
            }
            Ok(n) => {
                offset = offset.checked_add(n as u64).ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidInput, "file offset overflow")
                })?;
                buf = &mut buf[n..];
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Writes all bytes in `buf` to `file` starting at `offset` using Windows `seek_write`.
pub(crate) fn seek_write_all(file: &File, mut offset: u64, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match file.seek_write(buf, offset) {
            Ok(0) => {
                return Err(io::Error::new(
                    ErrorKind::WriteZero,
                    "write_zero during seek_write",
                ));
            }
            Ok(n) => {
                offset = offset.checked_add(n as u64).ok_or_else(|| {
                    io::Error::new(ErrorKind::InvalidInput, "file offset overflow")
                })?;
                buf = &buf[n..];
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zero::ZeroDevice;

    #[test]
    fn sha256_zero_device_matches_sha256_of_zeros() {
        let size = 2 * 1024 * 1024 + 512;
        let dev = ZeroDevice::new(size, 512, 4096);
        let actual = sha256_device(&dev).unwrap();

        let expected: [u8; 32] = Sha256::digest(vec![0u8; size as usize]).into();
        assert_eq!(actual, expected);
    }

    #[test]
    fn validate_io_checks_alignment_and_bounds() {
        assert!(matches!(
            validate_io(1, 512, 4096, 512),
            Err(StorageError::Unaligned { .. })
        ));
        assert!(matches!(
            validate_io(0, 513, 4096, 512),
            Err(StorageError::Unaligned { .. })
        ));
        assert!(matches!(
            validate_io(4096, 512, 4096, 512),
            Err(StorageError::OutOfBounds { .. })
        ));
        assert!(validate_io(3584, 512, 4096, 512).is_ok());
        assert!(validate_io(4096, 0, 4096, 512).is_ok());
    }
}

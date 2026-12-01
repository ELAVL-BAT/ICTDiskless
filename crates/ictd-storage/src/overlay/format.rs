//! `.wb` writeback overlay header format and companion path helpers (§9.6.4).

use crate::device::StorageError;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const WB_MAGIC: &[u8; 8] = b"ICTDWB01";
pub const WB_VERSION: u32 = 1;
pub const WB_HEADER_SIZE: usize = 4096;
pub const WB_FLAG_PERSISTENT: u32 = 0x01;
pub const WB_FLAG_SESSION: u32 = 0x02;

/// Operational mode for an `OverlayDevice` (§9.6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayMode {
    /// Discarded on next boot; `flush()` is a no-op for performance.
    Restore,
    /// Retained across reboots; `flush()` calls `sync_all()` on `.wb` and `.wbj`.
    Persistent,
    /// Used for Phase 7 install/edit sessions; durable like `Persistent`.
    Session,
}

impl OverlayMode {
    #[must_use]
    pub const fn is_durable(self) -> bool {
        matches!(self, Self::Persistent | Self::Session)
    }

    #[must_use]
    pub const fn to_flags(self) -> u32 {
        match self {
            Self::Restore => 0,
            Self::Persistent => WB_FLAG_PERSISTENT,
            Self::Session => WB_FLAG_PERSISTENT | WB_FLAG_SESSION,
        }
    }
}

/// Decoded 4096-byte `.wb` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WbHeader {
    pub version: u32,
    pub cluster_size: u32,
    pub virtual_size: u64,
    pub lower_id: [u8; 32],
    pub created_utc: i64,
    pub flags: u32,
}

impl WbHeader {
    #[must_use]
    pub fn encode(&self) -> [u8; WB_HEADER_SIZE] {
        let mut buf = [0u8; WB_HEADER_SIZE];
        buf[0..8].copy_from_slice(WB_MAGIC);
        buf[8..12].copy_from_slice(&self.version.to_le_bytes());
        buf[12..16].copy_from_slice(&self.cluster_size.to_le_bytes());
        buf[16..24].copy_from_slice(&self.virtual_size.to_le_bytes());
        buf[24..56].copy_from_slice(&self.lower_id);
        buf[56..64].copy_from_slice(&self.created_utc.to_le_bytes());
        buf[64..68].copy_from_slice(&self.flags.to_le_bytes());
        buf
    }

    pub fn decode(buf: &[u8]) -> Result<Self, StorageError> {
        if buf.len() < WB_HEADER_SIZE {
            return Err(StorageError::CorruptOverlay(format!(
                "overlay header too short ({} < {WB_HEADER_SIZE})",
                buf.len()
            )));
        }
        if &buf[0..8] != WB_MAGIC {
            return Err(StorageError::CorruptOverlay(
                "missing ICTDWB01 magic in overlay header".into(),
            ));
        }
        let version = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        if version != WB_VERSION {
            return Err(StorageError::CorruptOverlay(format!(
                "unsupported overlay version {version} (expected {WB_VERSION})"
            )));
        }
        let cluster_size = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        let virtual_size = u64::from_le_bytes(buf[16..24].try_into().unwrap_or([0; 8]));
        let mut lower_id = [0u8; 32];
        lower_id.copy_from_slice(&buf[24..56]);
        let created_utc = i64::from_le_bytes(buf[56..64].try_into().unwrap_or([0; 8]));
        let flags = u32::from_le_bytes([buf[64], buf[65], buf[66], buf[67]]);

        Ok(Self {
            version,
            cluster_size,
            virtual_size,
            lower_id,
            created_utc,
            flags,
        })
    }
}

/// Derives the `.wbj` journal path from a `.wb` overlay path.
#[must_use]
pub fn wbj_path_for(wb_path: &Path) -> PathBuf {
    if wb_path.extension().and_then(|e| e.to_str()) == Some("wb") {
        wb_path.with_extension("wbj")
    } else {
        let mut s = OsString::from(wb_path.as_os_str());
        s.push(".wbj");
        PathBuf::from(s)
    }
}

/// Derives the `.wbm` bitmap checkpoint path from a `.wb` overlay path.
#[must_use]
pub fn wbm_path_for(wb_path: &Path) -> PathBuf {
    if wb_path.extension().and_then(|e| e.to_str()) == Some("wb") {
        wb_path.with_extension("wbm")
    } else {
        let mut s = OsString::from(wb_path.as_os_str());
        s.push(".wbm");
        PathBuf::from(s)
    }
}

/// Derives the temporary `.wbm.tmp` path used during atomic checkpointing.
#[must_use]
pub fn wbm_tmp_path_for(wb_path: &Path) -> PathBuf {
    let wbm = wbm_path_for(wb_path);
    let mut s = OsString::from(wbm.as_os_str());
    s.push(".tmp");
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip_and_companion_paths() {
        let hdr = WbHeader {
            version: WB_VERSION,
            cluster_size: 4096,
            virtual_size: 80 * 1024 * 1024 * 1024,
            lower_id: [0xABu8; 32],
            created_utc: 1_700_000_000,
            flags: OverlayMode::Persistent.to_flags(),
        };
        let raw = hdr.encode();
        let decoded = WbHeader::decode(&raw).unwrap();
        assert_eq!(decoded, hdr);

        assert_eq!(
            wbj_path_for(Path::new(r"D:\clients\0001\writeback.wb")),
            PathBuf::from(r"D:\clients\0001\writeback.wbj")
        );
        assert_eq!(
            wbm_path_for(Path::new(r"D:\clients\0001\writeback.wb")),
            PathBuf::from(r"D:\clients\0001\writeback.wbm")
        );
    }
}

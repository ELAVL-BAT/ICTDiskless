//! Lazy 1 MiB sector bitmap block cache and sector run coalescing (§9.6.2, MS-VHDX §2.2.6).

use crate::device::{seek_read_exact, StorageError};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fs::File;
use std::sync::Arc;

pub const SECTOR_BITMAP_BLOCK_SIZE: usize = 1024 * 1024;

/// Thread-safe lazy cache of 1 MiB VHDX sector bitmap blocks keyed by `chunk_index`.
#[derive(Debug, Default)]
pub struct SectorBitmapCache {
    blocks: RwLock<HashMap<u64, Arc<Vec<u8>>>>,
}

impl SectorBitmapCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the cached 1 MiB sector bitmap block for `chunk_index`, loading it from `file`
    /// at `file_offset` if not yet cached.
    pub fn get_or_load(
        &self,
        chunk_index: u64,
        file: &File,
        file_offset: u64,
    ) -> Result<Arc<Vec<u8>>, StorageError> {
        if let Some(cached) = self.blocks.read().get(&chunk_index).cloned() {
            return Ok(cached);
        }

        let mut buf = vec![0u8; SECTOR_BITMAP_BLOCK_SIZE];
        seek_read_exact(file, file_offset, &mut buf)?;
        let arc = Arc::new(buf);

        let mut guard = self.blocks.write();
        let entry = guard.entry(chunk_index).or_insert_with(|| arc.clone());
        Ok(entry.clone())
    }
}

/// Checks whether logical sector `sector_in_chunk` is marked present (1) in `bitmap`.
#[must_use]
pub fn is_sector_present(bitmap: &[u8], sector_in_chunk: u64) -> bool {
    let byte_idx = (sector_in_chunk / 8) as usize;
    let bit_idx = (sector_in_chunk % 8) as u8;
    bitmap
        .get(byte_idx)
        .is_some_and(|b| (b >> bit_idx) & 1 != 0)
}

/// Sets logical sector `sector_in_chunk` as present (1) in `bitmap`.
pub fn set_sector_present(bitmap: &mut [u8], sector_in_chunk: u64) {
    let byte_idx = (sector_in_chunk / 8) as usize;
    let bit_idx = (sector_in_chunk % 8) as u8;
    if let Some(byte) = bitmap.get_mut(byte_idx) {
        *byte |= 1u8 << bit_idx;
    }
}

/// A contiguous run of sectors with identical presence state inside a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectorRun {
    /// Start sector relative to `first_sector_in_block`.
    pub start_sector_offset: u64,
    /// Number of contiguous logical sectors in this run.
    pub sector_count: u64,
    /// `true` if present in this VHDX file, `false` if delegating to parent.
    pub present: bool,
}

/// Coalesces consecutive sectors in `[start_sector_in_chunk .. start_sector_in_chunk + sector_count)`
/// into runs of identical presence bits.
#[must_use]
pub fn coalesce_sector_runs(
    bitmap: &[u8],
    start_sector_in_chunk: u64,
    sector_count: u64,
) -> Vec<SectorRun> {
    if sector_count == 0 {
        return Vec::new();
    }

    let mut runs = Vec::new();
    let mut cur_present = is_sector_present(bitmap, start_sector_in_chunk);
    let mut run_start = 0u64;

    for i in 1..sector_count {
        let p = is_sector_present(bitmap, start_sector_in_chunk + i);
        if p != cur_present {
            runs.push(SectorRun {
                start_sector_offset: run_start,
                sector_count: i - run_start,
                present: cur_present,
            });
            cur_present = p;
            run_start = i;
        }
    }

    runs.push(SectorRun {
        start_sector_offset: run_start,
        sector_count: sector_count - run_start,
        present: cur_present,
    });

    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_bit_ordering_and_coalescing() {
        let mut bm = vec![0u8; 4];
        // Sectors 0, 1, 2 present; 3, 4 absent; 5, 6, 7, 8 present
        for s in [0, 1, 2, 5, 6, 7, 8] {
            set_sector_present(&mut bm, s);
        }
        assert_eq!(bm[0], 0b1110_0111);
        assert_eq!(bm[1], 0b0000_0001);

        let runs = coalesce_sector_runs(&bm, 0, 10);
        assert_eq!(
            runs,
            vec![
                SectorRun {
                    start_sector_offset: 0,
                    sector_count: 3,
                    present: true,
                },
                SectorRun {
                    start_sector_offset: 3,
                    sector_count: 2,
                    present: false,
                },
                SectorRun {
                    start_sector_offset: 5,
                    sector_count: 4,
                    present: true,
                },
                SectorRun {
                    start_sector_offset: 9,
                    sector_count: 1,
                    present: false,
                },
            ]
        );
    }
}

//! `.wbj` append-only cluster journal and `.wbm` full bitmap checkpoint (§9.6.4).

use crate::device::StorageError;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

pub const JOURNAL_RECORD_SIZE: usize = 12;
pub const WBM_MAGIC: &[u8; 8] = b"ICTDWBM1";

/// Compact in-memory presence bitmap for overlay clusters (1 bit per cluster).
#[derive(Debug, Clone)]
pub struct ClusterBitmap {
    num_clusters: u64,
    words: Vec<u64>,
}

impl ClusterBitmap {
    #[must_use]
    pub fn new(num_clusters: u64) -> Self {
        let word_count = (num_clusters.div_ceil(64)) as usize;
        Self {
            num_clusters,
            words: vec![0u64; word_count],
        }
    }

    #[must_use]
    pub const fn num_clusters(&self) -> u64 {
        self.num_clusters
    }

    #[must_use]
    pub fn get(&self, cluster_idx: u64) -> bool {
        if cluster_idx >= self.num_clusters {
            return false;
        }
        let word_idx = (cluster_idx / 64) as usize;
        let bit_idx = (cluster_idx % 64) as u32;
        (self.words[word_idx] >> bit_idx) & 1 != 0
    }

    pub fn set(&mut self, cluster_idx: u64) {
        if cluster_idx >= self.num_clusters {
            return;
        }
        let word_idx = (cluster_idx / 64) as usize;
        let bit_idx = (cluster_idx % 64) as u32;
        self.words[word_idx] |= 1u64 << bit_idx;
    }

    /// Marks `[first_cluster .. first_cluster + count)` present and returns contiguous runs
    /// of clusters that transitioned from `0` to `1`.
    pub fn set_range_collecting_new(&mut self, first_cluster: u64, count: u64) -> Vec<(u64, u32)> {
        let mut runs = Vec::new();
        let end = first_cluster.saturating_add(count).min(self.num_clusters);
        let mut run_start: Option<u64> = None;
        let mut run_len: u32 = 0;

        for idx in first_cluster..end {
            if !self.get(idx) {
                self.set(idx);
                match run_start {
                    Some(start) if run_len < u32::MAX => {
                        let _ = start;
                        run_len += 1;
                    }
                    Some(start) => {
                        runs.push((start, run_len));
                        run_start = Some(idx);
                        run_len = 1;
                    }
                    None => {
                        run_start = Some(idx);
                        run_len = 1;
                    }
                }
            } else if let Some(start) = run_start.take() {
                runs.push((start, run_len));
                run_len = 0;
            }
        }

        if let Some(start) = run_start {
            runs.push((start, run_len));
        }

        runs
    }

    /// Returns all dirty cluster indices in ascending order.
    #[must_use]
    pub fn dirty_indices(&self) -> Vec<u64> {
        let mut out = Vec::new();
        for (word_idx, &word) in self.words.iter().enumerate() {
            if word == 0 {
                continue;
            }
            let base = (word_idx as u64) * 64;
            let mut w = word;
            while w != 0 {
                let tz = u64::from(w.trailing_zeros());
                let idx = base + tz;
                if idx < self.num_clusters {
                    out.push(idx);
                }
                w &= w - 1;
            }
        }
        out
    }

    /// Serializes the bitmap payload as packed little-endian bytes (`num_clusters.div_ceil(8)` bytes).
    #[must_use]
    pub fn to_packed_bytes(&self) -> Vec<u8> {
        let byte_len = self.num_clusters.div_ceil(8) as usize;
        let mut out = Vec::with_capacity(byte_len);
        for &w in &self.words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.truncate(byte_len);
        out
    }

    /// Restores a `ClusterBitmap` from packed bytes.
    #[must_use]
    pub fn from_packed_bytes(num_clusters: u64, bytes: &[u8]) -> Self {
        let mut bm = Self::new(num_clusters);
        for (i, chunk) in bytes.chunks(8).enumerate() {
            if i >= bm.words.len() {
                break;
            }
            let mut arr = [0u8; 8];
            arr[..chunk.len()].copy_from_slice(chunk);
            bm.words[i] = u64::from_le_bytes(arr);
        }
        bm
    }
}

/// Encodes one `.wbj` journal record (`u64 first_cluster, u32 count` LE).
#[must_use]
pub fn encode_journal_record(first_cluster: u64, count: u32) -> [u8; JOURNAL_RECORD_SIZE] {
    let mut rec = [0u8; JOURNAL_RECORD_SIZE];
    rec[0..8].copy_from_slice(&first_cluster.to_le_bytes());
    rec[8..12].copy_from_slice(&count.to_le_bytes());
    rec
}

/// Appends encoded journal records to an open `.wbj` file.
pub fn append_journal_records(file: &mut File, runs: &[(u64, u32)]) -> Result<(), StorageError> {
    if runs.is_empty() {
        return Ok(());
    }
    let mut buf = Vec::with_capacity(runs.len() * JOURNAL_RECORD_SIZE);
    for &(first, count) in runs {
        buf.extend_from_slice(&encode_journal_record(first, count));
    }
    file.write_all(&buf)?;
    Ok(())
}

/// Replays `.wbj` records onto `bitmap`, ignoring any incomplete trailing partial record.
/// Returns the number of complete records replayed.
pub fn replay_journal(wbj_path: &Path, bitmap: &mut ClusterBitmap) -> Result<u64, StorageError> {
    if !wbj_path.exists() {
        return Ok(0);
    }
    let mut f = File::open(wbj_path)?;
    let mut data = Vec::new();
    f.read_to_end(&mut data)?;

    let remainder = data.len() % JOURNAL_RECORD_SIZE;
    if remainder != 0 {
        tracing::warn!(
            path = %wbj_path.display(),
            trailing_bytes = remainder,
            "ignoring incomplete trailing overlay journal record"
        );
    }

    let num_clusters = bitmap.num_clusters();
    let complete_bytes = data.len() - remainder;
    let mut replayed = 0u64;

    for rec in data[..complete_bytes].as_chunks::<JOURNAL_RECORD_SIZE>().0 {
        let first = u64::from_le_bytes(rec[0..8].try_into().unwrap_or([0; 8]));
        let count = u32::from_le_bytes(rec[8..12].try_into().unwrap_or([0; 4]));
        let end = first
            .checked_add(u64::from(count))
            .ok_or_else(|| StorageError::CorruptOverlay("journal cluster range overflow".into()))?;
        if end > num_clusters {
            return Err(StorageError::CorruptOverlay(format!(
                "journal record out of bounds: first={first}, count={count}, num_clusters={num_clusters}"
            )));
        }
        for c in first..end {
            bitmap.set(c);
        }
        replayed += 1;
    }

    Ok(replayed)
}

/// Atomically writes a full `.wbm` bitmap checkpoint (`.wbm.tmp` + `sync_all` + rename).
pub fn write_checkpoint(
    wbm_path: &Path,
    wbm_tmp_path: &Path,
    bitmap: &ClusterBitmap,
) -> Result<(), StorageError> {
    let packed = bitmap.to_packed_bytes();
    let mut payload = Vec::with_capacity(16 + packed.len() + 4);
    payload.extend_from_slice(WBM_MAGIC);
    payload.extend_from_slice(&bitmap.num_clusters().to_le_bytes());
    payload.extend_from_slice(&packed);
    let crc = crc32c::crc32c(&payload);
    payload.extend_from_slice(&crc.to_le_bytes());

    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(wbm_tmp_path)?;
        f.write_all(&payload)?;
        f.sync_all()?;
    }

    if wbm_path.exists() {
        let _ = fs::remove_file(wbm_path);
    }
    fs::rename(wbm_tmp_path, wbm_path)?;
    Ok(())
}

/// Loads a `.wbm` bitmap checkpoint if present and valid.
pub fn load_checkpoint(
    wbm_path: &Path,
    expected_num_clusters: u64,
) -> Result<Option<ClusterBitmap>, StorageError> {
    if !wbm_path.exists() {
        return Ok(None);
    }
    let data = fs::read(wbm_path)?;
    let expected_packed_len = expected_num_clusters.div_ceil(8) as usize;
    let expected_total_len = 16 + expected_packed_len + 4;
    if data.len() != expected_total_len {
        return Err(StorageError::CorruptOverlay(format!(
            "checkpoint size mismatch: expected {expected_total_len}, got {}",
            data.len()
        )));
    }
    if &data[0..8] != WBM_MAGIC {
        return Err(StorageError::CorruptOverlay(
            "missing ICTDWBM1 magic in checkpoint".into(),
        ));
    }
    let num_clusters = u64::from_le_bytes(data[8..16].try_into().unwrap_or([0; 8]));
    if num_clusters != expected_num_clusters {
        return Err(StorageError::CorruptOverlay(format!(
            "checkpoint cluster count mismatch: expected {expected_num_clusters}, got {num_clusters}"
        )));
    }

    let body = &data[..16 + expected_packed_len];
    let expected_crc = u32::from_le_bytes(
        data[16 + expected_packed_len..expected_total_len]
            .try_into()
            .unwrap_or([0; 4]),
    );
    let actual_crc = crc32c::crc32c(body);
    if actual_crc != expected_crc {
        return Err(StorageError::CorruptOverlay(format!(
            "checkpoint CRC32C mismatch: expected {expected_crc:#010x}, got {actual_crc:#010x}"
        )));
    }

    let packed = &data[16..16 + expected_packed_len];
    Ok(Some(ClusterBitmap::from_packed_bytes(num_clusters, packed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn journal_ignores_incomplete_trailing_record() {
        let dir = TempDir::new().unwrap();
        let wbj = dir.path().join("test.wbj");
        let wbm = dir.path().join("test.wbm");
        let wbm_tmp = dir.path().join("test.wbm.tmp");

        let mut bm = ClusterBitmap::new(100);
        bm.set(1);
        bm.set(2);
        write_checkpoint(&wbm, &wbm_tmp, &bm).unwrap();

        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&wbj)
            .unwrap();
        append_journal_records(&mut f, &[(10, 3), (50, 2)]).unwrap();
        // Simulate crash mid-write (5 trailing bytes)
        f.write_all(&[0xDE, 0xAD, 0xBE, 0xEF, 0x01]).unwrap();
        f.sync_all().unwrap();
        drop(f);

        let mut restored = load_checkpoint(&wbm, 100).unwrap().unwrap();
        let count = replay_journal(&wbj, &mut restored).unwrap();
        assert_eq!(count, 2);
        assert_eq!(restored.dirty_indices(), vec![1, 2, 10, 11, 12, 50, 51]);
    }
}

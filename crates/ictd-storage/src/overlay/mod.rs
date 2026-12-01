//! Writeback overlay (`OverlayDevice`, L2 `.wb` + `.wbj` + `.wbm`, §9.6.4).

pub mod format;
pub mod journal;

use format::{wbj_path_for, wbm_path_for, wbm_tmp_path_for};
pub use format::{OverlayMode, WbHeader, WB_HEADER_SIZE};
use journal::{
    append_journal_records, load_checkpoint, replay_journal, write_checkpoint, ClusterBitmap,
};

use crate::device::{seek_read_exact, seek_write_all, validate_io, BlockDevice, StorageError};
use parking_lot::{Mutex, RwLock};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const RMW_STRIPE_COUNT: usize = 256;
const JOURNAL_CHECKPOINT_RECORDS: u64 = 4096;

struct JournalState {
    file: File,
    records_since_checkpoint: u64,
}

/// Read-write sparse writeback overlay layered on top of a lower `BlockDevice`.
pub struct OverlayDevice {
    wb_path: PathBuf,
    wbm_path: PathBuf,
    wbm_tmp_path: PathBuf,
    wb_file: File,
    lower: Arc<dyn BlockDevice>,
    mode: OverlayMode,
    cluster_size: u32,
    virtual_size: u64,
    bitmap: RwLock<ClusterBitmap>,
    journal: Mutex<JournalState>,
    rmw_locks: [Mutex<()>; RMW_STRIPE_COUNT],
}

impl OverlayDevice {
    /// Opens an existing `.wb` overlay or creates a new one if missing.
    /// If `lower_id` (or disk geometry) mismatches an existing overlay, it is discarded and recreated
    /// with a warning log.
    pub fn open_or_create(
        wb_path: &Path,
        lower: Arc<dyn BlockDevice>,
        lower_id: [u8; 32],
        mode: OverlayMode,
        cluster_size: u32,
    ) -> Result<Self, StorageError> {
        let lbs = lower.logical_block_size();
        if cluster_size == 0 || !cluster_size.is_power_of_two() || !cluster_size.is_multiple_of(lbs)
        {
            return Err(StorageError::Unsupported(format!(
                "invalid overlay cluster_size {cluster_size} for logical_block_size {lbs}"
            )));
        }

        let virtual_size = lower.size();
        let num_clusters = virtual_size.div_ceil(u64::from(cluster_size));
        let wbj_path = wbj_path_for(wb_path);
        let wbm_path = wbm_path_for(wb_path);
        let wbm_tmp_path = wbm_tmp_path_for(wb_path);

        if wb_path.exists() {
            match Self::try_open_existing(
                wb_path,
                &wbj_path,
                &wbm_path,
                &lower,
                lower_id,
                mode,
                cluster_size,
                virtual_size,
                num_clusters,
            )? {
                Some(dev) => return Ok(dev),
                None => {
                    Self::reset_files(wb_path)?;
                }
            }
        }

        if let Some(parent) = wb_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let wb_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(wb_path)?;

        if let Err(err) = ictd_winapi::set_sparse_file(&wb_file) {
            tracing::warn!(
                path = %wb_path.display(),
                error = %err,
                "filesystem does not support sparse files; continuing without FSCTL_SET_SPARSE"
            );
        }

        let header = WbHeader {
            version: format::WB_VERSION,
            cluster_size,
            virtual_size,
            lower_id,
            created_utc: chrono::Utc::now().timestamp(),
            flags: mode.to_flags(),
        };
        seek_write_all(&wb_file, 0, &header.encode())?;

        let wbj_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&wbj_path)?;

        if mode.is_durable() {
            wb_file.sync_all()?;
            wbj_file.sync_all()?;
        }

        Ok(Self {
            wb_path: wb_path.to_path_buf(),
            wbm_path,
            wbm_tmp_path,
            wb_file,
            lower,
            mode,
            cluster_size,
            virtual_size,
            bitmap: RwLock::new(ClusterBitmap::new(num_clusters)),
            journal: Mutex::new(JournalState {
                file: wbj_file,
                records_since_checkpoint: 0,
            }),
            rmw_locks: std::array::from_fn(|_| Mutex::new(())),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn try_open_existing(
        wb_path: &Path,
        wbj_path: &Path,
        wbm_path: &Path,
        lower: &Arc<dyn BlockDevice>,
        lower_id: [u8; 32],
        mode: OverlayMode,
        cluster_size: u32,
        virtual_size: u64,
        num_clusters: u64,
    ) -> Result<Option<Self>, StorageError> {
        let wb_file = OpenOptions::new().read(true).write(true).open(wb_path)?;
        let file_len = wb_file.metadata()?.len();
        if file_len < WB_HEADER_SIZE as u64 {
            return Err(StorageError::CorruptOverlay(format!(
                "overlay file {} truncated ({file_len} bytes)",
                wb_path.display()
            )));
        }

        let mut hdr_buf = vec![0u8; WB_HEADER_SIZE];
        seek_read_exact(&wb_file, 0, &mut hdr_buf)?;
        let hdr = WbHeader::decode(&hdr_buf)?;

        if hdr.lower_id != lower_id {
            tracing::warn!(
                path = %wb_path.display(),
                "overlay lower_id mismatch (base image changed); discarding and recreating overlay"
            );
            return Ok(None);
        }
        if hdr.cluster_size != cluster_size || hdr.virtual_size != virtual_size {
            tracing::warn!(
                path = %wb_path.display(),
                old_cluster = hdr.cluster_size,
                new_cluster = cluster_size,
                old_size = hdr.virtual_size,
                new_size = virtual_size,
                "overlay geometry mismatch; discarding and recreating overlay"
            );
            return Ok(None);
        }

        let mut bitmap = load_checkpoint(wbm_path, num_clusters)?
            .unwrap_or_else(|| ClusterBitmap::new(num_clusters));
        let replayed = replay_journal(wbj_path, &mut bitmap)?;

        let mut wbj_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(wbj_path)?;
        // Seek to end of valid complete records (truncate any incomplete trailing bytes)
        let valid_wbj_len = wbj_file.metadata()?.len();
        let rem = valid_wbj_len % (journal::JOURNAL_RECORD_SIZE as u64);
        if rem != 0 {
            wbj_file.set_len(valid_wbj_len - rem)?;
        }
        wbj_file.seek(SeekFrom::End(0))?;

        Ok(Some(Self {
            wb_path: wb_path.to_path_buf(),
            wbm_path: wbm_path.to_path_buf(),
            wbm_tmp_path: wbm_tmp_path_for(wb_path),
            wb_file,
            lower: Arc::clone(lower),
            mode,
            cluster_size,
            virtual_size,
            bitmap: RwLock::new(bitmap),
            journal: Mutex::new(JournalState {
                file: wbj_file,
                records_since_checkpoint: replayed,
            }),
            rmw_locks: std::array::from_fn(|_| Mutex::new(())),
        }))
    }

    /// Removes `.wb`, `.wbj`, `.wbm` (and `.wbm.tmp`) if present.
    pub fn reset_files(wb_path: &Path) -> Result<(), StorageError> {
        for path in [
            wb_path.to_path_buf(),
            wbj_path_for(wb_path),
            wbm_path_for(wb_path),
            wbm_tmp_path_for(wb_path),
        ] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(StorageError::Io(e)),
            }
        }
        Ok(())
    }

    /// Returns `(byte_offset, cluster_bytes)` for every dirty cluster in ascending order (for Phase 7 commit).
    pub fn iter_dirty_clusters(&self) -> Result<Vec<(u64, Vec<u8>)>, StorageError> {
        let dirty = self.bitmap.read().dirty_indices();
        let cs = u64::from(self.cluster_size);
        let mut out = Vec::with_capacity(dirty.len());

        for cluster_idx in dirty {
            let offset = cluster_idx * cs;
            let len = cs.min(self.virtual_size - offset) as usize;
            let mut buf = vec![0u8; len];
            seek_read_exact(&self.wb_file, WB_HEADER_SIZE as u64 + offset, &mut buf)?;
            out.push((offset, buf));
        }

        Ok(out)
    }

    /// Writes a full `.wbm` checkpoint and truncates `.wbj`.
    pub fn checkpoint(&self) -> Result<(), StorageError> {
        let mut j = self.journal.lock();
        let snapshot = self.bitmap.read().clone();
        self.checkpoint_locked(&mut j, &snapshot)
    }

    fn checkpoint_locked(
        &self,
        j: &mut JournalState,
        snapshot: &ClusterBitmap,
    ) -> Result<(), StorageError> {
        write_checkpoint(&self.wbm_path, &self.wbm_tmp_path, snapshot)?;
        j.file.set_len(0)?;
        j.file.seek(SeekFrom::Start(0))?;
        if self.mode.is_durable() {
            j.file.sync_all()?;
        }
        j.records_since_checkpoint = 0;
        Ok(())
    }

    /// Returns the path to the `.wb` file.
    #[must_use]
    pub fn wb_path(&self) -> &Path {
        &self.wb_path
    }

    /// Returns the operational mode of this overlay.
    #[must_use]
    pub fn mode(&self) -> OverlayMode {
        self.mode
    }

    fn mark_clusters_dirty(&self, first_cluster: u64, count: u64) -> Result<(), StorageError> {
        let mut j = self.journal.lock();
        let newly_dirty = {
            let mut bm = self.bitmap.write();
            bm.set_range_collecting_new(first_cluster, count)
        };
        if newly_dirty.is_empty() {
            return Ok(());
        }
        append_journal_records(&mut j.file, &newly_dirty)?;
        j.records_since_checkpoint += newly_dirty.len() as u64;

        if self.mode.is_durable() && j.records_since_checkpoint >= JOURNAL_CHECKPOINT_RECORDS {
            let snapshot = self.bitmap.read().clone();
            self.checkpoint_locked(&mut j, &snapshot)?;
        }
        Ok(())
    }

    fn write_partial_cluster(
        &self,
        cluster_idx: u64,
        offset_in_cluster: usize,
        data: &[u8],
    ) -> Result<(), StorageError> {
        let cs = u64::from(self.cluster_size);
        let cluster_disk_off = cluster_idx * cs;
        let cluster_valid_len = cs.min(self.virtual_size - cluster_disk_off) as usize;

        let stripe = (cluster_idx % RMW_STRIPE_COUNT as u64) as usize;
        let _rmw_guard = self.rmw_locks[stripe].lock();

        let already_present = self.bitmap.read().get(cluster_idx);
        if already_present {
            seek_write_all(
                &self.wb_file,
                WB_HEADER_SIZE as u64 + cluster_disk_off + offset_in_cluster as u64,
                data,
            )?;
            return Ok(());
        }

        let mut cluster_buf = vec![0u8; cluster_valid_len];
        self.lower.read_at(cluster_disk_off, &mut cluster_buf)?;
        cluster_buf[offset_in_cluster..offset_in_cluster + data.len()].copy_from_slice(data);
        seek_write_all(
            &self.wb_file,
            WB_HEADER_SIZE as u64 + cluster_disk_off,
            &cluster_buf,
        )?;
        self.mark_clusters_dirty(cluster_idx, 1)?;
        Ok(())
    }
}

impl BlockDevice for OverlayDevice {
    fn logical_block_size(&self) -> u32 {
        self.lower.logical_block_size()
    }

    fn physical_block_size(&self) -> u32 {
        self.lower.physical_block_size()
    }

    fn size(&self) -> u64 {
        self.virtual_size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), StorageError> {
        validate_io(
            offset,
            buf.len(),
            self.virtual_size,
            self.lower.logical_block_size(),
        )?;
        if buf.is_empty() {
            return Ok(());
        }

        let cs = u64::from(self.cluster_size);
        let end_offset = offset + buf.len() as u64;
        let first_cluster = offset / cs;
        let last_cluster = (end_offset - 1) / cs;

        // Snapshot coalesced present/absent byte runs under a brief bitmap read lock.
        let mut runs: Vec<(u64, usize, bool)> = Vec::new();
        {
            let bm = self.bitmap.read();
            let mut cur_present = bm.get(first_cluster);
            let mut run_start = offset;

            for c in (first_cluster + 1)..=last_cluster {
                let p = bm.get(c);
                if p != cur_present {
                    let boundary = c * cs;
                    runs.push((run_start, (boundary - run_start) as usize, cur_present));
                    run_start = boundary;
                    cur_present = p;
                }
            }
            runs.push((run_start, (end_offset - run_start) as usize, cur_present));
        }

        let mut buf_pos = 0usize;
        for (run_offset, run_len, present) in runs {
            let dst = &mut buf[buf_pos..buf_pos + run_len];
            if present {
                seek_read_exact(&self.wb_file, WB_HEADER_SIZE as u64 + run_offset, dst)?;
            } else {
                self.lower.read_at(run_offset, dst)?;
            }
            buf_pos += run_len;
        }

        Ok(())
    }

    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), StorageError> {
        validate_io(
            offset,
            buf.len(),
            self.virtual_size,
            self.lower.logical_block_size(),
        )?;
        if buf.is_empty() {
            return Ok(());
        }

        let cs = u64::from(self.cluster_size);
        let mut cur_off = offset;
        let mut buf_pos = 0usize;

        while buf_pos < buf.len() {
            let cluster_idx = cur_off / cs;
            let off_in_cluster = (cur_off % cs) as usize;
            let cluster_valid_len = cs.min(self.virtual_size - cluster_idx * cs) as usize;
            let remaining = buf.len() - buf_pos;

            if off_in_cluster == 0 && remaining >= cluster_valid_len {
                // Coalesce as many consecutive fully-covered clusters as possible into one write.
                let mut full_bytes = 0usize;
                let mut full_clusters = 0u64;
                let mut scan_cluster = cluster_idx;
                while buf_pos + full_bytes < buf.len() {
                    let valid = cs.min(self.virtual_size - scan_cluster * cs) as usize;
                    if buf.len() - (buf_pos + full_bytes) < valid {
                        break;
                    }
                    full_bytes += valid;
                    full_clusters += 1;
                    scan_cluster += 1;
                }

                seek_write_all(
                    &self.wb_file,
                    WB_HEADER_SIZE as u64 + cur_off,
                    &buf[buf_pos..buf_pos + full_bytes],
                )?;
                self.mark_clusters_dirty(cluster_idx, full_clusters)?;

                cur_off += full_bytes as u64;
                buf_pos += full_bytes;
            } else {
                let take = remaining.min(cluster_valid_len - off_in_cluster);
                self.write_partial_cluster(
                    cluster_idx,
                    off_in_cluster,
                    &buf[buf_pos..buf_pos + take],
                )?;
                cur_off += take as u64;
                buf_pos += take;
            }
        }

        Ok(())
    }

    fn flush(&self) -> Result<(), StorageError> {
        if !self.mode.is_durable() {
            return Ok(());
        }
        let j = self.journal.lock();
        self.wb_file.sync_all()?;
        j.file.sync_all()?;
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rawfile::RawFileDevice;
    use proptest::prelude::*;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn lower_id_mismatch_discards_and_recreates_overlay() {
        let dir = TempDir::new().unwrap();
        let wb_path = dir.path().join("client.wb");

        let base_img = dir.path().join("base.img");
        File::create(&base_img).unwrap().set_len(65536).unwrap();
        let lower: Arc<dyn BlockDevice> = Arc::new(RawFileDevice::open(&base_img, true).unwrap());

        let id1 = [1u8; 32];
        let ov1 = OverlayDevice::open_or_create(
            &wb_path,
            Arc::clone(&lower),
            id1,
            OverlayMode::Persistent,
            4096,
        )
        .unwrap();
        ov1.write_at(512, &[0xABu8; 512]).unwrap();
        ov1.flush().unwrap();
        drop(ov1);

        // Reopen with same id -> data persists
        let ov2 = OverlayDevice::open_or_create(
            &wb_path,
            Arc::clone(&lower),
            id1,
            OverlayMode::Persistent,
            4096,
        )
        .unwrap();
        let mut buf = [0u8; 512];
        ov2.read_at(512, &mut buf).unwrap();
        assert_eq!(buf, [0xABu8; 512]);
        drop(ov2);

        // Reopen with different lower_id -> discarded and recreated empty
        let id2 = [2u8; 32];
        let ov3 = OverlayDevice::open_or_create(
            &wb_path,
            Arc::clone(&lower),
            id2,
            OverlayMode::Persistent,
            4096,
        )
        .unwrap();
        ov3.read_at(512, &mut buf).unwrap();
        assert_eq!(buf, [0u8; 512]);
        assert!(ov3.iter_dirty_clusters().unwrap().is_empty());
    }

    #[test]
    fn overlay_journal_crash_recovery_preserves_committed_clusters() {
        let dir = TempDir::new().unwrap();
        let wb_path = dir.path().join("edit.wb");

        let base_img = dir.path().join("base.img");
        {
            let mut f = File::create(&base_img).unwrap();
            let pattern: Vec<u8> = (0..65536).map(|i| (i % 251) as u8).collect();
            f.write_all(&pattern).unwrap();
            f.sync_all().unwrap();
        }
        let lower: Arc<dyn BlockDevice> = Arc::new(RawFileDevice::open(&base_img, true).unwrap());
        let id = [0x55u8; 32];

        let ov = OverlayDevice::open_or_create(
            &wb_path,
            Arc::clone(&lower),
            id,
            OverlayMode::Session,
            4096,
        )
        .unwrap();
        ov.write_at(0, &[0x11u8; 4096]).unwrap();
        ov.checkpoint().unwrap();
        ov.write_at(4096 + 512, &[0x22u8; 1024]).unwrap();
        ov.flush().unwrap();
        drop(ov);

        // Append garbage partial record to .wbj to simulate crash mid-append
        {
            let mut jf = OpenOptions::new()
                .append(true)
                .open(wbj_path_for(&wb_path))
                .unwrap();
            jf.write_all(&[1, 2, 3, 4, 5, 6, 7]).unwrap();
            jf.sync_all().unwrap();
        }

        let reopened = OverlayDevice::open_or_create(
            &wb_path,
            Arc::clone(&lower),
            id,
            OverlayMode::Session,
            4096,
        )
        .unwrap();

        let mut b0 = [0u8; 4096];
        reopened.read_at(0, &mut b0).unwrap();
        assert!(b0.iter().all(|&b| b == 0x11));

        let mut b1 = [0u8; 4096];
        reopened.read_at(4096, &mut b1).unwrap();
        assert!(b1[512..1536].iter().all(|&b| b == 0x22));
        // Untouched bytes inside cluster 1 must come from base_img!
        assert_eq!(b1[0], ((4096) % 251) as u8);
        assert_eq!(b1[1536], ((4096 + 1536) % 251) as u8);

        let dirty = reopened.iter_dirty_clusters().unwrap();
        assert_eq!(dirty.len(), 2);
        assert_eq!(dirty[0].0, 0);
        assert_eq!(dirty[1].0, 4096);
    }

    #[derive(Debug, Clone)]
    enum Op {
        Write {
            sector: usize,
            len_sectors: usize,
            byte: u8,
        },
        Read {
            sector: usize,
            len_sectors: usize,
        },
        Reopen,
    }

    fn op_strategy(total_sectors: usize) -> impl Strategy<Value = Op> {
        prop_oneof![
            4 => (0..total_sectors, 1usize..=16, any::<u8>()).prop_map(move |(s, l, b)| {
                let len = l.min(total_sectors - s);
                Op::Write { sector: s, len_sectors: len, byte: b }
            }),
            4 => (0..total_sectors, 1usize..=16).prop_map(move |(s, l)| {
                let len = l.min(total_sectors - s);
                Op::Read { sector: s, len_sectors: len }
            }),
            1 => Just(Op::Reopen),
        ]
    }

    proptest! {
        #[test]
        fn overlay_matches_reference_disk_across_rmw_and_reopens(
            ops in prop::collection::vec(op_strategy(128), 1..80)
        ) {
            let dir = TempDir::new().unwrap();
            let wb_path = dir.path().join("prop.wb");
            let base_path = dir.path().join("base.img");

            let disk_size = 128 * 512; // 64 KiB = 16 clusters of 4 KiB
            let mut ref_disk: Vec<u8> = (0..disk_size).map(|i| (i % 199) as u8).collect();
            std::fs::write(&base_path, &ref_disk).unwrap();

            let lower: Arc<dyn BlockDevice> = Arc::new(RawFileDevice::open(&base_path, true).unwrap());
            let lower_id = [0x9Au8; 32];
            let mut ov = OverlayDevice::open_or_create(
                &wb_path,
                Arc::clone(&lower),
                lower_id,
                OverlayMode::Persistent,
                4096,
            ).unwrap();

            for op in ops {
                match op {
                    Op::Write { sector, len_sectors, byte } => {
                        let off = sector * 512;
                        let len = len_sectors * 512;
                        let data = vec![byte; len];
                        ov.write_at(off as u64, &data).unwrap();
                        ref_disk[off..off + len].copy_from_slice(&data);
                    }
                    Op::Read { sector, len_sectors } => {
                        let off = sector * 512;
                        let len = len_sectors * 512;
                        let mut got = vec![0u8; len];
                        ov.read_at(off as u64, &mut got).unwrap();
                        prop_assert_eq!(&got[..], &ref_disk[off..off + len]);
                    }
                    Op::Reopen => {
                        ov.flush().unwrap();
                        drop(ov);
                        ov = OverlayDevice::open_or_create(
                            &wb_path,
                            Arc::clone(&lower),
                            lower_id,
                            OverlayMode::Persistent,
                            4096,
                        ).unwrap();
                    }
                }
            }

            // Full disk verification
            let mut full_got = vec![0u8; disk_size];
            ov.read_at(0, &mut full_got).unwrap();
            prop_assert_eq!(full_got, ref_disk);
        }
    }
}

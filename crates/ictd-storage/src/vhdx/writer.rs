//! Offline VHDX v1 writer (`create_dynamic` and `create_differencing`, §9.6.3).

use crate::device::{seek_write_all, BlockDevice, StorageError};
use crate::vhdx::bat::{
    bitmap_bat_index, chunk_ratio, data_blocks, min_bat_entries, payload_bat_index, BatEntry,
    ONE_MIB, PAYLOAD_BLOCK_FULLY_PRESENT, PAYLOAD_BLOCK_PARTIALLY_PRESENT, SB_BLOCK_PRESENT,
};
use crate::vhdx::bitmap::{set_sector_present, SECTOR_BITMAP_BLOCK_SIZE};
use crate::vhdx::chain::VhdxChain;
use crate::vhdx::guid::{format_guid_le_braced, REGION_BAT, REGION_METADATA, ZERO_GUID};
use crate::vhdx::header::{
    encode_file_identifier, encode_header, VhdxHeader, HEADER1_OFFSET, HEADER2_OFFSET,
};
use crate::vhdx::metadata::{encode_metadata_region, FileParameters, VhdxMetadata};
use crate::vhdx::region::{
    encode_region_table, RegionEntry, REGION_TABLE1_OFFSET, REGION_TABLE2_OFFSET,
};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

const DYNAMIC_BLOCK_SIZE: u32 = 32 * 1024 * 1024;
const DIFFERENCING_BLOCK_SIZE: u32 = 2 * 1024 * 1024;
const CREATOR_STR: &str = "ICTDiskless";

fn validate_sector_geometry(
    virtual_size: u64,
    logical_sector: u32,
    physical_sector: u32,
) -> Result<(), StorageError> {
    if logical_sector != 512 && logical_sector != 4096 {
        return Err(StorageError::Unsupported(format!(
            "unsupported logical sector size {logical_sector} (expected 512 or 4096)"
        )));
    }
    if physical_sector != 512 && physical_sector != 4096 {
        return Err(StorageError::Unsupported(format!(
            "unsupported physical sector size {physical_sector} (expected 512 or 4096)"
        )));
    }
    if physical_sector < logical_sector {
        return Err(StorageError::Unsupported(
            "physical sector size cannot be smaller than logical sector size".into(),
        ));
    }
    if !virtual_size.is_multiple_of(u64::from(logical_sector)) {
        return Err(StorageError::Unaligned {
            offset: virtual_size,
            len: 0,
        });
    }
    Ok(())
}

fn temp_vhdx_path(out: &Path) -> PathBuf {
    let mut name = OsString::from(out.file_name().unwrap_or_default());
    name.push(".tmp");
    out.with_file_name(name)
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn strip_verbatim_prefix(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

fn compute_relative_path(from_dir: &Path, to_file: &Path) -> Option<String> {
    let abs_from = std::path::absolute(from_dir).ok()?;
    let abs_to = std::path::absolute(to_file).ok()?;

    let mut from_comps = abs_from.components().peekable();
    let mut to_comps = abs_to.components().peekable();

    // Must share the same prefix (drive letter) if any
    match (from_comps.peek(), to_comps.peek()) {
        (Some(Component::Prefix(a)), Some(Component::Prefix(b))) => {
            if a.as_os_str().to_string_lossy().to_ascii_lowercase()
                != b.as_os_str().to_string_lossy().to_ascii_lowercase()
            {
                return None;
            }
            from_comps.next();
            to_comps.next();
        }
        (Some(Component::Prefix(_)), _) | (_, Some(Component::Prefix(_))) => return None,
        _ => {}
    }

    let from_vec: Vec<_> = from_comps.collect();
    let to_vec: Vec<_> = to_comps.collect();

    let mut common = 0usize;
    while common < from_vec.len() && common < to_vec.len() {
        let same = match (&from_vec[common], &to_vec[common]) {
            (Component::Normal(a), Component::Normal(b)) => {
                a.to_string_lossy().to_ascii_lowercase() == b.to_string_lossy().to_ascii_lowercase()
            }
            (a, b) => a == b,
        };
        if !same {
            break;
        }
        common += 1;
    }

    let mut rel_parts: Vec<String> = Vec::new();
    for comp in &from_vec[common..] {
        if matches!(comp, Component::Normal(_)) {
            rel_parts.push("..".to_string());
        }
    }
    for comp in &to_vec[common..] {
        if let Component::Normal(s) = comp {
            rel_parts.push(s.to_string_lossy().into_owned());
        }
    }

    if rel_parts.is_empty() {
        None
    } else {
        Some(rel_parts.join(r"\"))
    }
}

fn write_vhdx_prelude(
    file: &File,
    metadata: &VhdxMetadata,
    parent_pairs: Option<&[(&str, &str)]>,
    bat_region_len: u32,
) -> Result<(), StorageError> {
    // 0 .. 64 KiB: File Type Identifier
    let file_id = encode_file_identifier(CREATOR_STR);
    seek_write_all(file, 0, &file_id)?;

    // Dual headers (LogGuid = 0, 1 MiB log region at 1 MiB)
    let file_write_guid = Uuid::new_v4().to_bytes_le();
    let data_write_guid = Uuid::new_v4().to_bytes_le();
    let h1 = VhdxHeader {
        sequence_number: 1,
        file_write_guid,
        data_write_guid,
        log_guid: ZERO_GUID,
        log_version: 0,
        version: 1,
        log_length: ONE_MIB as u32,
        log_offset: ONE_MIB,
    };
    let mut h2 = h1.clone();
    h2.sequence_number = 2;

    seek_write_all(file, HEADER1_OFFSET, &encode_header(&h1))?;
    seek_write_all(file, HEADER2_OFFSET, &encode_header(&h2))?;

    // Dual Region Tables
    let region_table = encode_region_table(&[
        RegionEntry {
            guid: REGION_METADATA,
            file_offset: 2 * ONE_MIB,
            length: ONE_MIB as u32,
            required: 1,
        },
        RegionEntry {
            guid: REGION_BAT,
            file_offset: 3 * ONE_MIB,
            length: bat_region_len,
            required: 1,
        },
    ]);
    seek_write_all(file, REGION_TABLE1_OFFSET, &region_table)?;
    seek_write_all(file, REGION_TABLE2_OFFSET, &region_table)?;

    // Log region (1 MiB .. 2 MiB): zeroed (bat write / set_len covers gaps, write explicit 1 MiB zeros)
    let zero_1mib = vec![0u8; ONE_MIB as usize];
    seek_write_all(file, ONE_MIB, &zero_1mib)?;

    // Metadata region (2 MiB .. 3 MiB)
    let meta_bytes = encode_metadata_region(metadata, parent_pairs);
    seek_write_all(file, 2 * ONE_MIB, &meta_bytes)?;

    Ok(())
}

/// Creates a dynamic VHDX v1 file offline by streaming `source` (32 MiB blocks, §9.6.3).
pub fn create_dynamic(
    out: &Path,
    virtual_size: u64,
    logical_sector: u32,
    physical_sector: u32,
    source: &dyn BlockDevice,
    progress: Option<&(dyn Fn(u8) + Send + Sync)>,
) -> Result<(), StorageError> {
    validate_sector_geometry(virtual_size, logical_sector, physical_sector)?;
    if source.size() != virtual_size {
        return Err(StorageError::InvalidVhdx(format!(
            "source size {} != target virtual_size {virtual_size}",
            source.size()
        )));
    }

    if let Some(parent_dir) = out.parent() {
        if !parent_dir.as_os_str().is_empty() {
            fs::create_dir_all(parent_dir)?;
        }
    }

    let tmp_path = temp_vhdx_path(out);
    let mut guard = TempFileGuard::new(tmp_path.clone());

    let block_size = DYNAMIC_BLOCK_SIZE;
    let cr = chunk_ratio(logical_sector, block_size);
    let num_blocks = data_blocks(virtual_size, block_size);
    let min_entries = min_bat_entries(num_blocks, cr, false);
    let bat_region_len_u64 = (min_entries * 8).div_ceil(ONE_MIB).max(1) * ONE_MIB;
    let bat_region_len = u32::try_from(bat_region_len_u64)
        .map_err(|_| StorageError::Unsupported("BAT region exceeds 4 GiB".into()))?;

    let metadata = VhdxMetadata {
        file_params: FileParameters {
            block_size,
            leave_blocks_allocated: false,
            has_parent: false,
        },
        virtual_disk_size: virtual_size,
        virtual_disk_id: Uuid::new_v4().to_bytes_le(),
        logical_sector_size: logical_sector,
        physical_sector_size: physical_sector,
        parent_locator: None,
    };

    {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)?;

        write_vhdx_prelude(&file, &metadata, None, bat_region_len)?;

        let mut bat = vec![0u64; (bat_region_len_u64 / 8) as usize];
        let mut next_offset = 3 * ONE_MIB + bat_region_len_u64;
        let mut block_buf = vec![0u8; block_size as usize];

        if let Some(cb) = progress {
            cb(0);
        }

        for block_idx in 0..num_blocks {
            let disk_off = block_idx * u64::from(block_size);
            let valid_len = (virtual_size - disk_off).min(u64::from(block_size)) as usize;
            if valid_len < block_buf.len() {
                block_buf[valid_len..].fill(0);
            }
            source.read_at(disk_off, &mut block_buf[..valid_len])?;

            if block_buf[..valid_len].iter().any(|&b| b != 0) {
                seek_write_all(&file, next_offset, &block_buf)?;
                let bat_idx = payload_bat_index(block_idx, cr) as usize;
                bat[bat_idx] = BatEntry {
                    state: PAYLOAD_BLOCK_FULLY_PRESENT,
                    file_offset_mb: next_offset / ONE_MIB,
                }
                .to_raw();
                next_offset += u64::from(block_size);
            }

            if let Some(cb) = progress {
                let pct = (((block_idx + 1) * 100) / num_blocks.max(1)).min(100) as u8;
                cb(pct);
            }
        }

        if num_blocks == 0 {
            if let Some(cb) = progress {
                cb(100);
            }
        }

        let mut bat_bytes = Vec::with_capacity(bat.len() * 8);
        for entry in bat {
            bat_bytes.extend_from_slice(&entry.to_le_bytes());
        }
        seek_write_all(&file, 3 * ONE_MIB, &bat_bytes)?;
        file.sync_all()?;
    }

    if out.exists() {
        let _ = fs::remove_file(out);
    }
    fs::rename(&tmp_path, out)?;
    guard.disarm();
    Ok(())
}

/// Creates a differencing VHDX v1 file offline from dirty `(byte_offset, data)` clusters (2 MiB blocks, §9.6.3).
pub fn create_differencing(
    parent_path: &Path,
    out: &Path,
    dirty_clusters: impl Iterator<Item = (u64, Vec<u8>)>,
    virtual_size: u64,
    logical_sector: u32,
    physical_sector: u32,
) -> Result<(), StorageError> {
    validate_sector_geometry(virtual_size, logical_sector, physical_sector)?;

    let parent = VhdxChain::open(parent_path)?;
    if parent.size() != virtual_size {
        return Err(StorageError::ChainBroken {
            child: out.to_path_buf(),
            reason: format!(
                "differencing virtual_size {virtual_size} != parent size {}",
                parent.size()
            ),
        });
    }
    if parent.logical_sector_size() != logical_sector {
        return Err(StorageError::ChainBroken {
            child: out.to_path_buf(),
            reason: format!(
                "differencing logical_sector {logical_sector} != parent logical_sector {}",
                parent.logical_sector_size()
            ),
        });
    }

    if let Some(out_dir) = out.parent() {
        if !out_dir.as_os_str().is_empty() {
            fs::create_dir_all(out_dir)?;
        }
    }

    let block_size = DIFFERENCING_BLOCK_SIZE;
    let block_size_u64 = u64::from(block_size);
    let lbs = u64::from(logical_sector);
    let cr = chunk_ratio(logical_sector, block_size);
    let num_blocks = data_blocks(virtual_size, block_size);
    let min_entries = min_bat_entries(num_blocks, cr, true);
    let bat_region_len_u64 = (min_entries * 8).div_ceil(ONE_MIB).max(1) * ONE_MIB;
    let bat_region_len = u32::try_from(bat_region_len_u64)
        .map_err(|_| StorageError::Unsupported("BAT region exceeds 4 GiB".into()))?;

    // Partition dirty writes into block-aligned slices grouped by block_idx.
    let mut blocks_map: BTreeMap<u64, Vec<(u64, Vec<u8>)>> = BTreeMap::new();
    for (offset, data) in dirty_clusters {
        if !offset.is_multiple_of(lbs) || !(data.len() as u64).is_multiple_of(lbs) {
            return Err(StorageError::Unaligned {
                offset,
                len: data.len(),
            });
        }
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(StorageError::OutOfBounds {
                offset,
                len: data.len(),
            })?;
        if end > virtual_size {
            return Err(StorageError::OutOfBounds {
                offset,
                len: data.len(),
            });
        }
        if data.is_empty() {
            continue;
        }

        let mut cur_off = offset;
        let mut pos = 0usize;
        while pos < data.len() {
            let block_idx = cur_off / block_size_u64;
            let off_in_block = cur_off % block_size_u64;
            let take = (data.len() - pos).min((block_size_u64 - off_in_block) as usize);
            blocks_map
                .entry(block_idx)
                .or_default()
                .push((off_in_block, data[pos..pos + take].to_vec()));
            cur_off += take as u64;
            pos += take;
        }
    }

    let linkage_str = format_guid_le_braced(parent.data_write_guid());
    let abs_parent = std::path::absolute(parent_path)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| parent_path.to_string_lossy().into_owned());
    let out_dir = out.parent().unwrap_or_else(|| Path::new("."));
    let rel_parent = compute_relative_path(out_dir, parent_path);

    let mut parent_pairs: Vec<(&str, &str)> = Vec::with_capacity(3);
    parent_pairs.push(("parent_linkage", &linkage_str));
    if let Some(rel) = &rel_parent {
        parent_pairs.push(("relative_path", rel));
    }
    parent_pairs.push(("absolute_win32_path", &abs_parent));

    let metadata = VhdxMetadata {
        file_params: FileParameters {
            block_size,
            leave_blocks_allocated: false,
            has_parent: true,
        },
        virtual_disk_size: virtual_size,
        virtual_disk_id: Uuid::new_v4().to_bytes_le(),
        logical_sector_size: logical_sector,
        physical_sector_size: physical_sector,
        parent_locator: None,
    };

    let tmp_path = temp_vhdx_path(out);
    let mut guard = TempFileGuard::new(tmp_path.clone());

    {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)?;

        write_vhdx_prelude(&file, &metadata, Some(&parent_pairs), bat_region_len)?;

        let mut bat = vec![0u64; (bat_region_len_u64 / 8) as usize];
        let mut next_offset = 3 * ONE_MIB + bat_region_len_u64;
        let mut block_buf = vec![0u8; block_size as usize];
        let sectors_per_block = block_size_u64 / lbs;

        let mut cur_chunk_idx: Option<u64> = None;
        let mut chunk_bitmap = vec![0u8; SECTOR_BITMAP_BLOCK_SIZE];
        let mut chunk_has_partial = false;

        let flush_chunk_bitmap = |file: &File,
                                  bat: &mut [u64],
                                  next_offset: &mut u64,
                                  chunk_idx: u64,
                                  chunk_bitmap: &mut [u8],
                                  has_partial: &mut bool|
         -> Result<(), StorageError> {
            if *has_partial {
                seek_write_all(file, *next_offset, chunk_bitmap)?;
                let sb_idx = bitmap_bat_index(chunk_idx, cr) as usize;
                bat[sb_idx] = BatEntry {
                    state: SB_BLOCK_PRESENT,
                    file_offset_mb: *next_offset / ONE_MIB,
                }
                .to_raw();
                *next_offset += ONE_MIB;
                chunk_bitmap.fill(0);
                *has_partial = false;
            }
            Ok(())
        };

        for (block_idx, writes) in blocks_map {
            let chunk_idx = block_idx / cr;
            if let Some(prev_chunk) = cur_chunk_idx {
                if prev_chunk != chunk_idx {
                    flush_chunk_bitmap(
                        &file,
                        &mut bat,
                        &mut next_offset,
                        prev_chunk,
                        &mut chunk_bitmap,
                        &mut chunk_has_partial,
                    )?;
                }
            }
            cur_chunk_idx = Some(chunk_idx);

            let valid_bytes = (virtual_size - block_idx * block_size_u64).min(block_size_u64);
            let valid_sectors = (valid_bytes / lbs) as usize;
            let mut sector_dirty = vec![false; valid_sectors];
            block_buf.fill(0);

            for (off_in_block, data) in writes {
                let start = off_in_block as usize;
                block_buf[start..start + data.len()].copy_from_slice(&data);
                let first_sec = (off_in_block / lbs) as usize;
                let sec_cnt = (data.len() as u64 / lbs) as usize;
                for flag in &mut sector_dirty[first_sec..first_sec + sec_cnt] {
                    *flag = true;
                }
            }

            let all_dirty = sector_dirty.iter().all(|&d| d);
            seek_write_all(&file, next_offset, &block_buf)?;
            let payload_idx = payload_bat_index(block_idx, cr) as usize;

            if all_dirty {
                bat[payload_idx] = BatEntry {
                    state: PAYLOAD_BLOCK_FULLY_PRESENT,
                    file_offset_mb: next_offset / ONE_MIB,
                }
                .to_raw();
            } else {
                bat[payload_idx] = BatEntry {
                    state: PAYLOAD_BLOCK_PARTIALLY_PRESENT,
                    file_offset_mb: next_offset / ONE_MIB,
                }
                .to_raw();
                let base_sector_in_chunk = (block_idx % cr) * sectors_per_block;
                for (sec_off, &dirty) in sector_dirty.iter().enumerate() {
                    if dirty {
                        set_sector_present(
                            &mut chunk_bitmap,
                            base_sector_in_chunk + sec_off as u64,
                        );
                    }
                }
                chunk_has_partial = true;
            }
            next_offset += block_size_u64;
        }

        if let Some(last_chunk) = cur_chunk_idx {
            flush_chunk_bitmap(
                &file,
                &mut bat,
                &mut next_offset,
                last_chunk,
                &mut chunk_bitmap,
                &mut chunk_has_partial,
            )?;
        }

        let mut bat_bytes = Vec::with_capacity(bat.len() * 8);
        for entry in bat {
            bat_bytes.extend_from_slice(&entry.to_le_bytes());
        }
        seek_write_all(&file, 3 * ONE_MIB, &bat_bytes)?;
        file.sync_all()?;
    }

    if out.exists() {
        let _ = fs::remove_file(out);
    }
    fs::rename(&tmp_path, out)?;
    guard.disarm();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::sha256_device;
    use crate::rawfile::RawFileDevice;
    use std::sync::atomic::{AtomicU8, Ordering};
    use tempfile::TempDir;

    #[test]
    fn writer_dynamic_and_two_level_differencing_roundtrip_sha256() {
        let dir = TempDir::new().unwrap();
        // Use 5 MiB size (not a multiple of 2 MiB or 32 MiB) to test partial tail blocks too!
        let virtual_size: u64 = 5 * 1024 * 1024;
        let raw_base_path = dir.path().join("ref_base.img");
        {
            let f = File::create(&raw_base_path).unwrap();
            f.set_len(virtual_size).unwrap();
        }
        let ref_dev = RawFileDevice::open(&raw_base_path, false).unwrap();

        // Populate pattern in base across blocks
        let mut p1 = vec![0u8; 4096];
        for (i, b) in p1.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        ref_dev.write_at(0, &p1).unwrap();
        ref_dev.write_at(4 * 1024 * 1024 + 512, &p1).unwrap();
        ref_dev.flush().unwrap();

        let last_pct = AtomicU8::new(0);
        let v1_path = dir.path().join("v001.vhdx");
        create_dynamic(
            &v1_path,
            virtual_size,
            512,
            4096,
            &ref_dev,
            Some(&|pct| {
                last_pct.store(pct, Ordering::Relaxed);
            }),
        )
        .unwrap();
        assert_eq!(last_pct.load(Ordering::Relaxed), 100);

        let v1_ro = VhdxChain::open(&v1_path).unwrap();
        assert_eq!(
            sha256_device(&*v1_ro).unwrap(),
            sha256_device(&ref_dev).unwrap()
        );

        // Level 1 differencing (partial block + full 2 MiB block)
        let mut full_2m = vec![0x3Cu8; 2 * 1024 * 1024];
        for (i, b) in full_2m.iter_mut().enumerate() {
            *b ^= (i & 0xFF) as u8;
        }
        let partial_patch = vec![0x99u8; 4096];

        // Apply same writes to reference disk
        ref_dev.write_at(0, &full_2m).unwrap(); // Block 0 -> FULLY_PRESENT
        ref_dev
            .write_at(2 * 1024 * 1024 + 4096, &partial_patch)
            .unwrap(); // Block 1 -> PARTIALLY_PRESENT
        ref_dev.flush().unwrap();

        let v2_path = dir.path().join("v002.vhdx");
        create_differencing(
            &v1_path,
            &v2_path,
            vec![(0, full_2m), (2 * 1024 * 1024 + 4096, partial_patch)].into_iter(),
            virtual_size,
            512,
            4096,
        )
        .unwrap();

        let v2_ro = VhdxChain::open(&v2_path).unwrap();
        assert!(v2_ro.has_parent());
        assert_eq!(
            sha256_device(&*v2_ro).unwrap(),
            sha256_device(&ref_dev).unwrap()
        );

        // Level 2 differencing on top of v2 (overlapping partial writes in tail block 2)
        let tail_patch = vec![0xE7u8; 1024];
        ref_dev
            .write_at(4 * 1024 * 1024 + 1024, &tail_patch)
            .unwrap();
        ref_dev.flush().unwrap();

        let v3_path = dir.path().join("v003.vhdx");
        create_differencing(
            &v2_path,
            &v3_path,
            vec![(4 * 1024 * 1024 + 1024, tail_patch)].into_iter(),
            virtual_size,
            512,
            4096,
        )
        .unwrap();

        let v3_ro = VhdxChain::open(&v3_path).unwrap();
        assert_eq!(
            sha256_device(&*v3_ro).unwrap(),
            sha256_device(&ref_dev).unwrap()
        );
    }

    #[test]
    fn overlay_to_differencing_vhdx_commit_roundtrip() {
        use crate::overlay::{OverlayDevice, OverlayMode};
        use crate::zero::ZeroDevice;

        let dir = TempDir::new().unwrap();
        let virtual_size = 4 * 1024 * 1024;
        let zero = ZeroDevice::new(virtual_size, 512, 4096);
        let v1_path = dir.path().join("v001.vhdx");
        create_dynamic(&v1_path, virtual_size, 512, 4096, &zero, None).unwrap();

        let v1_dev = VhdxChain::open(&v1_path).unwrap();
        let wb_path = dir.path().join("edit.wb");
        let overlay = OverlayDevice::open_or_create(
            &wb_path,
            v1_dev,
            [0x77u8; 32],
            OverlayMode::Session,
            4096,
        )
        .unwrap();

        // Sub-cluster + cross-block writes
        overlay.write_at(512, &[0xABu8; 1024]).unwrap();
        overlay
            .write_at(2 * 1024 * 1024 - 4096, &[0xCDu8; 8192])
            .unwrap();
        overlay.flush().unwrap();

        let dirty = overlay.iter_dirty_clusters().unwrap();
        let v2_path = dir.path().join("v002.vhdx");
        create_differencing(
            &v1_path,
            &v2_path,
            dirty.into_iter(),
            virtual_size,
            512,
            4096,
        )
        .unwrap();

        let v2_dev = VhdxChain::open(&v2_path).unwrap();
        assert_eq!(
            sha256_device(&*v2_dev).unwrap(),
            sha256_device(&overlay).unwrap()
        );
    }

    #[test]
    fn vhdx_chain_rejects_broken_linkage_and_pending_log() {
        use crate::vhdx::header::parse_header;
        use crate::zero::ZeroDevice;
        use std::io::{Read, Seek, SeekFrom, Write};

        let dir = TempDir::new().unwrap();
        let virtual_size = 2 * 1024 * 1024;
        let zero = ZeroDevice::new(virtual_size, 512, 4096);
        let parent_path = dir.path().join("parent.vhdx");
        create_dynamic(&parent_path, virtual_size, 512, 4096, &zero, None).unwrap();

        let child_path = dir.path().join("child.vhdx");
        create_differencing(
            &parent_path,
            &child_path,
            std::iter::empty(),
            virtual_size,
            512,
            4096,
        )
        .unwrap();

        // Modify parent's DataWriteGuid in both headers -> child linkage must fail!
        {
            let mut f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&parent_path)
                .unwrap();
            let mut h2_buf = [0u8; 4096];
            f.seek(SeekFrom::Start(HEADER2_OFFSET)).unwrap();
            f.read_exact(&mut h2_buf).unwrap();
            let mut hdr = parse_header(&h2_buf).unwrap();
            hdr.data_write_guid[0] ^= 0xFF;
            let encoded = encode_header(&hdr);
            f.seek(SeekFrom::Start(HEADER1_OFFSET)).unwrap();
            f.write_all(&encoded).unwrap();
            f.seek(SeekFrom::Start(HEADER2_OFFSET)).unwrap();
            f.write_all(&encoded).unwrap();
            f.sync_all().unwrap();
        }
        assert!(matches!(
            VhdxChain::open(&child_path),
            Err(StorageError::ChainBroken { .. })
        ));

        // Set LogGuid != 0 on parent -> PendingLog
        {
            let mut f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&parent_path)
                .unwrap();
            let mut h2_buf = [0u8; 4096];
            f.seek(SeekFrom::Start(HEADER2_OFFSET)).unwrap();
            f.read_exact(&mut h2_buf).unwrap();
            let mut hdr = parse_header(&h2_buf).unwrap();
            hdr.log_guid = [0x42u8; 16];
            let encoded = encode_header(&hdr);
            f.seek(SeekFrom::Start(HEADER1_OFFSET)).unwrap();
            f.write_all(&encoded).unwrap();
            f.seek(SeekFrom::Start(HEADER2_OFFSET)).unwrap();
            f.write_all(&encoded).unwrap();
            f.sync_all().unwrap();
        }
        assert!(matches!(
            VhdxChain::open(&parent_path),
            Err(StorageError::PendingLog(_))
        ));
    }
}

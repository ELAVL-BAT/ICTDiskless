//! `VhdxDevice`, `VhdxChain` recursive chain opener, and `detect_firmware` (§9.6.2, §9.10.1).

use crate::device::{seek_read_exact, validate_io, BlockDevice, StorageError};
use crate::vhdx::bat::{
    bitmap_bat_index, chunk_ratio, data_blocks, min_bat_entries, payload_bat_index, BatEntry,
    ONE_MIB, PAYLOAD_BLOCK_FULLY_PRESENT, PAYLOAD_BLOCK_NOT_PRESENT,
    PAYLOAD_BLOCK_PARTIALLY_PRESENT, PAYLOAD_BLOCK_UNDEFINED, PAYLOAD_BLOCK_UNMAPPED,
    PAYLOAD_BLOCK_ZERO, SB_BLOCK_PRESENT,
};
use crate::vhdx::bitmap::{coalesce_sector_runs, SectorBitmapCache};
use crate::vhdx::guid::format_guid_le;
use crate::vhdx::header::{
    parse_file_identifier, select_current_header, VhdxHeader, HEADER1_OFFSET, HEADER2_OFFSET,
    HEADER_SIZE,
};
use crate::vhdx::log::ensure_no_pending_log;
use crate::vhdx::metadata::{parse_metadata_region, VhdxMetadata};
use crate::vhdx::parent::{resolve_parent_path, verify_parent_linkage};
use crate::vhdx::region::{
    select_region_table, REGION_TABLE1_OFFSET, REGION_TABLE2_OFFSET, REGION_TABLE_SIZE,
};
use ictd_common::FirmwareKind;
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FILE_SHARE_READ: u32 = 1;
const MAX_CHAIN_DEPTH: usize = 64;

/// Read-only VHDX v1 virtual disk layer implementing `BlockDevice`.
#[derive(Debug)]
pub struct VhdxDevice {
    path: PathBuf,
    file: File,
    header: VhdxHeader,
    metadata: VhdxMetadata,
    bat: Vec<u64>,
    chunk_ratio: u64,
    bitmaps: SectorBitmapCache,
    parent: Option<Arc<VhdxDevice>>,
}

impl VhdxDevice {
    /// Returns the VHDX header `DataWriteGuid` in MS-VHDX mixed-endian byte form.
    #[must_use]
    pub fn data_write_guid(&self) -> [u8; 16] {
        self.header.data_write_guid
    }

    /// Returns the VHDX header `DataWriteGuid` formatted as a lowercase hyphenated UUID string.
    #[must_use]
    pub fn data_write_guid_str(&self) -> String {
        format_guid_le(self.header.data_write_guid)
    }

    /// Returns `true` if this VHDX is a differencing disk with a parent.
    #[must_use]
    pub fn has_parent(&self) -> bool {
        self.metadata.file_params.has_parent
    }

    /// Returns the logical sector size in bytes (512 or 4096).
    #[must_use]
    pub fn logical_sector_size(&self) -> u32 {
        self.metadata.logical_sector_size
    }

    /// Returns the physical sector size in bytes (512 or 4096).
    #[must_use]
    pub fn physical_sector_size(&self) -> u32 {
        self.metadata.physical_sector_size
    }

    /// Returns the VHDX block size in bytes.
    #[must_use]
    pub fn block_size(&self) -> u32 {
        self.metadata.file_params.block_size
    }

    /// Returns the file path of this VHDX layer.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the opened parent layer if this is a differencing VHDX.
    #[must_use]
    pub fn parent(&self) -> Option<&Arc<VhdxDevice>> {
        self.parent.as_ref()
    }
}

impl BlockDevice for VhdxDevice {
    fn logical_block_size(&self) -> u32 {
        self.metadata.logical_sector_size
    }

    fn physical_block_size(&self) -> u32 {
        self.metadata.physical_sector_size
    }

    fn size(&self) -> u64 {
        self.metadata.virtual_disk_size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), StorageError> {
        validate_io(
            offset,
            buf.len(),
            self.metadata.virtual_disk_size,
            self.metadata.logical_sector_size,
        )?;

        let block_size = u64::from(self.metadata.file_params.block_size);
        let lbs = u64::from(self.metadata.logical_sector_size);
        let mut cur_offset = offset;
        let mut buf_pos = 0usize;

        while buf_pos < buf.len() {
            let block_idx = cur_offset / block_size;
            let offset_in_block = cur_offset % block_size;
            let remaining = buf.len() - buf_pos;
            let chunk_len = remaining.min((block_size - offset_in_block) as usize);
            let dst = &mut buf[buf_pos..buf_pos + chunk_len];

            let bat_idx = payload_bat_index(block_idx, self.chunk_ratio) as usize;
            let raw_entry = *self.bat.get(bat_idx).ok_or_else(|| {
                StorageError::InvalidVhdx(format!("BAT index {bat_idx} out of bounds"))
            })?;
            let entry = BatEntry::from_raw(raw_entry);

            match entry.state {
                PAYLOAD_BLOCK_FULLY_PRESENT => {
                    if entry.file_offset_mb == 0 {
                        return Err(StorageError::InvalidVhdx(format!(
                            "FULLY_PRESENT block {block_idx} has zero file_offset_mb"
                        )));
                    }
                    let file_off = entry
                        .file_offset_bytes()
                        .checked_add(offset_in_block)
                        .ok_or_else(|| StorageError::InvalidVhdx("file offset overflow".into()))?;
                    seek_read_exact(&self.file, file_off, dst)?;
                }
                PAYLOAD_BLOCK_PARTIALLY_PRESENT => {
                    let parent = self.parent.as_ref().ok_or_else(|| {
                        StorageError::InvalidVhdx(format!(
                            "PARTIALLY_PRESENT block {block_idx} in disk without parent"
                        ))
                    })?;
                    if entry.file_offset_mb == 0 {
                        return Err(StorageError::InvalidVhdx(format!(
                            "PARTIALLY_PRESENT block {block_idx} has zero file_offset_mb"
                        )));
                    }

                    let chunk_idx = block_idx / self.chunk_ratio;
                    let sb_bat_idx = bitmap_bat_index(chunk_idx, self.chunk_ratio) as usize;
                    let sb_raw = *self.bat.get(sb_bat_idx).ok_or_else(|| {
                        StorageError::InvalidVhdx(format!(
                            "bitmap BAT index {sb_bat_idx} out of bounds"
                        ))
                    })?;
                    let sb_entry = BatEntry::from_raw(sb_raw);
                    if sb_entry.state != SB_BLOCK_PRESENT || sb_entry.file_offset_mb == 0 {
                        return Err(StorageError::InvalidVhdx(format!(
                            "missing sector bitmap block for PARTIALLY_PRESENT block {block_idx}"
                        )));
                    }

                    let bitmap = self.bitmaps.get_or_load(
                        chunk_idx,
                        &self.file,
                        sb_entry.file_offset_bytes(),
                    )?;

                    let sectors_per_block = block_size / lbs;
                    let first_sector_in_block = offset_in_block / lbs;
                    let sector_count = (chunk_len as u64) / lbs;
                    let start_sector_in_chunk =
                        (block_idx % self.chunk_ratio) * sectors_per_block + first_sector_in_block;

                    let runs = coalesce_sector_runs(&bitmap, start_sector_in_chunk, sector_count);
                    for run in runs {
                        let byte_off_in_chunk = (run.start_sector_offset * lbs) as usize;
                        let run_bytes = (run.sector_count * lbs) as usize;
                        let run_dst = &mut dst[byte_off_in_chunk..byte_off_in_chunk + run_bytes];

                        if run.present {
                            let file_off = entry.file_offset_bytes()
                                + offset_in_block
                                + (run.start_sector_offset * lbs);
                            seek_read_exact(&self.file, file_off, run_dst)?;
                        } else {
                            let virt_off = cur_offset + (run.start_sector_offset * lbs);
                            parent.read_at(virt_off, run_dst)?;
                        }
                    }
                }
                PAYLOAD_BLOCK_NOT_PRESENT => {
                    if let Some(parent) = &self.parent {
                        parent.read_at(cur_offset, dst)?;
                    } else {
                        dst.fill(0);
                    }
                }
                PAYLOAD_BLOCK_UNDEFINED | PAYLOAD_BLOCK_ZERO | PAYLOAD_BLOCK_UNMAPPED => {
                    // Per MS-VHDX §2.5.1, these states never fall back to the parent.
                    dst.fill(0);
                }
                other => {
                    return Err(StorageError::InvalidVhdx(format!(
                        "invalid BAT payload block state {other} at block {block_idx}"
                    )));
                }
            }

            cur_offset += chunk_len as u64;
            buf_pos += chunk_len;
        }

        Ok(())
    }

    fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<(), StorageError> {
        Err(StorageError::ReadOnly)
    }

    fn flush(&self) -> Result<(), StorageError> {
        Ok(())
    }

    fn is_read_only(&self) -> bool {
        true
    }
}

/// Recursive opener for VHDX image chains with linkage and cycle/depth verification.
pub struct VhdxChain;

impl VhdxChain {
    /// Opens a VHDX file and its entire parent chain read-only (`FILE_SHARE_READ`).
    pub fn open(path: &Path) -> Result<Arc<VhdxDevice>, StorageError> {
        let mut visited = HashSet::new();
        Self::open_recursive(path, 0, &mut visited)
    }

    fn open_recursive(
        path: &Path,
        depth: usize,
        visited: &mut HashSet<PathBuf>,
    ) -> Result<Arc<VhdxDevice>, StorageError> {
        if depth >= MAX_CHAIN_DEPTH {
            return Err(StorageError::ChainBroken {
                child: path.to_path_buf(),
                reason: format!("VHDX parent chain depth exceeded limit ({MAX_CHAIN_DEPTH})"),
            });
        }

        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !visited.insert(canonical.clone()) {
            return Err(StorageError::ChainBroken {
                child: path.to_path_buf(),
                reason: "cycle detected in VHDX parent chain".into(),
            });
        }

        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)?;

        // File Type Identifier (first 520 bytes)
        let mut id_buf = [0u8; 520];
        seek_read_exact(&file, 0, &mut id_buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                StorageError::InvalidVhdx("file truncated in File Type Identifier".into())
            } else {
                StorageError::Io(e)
            }
        })?;
        let _creator = parse_file_identifier(&id_buf)?;

        // Dual headers
        let mut h1 = vec![0u8; HEADER_SIZE];
        let mut h2 = vec![0u8; HEADER_SIZE];
        seek_read_exact(&file, HEADER1_OFFSET, &mut h1)?;
        seek_read_exact(&file, HEADER2_OFFSET, &mut h2)?;
        let header = select_current_header(&h1, &h2)?;

        ensure_no_pending_log(&header, path)?;

        // Dual region tables
        let mut rt1 = vec![0u8; REGION_TABLE_SIZE];
        let mut rt2 = vec![0u8; REGION_TABLE_SIZE];
        seek_read_exact(&file, REGION_TABLE1_OFFSET, &mut rt1)?;
        seek_read_exact(&file, REGION_TABLE2_OFFSET, &mut rt2)?;
        let regions = select_region_table(&rt1, &rt2)?;

        if regions.metadata.length < 64 * 1024 || regions.metadata.length as u64 > ONE_MIB {
            return Err(StorageError::InvalidVhdx(format!(
                "invalid metadata region length {}",
                regions.metadata.length
            )));
        }

        let mut meta_buf = vec![0u8; regions.metadata.length as usize];
        seek_read_exact(&file, regions.metadata.file_offset, &mut meta_buf)?;
        let metadata = parse_metadata_region(&meta_buf)?;

        let cr = chunk_ratio(
            metadata.logical_sector_size,
            metadata.file_params.block_size,
        );
        if cr == 0 {
            return Err(StorageError::InvalidVhdx("chunk_ratio is zero".into()));
        }
        let num_data_blocks =
            data_blocks(metadata.virtual_disk_size, metadata.file_params.block_size);
        let min_entries = min_bat_entries(num_data_blocks, cr, metadata.file_params.has_parent);
        let required_bat_bytes = min_entries
            .checked_mul(8)
            .ok_or_else(|| StorageError::InvalidVhdx("BAT byte size overflow".into()))?;
        if u64::from(regions.bat.length) < required_bat_bytes {
            return Err(StorageError::InvalidVhdx(format!(
                "BAT region too small: {} bytes < required {} bytes",
                regions.bat.length, required_bat_bytes
            )));
        }

        let mut bat_raw = vec![0u8; required_bat_bytes as usize];
        seek_read_exact(&file, regions.bat.file_offset, &mut bat_raw)?;
        let mut bat = Vec::with_capacity(min_entries as usize);
        for &chunk in bat_raw.as_chunks::<8>().0 {
            bat.push(u64::from_le_bytes(chunk));
        }

        let parent = if metadata.file_params.has_parent {
            let locator = metadata.parent_locator.as_ref().ok_or_else(|| {
                StorageError::InvalidVhdx("HasParent set without ParentLocator".into())
            })?;
            let parent_path = resolve_parent_path(path, locator)?;
            let parent_dev = Self::open_recursive(&parent_path, depth + 1, visited)?;
            verify_parent_linkage(path, locator, parent_dev.data_write_guid())?;

            if parent_dev.size() != metadata.virtual_disk_size {
                return Err(StorageError::ChainBroken {
                    child: path.to_path_buf(),
                    reason: format!(
                        "virtual disk size mismatch with parent ({} vs {})",
                        metadata.virtual_disk_size,
                        parent_dev.size()
                    ),
                });
            }
            if parent_dev.logical_sector_size() != metadata.logical_sector_size {
                return Err(StorageError::ChainBroken {
                    child: path.to_path_buf(),
                    reason: format!(
                        "logical sector size mismatch with parent ({} vs {})",
                        metadata.logical_sector_size,
                        parent_dev.logical_sector_size()
                    ),
                });
            }
            Some(parent_dev)
        } else {
            None
        };

        visited.remove(&canonical);

        Ok(Arc::new(VhdxDevice {
            path: path.to_path_buf(),
            file,
            header,
            metadata,
            bat,
            chunk_ratio: cr,
            bitmaps: SectorBitmapCache::new(),
            parent,
        }))
    }
}

/// Detects partition firmware type (`Uefi` for GPT with protective MBR `0xEE` + LBA 1 `"EFI PART"`, else `Bios`).
pub fn detect_firmware(dev: &dyn BlockDevice) -> Result<FirmwareKind, StorageError> {
    let lbs = dev.logical_block_size() as usize;
    if lbs < 512 {
        return Err(StorageError::Unsupported(format!(
            "logical block size {lbs} < 512"
        )));
    }
    let mut buf = vec![0u8; lbs * 2];
    dev.read_at(0, &mut buf)?;

    let has_mbr_sig = buf[510] == 0x55 && buf[511] == 0xAA;
    let has_protective_ee = (0..4).any(|i| buf[446 + i * 16 + 4] == 0xEE);
    let has_efi_part = &buf[lbs..lbs + 8] == b"EFI PART";

    if has_mbr_sig && has_protective_ee && has_efi_part {
        Ok(FirmwareKind::Uefi)
    } else {
        Ok(FirmwareKind::Bios)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vhdx::bat::{
        PAYLOAD_BLOCK_FULLY_PRESENT, PAYLOAD_BLOCK_NOT_PRESENT, PAYLOAD_BLOCK_PARTIALLY_PRESENT,
        PAYLOAD_BLOCK_UNDEFINED, PAYLOAD_BLOCK_UNMAPPED, PAYLOAD_BLOCK_ZERO, SB_BLOCK_PRESENT,
    };
    use crate::vhdx::bitmap::set_sector_present;
    use crate::vhdx::guid::{REGION_BAT, REGION_METADATA};
    use crate::vhdx::header::{encode_file_identifier, encode_header};
    use crate::vhdx::metadata::{encode_metadata_region, FileParameters};
    use crate::vhdx::region::{encode_region_table, RegionEntry};
    use crate::zero::ZeroDevice;
    use tempfile::NamedTempFile;

    #[test]
    fn detect_firmware_identifies_gpt_and_mbr() {
        let gpt_file = NamedTempFile::new().unwrap();
        gpt_file.as_file().set_len(64 * 1024).unwrap();
        let rw = crate::rawfile::RawFileDevice::open(gpt_file.path(), false).unwrap();

        let mut lba0 = [0u8; 512];
        lba0[446 + 4] = 0xEE;
        lba0[510] = 0x55;
        lba0[511] = 0xAA;
        rw.write_at(0, &lba0).unwrap();

        let mut lba1 = [0u8; 512];
        lba1[0..8].copy_from_slice(b"EFI PART");
        rw.write_at(512, &lba1).unwrap();
        rw.flush().unwrap();

        assert_eq!(detect_firmware(&rw).unwrap(), FirmwareKind::Uefi);

        // Remove EFI PART -> Bios (MBR)
        rw.write_at(512, &[0u8; 512]).unwrap();
        assert_eq!(detect_firmware(&rw).unwrap(), FirmwareKind::Bios);

        // Zero disk -> Bios
        let zero = ZeroDevice::new(64 * 1024, 512, 4096);
        assert_eq!(detect_firmware(&zero).unwrap(), FirmwareKind::Bios);
    }

    #[test]
    fn vhdx_reader_handles_all_bat_payload_states() {
        // Construct a parent dynamic VHDX (4 blocks * 1 MiB = 4 MiB) and a child differencing VHDX
        // testing NOT_PRESENT, UNDEFINED, ZERO, UNMAPPED, FULLY_PRESENT, PARTIALLY_PRESENT.
        let dir = tempfile::TempDir::new().unwrap();
        let parent_path = dir.path().join("parent.vhdx");
        let child_path = dir.path().join("child.vhdx");

        let block_size: u32 = 1024 * 1024; // 1 MiB
        let virtual_size: u64 = 6 * 1024 * 1024; // 6 blocks
        let parent_data_guid = [0x44u8; 16];

        // Parent: every block filled with 0xAA + block_idx
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut f = File::create(&parent_path).unwrap();
            f.write_all(&encode_file_identifier("test")).unwrap();
            f.seek(SeekFrom::Start(HEADER1_OFFSET)).unwrap();
            let h = VhdxHeader {
                sequence_number: 1,
                file_write_guid: [0x11; 16],
                data_write_guid: parent_data_guid,
                log_guid: [0; 16],
                log_version: 0,
                version: 1,
                log_length: ONE_MIB as u32,
                log_offset: ONE_MIB,
            };
            f.write_all(&encode_header(&h)).unwrap();
            f.seek(SeekFrom::Start(HEADER2_OFFSET)).unwrap();
            f.write_all(&encode_header(&h)).unwrap();

            let rt = encode_region_table(&[
                RegionEntry {
                    guid: REGION_METADATA,
                    file_offset: 2 * ONE_MIB,
                    length: ONE_MIB as u32,
                    required: 1,
                },
                RegionEntry {
                    guid: REGION_BAT,
                    file_offset: 3 * ONE_MIB,
                    length: ONE_MIB as u32,
                    required: 1,
                },
            ]);
            f.seek(SeekFrom::Start(REGION_TABLE1_OFFSET)).unwrap();
            f.write_all(&rt).unwrap();
            f.seek(SeekFrom::Start(REGION_TABLE2_OFFSET)).unwrap();
            f.write_all(&rt).unwrap();

            let meta = VhdxMetadata {
                file_params: FileParameters {
                    block_size,
                    leave_blocks_allocated: false,
                    has_parent: false,
                },
                virtual_disk_size: virtual_size,
                virtual_disk_id: [0x22; 16],
                logical_sector_size: 512,
                physical_sector_size: 4096,
                parent_locator: None,
            };
            f.seek(SeekFrom::Start(2 * ONE_MIB)).unwrap();
            f.write_all(&encode_metadata_region(&meta, None)).unwrap();

            let mut bat = vec![0u8; ONE_MIB as usize];
            for b in 0..6u64 {
                let off_mb = 4 + b;
                let entry = BatEntry {
                    state: PAYLOAD_BLOCK_FULLY_PRESENT,
                    file_offset_mb: off_mb,
                }
                .to_raw();
                bat[(b as usize) * 8..(b as usize) * 8 + 8].copy_from_slice(&entry.to_le_bytes());
                f.seek(SeekFrom::Start(off_mb * ONE_MIB)).unwrap();
                f.write_all(&vec![0xA0u8 + b as u8; block_size as usize])
                    .unwrap();
            }
            f.seek(SeekFrom::Start(3 * ONE_MIB)).unwrap();
            f.write_all(&bat).unwrap();
            f.sync_all().unwrap();
        }

        // Child differencing VHDX:
        // Block 0: NOT_PRESENT -> parent (0xA0)
        // Block 1: UNDEFINED -> zeros (NOT parent!)
        // Block 2: ZERO -> zeros (NOT parent!)
        // Block 3: UNMAPPED -> zeros (NOT parent!)
        // Block 4: FULLY_PRESENT -> child data (0x55)
        // Block 5: PARTIALLY_PRESENT -> sector 0 = child (0x77), sector 1 = parent (0xA5), rest child/parent
        {
            use crate::vhdx::guid::format_guid_le_braced;
            use std::io::{Seek, SeekFrom, Write};

            let mut f = File::create(&child_path).unwrap();
            f.write_all(&encode_file_identifier("test-child")).unwrap();
            let h = VhdxHeader {
                sequence_number: 2,
                file_write_guid: [0x33; 16],
                data_write_guid: [0x55; 16],
                log_guid: [0; 16],
                log_version: 0,
                version: 1,
                log_length: ONE_MIB as u32,
                log_offset: ONE_MIB,
            };
            f.seek(SeekFrom::Start(HEADER1_OFFSET)).unwrap();
            f.write_all(&encode_header(&h)).unwrap();
            f.seek(SeekFrom::Start(HEADER2_OFFSET)).unwrap();
            f.write_all(&encode_header(&h)).unwrap();

            let rt = encode_region_table(&[
                RegionEntry {
                    guid: REGION_METADATA,
                    file_offset: 2 * ONE_MIB,
                    length: ONE_MIB as u32,
                    required: 1,
                },
                RegionEntry {
                    guid: REGION_BAT,
                    file_offset: 3 * ONE_MIB,
                    length: ONE_MIB as u32,
                    required: 1,
                },
            ]);
            f.seek(SeekFrom::Start(REGION_TABLE1_OFFSET)).unwrap();
            f.write_all(&rt).unwrap();
            f.seek(SeekFrom::Start(REGION_TABLE2_OFFSET)).unwrap();
            f.write_all(&rt).unwrap();

            let meta = VhdxMetadata {
                file_params: FileParameters {
                    block_size,
                    leave_blocks_allocated: false,
                    has_parent: true,
                },
                virtual_disk_size: virtual_size,
                virtual_disk_id: [0x66; 16],
                logical_sector_size: 512,
                physical_sector_size: 4096,
                parent_locator: None,
            };
            let linkage = format_guid_le_braced(parent_data_guid);
            let pairs = [
                ("parent_linkage", linkage.as_str()),
                ("relative_path", "parent.vhdx"),
            ];
            f.seek(SeekFrom::Start(2 * ONE_MIB)).unwrap();
            f.write_all(&encode_metadata_region(&meta, Some(&pairs)))
                .unwrap();

            let cr = chunk_ratio(512, block_size); // 4096
            let mut bat = vec![0u8; ONE_MIB as usize];
            let mut set_bat = |idx: u64, state: u8, off_mb: u64| {
                let raw = BatEntry {
                    state,
                    file_offset_mb: off_mb,
                }
                .to_raw();
                bat[(idx as usize) * 8..(idx as usize) * 8 + 8].copy_from_slice(&raw.to_le_bytes());
            };
            set_bat(0, PAYLOAD_BLOCK_NOT_PRESENT, 0);
            set_bat(1, PAYLOAD_BLOCK_UNDEFINED, 0);
            set_bat(2, PAYLOAD_BLOCK_ZERO, 0);
            set_bat(3, PAYLOAD_BLOCK_UNMAPPED, 0);
            set_bat(4, PAYLOAD_BLOCK_FULLY_PRESENT, 4);
            set_bat(5, PAYLOAD_BLOCK_PARTIALLY_PRESENT, 5);
            set_bat(bitmap_bat_index(0, cr), SB_BLOCK_PRESENT, 6);

            f.seek(SeekFrom::Start(3 * ONE_MIB)).unwrap();
            f.write_all(&bat).unwrap();

            // Block 4 payload at 4 MiB
            f.seek(SeekFrom::Start(4 * ONE_MIB)).unwrap();
            f.write_all(&vec![0x55u8; block_size as usize]).unwrap();

            // Block 5 payload at 5 MiB
            f.seek(SeekFrom::Start(5 * ONE_MIB)).unwrap();
            f.write_all(&vec![0x77u8; block_size as usize]).unwrap();

            // Sector bitmap at 6 MiB: block 5 starts at sector 5 * 2048 = 10240
            let mut sb = vec![0u8; ONE_MIB as usize];
            let b5_first_sector = 5 * (u64::from(block_size) / 512);
            set_sector_present(&mut sb, b5_first_sector); // sector 0 of block 5 present
            set_sector_present(&mut sb, b5_first_sector + 2); // sector 2 of block 5 present
            f.seek(SeekFrom::Start(6 * ONE_MIB)).unwrap();
            f.write_all(&sb).unwrap();
            f.sync_all().unwrap();
        }

        let dev = VhdxChain::open(&child_path).unwrap();
        let mut sec = [0u8; 512];

        // Block 0 -> parent 0xA0
        dev.read_at(0, &mut sec).unwrap();
        assert!(sec.iter().all(|&b| b == 0xA0));

        // Block 1 (UNDEFINED), 2 (ZERO), 3 (UNMAPPED) -> all zeros
        for blk in [1u64, 2, 3] {
            dev.read_at(blk * u64::from(block_size), &mut sec).unwrap();
            assert!(sec.iter().all(|&b| b == 0), "block {blk} should be zeros");
        }

        // Block 4 (FULLY_PRESENT) -> 0x55
        dev.read_at(4 * u64::from(block_size), &mut sec).unwrap();
        assert!(sec.iter().all(|&b| b == 0x55));

        // Block 5 (PARTIALLY_PRESENT) -> 4 sectors coalesced read: [0x77, 0xA5, 0x77, 0xA5]
        let mut multi = vec![0u8; 2048];
        dev.read_at(5 * u64::from(block_size), &mut multi).unwrap();
        assert!(multi[0..512].iter().all(|&b| b == 0x77));
        assert!(multi[512..1024].iter().all(|&b| b == 0xA5));
        assert!(multi[1024..1536].iter().all(|&b| b == 0x77));
        assert!(multi[1536..2048].iter().all(|&b| b == 0xA5));
    }
}

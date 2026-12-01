//! MS-VHDX Metadata Table and item parsing/encoding (§2.2.4).

use crate::device::StorageError;
use crate::vhdx::guid::{
    format_guid_le, parse_guid_str_to_le, META_DISK_ID, META_DISK_SIZE, META_FILE_PARAMS,
    META_LOGICAL_SECTOR, META_PARENT_LOCATOR, META_PHYSICAL_SECTOR, PARENT_LOCATOR_VHDX,
};

pub const VHDX_METADATA_SIGNATURE: &[u8; 8] = b"metadata";
pub const MAX_METADATA_ENTRIES: usize = 2047;
pub const METADATA_REGION_SIZE: usize = 1024 * 1024;
const MIN_METADATA_ITEM_OFFSET: usize = 64 * 1024;

pub const META_FLAG_IS_USER: u32 = 0x01;
pub const META_FLAG_IS_VIRTUAL_DISK: u32 = 0x02;
pub const META_FLAG_IS_REQUIRED: u32 = 0x04;

pub const FILE_PARAM_LEAVE_BLOCKS_ALLOCATED: u32 = 0x01;
pub const FILE_PARAM_HAS_PARENT: u32 = 0x02;

/// Parsed `FileParameters` metadata item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileParameters {
    pub block_size: u32,
    pub leave_blocks_allocated: bool,
    pub has_parent: bool,
}

/// Parsed `ParentLocator` metadata item (UTF-16LE key/value pairs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentLocator {
    pub locator_type: [u8; 16],
    pub parent_linkage: Option<[u8; 16]>,
    pub parent_linkage2: Option<[u8; 16]>,
    pub relative_path: Option<String>,
    pub volume_path: Option<String>,
    pub absolute_win32_path: Option<String>,
    pub entries: Vec<(String, String)>,
}

/// All required parsed metadata items for a VHDX image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VhdxMetadata {
    pub file_params: FileParameters,
    pub virtual_disk_size: u64,
    pub virtual_disk_id: [u8; 16],
    pub logical_sector_size: u32,
    pub physical_sector_size: u32,
    pub parent_locator: Option<ParentLocator>,
}

fn decode_utf16le(bytes: &[u8]) -> Result<String, StorageError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(StorageError::InvalidVhdx(
            "odd byte length in UTF-16LE metadata string".into(),
        ));
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for &pair in bytes.as_chunks::<2>().0 {
        let u = u16::from_le_bytes(pair);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16(&units)
        .map_err(|e| StorageError::InvalidVhdx(format!("invalid UTF-16LE string: {e}")))
}

fn encode_utf16le(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for cu in s.encode_utf16() {
        out.extend_from_slice(&cu.to_le_bytes());
    }
    out
}

/// Parses the entire Metadata Region buffer.
pub fn parse_metadata_region(buf: &[u8]) -> Result<VhdxMetadata, StorageError> {
    if buf.len() < 64 * 1024 {
        return Err(StorageError::InvalidVhdx(
            "metadata region smaller than 64 KiB".into(),
        ));
    }
    if &buf[0..8] != VHDX_METADATA_SIGNATURE {
        return Err(StorageError::InvalidVhdx(
            "missing 'metadata' signature".into(),
        ));
    }

    let entry_count = u16::from_le_bytes([buf[10], buf[11]]) as usize;
    if entry_count > MAX_METADATA_ENTRIES {
        return Err(StorageError::InvalidVhdx(format!(
            "metadata entry count {entry_count} exceeds maximum {MAX_METADATA_ENTRIES}"
        )));
    }
    let table_end = 32 + entry_count * 32;
    if table_end > buf.len() {
        return Err(StorageError::InvalidVhdx("metadata table truncated".into()));
    }

    let mut file_params: Option<FileParameters> = None;
    let mut virtual_disk_size: Option<u64> = None;
    let mut virtual_disk_id: Option<[u8; 16]> = None;
    let mut logical_sector_size: Option<u32> = None;
    let mut physical_sector_size: Option<u32> = None;
    let mut parent_locator: Option<ParentLocator> = None;

    for i in 0..entry_count {
        let off = 32 + i * 32;
        let mut item_id = [0u8; 16];
        item_id.copy_from_slice(&buf[off..off + 16]);
        let item_offset =
            u32::from_le_bytes([buf[off + 16], buf[off + 17], buf[off + 18], buf[off + 19]])
                as usize;
        let item_len =
            u32::from_le_bytes([buf[off + 20], buf[off + 21], buf[off + 22], buf[off + 23]])
                as usize;
        let flags =
            u32::from_le_bytes([buf[off + 24], buf[off + 25], buf[off + 26], buf[off + 27]]);

        let item_end = item_offset
            .checked_add(item_len)
            .ok_or_else(|| StorageError::InvalidVhdx("metadata item offset overflow".into()))?;
        if item_len > 0 && (item_offset < MIN_METADATA_ITEM_OFFSET || item_end > buf.len()) {
            return Err(StorageError::InvalidVhdx(format!(
                "metadata item {} out of bounds (offset={item_offset}, len={item_len})",
                format_guid_le(item_id)
            )));
        }

        let item_data = &buf[item_offset..item_end];

        if item_id == META_FILE_PARAMS {
            if item_data.len() < 8 {
                return Err(StorageError::InvalidVhdx(
                    "FileParameters metadata item too small".into(),
                ));
            }
            let block_size = u32::from_le_bytes(item_data[0..4].try_into().unwrap_or([0; 4]));
            let fp_flags = u32::from_le_bytes(item_data[4..8].try_into().unwrap_or([0; 4]));
            file_params = Some(FileParameters {
                block_size,
                leave_blocks_allocated: (fp_flags & FILE_PARAM_LEAVE_BLOCKS_ALLOCATED) != 0,
                has_parent: (fp_flags & FILE_PARAM_HAS_PARENT) != 0,
            });
        } else if item_id == META_DISK_SIZE {
            if item_data.len() < 8 {
                return Err(StorageError::InvalidVhdx(
                    "VirtualDiskSize metadata item too small".into(),
                ));
            }
            virtual_disk_size = Some(u64::from_le_bytes(
                item_data[0..8].try_into().unwrap_or([0; 8]),
            ));
        } else if item_id == META_DISK_ID {
            if item_data.len() < 16 {
                return Err(StorageError::InvalidVhdx(
                    "VirtualDiskId metadata item too small".into(),
                ));
            }
            let mut id = [0u8; 16];
            id.copy_from_slice(&item_data[0..16]);
            virtual_disk_id = Some(id);
        } else if item_id == META_LOGICAL_SECTOR {
            if item_data.len() < 4 {
                return Err(StorageError::InvalidVhdx(
                    "LogicalSectorSize metadata item too small".into(),
                ));
            }
            logical_sector_size = Some(u32::from_le_bytes(
                item_data[0..4].try_into().unwrap_or([0; 4]),
            ));
        } else if item_id == META_PHYSICAL_SECTOR {
            if item_data.len() < 4 {
                return Err(StorageError::InvalidVhdx(
                    "PhysicalSectorSize metadata item too small".into(),
                ));
            }
            physical_sector_size = Some(u32::from_le_bytes(
                item_data[0..4].try_into().unwrap_or([0; 4]),
            ));
        } else if item_id == META_PARENT_LOCATOR {
            parent_locator = Some(parse_parent_locator(item_data)?);
        } else if (flags & META_FLAG_IS_REQUIRED) != 0 {
            return Err(StorageError::Unsupported(format!(
                "unknown required VHDX metadata item {}",
                format_guid_le(item_id)
            )));
        }
    }

    let file_params = file_params
        .ok_or_else(|| StorageError::InvalidVhdx("missing FileParameters metadata item".into()))?;
    let virtual_disk_size = virtual_disk_size
        .ok_or_else(|| StorageError::InvalidVhdx("missing VirtualDiskSize metadata item".into()))?;
    let virtual_disk_id = virtual_disk_id
        .ok_or_else(|| StorageError::InvalidVhdx("missing VirtualDiskId metadata item".into()))?;
    let logical_sector_size = logical_sector_size.ok_or_else(|| {
        StorageError::InvalidVhdx("missing LogicalSectorSize metadata item".into())
    })?;
    let physical_sector_size = physical_sector_size.ok_or_else(|| {
        StorageError::InvalidVhdx("missing PhysicalSectorSize metadata item".into())
    })?;

    if !file_params.block_size.is_power_of_two()
        || file_params.block_size < (1024 * 1024)
        || file_params.block_size > (256 * 1024 * 1024)
    {
        return Err(StorageError::InvalidVhdx(format!(
            "invalid block size {} (must be power of 2 in 1 MiB..=256 MiB)",
            file_params.block_size
        )));
    }
    if logical_sector_size != 512 && logical_sector_size != 4096 {
        return Err(StorageError::InvalidVhdx(format!(
            "invalid logical sector size {logical_sector_size}"
        )));
    }
    if physical_sector_size != 512 && physical_sector_size != 4096 {
        return Err(StorageError::InvalidVhdx(format!(
            "invalid physical sector size {physical_sector_size}"
        )));
    }
    if physical_sector_size < logical_sector_size {
        return Err(StorageError::InvalidVhdx(
            "physical sector size cannot be smaller than logical sector size".into(),
        ));
    }
    if !virtual_disk_size.is_multiple_of(u64::from(logical_sector_size)) {
        return Err(StorageError::InvalidVhdx(format!(
            "virtual disk size {virtual_disk_size} is not a multiple of logical sector size {logical_sector_size}"
        )));
    }
    if file_params.has_parent && parent_locator.is_none() {
        return Err(StorageError::InvalidVhdx(
            "HasParent is set but ParentLocator metadata item is missing".into(),
        ));
    }

    Ok(VhdxMetadata {
        file_params,
        virtual_disk_size,
        virtual_disk_id,
        logical_sector_size,
        physical_sector_size,
        parent_locator,
    })
}

/// Parses a `ParentLocator` metadata item buffer.
pub fn parse_parent_locator(buf: &[u8]) -> Result<ParentLocator, StorageError> {
    if buf.len() < 20 {
        return Err(StorageError::InvalidVhdx(
            "ParentLocator item smaller than 20-byte header".into(),
        ));
    }

    let mut locator_type = [0u8; 16];
    locator_type.copy_from_slice(&buf[0..16]);
    if locator_type != PARENT_LOCATOR_VHDX {
        return Err(StorageError::Unsupported(format!(
            "unsupported parent locator type {}",
            format_guid_le(locator_type)
        )));
    }

    let kv_count = u16::from_le_bytes([buf[18], buf[19]]) as usize;
    let entries_end = 20 + kv_count * 12;
    if entries_end > buf.len() {
        return Err(StorageError::InvalidVhdx(
            "ParentLocator key-value table truncated".into(),
        ));
    }

    let mut parent_linkage = None;
    let mut parent_linkage2 = None;
    let mut relative_path = None;
    let mut volume_path = None;
    let mut absolute_win32_path = None;
    let mut entries = Vec::with_capacity(kv_count);

    for i in 0..kv_count {
        let off = 20 + i * 12;
        let key_off = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap_or([0; 4])) as usize;
        let val_off =
            u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap_or([0; 4])) as usize;
        let key_len = u16::from_le_bytes([buf[off + 8], buf[off + 9]]) as usize;
        let val_len = u16::from_le_bytes([buf[off + 10], buf[off + 11]]) as usize;

        let key_end = key_off
            .checked_add(key_len)
            .ok_or_else(|| StorageError::InvalidVhdx("ParentLocator key overflow".into()))?;
        let val_end = val_off
            .checked_add(val_len)
            .ok_or_else(|| StorageError::InvalidVhdx("ParentLocator value overflow".into()))?;
        if key_end > buf.len() || val_end > buf.len() {
            return Err(StorageError::InvalidVhdx(
                "ParentLocator key/value out of bounds".into(),
            ));
        }

        let key = decode_utf16le(&buf[key_off..key_end])?;
        let val = decode_utf16le(&buf[val_off..val_end])?;

        match key.as_str() {
            "parent_linkage" => {
                parent_linkage = Some(parse_guid_str_to_le(&val).ok_or_else(|| {
                    StorageError::InvalidVhdx(format!("invalid parent_linkage GUID '{val}'"))
                })?);
            }
            "parent_linkage2" => {
                parent_linkage2 = Some(parse_guid_str_to_le(&val).ok_or_else(|| {
                    StorageError::InvalidVhdx(format!("invalid parent_linkage2 GUID '{val}'"))
                })?);
            }
            "relative_path" => relative_path = Some(val.clone()),
            "volume_path" => volume_path = Some(val.clone()),
            "absolute_win32_path" => absolute_win32_path = Some(val.clone()),
            _ => {}
        }

        entries.push((key, val));
    }

    Ok(ParentLocator {
        locator_type,
        parent_linkage,
        parent_linkage2,
        relative_path,
        volume_path,
        absolute_win32_path,
        entries,
    })
}

/// Encodes a `ParentLocator` metadata item buffer from key/value pairs.
#[must_use]
pub fn encode_parent_locator(pairs: &[(&str, &str)]) -> Vec<u8> {
    let header_len = 20 + pairs.len() * 12;
    let mut out = vec![0u8; header_len];
    out[0..16].copy_from_slice(&PARENT_LOCATOR_VHDX);
    out[18..20].copy_from_slice(&(pairs.len() as u16).to_le_bytes());

    for (i, (k, v)) in pairs.iter().enumerate() {
        let key_bytes = encode_utf16le(k);
        let val_bytes = encode_utf16le(v);

        let key_off = out.len() as u32;
        out.extend_from_slice(&key_bytes);
        let val_off = out.len() as u32;
        out.extend_from_slice(&val_bytes);

        let off = 20 + i * 12;
        out[off..off + 4].copy_from_slice(&key_off.to_le_bytes());
        out[off + 4..off + 8].copy_from_slice(&val_off.to_le_bytes());
        out[off + 8..off + 10].copy_from_slice(&(key_bytes.len() as u16).to_le_bytes());
        out[off + 10..off + 12].copy_from_slice(&(val_bytes.len() as u16).to_le_bytes());
    }

    out
}

/// Encodes a 1 MiB VHDX Metadata Region buffer.
#[must_use]
pub fn encode_metadata_region(
    meta: &VhdxMetadata,
    parent_pairs: Option<&[(&str, &str)]>,
) -> Vec<u8> {
    let mut buf = vec![0u8; METADATA_REGION_SIZE];
    buf[0..8].copy_from_slice(VHDX_METADATA_SIGNATURE);

    let mut items: Vec<([u8; 16], u32, Vec<u8>)> = Vec::with_capacity(6);

    let mut fp = Vec::with_capacity(8);
    fp.extend_from_slice(&meta.file_params.block_size.to_le_bytes());
    let mut fp_flags = 0u32;
    if meta.file_params.leave_blocks_allocated {
        fp_flags |= FILE_PARAM_LEAVE_BLOCKS_ALLOCATED;
    }
    if meta.file_params.has_parent {
        fp_flags |= FILE_PARAM_HAS_PARENT;
    }
    fp.extend_from_slice(&fp_flags.to_le_bytes());
    items.push((META_FILE_PARAMS, META_FLAG_IS_REQUIRED, fp));

    items.push((
        META_DISK_SIZE,
        META_FLAG_IS_VIRTUAL_DISK | META_FLAG_IS_REQUIRED,
        meta.virtual_disk_size.to_le_bytes().to_vec(),
    ));
    items.push((
        META_DISK_ID,
        META_FLAG_IS_VIRTUAL_DISK | META_FLAG_IS_REQUIRED,
        meta.virtual_disk_id.to_vec(),
    ));
    items.push((
        META_LOGICAL_SECTOR,
        META_FLAG_IS_VIRTUAL_DISK | META_FLAG_IS_REQUIRED,
        meta.logical_sector_size.to_le_bytes().to_vec(),
    ));
    items.push((
        META_PHYSICAL_SECTOR,
        META_FLAG_IS_VIRTUAL_DISK | META_FLAG_IS_REQUIRED,
        meta.physical_sector_size.to_le_bytes().to_vec(),
    ));

    if let Some(pairs) = parent_pairs {
        items.push((
            META_PARENT_LOCATOR,
            META_FLAG_IS_REQUIRED,
            encode_parent_locator(pairs),
        ));
    }

    buf[10..12].copy_from_slice(&(items.len() as u16).to_le_bytes());

    let mut data_cursor = MIN_METADATA_ITEM_OFFSET;
    for (i, (id, flags, data)) in items.iter().enumerate() {
        let entry_off = 32 + i * 32;
        buf[entry_off..entry_off + 16].copy_from_slice(id);
        buf[entry_off + 16..entry_off + 20].copy_from_slice(&(data_cursor as u32).to_le_bytes());
        buf[entry_off + 20..entry_off + 24].copy_from_slice(&(data.len() as u32).to_le_bytes());
        buf[entry_off + 24..entry_off + 28].copy_from_slice(&flags.to_le_bytes());

        buf[data_cursor..data_cursor + data.len()].copy_from_slice(data);
        // Align next item to 8 bytes for neatness
        data_cursor = (data_cursor + data.len() + 7) & !7;
    }

    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vhdx::guid::format_guid_le_braced;

    #[test]
    fn metadata_roundtrip_with_parent_locator() {
        let parent_guid = [0xAAu8; 16];
        let meta = VhdxMetadata {
            file_params: FileParameters {
                block_size: 2 * 1024 * 1024,
                leave_blocks_allocated: false,
                has_parent: true,
            },
            virtual_disk_size: 64 * 1024 * 1024,
            virtual_disk_id: [0x11u8; 16],
            logical_sector_size: 512,
            physical_sector_size: 4096,
            parent_locator: None,
        };
        let linkage_str = format_guid_le_braced(parent_guid);
        let pairs = [
            ("parent_linkage", linkage_str.as_str()),
            ("relative_path", "base.vhdx"),
            ("absolute_win32_path", r"C:\images\base.vhdx"),
        ];
        let encoded = encode_metadata_region(&meta, Some(&pairs));
        let decoded = parse_metadata_region(&encoded).unwrap();
        assert_eq!(decoded.file_params, meta.file_params);
        assert_eq!(decoded.virtual_disk_size, meta.virtual_disk_size);
        assert_eq!(decoded.virtual_disk_id, meta.virtual_disk_id);
        assert_eq!(decoded.logical_sector_size, 512);
        assert_eq!(decoded.physical_sector_size, 4096);
        let pl = decoded.parent_locator.unwrap();
        assert_eq!(pl.parent_linkage, Some(parent_guid));
        assert_eq!(pl.relative_path.as_deref(), Some("base.vhdx"));
        assert_eq!(
            pl.absolute_win32_path.as_deref(),
            Some(r"C:\images\base.vhdx")
        );
    }
}

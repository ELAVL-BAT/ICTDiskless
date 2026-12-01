//! SPC-4 §6.11-6.14 MODE SENSE (6/10) and MODE SELECT (6/10) handlers.

use crate::scsi::sense::SenseData;
use ictd_storage::BlockDevice;

/// Builds a MODE SENSE (6) (`0x1A`) response.
pub fn handle_mode_sense_6(
    device: &dyn BlockDevice,
    dbd: bool,
    pc: u8,
    page_code: u8,
    alloc_len: u8,
) -> Result<Vec<u8>, SenseData> {
    let pages = build_mode_pages(pc, page_code)?;
    let block_desc = if dbd {
        Vec::new()
    } else {
        build_short_block_descriptor(device)
    };
    let mode_data_len = (3 + block_desc.len() + pages.len()) as u8;
    let dev_spec = device_specific_param(device);

    let mut out = Vec::with_capacity(4 + block_desc.len() + pages.len());
    out.push(mode_data_len);
    out.push(0x00); // Medium type = 0 (default)
    out.push(dev_spec);
    out.push(block_desc.len() as u8);
    out.extend_from_slice(&block_desc);
    out.extend_from_slice(&pages);
    out.truncate(usize::from(alloc_len));
    Ok(out)
}

/// Builds a MODE SENSE (10) (`0x5A`) response.
pub fn handle_mode_sense_10(
    device: &dyn BlockDevice,
    dbd: bool,
    pc: u8,
    page_code: u8,
    alloc_len: u16,
) -> Result<Vec<u8>, SenseData> {
    let pages = build_mode_pages(pc, page_code)?;
    let block_desc = if dbd {
        Vec::new()
    } else {
        build_short_block_descriptor(device)
    };
    let mode_data_len = (6 + block_desc.len() + pages.len()) as u16;
    let dev_spec = device_specific_param(device);

    let mut out = Vec::with_capacity(8 + block_desc.len() + pages.len());
    out.extend_from_slice(&mode_data_len.to_be_bytes());
    out.push(0x00); // Medium type
    out.push(dev_spec);
    out.push(0x00); // LONGLBA = 0
    out.push(0x00); // Reserved
    out.extend_from_slice(&(block_desc.len() as u16).to_be_bytes());
    out.extend_from_slice(&block_desc);
    out.extend_from_slice(&pages);
    out.truncate(usize::from(alloc_len));
    Ok(out)
}

fn device_specific_param(device: &dyn BlockDevice) -> u8 {
    // Bit 7 = WP (Write Protect), Bit 4 = DPOFUA (FUA supported)
    (if device.is_read_only() { 0x80 } else { 0x00 }) | 0x10
}

fn build_short_block_descriptor(device: &dyn BlockDevice) -> Vec<u8> {
    let logical = device.logical_block_size().max(512);
    let total_blocks = device.size() / u64::from(logical);
    let blocks_u32 = if total_blocks > u64::from(u32::MAX) {
        u32::MAX
    } else {
        total_blocks as u32
    };
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&blocks_u32.to_be_bytes());
    out.extend_from_slice(&logical.to_be_bytes());
    out
}

fn build_mode_pages(pc: u8, page_code: u8) -> Result<Vec<u8>, SenseData> {
    match page_code {
        0x08 => Ok(build_caching_page(pc)),
        0x0A => Ok(build_control_page()),
        0x3F => {
            let mut out = build_caching_page(pc);
            out.extend_from_slice(&build_control_page());
            Ok(out)
        }
        _ => Err(SenseData::invalid_field_in_cdb()),
    }
}

fn build_caching_page(pc: u8) -> Vec<u8> {
    let mut page = vec![0u8; 20];
    page[0] = 0x08;
    page[1] = 18;
    // pc == 1 is "changeable values" (all 0 except WCE if desired); current/default has WCE = 1
    if pc != 1 {
        page[2] = 0x04; // WCE = 1
    }
    page
}

fn build_control_page() -> Vec<u8> {
    let mut page = vec![0u8; 12];
    page[0] = 0x0A;
    page[1] = 10;
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use ictd_storage::StorageError;

    struct DummyDev(bool);
    impl BlockDevice for DummyDev {
        fn logical_block_size(&self) -> u32 {
            512
        }
        fn physical_block_size(&self) -> u32 {
            4096
        }
        fn size(&self) -> u64 {
            1024 * 512
        }
        fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> Result<(), StorageError> {
            Ok(())
        }
        fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<(), StorageError> {
            Ok(())
        }
        fn flush(&self) -> Result<(), StorageError> {
            Ok(())
        }
        fn is_read_only(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn mode_sense_wp_and_dpofua() {
        let rw = DummyDev(false);
        let ro = DummyDev(true);

        let r6 = handle_mode_sense_6(&rw, false, 0, 0x3F, 255).unwrap();
        assert_eq!(r6[2], 0x10); // DPOFUA set, WP clear
        assert_eq!(r6[3], 8);
        assert_eq!(r6[12], 0x08);
        assert_eq!(r6[14], 0x04); // WCE=1

        let r10 = handle_mode_sense_10(&ro, true, 0, 0x08, 255).unwrap();
        assert_eq!(r10[3], 0x90); // WP + DPOFUA
        assert_eq!(&r10[6..8], &[0, 0]);
        assert_eq!(r10[8], 0x08);
    }
}

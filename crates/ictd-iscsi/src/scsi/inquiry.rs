//! SPC-4 §6.4 & §7.8 INQUIRY (`0x12`) standard and EVPD page handlers.

use crate::scsi::sense::SenseData;
use ictd_storage::BlockDevice;

/// Context needed to construct client-unique INQUIRY responses.
pub struct InquiryContext<'a> {
    pub target_iqn: &'a str,
    pub client_id: Option<i64>,
    pub tsih: u16,
    pub max_burst_length: u32,
    pub device: &'a dyn BlockDevice,
}

/// Handles SCSI INQUIRY (`0x12`), returning Data-In bytes or SenseData on error.
pub fn handle_inquiry(
    ctx: &InquiryContext<'_>,
    evpd: bool,
    page_code: u8,
    alloc_len: u16,
) -> Result<Vec<u8>, SenseData> {
    if !evpd {
        if page_code != 0 {
            return Err(SenseData::invalid_field_in_cdb());
        }
        return Ok(build_standard_inquiry(alloc_len));
    }

    let mut page = match page_code {
        0x00 => build_vpd_supported_pages(),
        0x80 => build_vpd_unit_serial(ctx.client_id, ctx.tsih),
        0x83 => build_vpd_device_id(ctx.client_id, ctx.target_iqn),
        0xB0 => build_vpd_block_limits(ctx.device, ctx.max_burst_length),
        0xB1 => build_vpd_block_device_characteristics(),
        _ => return Err(SenseData::invalid_field_in_cdb()),
    };

    page.truncate(usize::from(alloc_len));
    Ok(page)
}

fn build_standard_inquiry(alloc_len: u16) -> Vec<u8> {
    let mut out = vec![0u8; 36];
    out[0] = 0x00; // Peripheral Qualifier = 0, Direct-access block device = 0
    out[1] = 0x00; // RMB = 0 (non-removable)
    out[2] = 0x06; // SPC-4
    out[3] = 0x02; // Response Data Format = 2
    out[4] = 31; // Additional Length = 36 - 5
    out[7] = 0x02; // CmdQue = 1
    out[8..16].copy_from_slice(b"ICTD    ");
    out[16..32].copy_from_slice(b"DisklessDisk    ");
    out[32..36].copy_from_slice(b"0001");
    out.truncate(usize::from(alloc_len));
    out
}

fn build_vpd_supported_pages() -> Vec<u8> {
    vec![0x00, 0x00, 0x00, 5, 0x00, 0x80, 0x83, 0xB0, 0xB1]
}

fn build_vpd_unit_serial(client_id: Option<i64>, tsih: u16) -> Vec<u8> {
    let serial = format!("ICTD-{}-{tsih}", client_id.unwrap_or(0));
    let bytes = serial.as_bytes();
    let mut out = Vec::with_capacity(4 + bytes.len());
    out.push(0x00);
    out.push(0x80);
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
    out
}

fn build_vpd_device_id(client_id: Option<i64>, target_iqn: &str) -> Vec<u8> {
    // Derive a stable 16-byte NAA-6 designator from client_id and target_iqn.
    let mut ctx = md5::Context::new();
    ctx.consume(b"ICTDiskless-NAA6:");
    ctx.consume(client_id.unwrap_or(0).to_be_bytes());
    ctx.consume(b":");
    ctx.consume(target_iqn.as_bytes());
    let digest: [u8; 16] = ctx.compute().0;

    let mut naa6 = digest;
    // NAA = 6 (IEEE Registered Extended, top nibble 0x6)
    naa6[0] = 0x60 | (naa6[0] & 0x0F);

    // Descriptor 1: NAA-6 (Code Set = Binary 1, Association = LU 0, Designator Type = NAA 3, len = 16)
    let mut descriptors = vec![0x01, 0x03, 0x00, 16];
    descriptors.extend_from_slice(&naa6);

    // Descriptor 2: SCSI Name String (Code Set = UTF-8 3, Association = Target Port 1 / LU 0, Type = 8)
    let iqn_bytes = target_iqn.as_bytes();
    let pad = (4 - (iqn_bytes.len() % 4)) % 4;
    let total_name_len = iqn_bytes.len() + pad;
    if total_name_len <= 255 {
        descriptors.push(0x03);
        descriptors.push(0x08);
        descriptors.push(0x00);
        descriptors.push(total_name_len as u8);
        descriptors.extend_from_slice(iqn_bytes);
        descriptors.resize(descriptors.len() + pad, 0);
    }

    let mut out = Vec::with_capacity(4 + descriptors.len());
    out.push(0x00);
    out.push(0x83);
    out.extend_from_slice(&(descriptors.len() as u16).to_be_bytes());
    out.extend_from_slice(&descriptors);
    out
}

fn build_vpd_block_limits(device: &dyn BlockDevice, max_burst_length: u32) -> Vec<u8> {
    let logical = device.logical_block_size().max(512);
    let physical = device.physical_block_size().max(logical);
    let granularity = ((physical / logical).max(1)).min(u32::from(u16::MAX)) as u16;
    let max_xfer_blocks = (max_burst_length / logical).max(1);
    let opt_xfer_blocks = (262_144 / logical).max(1).min(max_xfer_blocks);

    let mut out = vec![0u8; 64];
    out[0] = 0x00;
    out[1] = 0xB0;
    out[2..4].copy_from_slice(&60u16.to_be_bytes());
    out[6..8].copy_from_slice(&granularity.to_be_bytes());
    out[8..12].copy_from_slice(&max_xfer_blocks.to_be_bytes());
    out[12..16].copy_from_slice(&opt_xfer_blocks.to_be_bytes());
    out
}

fn build_vpd_block_device_characteristics() -> Vec<u8> {
    let mut out = vec![0u8; 64];
    out[0] = 0x00;
    out[1] = 0xB1;
    out[2..4].copy_from_slice(&60u16.to_be_bytes());
    // Medium Rotation Rate = 1 (non-rotating / SSD)
    out[4..6].copy_from_slice(&1u16.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ictd_storage::StorageError;

    struct DummyDev;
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
            false
        }
    }

    #[test]
    fn inquiry_standard_and_evpd_pages() {
        let dev = DummyDev;
        let ctx = InquiryContext {
            target_iqn: "iqn.2026-11.id.ictdiskless:client.0001",
            client_id: Some(1),
            tsih: 7,
            max_burst_length: 1_048_576,
            device: &dev,
        };

        let std_inq = handle_inquiry(&ctx, false, 0, 36).unwrap();
        assert_eq!(std_inq[0], 0x00);
        assert_eq!(std_inq[2], 0x06);
        assert_eq!(&std_inq[8..16], b"ICTD    ");
        assert_eq!(&std_inq[16..32], b"DisklessDisk    ");
        assert_eq!(&std_inq[32..36], b"0001");

        let vpd00 = handle_inquiry(&ctx, true, 0x00, 64).unwrap();
        assert_eq!(&vpd00[4..], &[0x00, 0x80, 0x83, 0xB0, 0xB1]);

        let vpd80 = handle_inquiry(&ctx, true, 0x80, 64).unwrap();
        assert_eq!(&vpd80[4..], b"ICTD-1-7");

        let vpd83 = handle_inquiry(&ctx, true, 0x83, 255).unwrap();
        assert_eq!(vpd83[4], 0x01);
        assert_eq!(vpd83[5], 0x03);
        assert_eq!(vpd83[7], 16);
        assert_eq!(vpd83[8] >> 4, 0x06);

        let ctx2 = InquiryContext {
            target_iqn: "iqn.2026-11.id.ictdiskless:client.0002",
            client_id: Some(2),
            tsih: 8,
            max_burst_length: 1_048_576,
            device: &dev,
        };
        let vpd83_2 = handle_inquiry(&ctx2, true, 0x83, 255).unwrap();
        assert_ne!(&vpd83[8..24], &vpd83_2[8..24]);

        let vpdb1 = handle_inquiry(&ctx, true, 0xB1, 64).unwrap();
        assert_eq!(u16::from_be_bytes([vpdb1[4], vpdb1[5]]), 1);

        assert_eq!(
            handle_inquiry(&ctx, true, 0x99, 64).unwrap_err(),
            SenseData::invalid_field_in_cdb()
        );
    }
}

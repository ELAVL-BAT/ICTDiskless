//! Elevated integration test verifying `VhdxChain` SHA-256 matches Win32 `virtdisk`
//! raw `\\.\PhysicalDriveN` reads for dynamic and differencing VHDX chains (§9.6.2).

use ictd_storage::{sha256_device, VhdxChain};
use ictd_winapi::disk_ioctl::{bring_disk_online, RawDiskReader};
use ictd_winapi::virtdisk::{create_differencing_vhdx, create_dynamic_vhdx, open_vhdx};
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use tempfile::tempdir;

fn hash_via_virtdisk_raw(path: &std::path::Path, virtual_size: u64) -> [u8; 32] {
    let mut vhd = open_vhdx(path, true).expect("open_vhdx RO");
    vhd.attach(true, true).expect("attach RO");
    let phys = vhd.physical_path().expect("physical_path");
    bring_disk_online(&phys).expect("bring_disk_online");

    let mut reader = RawDiskReader::open(&phys, virtual_size).expect("RawDiskReader::open");
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = reader.read(&mut buf).expect("read raw disk");
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    drop(reader);
    vhd.detach().expect("detach");
    digest
}

#[test]
#[ignore = "requires admin"]
fn vhdx_chain_matches_virtdisk_raw_physical_drive_sha256() {
    let dir = tempdir().unwrap();
    let virtual_size: u64 = 64 * 1024 * 1024;
    let base = dir.path().join("base.vhdx");
    let child = dir.path().join("child.vhdx");

    // 1. Create dynamic VHDX via Windows virtdisk and write patterns
    create_dynamic_vhdx(&base, virtual_size).expect("create_dynamic_vhdx");
    {
        let mut vhd = open_vhdx(&base, false).unwrap();
        vhd.attach(false, true).unwrap();
        let phys = vhd.physical_path().unwrap();
        bring_disk_online(&phys).unwrap();
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&phys)
            .unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(&[0x11u8; 4096]).unwrap();
        f.seek(SeekFrom::Start(32 * 1024 * 1024 + 512)).unwrap();
        f.write_all(&[0x22u8; 1024]).unwrap();
        f.sync_all().unwrap();
        drop(f);
        vhd.detach().unwrap();
    }

    // 2. Compare base VHDX hash: VhdxChain vs virtdisk raw read
    let base_chain = VhdxChain::open(&base).expect("VhdxChain::open base");
    let base_engine_hash = sha256_device(base_chain.as_ref()).unwrap();
    let base_virtdisk_hash = hash_via_virtdisk_raw(&base, virtual_size);
    assert_eq!(
        base_engine_hash, base_virtdisk_hash,
        "base dynamic VHDX hash mismatch"
    );

    // 3. Create differencing child via virtdisk and write partial sector updates
    create_differencing_vhdx(&base, &child).expect("create_differencing_vhdx");
    {
        let mut vhd = open_vhdx(&child, false).unwrap();
        vhd.attach(false, true).unwrap();
        let phys = vhd.physical_path().unwrap();
        bring_disk_online(&phys).unwrap();
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&phys)
            .unwrap();
        f.seek(SeekFrom::Start(512)).unwrap();
        f.write_all(&[0x33u8; 512]).unwrap();
        f.seek(SeekFrom::Start(48 * 1024 * 1024)).unwrap();
        f.write_all(&[0x44u8; 4096]).unwrap();
        f.sync_all().unwrap();
        drop(f);
        vhd.detach().unwrap();
    }

    // 4. Compare differencing child VHDX hash: VhdxChain vs virtdisk raw read
    let child_chain = VhdxChain::open(&child).expect("VhdxChain::open child");
    let child_engine_hash = sha256_device(child_chain.as_ref()).unwrap();
    let child_virtdisk_hash = hash_via_virtdisk_raw(&child, virtual_size);
    assert_eq!(
        child_engine_hash, child_virtdisk_hash,
        "differencing child VHDX hash mismatch"
    );
}

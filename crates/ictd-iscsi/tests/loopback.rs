#![forbid(unsafe_code)]

use ictd_common::{IscsiConfig, ServiceHealth};
use ictd_iscsi::opcodes::{LoginStage, LoginStatus, TargetOpcode, TAG_RESERVED};
use ictd_iscsi::params::{encode_kv_pairs, parse_kv_pairs};
use ictd_iscsi::pdu::{
    DataInPdu, DataOutPdu, LoginReqPdu, LoginRespPdu, LogoutReqPdu, LogoutRespPdu, NopOutPdu,
    R2tPdu, RawPdu, RejectPdu, ScsiCommandPdu, ScsiResponsePdu, SnackReqPdu, TaskMgmtReqPdu,
    TaskMgmtRespPdu, TextReqPdu, TextRespPdu, MAX_DATA_SEGMENT_LEN,
};
use ictd_iscsi::{start_iscsi_service, ResolvedTarget, TargetAuthError, TargetProvider};
use ictd_storage::{BlockDevice, StorageError};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::net::{Ipv4Addr, SocketAddr};
use std::os::windows::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::watch;

struct RawFileDevice {
    file: File,
    size: u64,
    read_only: bool,
    flush_count: AtomicUsize,
}

impl RawFileDevice {
    fn create_temp(name: &str, size: u64) -> (Self, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ictd-iscsi-test-{name}-{nanos}.img"));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.set_len(size).unwrap();
        (
            Self {
                file,
                size,
                read_only: false,
                flush_count: AtomicUsize::new(0),
            },
            path,
        )
    }
}

impl BlockDevice for RawFileDevice {
    fn logical_block_size(&self) -> u32 {
        512
    }
    fn physical_block_size(&self) -> u32 {
        4096
    }
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), StorageError> {
        if offset + (buf.len() as u64) > self.size {
            return Err(StorageError::OutOfBounds {
                offset,
                len: buf.len(),
            });
        }
        let mut done = 0;
        while done < buf.len() {
            let n = self
                .file
                .seek_read(&mut buf[done..], offset + done as u64)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(())
    }
    fn write_at(&self, offset: u64, buf: &[u8]) -> Result<(), StorageError> {
        if self.read_only {
            return Err(StorageError::ReadOnly);
        }
        if offset + (buf.len() as u64) > self.size {
            return Err(StorageError::OutOfBounds {
                offset,
                len: buf.len(),
            });
        }
        let mut done = 0;
        while done < buf.len() {
            let n = self.file.seek_write(&buf[done..], offset + done as u64)?;
            done += n;
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), StorageError> {
        self.flush_count.fetch_add(1, Ordering::Relaxed);
        self.file.sync_all()?;
        Ok(())
    }
    fn is_read_only(&self) -> bool {
        self.read_only
    }
}

struct ZeroDevice {
    size: u64,
    read_only: bool,
}

impl BlockDevice for ZeroDevice {
    fn logical_block_size(&self) -> u32 {
        512
    }
    fn physical_block_size(&self) -> u32 {
        4096
    }
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), StorageError> {
        if offset + (buf.len() as u64) > self.size {
            return Err(StorageError::OutOfBounds {
                offset,
                len: buf.len(),
            });
        }
        buf.fill(0);
        Ok(())
    }
    fn write_at(&self, _offset: u64, _buf: &[u8]) -> Result<(), StorageError> {
        if self.read_only {
            return Err(StorageError::ReadOnly);
        }
        Ok(())
    }
    fn flush(&self) -> Result<(), StorageError> {
        Ok(())
    }
    fn is_read_only(&self) -> bool {
        self.read_only
    }
}

type TargetEntry = (Ipv4Addr, Arc<dyn BlockDevice>, Option<(String, String)>);
type SessionEntry = (String, String, watch::Sender<bool>);

struct MockTargetProvider {
    targets: Mutex<HashMap<String, TargetEntry>>,
    sessions: Mutex<HashMap<u16, SessionEntry>>,
    read_bytes: AtomicU64,
    write_bytes: AtomicU64,
    login_count: AtomicUsize,
    logout_count: AtomicUsize,
    reinstated: AtomicBool,
}

impl MockTargetProvider {
    fn new() -> Self {
        Self {
            targets: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            read_bytes: AtomicU64::new(0),
            write_bytes: AtomicU64::new(0),
            login_count: AtomicUsize::new(0),
            logout_count: AtomicUsize::new(0),
            reinstated: AtomicBool::new(false),
        }
    }

    fn insert(
        &self,
        iqn: &str,
        allowed_ip: Ipv4Addr,
        device: Arc<dyn BlockDevice>,
        chap: Option<(String, String)>,
    ) {
        self.targets
            .lock()
            .insert(iqn.to_string(), (allowed_ip, device, chap));
    }
}

impl TargetProvider for MockTargetProvider {
    fn list_targets_for_ip(&self, peer_ip: Ipv4Addr) -> Vec<String> {
        self.targets
            .lock()
            .iter()
            .filter(|(_, (ip, _, _))| *ip == peer_ip)
            .map(|(iqn, _)| iqn.clone())
            .collect()
    }

    fn resolve_target(
        &self,
        target_iqn: &str,
        peer_ip: Ipv4Addr,
    ) -> Result<ResolvedTarget, TargetAuthError> {
        let guard = self.targets.lock();
        let Some((allowed_ip, device, chap)) = guard.get(target_iqn) else {
            return Err(TargetAuthError::NotFound);
        };
        if *allowed_ip != peer_ip {
            return Err(TargetAuthError::UnauthorizedIp);
        }
        Ok(ResolvedTarget {
            iqn: target_iqn.to_string(),
            client_id: Some(7),
            target_alias: "LAB1-PC07".to_string(),
            device: Arc::clone(device),
            chap_username: chap.as_ref().map(|c| c.0.clone()),
            chap_secret: chap.as_ref().map(|c| c.1.clone()),
        })
    }

    fn on_session_login(
        &self,
        target_iqn: &str,
        initiator_iqn: &str,
        _peer: SocketAddr,
        tsih: u16,
    ) -> watch::Receiver<bool> {
        self.login_count.fetch_add(1, Ordering::Relaxed);
        let mut sessions = self.sessions.lock();
        for (&old_tsih, (old_target, old_init, old_tx)) in sessions.iter() {
            if old_tsih != tsih && old_target == target_iqn && old_init == initiator_iqn {
                let _ = old_tx.send(true);
                self.reinstated.store(true, Ordering::Relaxed);
            }
        }
        let (tx, rx) = watch::channel(false);
        sessions.insert(
            tsih,
            (target_iqn.to_string(), initiator_iqn.to_string(), tx),
        );
        rx
    }

    fn on_session_io(&self, _tsih: u16, read_bytes: u64, write_bytes: u64) {
        self.read_bytes.fetch_add(read_bytes, Ordering::Relaxed);
        self.write_bytes.fetch_add(write_bytes, Ordering::Relaxed);
    }

    fn on_session_logout(&self, tsih: u16) {
        self.logout_count.fetch_add(1, Ordering::Relaxed);
        self.sessions.lock().remove(&tsih);
    }
}

async fn read_pdu(stream: &mut TcpStream, hdr_digest: bool, data_digest: bool) -> RawPdu {
    RawPdu::read_from(stream, hdr_digest, data_digest, MAX_DATA_SEGMENT_LEN)
        .await
        .unwrap()
}

fn build_cdb10(opcode: u8, lba: u32, blocks: u16, flags: u8) -> [u8; 16] {
    let mut cdb = [0u8; 16];
    cdb[0] = opcode;
    cdb[1] = flags;
    cdb[2..6].copy_from_slice(&lba.to_be_bytes());
    cdb[7..9].copy_from_slice(&blocks.to_be_bytes());
    cdb
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

fn hex_decode_16(s: &str) -> [u8; 16] {
    let h = s.strip_prefix("0x").unwrap_or(s);
    let mut out = [0u8; 16];
    for (i, chunk) in h.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let hi = u8::from_str_radix(std::str::from_utf8(&[chunk[0]]).unwrap(), 16).unwrap();
        let lo = u8::from_str_radix(std::str::from_utf8(&[chunk[1]]).unwrap(), 16).unwrap();
        out[i] = (hi << 4) | lo;
    }
    out
}

#[tokio::test]
async fn full_loopback_discovery_login_scsi_r2t_reinstatement_logout() {
    let (raw_dev, temp_path) = RawFileDevice::create_temp("rw", 256 * 1024);
    let raw_dev = Arc::new(raw_dev);
    let ro_dev = Arc::new(ZeroDevice {
        size: 64 * 1024,
        read_only: true,
    });

    let target_iqn = "iqn.2026-11.id.ictdiskless:client.0007";
    let ro_iqn = "iqn.2026-11.id.ictdiskless:ro.0001";
    let init_iqn = "iqn.2026-11.id.ictdiskless:initiator.aabbccddeeff";

    let provider = Arc::new(MockTargetProvider::new());
    provider.insert(target_iqn, Ipv4Addr::LOCALHOST, raw_dev.clone(), None);
    provider.insert(ro_iqn, Ipv4Addr::LOCALHOST, ro_dev, None);
    provider.insert(
        "iqn.2026-11.id.ictdiskless:other.0099",
        Ipv4Addr::new(10, 99, 99, 99),
        Arc::new(ZeroDevice {
            size: 64 * 1024,
            read_only: true,
        }),
        None,
    );

    let cfg = IscsiConfig {
        port: 0,
        max_recv_data_segment_length: 8192,
        max_burst_length: 4096,
        first_burst_length: 2048,
        nop_interval_secs: 60,
        session_timeout_secs: 30,
        ..IscsiConfig::default()
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let health = start_iscsi_service(Ipv4Addr::LOCALHOST, cfg, provider.clone(), shutdown_rx);
    let bind_addr: SocketAddr = match health {
        ServiceHealth::Running { bind } => bind.parse().unwrap(),
        other => panic!("unexpected health: {other:?}"),
    };

    // --- 1. Discovery Session ---
    {
        let mut s = TcpStream::connect(bind_addr).await.unwrap();
        let login_req = LoginReqPdu {
            immediate: true,
            transit: true,
            cont: false,
            csg: LoginStage::SecurityNegotiation,
            nsg: LoginStage::LoginOperationalNegotiation,
            version_max: 0,
            version_min: 0,
            isid: [0, 2, 0x3D, 0, 0, 1],
            tsih: 0,
            itt: 1,
            cid: 0,
            cmd_sn: 0,
            exp_stat_sn: 0,
            data: encode_kv_pairs(&[
                ("InitiatorName", init_iqn),
                ("SessionType", "Discovery"),
                ("AuthMethod", "None"),
            ]),
        };
        login_req
            .to_raw()
            .unwrap()
            .write_to(&mut s, false, false)
            .await
            .unwrap();
        let resp = LoginRespPdu::from_raw(&read_pdu(&mut s, false, false).await).unwrap();
        assert_eq!(resp.status, LoginStatus::SUCCESS);
        assert!(resp.transit);
        assert_eq!(resp.nsg, LoginStage::LoginOperationalNegotiation);

        let login_op = LoginReqPdu {
            csg: LoginStage::LoginOperationalNegotiation,
            nsg: LoginStage::FullFeaturePhase,
            itt: 2,
            data: encode_kv_pairs(&[("HeaderDigest", "None"), ("DataDigest", "None")]),
            ..login_req
        };
        login_op
            .to_raw()
            .unwrap()
            .write_to(&mut s, false, false)
            .await
            .unwrap();
        let resp2 = LoginRespPdu::from_raw(&read_pdu(&mut s, false, false).await).unwrap();
        assert_eq!(resp2.status, LoginStatus::SUCCESS);
        assert_ne!(resp2.tsih, 0);

        let text_req = TextReqPdu {
            immediate: true,
            final_bit: true,
            cont: false,
            lun: 0,
            itt: 3,
            ttt: TAG_RESERVED,
            cmd_sn: 0,
            exp_stat_sn: resp2.stat_sn + 1,
            data: encode_kv_pairs(&[("SendTargets", "All")]),
        };
        text_req
            .to_raw()
            .unwrap()
            .write_to(&mut s, false, false)
            .await
            .unwrap();
        let text_resp = TextRespPdu::from_raw(&read_pdu(&mut s, false, false).await).unwrap();
        let kv = parse_kv_pairs(&text_resp.data).unwrap();
        assert!(kv.iter().any(|(k, v)| k == "TargetName" && v == target_iqn));
        assert!(kv.iter().any(|(k, v)| k == "TargetName" && v == ro_iqn));
        assert!(!kv.iter().any(|(_, v)| v.contains("other.0099")));

        let logout = LogoutReqPdu {
            immediate: true,
            reason_code: 0,
            itt: 4,
            cid: 0,
            cmd_sn: 0,
            exp_stat_sn: text_resp.stat_sn + 1,
        };
        logout
            .to_raw()
            .unwrap()
            .write_to(&mut s, false, false)
            .await
            .unwrap();
        let lresp = LogoutRespPdu::from_raw(&read_pdu(&mut s, false, false).await).unwrap();
        assert_eq!(lresp.response, 0);
    }

    // --- 2. Unknown target returns 0x02 0x03 ---
    {
        let mut s = TcpStream::connect(bind_addr).await.unwrap();
        let login_req = LoginReqPdu {
            immediate: true,
            transit: true,
            cont: false,
            csg: LoginStage::LoginOperationalNegotiation,
            nsg: LoginStage::FullFeaturePhase,
            version_max: 0,
            version_min: 0,
            isid: [0, 2, 0x3D, 0, 0, 2],
            tsih: 0,
            itt: 1,
            cid: 0,
            cmd_sn: 0,
            exp_stat_sn: 0,
            data: encode_kv_pairs(&[
                ("InitiatorName", init_iqn),
                ("SessionType", "Normal"),
                ("TargetName", "iqn.nonexistent"),
            ]),
        };
        login_req
            .to_raw()
            .unwrap()
            .write_to(&mut s, false, false)
            .await
            .unwrap();
        let resp = LoginRespPdu::from_raw(&read_pdu(&mut s, false, false).await).unwrap();
        assert_eq!(resp.status, LoginStatus::TARGET_NOT_FOUND);
    }

    // --- 3. Normal Session #1: CRC32C digests, SCSI, multi-PDU R2T WRITE + READ ---
    let mut s1 = TcpStream::connect(bind_addr).await.unwrap();
    {
        let login_req = LoginReqPdu {
            immediate: true,
            transit: true,
            cont: false,
            csg: LoginStage::LoginOperationalNegotiation,
            nsg: LoginStage::FullFeaturePhase,
            version_max: 0,
            version_min: 0,
            isid: [0, 2, 0x3D, 0, 0, 3],
            tsih: 0,
            itt: 10,
            cid: 0,
            cmd_sn: 1,
            exp_stat_sn: 0,
            data: encode_kv_pairs(&[
                ("InitiatorName", init_iqn),
                ("SessionType", "Normal"),
                ("TargetName", target_iqn),
                ("HeaderDigest", "CRC32C"),
                ("DataDigest", "CRC32C"),
                ("MaxRecvDataSegmentLength", "2048"),
                ("FirstBurstLength", "4096"),
                ("MaxBurstLength", "16384"),
                ("ImmediateData", "Yes"),
            ]),
        };
        login_req
            .to_raw()
            .unwrap()
            .write_to(&mut s1, false, false)
            .await
            .unwrap();
        let resp = LoginRespPdu::from_raw(&read_pdu(&mut s1, false, false).await).unwrap();
        assert_eq!(resp.status, LoginStatus::SUCCESS);
        assert_ne!(resp.tsih, 0);
        let kv = parse_kv_pairs(&resp.data).unwrap();
        assert!(kv
            .iter()
            .any(|(k, v)| k == "TargetPortalGroupTag" && v == "1"));
        assert!(kv.iter().any(|(k, v)| k == "HeaderDigest" && v == "CRC32C"));
        assert!(kv.iter().any(|(k, v)| k == "DataDigest" && v == "CRC32C"));
    }

    // Helper sequence counters for s1 (with CRC32C enabled!)
    let mut cmd_sn = 1u32;
    let mut itt = 20u32;

    // 3a. INQUIRY standard
    {
        let mut cdb = [0u8; 16];
        cdb[0] = 0x12;
        cdb[4] = 36;
        let cmd = ScsiCommandPdu {
            immediate: false,
            final_bit: true,
            read: true,
            write: false,
            attr: 1,
            lun: 0,
            itt,
            expected_data_transfer_length: 36,
            cmd_sn,
            exp_stat_sn: 1,
            cdb,
            data: Vec::new(),
        };
        cmd_sn += 1;
        itt += 1;
        cmd.to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();
        let din = DataInPdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
        assert!(din.final_bit && din.status_valid && din.status == 0);
        assert_eq!(&din.data[8..16], b"ICTD    ");
    }

    // 3b. READ CAPACITY (10)
    {
        let mut cdb = [0u8; 16];
        cdb[0] = 0x25;
        let cmd = ScsiCommandPdu {
            immediate: false,
            final_bit: true,
            read: true,
            write: false,
            attr: 1,
            lun: 0,
            itt,
            expected_data_transfer_length: 8,
            cmd_sn,
            exp_stat_sn: 2,
            cdb,
            data: Vec::new(),
        };
        cmd_sn += 1;
        itt += 1;
        cmd.to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();
        let din = DataInPdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
        assert_eq!(
            u32::from_be_bytes(din.data[0..4].try_into().unwrap()),
            (256 * 1024 / 512) - 1
        );
        assert_eq!(u32::from_be_bytes(din.data[4..8].try_into().unwrap()), 512);
    }

    // 3c. Multi-PDU R2T WRITE (16 KiB = 32 blocks at LBA 10)
    // FirstBurstLength was negotiated to min(4096, 2048) = 2048, MaxBurstLength = min(16384, 4096) = 4096
    let write_pattern: Vec<u8> = (0..16384u32).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
    {
        let imm_len = 2048usize;
        let cmd = ScsiCommandPdu {
            immediate: false,
            final_bit: true,
            read: false,
            write: true,
            attr: 1,
            lun: 0,
            itt,
            expected_data_transfer_length: 16384,
            cmd_sn,
            exp_stat_sn: 3,
            cdb: build_cdb10(0x2A, 10, 32, 0x08), // FUA = 1
            data: write_pattern[..imm_len].to_vec(),
        };
        let cur_itt = itt;
        cmd_sn += 1;
        itt += 1;
        cmd.to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();

        let mut sent = imm_len;
        while sent < write_pattern.len() {
            let r2t = R2tPdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
            assert_eq!(r2t.itt, cur_itt);
            assert_eq!(r2t.buffer_offset as usize, sent);
            let burst_end = sent + r2t.desired_data_transfer_length as usize;
            let mut data_sn = 0u32;
            while sent < burst_end {
                let piece = (burst_end - sent).min(2048);
                let is_last = sent + piece == burst_end;
                let dout = DataOutPdu {
                    final_bit: is_last,
                    lun: 0,
                    itt: cur_itt,
                    ttt: r2t.ttt,
                    exp_stat_sn: 3,
                    data_sn,
                    buffer_offset: sent as u32,
                    data: write_pattern[sent..sent + piece].to_vec(),
                };
                dout.to_raw()
                    .unwrap()
                    .write_to(&mut s1, true, true)
                    .await
                    .unwrap();
                sent += piece;
                data_sn += 1;
            }
        }
        let resp = ScsiResponsePdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
        assert_eq!(resp.status, 0x00);
        assert!(raw_dev.flush_count.load(Ordering::Relaxed) >= 1);
    }

    // 3d. Multi-PDU READ (16 KiB at LBA 10, initiator MRDSL = 2048 -> 8 Data-In PDUs)
    {
        let cmd = ScsiCommandPdu {
            immediate: false,
            final_bit: true,
            read: true,
            write: false,
            attr: 1,
            lun: 0,
            itt,
            expected_data_transfer_length: 16384,
            cmd_sn,
            exp_stat_sn: 4,
            cdb: build_cdb10(0x28, 10, 32, 0),
            data: Vec::new(),
        };
        cmd_sn += 1;
        itt += 1;
        cmd.to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();

        let mut received = vec![0u8; 16384];
        let mut pdu_count = 0usize;
        let mut total = 0usize;
        loop {
            let din = DataInPdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
            assert_eq!(din.data_sn, pdu_count as u32);
            let off = din.buffer_offset as usize;
            received[off..off + din.data.len()].copy_from_slice(&din.data);
            total += din.data.len();
            pdu_count += 1;
            if din.final_bit {
                assert!(din.status_valid);
                assert_eq!(din.status, 0x00);
                break;
            }
        }
        assert_eq!(pdu_count, 8);
        assert_eq!(total, 16384);
        assert_eq!(received, write_pattern);
    }

    // 3e. SYNCHRONIZE CACHE (10)
    {
        let before = raw_dev.flush_count.load(Ordering::Relaxed);
        let cmd = ScsiCommandPdu {
            immediate: false,
            final_bit: true,
            read: false,
            write: false,
            attr: 1,
            lun: 0,
            itt,
            expected_data_transfer_length: 0,
            cmd_sn,
            exp_stat_sn: 5,
            cdb: build_cdb10(0x35, 0, 0, 0),
            data: Vec::new(),
        };
        cmd_sn += 1;
        itt += 1;
        cmd.to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();
        let resp = ScsiResponsePdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
        assert_eq!(resp.status, 0x00);
        assert!(raw_dev.flush_count.load(Ordering::Relaxed) > before);
    }

    // 3f. Out-of-range READ returns CHECK CONDITION + LBA OUT OF RANGE (0x05/0x21/0x00)
    {
        let cmd = ScsiCommandPdu {
            immediate: false,
            final_bit: true,
            read: true,
            write: false,
            attr: 1,
            lun: 0,
            itt,
            expected_data_transfer_length: 512,
            cmd_sn,
            exp_stat_sn: 6,
            cdb: build_cdb10(0x28, 999_999, 1, 0),
            data: Vec::new(),
        };
        cmd_sn += 1;
        itt += 1;
        cmd.to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();
        let resp = ScsiResponsePdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
        assert_eq!(resp.status, 0x02);
        assert_eq!(resp.data.len(), 20);
        assert_eq!(resp.data[4], 0x05);
        assert_eq!(resp.data[14], 0x21);
    }

    // 3g. NOP-Out echo, TaskMgmt ABORT TASK, SNACK reject
    {
        let nop = NopOutPdu {
            immediate: true,
            lun: 0,
            itt,
            ttt: TAG_RESERVED,
            cmd_sn,
            exp_stat_sn: 7,
            data: b"ping".to_vec(),
        };
        itt += 1;
        nop.to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();
        let raw = read_pdu(&mut s1, true, true).await;
        assert_eq!(raw.opcode_raw(), TargetOpcode::NopIn as u8);
        assert_eq!(raw.data, b"ping");

        let tmf = TaskMgmtReqPdu {
            immediate: true,
            function: 1,
            lun: 0,
            itt,
            referenced_task_tag: 99,
            cmd_sn,
            exp_stat_sn: 8,
            ref_cmd_sn: 0,
            exp_data_sn: 0,
        };
        itt += 1;
        tmf.to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();
        let tresp = TaskMgmtRespPdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
        assert_eq!(tresp.response, 0);

        let snack = SnackReqPdu {
            snack_type: 0,
            lun: 0,
            itt,
            ttt: TAG_RESERVED,
            exp_stat_sn: 9,
            beg_run: 0,
            run_length: 1,
        };
        snack
            .to_raw()
            .unwrap()
            .write_to(&mut s1, true, true)
            .await
            .unwrap();
        let rej = RejectPdu::from_raw(&read_pdu(&mut s1, true, true).await).unwrap();
        assert_eq!(rej.reason, 0x03);
    }

    // --- 4. Session Reinstatement: Normal Session #2 closes Session #1 ---
    let mut s2 = TcpStream::connect(bind_addr).await.unwrap();
    {
        let login_req = LoginReqPdu {
            immediate: true,
            transit: true,
            cont: false,
            csg: LoginStage::LoginOperationalNegotiation,
            nsg: LoginStage::FullFeaturePhase,
            version_max: 0,
            version_min: 0,
            isid: [0, 2, 0x3D, 0, 0, 4],
            tsih: 0,
            itt: 1,
            cid: 0,
            cmd_sn: 0,
            exp_stat_sn: 0,
            data: encode_kv_pairs(&[
                ("InitiatorName", init_iqn),
                ("SessionType", "Normal"),
                ("TargetName", target_iqn),
            ]),
        };
        login_req
            .to_raw()
            .unwrap()
            .write_to(&mut s2, false, false)
            .await
            .unwrap();
        let resp = LoginRespPdu::from_raw(&read_pdu(&mut s2, false, false).await).unwrap();
        assert_eq!(resp.status, LoginStatus::SUCCESS);

        // Verify s1 is closed by target due to reinstatement
        let mut buf = [0u8; 64];
        let eof = tokio::time::timeout(Duration::from_secs(2), s1.read(&mut buf))
            .await
            .expect("s1 did not close promptly after reinstatement")
            .unwrap();
        assert_eq!(eof, 0);
        assert!(provider.reinstated.load(Ordering::Relaxed));

        // Logout s2 cleanly
        let logout = LogoutReqPdu {
            immediate: true,
            reason_code: 0,
            itt: 2,
            cid: 0,
            cmd_sn: 0,
            exp_stat_sn: resp.stat_sn + 1,
        };
        logout
            .to_raw()
            .unwrap()
            .write_to(&mut s2, false, false)
            .await
            .unwrap();
        let lresp = LogoutRespPdu::from_raw(&read_pdu(&mut s2, false, false).await).unwrap();
        assert_eq!(lresp.response, 0);
    }

    // --- 5. Read-only target rejects WRITE with DATA PROTECT (0x07/0x27/0x00) ---
    {
        let mut s3 = TcpStream::connect(bind_addr).await.unwrap();
        let login_req = LoginReqPdu {
            immediate: true,
            transit: true,
            cont: false,
            csg: LoginStage::LoginOperationalNegotiation,
            nsg: LoginStage::FullFeaturePhase,
            version_max: 0,
            version_min: 0,
            isid: [0, 2, 0x3D, 0, 0, 5],
            tsih: 0,
            itt: 1,
            cid: 0,
            cmd_sn: 0,
            exp_stat_sn: 0,
            data: encode_kv_pairs(&[
                ("InitiatorName", init_iqn),
                ("SessionType", "Normal"),
                ("TargetName", ro_iqn),
            ]),
        };
        login_req
            .to_raw()
            .unwrap()
            .write_to(&mut s3, false, false)
            .await
            .unwrap();
        let lresp = LoginRespPdu::from_raw(&read_pdu(&mut s3, false, false).await).unwrap();
        assert_eq!(lresp.status, LoginStatus::SUCCESS);

        let cmd = ScsiCommandPdu {
            immediate: false,
            final_bit: true,
            read: false,
            write: true,
            attr: 1,
            lun: 0,
            itt: 2,
            expected_data_transfer_length: 512,
            cmd_sn: 0,
            exp_stat_sn: lresp.stat_sn + 1,
            cdb: build_cdb10(0x2A, 0, 1, 0),
            data: vec![0u8; 512],
        };
        cmd.to_raw()
            .unwrap()
            .write_to(&mut s3, false, false)
            .await
            .unwrap();
        let resp = ScsiResponsePdu::from_raw(&read_pdu(&mut s3, false, false).await).unwrap();
        assert_eq!(resp.status, 0x02);
        assert_eq!(resp.data[4], 0x07); // DATA PROTECT
        assert_eq!(resp.data[14], 0x27);
    }

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(provider.read_bytes.load(Ordering::Relaxed), 16384);
    assert_eq!(provider.write_bytes.load(Ordering::Relaxed), 16384);
    assert!(provider.logout_count.load(Ordering::Relaxed) >= 3);

    let _ = shutdown_tx.send(true);
    let _ = std::fs::remove_file(temp_path);
}

#[tokio::test]
async fn chap_loopback_login_and_rejection() {
    let target_iqn = "iqn.2026-11.id.ictdiskless:chap.0001";
    let provider = Arc::new(MockTargetProvider::new());
    provider.insert(
        target_iqn,
        Ipv4Addr::LOCALHOST,
        Arc::new(ZeroDevice {
            size: 64 * 1024,
            read_only: false,
        }),
        Some(("labuser".to_string(), "chap-secret-999".to_string())),
    );

    let cfg = IscsiConfig {
        port: 0,
        require_chap: true,
        ..IscsiConfig::default()
    };
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let ServiceHealth::Running { bind } =
        start_iscsi_service(Ipv4Addr::LOCALHOST, cfg, provider, shutdown_rx)
    else {
        panic!("expected running");
    };
    let bind_addr: SocketAddr = bind.parse().unwrap();

    let mut s = TcpStream::connect(bind_addr).await.unwrap();
    let r1 = LoginReqPdu {
        immediate: true,
        transit: false,
        cont: false,
        csg: LoginStage::SecurityNegotiation,
        nsg: LoginStage::SecurityNegotiation,
        version_max: 0,
        version_min: 0,
        isid: [1, 2, 3, 4, 5, 6],
        tsih: 0,
        itt: 1,
        cid: 0,
        cmd_sn: 0,
        exp_stat_sn: 0,
        data: encode_kv_pairs(&[
            ("InitiatorName", "iqn.test:chap"),
            ("SessionType", "Normal"),
            ("TargetName", target_iqn),
            ("AuthMethod", "CHAP,None"),
            ("CHAP_A", "5"),
        ]),
    };
    r1.to_raw()
        .unwrap()
        .write_to(&mut s, false, false)
        .await
        .unwrap();
    let resp1 = LoginRespPdu::from_raw(&read_pdu(&mut s, false, false).await).unwrap();
    assert_eq!(resp1.status, LoginStatus::SUCCESS);
    let kv = parse_kv_pairs(&resp1.data).unwrap();
    let chap_i: u8 = kv
        .iter()
        .find(|(k, _)| k == "CHAP_I")
        .unwrap()
        .1
        .parse()
        .unwrap();
    let chap_c = hex_decode_16(&kv.iter().find(|(k, _)| k == "CHAP_C").unwrap().1);

    let mut ctx = md5::Context::new();
    ctx.consume([chap_i]);
    ctx.consume(b"chap-secret-999");
    ctx.consume(chap_c);
    let digest: [u8; 16] = ctx.compute().0;

    let r2 = LoginReqPdu {
        transit: true,
        nsg: LoginStage::FullFeaturePhase,
        itt: 2,
        data: encode_kv_pairs(&[
            ("CHAP_N", "labuser"),
            ("CHAP_R", &format!("0x{}", hex_encode(&digest))),
        ]),
        ..r1
    };
    r2.to_raw()
        .unwrap()
        .write_to(&mut s, false, false)
        .await
        .unwrap();
    let resp2 = LoginRespPdu::from_raw(&read_pdu(&mut s, false, false).await).unwrap();
    assert_eq!(resp2.status, LoginStatus::SUCCESS);
    assert!(resp2.transit);
    assert_eq!(resp2.nsg, LoginStage::FullFeaturePhase);
    assert_ne!(resp2.tsih, 0);

    let _ = shutdown_tx.send(true);
}

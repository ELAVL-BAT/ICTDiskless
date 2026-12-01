//! Runtime registry of active iSCSI targets and live sessions (§9.7.5).

use ictd_common::ClientStatus;
use ictd_iscsi::{ResolvedTarget, TargetAuthError, TargetProvider};
use ictd_storage::BlockDevice;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Client,
    Install,
    Edit,
}

#[derive(Clone)]
pub struct TargetEntry {
    pub iqn: String,
    pub client_id: Option<i64>,
    pub target_alias: String,
    pub allowed_ip: Ipv4Addr,
    pub kind: TargetKind,
    pub device: Arc<dyn BlockDevice>,
    pub chap_username: Option<String>,
    pub chap_secret: Option<String>,
}

pub struct LiveSessionInfo {
    pub tsih: u16,
    pub target_iqn: String,
    pub client_id: Option<i64>,
    pub initiator_iqn: String,
    pub peer: SocketAddr,
    pub started: Instant,
    pub login_seq: u32,
    pub bytes_read: AtomicU64,
    pub bytes_written: AtomicU64,
    cancel_tx: watch::Sender<bool>,
}

#[derive(Default)]
pub struct ClientIoStats {
    pub bytes_read: AtomicU64,
    pub bytes_written: AtomicU64,
}

type StatusCallback = Arc<dyn Fn(i64, ClientStatus) + Send + Sync>;

#[derive(Default)]
pub struct SessionRegistry {
    targets: RwLock<HashMap<String, TargetEntry>>,
    live: RwLock<HashMap<u16, Arc<LiveSessionInfo>>>,
    login_counts: RwLock<HashMap<String, u32>>,
    client_io: RwLock<HashMap<i64, Arc<ClientIoStats>>>,
    last_session_ended: RwLock<HashMap<i64, Instant>>,
    status_cb: RwLock<Option<StatusCallback>>,
}

impl SessionRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_status_callback(&self, cb: StatusCallback) {
        *self.status_cb.write() = Some(cb);
    }

    pub fn register_target(&self, entry: TargetEntry) {
        self.login_counts.write().remove(&entry.iqn);
        self.targets.write().insert(entry.iqn.clone(), entry);
    }

    pub fn unregister_target(&self, iqn: &str) {
        self.targets.write().remove(iqn);
        self.login_counts.write().remove(iqn);
    }

    /// Removes all registered iSCSI targets owned by `client_id` so underlying
    /// `BlockDevice` handles (`OverlayDevice`, `VhdxDevice`) are dropped immediately.
    pub fn unregister_client_targets(&self, client_id: i64) -> usize {
        let iqns: Vec<String> = self
            .targets
            .read()
            .iter()
            .filter(|(_, entry)| entry.client_id == Some(client_id))
            .map(|(iqn, _)| iqn.clone())
            .collect();
        let count = iqns.len();
        if count > 0 {
            let mut targets = self.targets.write();
            let mut login_counts = self.login_counts.write();
            for iqn in iqns {
                targets.remove(&iqn);
                login_counts.remove(&iqn);
            }
        }
        count
    }

    #[must_use]
    pub fn get_target(&self, iqn: &str) -> Option<TargetEntry> {
        self.targets.read().get(iqn).cloned()
    }

    pub fn list_targets_for_ip(&self, ip: Ipv4Addr) -> Vec<TargetEntry> {
        self.targets
            .read()
            .values()
            .filter(|t| t.allowed_ip == ip)
            .cloned()
            .collect()
    }

    /// Force-closes any active live sessions belonging to `client_id` (stale sessions on reboot).
    pub fn close_client_sessions(&self, client_id: i64) -> usize {
        let to_close: Vec<(u16, Arc<LiveSessionInfo>)> = self
            .live
            .read()
            .iter()
            .filter(|(_, s)| s.client_id == Some(client_id))
            .map(|(tsih, s)| (*tsih, Arc::clone(s)))
            .collect();
        let count = to_close.len();
        if count > 0 {
            let mut live = self.live.write();
            for (tsih, session) in to_close {
                let _ = session.cancel_tx.send(true);
                live.remove(&tsih);
            }
            self.last_session_ended
                .write()
                .insert(client_id, Instant::now());
        }
        count
    }

    #[must_use]
    pub fn has_live_session_for_client(&self, client_id: i64) -> bool {
        self.live
            .read()
            .values()
            .any(|s| s.client_id == Some(client_id))
    }

    #[must_use]
    pub fn live_session_count(&self) -> usize {
        self.live.read().len()
    }

    #[must_use]
    pub fn client_io_totals(&self, client_id: i64) -> (u64, u64) {
        self.client_io.read().get(&client_id).map_or((0, 0), |s| {
            (
                s.bytes_read.load(Ordering::Relaxed),
                s.bytes_written.load(Ordering::Relaxed),
            )
        })
    }

    #[must_use]
    pub fn last_session_ended_at(&self, client_id: i64) -> Option<Instant> {
        self.last_session_ended.read().get(&client_id).copied()
    }
}

impl TargetProvider for SessionRegistry {
    fn list_targets_for_ip(&self, peer_ip: Ipv4Addr) -> Vec<String> {
        self.targets
            .read()
            .values()
            .filter(|t| t.allowed_ip == peer_ip)
            .map(|t| t.iqn.clone())
            .collect()
    }

    fn resolve_target(
        &self,
        target_iqn: &str,
        peer_ip: Ipv4Addr,
    ) -> Result<ResolvedTarget, TargetAuthError> {
        let entry = self
            .targets
            .read()
            .get(target_iqn)
            .cloned()
            .ok_or(TargetAuthError::NotFound)?;

        if !entry.allowed_ip.is_unspecified() && entry.allowed_ip != peer_ip {
            return Err(TargetAuthError::UnauthorizedIp);
        }

        Ok(ResolvedTarget {
            iqn: entry.iqn,
            client_id: entry.client_id,
            target_alias: entry.target_alias,
            device: entry.device,
            chap_username: entry.chap_username,
            chap_secret: entry.chap_secret,
        })
    }

    fn on_session_login(
        &self,
        target_iqn: &str,
        initiator_iqn: &str,
        peer: SocketAddr,
        tsih: u16,
    ) -> watch::Receiver<bool> {
        let client_id = self
            .targets
            .read()
            .get(target_iqn)
            .and_then(|t| t.client_id);

        let (cancel_tx, cancel_rx) = watch::channel(false);

        let login_seq = {
            let mut counts = self.login_counts.write();
            let seq = counts.entry(target_iqn.to_string()).or_insert(0);
            *seq += 1;
            *seq
        };

        // Session reinstatement: terminate older sessions for the same target/initiator
        let stale: Vec<u16> = {
            let live = self.live.read();
            live.iter()
                .filter(|(_, s)| s.target_iqn == target_iqn && s.initiator_iqn == initiator_iqn)
                .map(|(id, _)| *id)
                .collect()
        };
        if !stale.is_empty() {
            let mut live = self.live.write();
            for old_tsih in stale {
                if let Some(old) = live.remove(&old_tsih) {
                    let _ = old.cancel_tx.send(true);
                }
            }
        }

        let info = Arc::new(LiveSessionInfo {
            tsih,
            target_iqn: target_iqn.to_string(),
            client_id,
            initiator_iqn: initiator_iqn.to_string(),
            peer,
            started: Instant::now(),
            login_seq,
            bytes_read: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
            cancel_tx,
        });
        self.live.write().insert(tsih, info);

        if let Some(cid) = client_id {
            self.last_session_ended.write().remove(&cid);
            if let Some(cb) = self.status_cb.read().as_ref() {
                let status = if login_seq <= 1 {
                    ClientStatus::BootingFirmware
                } else {
                    ClientStatus::BootingWindows
                };
                cb(cid, status);
            }
        }

        cancel_rx
    }

    fn on_session_io(&self, tsih: u16, read_bytes: u64, write_bytes: u64) {
        let client_id = {
            let live = self.live.read();
            let Some(sess) = live.get(&tsih) else {
                return;
            };
            if read_bytes > 0 {
                sess.bytes_read.fetch_add(read_bytes, Ordering::Relaxed);
            }
            if write_bytes > 0 {
                sess.bytes_written.fetch_add(write_bytes, Ordering::Relaxed);
            }
            sess.client_id
        };

        if let Some(cid) = client_id {
            let stats = {
                let mut map = self.client_io.write();
                Arc::clone(map.entry(cid).or_default())
            };
            if read_bytes > 0 {
                stats.bytes_read.fetch_add(read_bytes, Ordering::Relaxed);
            }
            if write_bytes > 0 {
                stats
                    .bytes_written
                    .fetch_add(write_bytes, Ordering::Relaxed);
            }
        }
    }

    fn on_session_logout(&self, tsih: u16) {
        let removed = self.live.write().remove(&tsih);
        if let Some(sess) = removed {
            if let Some(cid) = sess.client_id {
                if !self.has_live_session_for_client(cid) {
                    self.last_session_ended.write().insert(cid, Instant::now());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ictd_storage::ZeroDevice;

    #[test]
    fn unregister_client_targets_drops_only_client_device_handles() {
        let registry = SessionRegistry::new();
        let dev_c1: Arc<dyn BlockDevice> = Arc::new(ZeroDevice::new(4096, 512, 512));
        let dev_c2: Arc<dyn BlockDevice> = Arc::new(ZeroDevice::new(4096, 512, 512));

        registry.register_target(TargetEntry {
            iqn: "iqn.2026-11.id.ictdiskless:client.0001".to_string(),
            client_id: Some(1),
            target_alias: "VMLAB-01".to_string(),
            allowed_ip: Ipv4Addr::new(172, 30, 1, 6),
            kind: TargetKind::Client,
            device: Arc::clone(&dev_c1),
            chap_username: None,
            chap_secret: None,
        });
        registry.register_target(TargetEntry {
            iqn: "iqn.2026-11.id.ictdiskless:client.0002".to_string(),
            client_id: Some(2),
            target_alias: "VMLAB-02".to_string(),
            allowed_ip: Ipv4Addr::new(172, 30, 1, 7),
            kind: TargetKind::Client,
            device: Arc::clone(&dev_c2),
            chap_username: None,
            chap_secret: None,
        });

        assert_eq!(Arc::strong_count(&dev_c1), 2);
        assert_eq!(Arc::strong_count(&dev_c2), 2);

        let removed = registry.unregister_client_targets(1);
        assert_eq!(removed, 1);
        assert_eq!(Arc::strong_count(&dev_c1), 1);
        assert_eq!(Arc::strong_count(&dev_c2), 2);
        assert!(registry
            .get_target("iqn.2026-11.id.ictdiskless:client.0001")
            .is_none());
        assert!(registry
            .get_target("iqn.2026-11.id.ictdiskless:client.0002")
            .is_some());
    }
}

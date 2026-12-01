//! iSCSI target implementation (RFC 7143 + SPC-4/SBC-3 + MD5 CHAP) — Phase 4 (§9.7).

#![forbid(unsafe_code)]

pub mod connection;
pub mod digest;
pub mod discovery;
pub mod login;
pub mod opcodes;
pub mod params;
pub mod pdu;
pub mod scsi;
pub mod session;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use thiserror::Error;
use tokio::sync::watch;

pub use session::start_iscsi_service;

/// Authorization / resolution failures returned by [`TargetProvider::resolve_target`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TargetAuthError {
    #[error("target not found")]
    NotFound,
    #[error("unauthorized initiator IP")]
    UnauthorizedIp,
    #[error("CHAP authentication required")]
    ChapRequired,
    #[error("CHAP authentication failed")]
    ChapFailed,
}

/// Target device and credentials resolved for an initiator IP.
pub struct ResolvedTarget {
    pub iqn: String,
    pub client_id: Option<i64>,
    pub target_alias: String,
    pub device: Arc<dyn ictd_storage::BlockDevice>,
    pub chap_username: Option<String>,
    pub chap_secret: Option<String>,
}

/// Callback interface bridging `ictd-iscsi` to `ictd-core`'s `SessionRegistry`.
pub trait TargetProvider: Send + Sync + 'static {
    fn list_targets_for_ip(&self, peer_ip: Ipv4Addr) -> Vec<String>;
    fn resolve_target(
        &self,
        target_iqn: &str,
        peer_ip: Ipv4Addr,
    ) -> Result<ResolvedTarget, TargetAuthError>;
    fn on_session_login(
        &self,
        target_iqn: &str,
        initiator_iqn: &str,
        peer: SocketAddr,
        tsih: u16,
    ) -> watch::Receiver<bool>;
    fn on_session_io(&self, tsih: u16, read_bytes: u64, write_bytes: u64);
    fn on_session_logout(&self, tsih: u16);
}

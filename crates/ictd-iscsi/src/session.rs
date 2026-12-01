//! iSCSI session state, TSIH allocation, TCP listener, and service entrypoint (§9.7.3).

use crate::connection::handle_connection;
use crate::opcodes::TAG_RESERVED;
use crate::TargetProvider;
use ictd_common::{IscsiConfig, ServiceHealth};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info, warn};

/// Allocates unique non-zero `TSIH` values across active iSCSI sessions.
#[derive(Debug, Default)]
pub struct TsihAllocator {
    inner: Mutex<TsihState>,
}

#[derive(Debug)]
struct TsihState {
    next: u16,
    active: HashSet<u16>,
}

impl Default for TsihState {
    fn default() -> Self {
        Self {
            next: 1,
            active: HashSet::new(),
        }
    }
}

impl TsihAllocator {
    /// Allocates a unique non-zero TSIH.
    #[must_use]
    pub fn alloc(&self) -> u16 {
        let mut guard = self.inner.lock();
        for _ in 0..u16::MAX {
            let candidate = if guard.next == 0 { 1 } else { guard.next };
            guard.next = candidate.wrapping_add(1);
            if candidate != 0 && !guard.active.contains(&candidate) {
                guard.active.insert(candidate);
                return candidate;
            }
        }
        1
    }

    /// Releases a TSIH when its session ends.
    pub fn release(&self, tsih: u16) {
        if tsih != 0 {
            self.inner.lock().active.remove(&tsih);
        }
    }
}

/// Per-session sequence number and transfer tag tracker in Full-Feature phase.
#[derive(Debug)]
pub struct SessionSeq {
    pub exp_cmd_sn: u32,
    pub stat_sn: u32,
    next_ttt: u32,
}

impl SessionSeq {
    #[must_use]
    pub fn new(exp_cmd_sn: u32, stat_sn: u32) -> Self {
        Self {
            exp_cmd_sn,
            stat_sn,
            next_ttt: 1,
        }
    }

    #[must_use]
    pub fn max_cmd_sn(&self) -> u32 {
        self.exp_cmd_sn.wrapping_add(31)
    }

    /// Advances `ExpCmdSN` for non-immediate commands within the `[ExpCmdSN, MaxCmdSN]` window.
    pub fn on_cmd_sn(&mut self, cmd_sn: u32, immediate: bool) {
        if !immediate {
            let delta = cmd_sn.wrapping_sub(self.exp_cmd_sn);
            if delta <= 31 {
                self.exp_cmd_sn = cmd_sn.wrapping_add(1);
            }
        }
    }

    #[must_use]
    pub fn next_stat_sn(&mut self) -> u32 {
        let cur = self.stat_sn;
        self.stat_sn = self.stat_sn.wrapping_add(1);
        cur
    }

    #[must_use]
    pub fn alloc_ttt(&mut self) -> u32 {
        let mut candidate = self.next_ttt;
        if candidate == TAG_RESERVED || candidate == 0 {
            candidate = 1;
        }
        self.next_ttt = candidate.wrapping_add(1);
        if self.next_ttt == TAG_RESERVED || self.next_ttt == 0 {
            self.next_ttt = 1;
        }
        candidate
    }
}

/// RAII guard guaranteeing `on_session_logout` and TSIH release on any exit path.
pub struct SessionCleanupGuard {
    provider: Option<Arc<dyn TargetProvider>>,
    tsih_alloc: Arc<TsihAllocator>,
    tsih: u16,
    is_normal: bool,
}

impl SessionCleanupGuard {
    #[must_use]
    pub fn new(
        provider: Arc<dyn TargetProvider>,
        tsih_alloc: Arc<TsihAllocator>,
        tsih: u16,
        is_normal: bool,
    ) -> Self {
        Self {
            provider: Some(provider),
            tsih_alloc,
            tsih,
            is_normal,
        }
    }
}

impl Drop for SessionCleanupGuard {
    fn drop(&mut self) {
        if self.is_normal {
            if let Some(provider) = self.provider.take() {
                provider.on_session_logout(self.tsih);
            }
        }
        self.tsih_alloc.release(self.tsih);
    }
}

/// Starts the iSCSI target TCP listener on `bind_ip:config.port`.
pub fn start_iscsi_service(
    bind_ip: Ipv4Addr,
    config: IscsiConfig,
    provider: Arc<dyn TargetProvider>,
    mut shutdown: watch::Receiver<bool>,
) -> ServiceHealth {
    let bind_addr = SocketAddr::from((bind_ip, config.port));
    let std_listener = match std::net::TcpListener::bind(bind_addr) {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("cannot bind iSCSI TCP listener on {bind_addr}: {e}");
            error!("{msg}");
            return ServiceHealth::Error {
                message: msg,
                hint: Some(format!(
                    "Check if another service (e.g. Microsoft iSCSI Target) is using port {}",
                    config.port
                )),
            };
        }
    };
    if let Err(e) = std_listener.set_nonblocking(true) {
        let msg = format!("failed to set iSCSI listener nonblocking: {e}");
        error!("{msg}");
        return ServiceHealth::Error {
            message: msg,
            hint: None,
        };
    }

    let listen_port = std_listener
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(config.port);

    let listener = match TcpListener::from_std(std_listener) {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("failed to adopt iSCSI listener into tokio: {e}");
            error!("{msg}");
            return ServiceHealth::Error {
                message: msg,
                hint: None,
            };
        }
    };

    let bind_str = format!("{bind_ip}:{listen_port}");
    info!(bind = %bind_str, "iSCSI target listening");

    let tsih_alloc = Arc::new(TsihAllocator::default());

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        info!("iSCSI target listener shutting down");
                        break;
                    }
                }
                res = listener.accept() => {
                    match res {
                        Ok((stream, peer_addr)) => {
                            let cfg = config.clone();
                            let prov = Arc::clone(&provider);
                            let alloc = Arc::clone(&tsih_alloc);
                            let shut = shutdown.clone();
                            tokio::spawn(async move {
                                if let Err(e) = handle_connection(
                                    stream,
                                    peer_addr,
                                    bind_ip,
                                    listen_port,
                                    cfg,
                                    prov,
                                    alloc,
                                    shut,
                                )
                                .await
                                {
                                    warn!(%peer_addr, error = %e, "iSCSI connection closed with error");
                                }
                            });
                        }
                        Err(e) => {
                            warn!(error = %e, "iSCSI accept failed");
                        }
                    }
                }
            }
        }
    });

    ServiceHealth::Running { bind: bind_str }
}

//! Client lifecycle manager, registration, boot preparation, provisioning, and agent handling (§9.5, §9.8, §9.9, §9.13).

use crate::image_manager::{compute_lower_id, ImageManager};
use crate::sessions::{SessionRegistry, TargetEntry, TargetKind};
use crate::state::{BootPlan, BootPrepareOutcome, ClientRuntimeState, ServiceStatuses};
use crate::wol::send_wol;
use crate::CoreError;
use ictd_common::iqn::{initiator_iqn, target_client_iqn, target_session_iqn};
use ictd_common::{
    AppPaths, ClientMode, ClientName, ClientStatus, Config, EventLevel, FirmwareKind, Mac,
    ServerEvent,
};
use ictd_db::clients::{BootMetadataPatch, ClientRow, ClientUpdate, NewClient};
use ictd_db::events::EventRow;
use ictd_db::groups::GroupRow;
use ictd_db::Database;
use ictd_provision::{
    client_layer_path, ProvisionOutcome, ProvisionQueue, ProvisionRequest, ProvisionStatus,
    DEFAULT_VOLUME_TIMEOUT,
};
use ictd_storage::{BlockDevice, OverlayDevice, OverlayMode};
use parking_lot::RwLock;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};
use tracing::{info, warn};

const AGENT_COMMAND_TTL: Duration = Duration::from_secs(300);
const OFFLINE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct ClientView {
    pub row: ClientRow,
    pub runtime: ClientRuntimeState,
}

#[derive(Debug, Clone)]
pub struct BootRequestInfo {
    pub mac: Mac,
    pub ip: Ipv4Addr,
    pub firmware: Option<FirmwareKind>,
    pub uuid: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentCommand {
    Reboot,
    Shutdown,
    Logoff,
    Message { text: String },
}

#[derive(Debug, Clone)]
struct QueuedCommand {
    command: AgentCommand,
    expires_at: Instant,
}

#[derive(Debug, Clone)]
pub struct AgentHeartbeatInput {
    pub client_id: i64,
    pub token: String,
    pub hostname: String,
    pub ip: Option<Ipv4Addr>,
    pub uptime_s: u64,
    pub user: Option<String>,
    pub hostname_mismatch: bool,
}

pub struct ClientManager {
    db: Arc<Database>,
    config: Arc<RwLock<Config>>,
    paths: AppPaths,
    bind_ip: RwLock<Ipv4Addr>,
    images: Arc<ImageManager>,
    sessions: Arc<SessionRegistry>,
    provisioner: ProvisionQueue,
    runtime: RwLock<HashMap<i64, ClientRuntimeState>>,
    last_heartbeat: RwLock<HashMap<i64, Instant>>,
    agent_commands: RwLock<HashMap<i64, VecDeque<QueuedCommand>>>,
    services: RwLock<ServiceStatuses>,
    events_tx: broadcast::Sender<ServerEvent>,
    volume_timeout: RwLock<Duration>,
}

impl ClientManager {
    #[must_use]
    pub fn new(
        db: Arc<Database>,
        config: Arc<RwLock<Config>>,
        paths: AppPaths,
        images: Arc<ImageManager>,
        sessions: Arc<SessionRegistry>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(256);

        // Temporary placeholder queue replaced immediately once Arc<ClientManager> is constructed?
        // Better: construct weak reference inside Arc::new_cyclic so the completion callback
        // directly updates DB & runtime without duplicating state.
        let mgr = Arc::new_cyclic(|weak: &std::sync::Weak<Self>| {
            let weak_cb = weak.clone();
            let provisioner = ProvisionQueue::spawn(Arc::new(move |client_id, result| {
                if let Some(this) = weak_cb.upgrade() {
                    this.on_provision_complete(client_id, result);
                }
            }));

            Self {
                db,
                config,
                paths,
                bind_ip: RwLock::new(Ipv4Addr::LOCALHOST),
                images,
                sessions,
                provisioner,
                runtime: RwLock::new(HashMap::new()),
                last_heartbeat: RwLock::new(HashMap::new()),
                agent_commands: RwLock::new(HashMap::new()),
                services: RwLock::new(ServiceStatuses::default()),
                events_tx,
                volume_timeout: RwLock::new(DEFAULT_VOLUME_TIMEOUT),
            }
        });

        let weak_status = Arc::downgrade(&mgr);
        mgr.sessions
            .set_status_callback(Arc::new(move |cid, status| {
                if let Some(this) = weak_status.upgrade() {
                    if let Ok(Some(c)) = this.db.get_client(cid) {
                        this.set_status(cid, c.mac, status);
                    }
                }
            }));

        mgr
    }

    pub fn set_bind_ip(&self, ip: Ipv4Addr) {
        *self.bind_ip.write() = ip;
    }

    #[must_use]
    pub fn bind_ip(&self) -> Ipv4Addr {
        *self.bind_ip.read()
    }

    /// Spawns the background task that transitions stale clients to `Offline` after 30 s.
    pub fn spawn_background_sweeper(self: &Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            loop {
                tokio::select! {
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() { break; }
                    }
                    _ = interval.tick() => {
                        this.sweep_stale_clients();
                    }
                }
            }
        });
    }

    fn sweep_stale_clients(&self) {
        let now = Instant::now();
        let candidates: Vec<(i64, ClientStatus)> = self
            .runtime
            .read()
            .iter()
            .filter_map(|(id, st)| {
                if matches!(
                    st.status,
                    ClientStatus::Online
                        | ClientStatus::BootingFirmware
                        | ClientStatus::BootingWindows
                ) {
                    Some((*id, st.status))
                } else {
                    None
                }
            })
            .collect();

        for (cid, _) in candidates {
            if self.sessions.has_live_session_for_client(cid) {
                continue;
            }
            let hb_stale = self
                .last_heartbeat
                .read()
                .get(&cid)
                .is_none_or(|t| now.duration_since(*t) >= OFFLINE_TIMEOUT);
            let sess_stale = self
                .sessions
                .last_session_ended_at(cid)
                .is_none_or(|t| now.duration_since(t) >= OFFLINE_TIMEOUT);

            if hb_stale && sess_stale {
                if let Ok(Some(c)) = self.db.get_client(cid) {
                    self.set_status(cid, c.mac, ClientStatus::Offline);
                }
            }
        }
    }

    fn on_provision_complete(&self, client_id: i64, result: Result<ProvisionOutcome, String>) {
        match result {
            Ok(outcome) => {
                if let Ok(Some(client)) = self.db.get_client(client_id) {
                    if let Ok(Some((_, Some(ver)))) = self.images.resolve_image_for_client(&client)
                    {
                        let _ = self.db.update_client_layer(
                            client_id,
                            Some(ver.id),
                            Some(&outcome.layer_path.to_string_lossy()),
                            Some(&client.name),
                        );
                    }
                    let _ = self.images.open_cached_vhdx(&outcome.layer_path);
                    self.record_event(
                        EventLevel::Info,
                        Some(client_id),
                        "client.provisioned",
                        &format!("Provisioned L1 layer for {}", client.name),
                    );
                }
                let mut rt = self.runtime.write();
                let entry = rt.entry(client_id).or_default();
                entry.provision = ProvisionStatus::Ready;
                entry.last_error = None;
            }
            Err(reason) => {
                if let Ok(Some(client)) = self.db.get_client(client_id) {
                    self.set_status(client_id, client.mac, ClientStatus::Error);
                    self.record_event(
                        EventLevel::Error,
                        Some(client_id),
                        "client.provision_failed",
                        &format!("Provisioning failed for {}: {reason}", client.name),
                    );
                }
                let mut rt = self.runtime.write();
                let entry = rt.entry(client_id).or_default();
                entry.provision = ProvisionStatus::Failed {
                    reason: reason.clone(),
                };
                entry.last_error = Some(reason);
            }
        }
    }

    #[must_use]
    pub fn subscribe_events(&self) -> broadcast::Receiver<ServerEvent> {
        self.events_tx.subscribe()
    }

    #[must_use]
    pub fn service_statuses(&self) -> ServiceStatuses {
        self.services.read().clone()
    }

    pub fn set_service_statuses(&self, statuses: ServiceStatuses) {
        *self.services.write() = statuses;
    }

    pub fn update_service_statuses(&self, f: impl FnOnce(&mut ServiceStatuses)) {
        let mut guard = self.services.write();
        f(&mut guard);
    }

    #[must_use]
    pub fn config_snapshot(&self) -> Config {
        self.config.read().clone()
    }

    pub fn update_config(&self, new_cfg: Config) -> Result<(), CoreError> {
        new_cfg
            .save_atomic(&self.paths.config_file())
            .map_err(|e| CoreError::InvalidInput(e.to_string()))?;
        *self.config.write() = new_cfg;
        Ok(())
    }

    #[must_use]
    pub fn sessions(&self) -> &Arc<SessionRegistry> {
        &self.sessions
    }

    pub fn record_event(
        &self,
        level: EventLevel,
        client_id: Option<i64>,
        kind: &str,
        message: &str,
    ) {
        let _ = self.db.insert_event(level, client_id, kind, message);
        let _ = self.events_tx.send(ServerEvent::Log {
            level,
            client_id,
            kind: kind.to_string(),
            message: message.to_string(),
        });
    }

    pub fn recent_events(
        &self,
        after_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<EventRow>, CoreError> {
        Ok(self.db.list_events(after_id, limit)?)
    }

    pub fn on_dhcp_seen(&self, mac: Mac, firmware: Option<FirmwareKind>, kind: &str) {
        if let Ok(Some(client)) = self.db.find_client_by_mac(mac) {
            self.set_status(client.id, client.mac, ClientStatus::Pxe);
            let _ = self.db.touch_client_boot_metadata(
                client.id,
                &BootMetadataPatch {
                    firmware,
                    ..Default::default()
                },
            );
            self.record_event(
                EventLevel::Info,
                Some(client.id),
                kind,
                &format!("PXE DHCP ({kind}) from {}", client.name),
            );
        }
    }

    pub fn find_by_mac(&self, mac: Mac) -> Result<Option<ClientRow>, CoreError> {
        Ok(self.db.find_client_by_mac(mac)?)
    }

    pub fn touch_boot_seen(&self, client: &ClientRow, info: &BootRequestInfo) {
        self.set_status(client.id, client.mac, ClientStatus::Pxe);
        let _ = self.db.touch_client_boot_metadata(
            client.id,
            &BootMetadataPatch {
                ip: Some(info.ip),
                firmware: info.firmware,
                smbios_uuid: info.uuid.as_deref(),
                manufacturer: info.manufacturer.as_deref(),
                product: info.product.as_deref(),
                serial: info.serial.as_deref(),
                mark_boot: true,
            },
        );
    }

    /// Registers a new client from the iPXE prompt.
    pub fn register_client(
        &self,
        mac: Mac,
        raw_name: &str,
        ip: Option<Ipv4Addr>,
        firmware: Option<FirmwareKind>,
    ) -> Result<ClientRow, CoreError> {
        let name = ClientName::parse(raw_name)?;
        if let Some(existing) = self.db.find_client_by_mac(mac)? {
            return Ok(existing);
        }
        if let Some(owner) = self.db.find_client_by_name(name.as_str())? {
            return Err(CoreError::NameTaken {
                name: name.to_string(),
                owner_mac: owner.mac.to_string(),
            });
        }

        let default_mode = self.config.read().clients.default_mode;
        let client = self.db.insert_client(&NewClient {
            mac,
            name,
            group_id: None,
            image_id: None,
            mode: default_mode,
            enabled: true,
            fixed_ip: None,
            firmware,
            smbios_uuid: None,
            manufacturer: None,
            product: None,
            serial: None,
            agent_token: generate_token_hex(),
            last_ip: ip,
            notes: None,
        })?;

        info!(mac = %client.mac, name = %client.name, id = client.id, "client registered");
        let _ = self.events_tx.send(ServerEvent::ClientRegistered {
            client_id: client.id,
            mac: client.mac,
            name: client.name.clone(),
        });
        self.record_event(
            EventLevel::Info,
            Some(client.id),
            "client.registered",
            &format!("Registered {} ({})", client.name, client.mac),
        );
        Ok(client)
    }

    pub fn register_auto_client(
        &self,
        mac: Mac,
        ip: Option<Ipv4Addr>,
        firmware: Option<FirmwareKind>,
    ) -> Result<ClientRow, CoreError> {
        let pattern = self.config.read().clients.auto_name_pattern.clone();
        for n in 1u32..=9999 {
            let candidate = format_auto_name(&pattern, n);
            if let Ok(parsed) = ClientName::parse(&candidate) {
                if self.db.find_client_by_name(parsed.as_str())?.is_none() {
                    return self.register_client(mac, parsed.as_str(), ip, firmware);
                }
            }
        }
        Err(CoreError::InvalidName(ictd_common::ClientNameError::Empty))
    }

    /// Prepares a registered client to boot, enforcing L0/L1/L2 layering invariants (§9.5, §9.8).
    pub fn prepare_boot(
        &self,
        client: &ClientRow,
        ip: Ipv4Addr,
        boot_firmware: Option<FirmwareKind>,
        from_wait_poll: bool,
    ) -> BootPrepareOutcome {
        if !client.enabled {
            return BootPrepareOutcome::Disabled;
        }

        let cfg = self.config.read().clone();

        // Check for an open install/edit image session assigned to this client
        if let Ok(Some(sess)) = self.images.find_open_session_for_client(client.id) {
            self.sessions.close_client_sessions(client.id);
            match self.images.open_session_device(&sess) {
                Ok((device, is_first_install_boot)) => {
                    let target_iqn = target_session_iqn(&cfg.iscsi.iqn_prefix, sess.id);
                    let init_iqn = initiator_iqn(&cfg.iscsi.iqn_prefix, client.mac);
                    self.sessions.register_target(TargetEntry {
                        iqn: target_iqn.clone(),
                        client_id: Some(client.id),
                        target_alias: format!("{}-{}", client.name, sess.kind),
                        allowed_ip: ip,
                        kind: if sess.kind == "install" {
                            TargetKind::Install
                        } else {
                            TargetKind::Edit
                        },
                        device,
                        chap_username: None,
                        chap_secret: None,
                    });
                    return BootPrepareOutcome::Ready(BootPlan {
                        client_id: client.id,
                        client_name: client.name.clone(),
                        target_iqn,
                        initiator_iqn: init_iqn,
                        image_slug: format!("session-{}", sess.kind),
                        version: sess.id,
                        mode: ClientMode::Persistent,
                        is_install_first_boot: is_first_install_boot,
                    });
                }
                Err(e) => {
                    return BootPrepareOutcome::Error {
                        message: format!("Failed to open image session disk: {e}"),
                    };
                }
            }
        }

        let (image, active_ver) = match self.images.resolve_image_for_client(client) {
            Ok(Some((img, Some(ver)))) => (img, ver),
            Ok(Some((img, None))) => {
                return BootPrepareOutcome::Error {
                    message: format!("Image '{}' has no active version", img.display_name),
                };
            }
            Ok(None) => {
                return BootPrepareOutcome::Error {
                    message: "No image assigned. Import a master VHDX in the Admin Console."
                        .to_string(),
                };
            }
            Err(e) => {
                return BootPrepareOutcome::Error {
                    message: format!("Failed to resolve image: {e}"),
                };
            }
        };

        if let Some(client_fw) = boot_firmware {
            if image.firmware != client_fw {
                return BootPrepareOutcome::Error {
                    message: format!(
                        "Image is {} but this PC booted {}",
                        image.firmware, client_fw
                    ),
                };
            }
        }

        // Only close stale sessions & reset restore writeback on a fresh `/boot.ipxe` entry,
        // NOT repeatedly on `/wait.ipxe` polls.
        let wb_path = self.writeback_path(client.id);
        if !from_wait_poll {
            self.sessions.close_client_sessions(client.id);
            self.sessions.unregister_client_targets(client.id);
            if client.mode == ClientMode::Restore {
                if let Err(e) = OverlayDevice::reset_files(&wb_path) {
                    return BootPrepareOutcome::Error {
                        message: format!("Failed to reset writeback: {e}"),
                    };
                }
            }
        }

        // Check L1 layer freshness
        let layer_fresh = client.layer_version_id == Some(active_ver.id)
            && client.layer_name.as_deref() == Some(client.name.as_str())
            && client
                .layer_path
                .as_deref()
                .is_some_and(|p| Path::new(p).is_file());

        if !layer_fresh {
            match self.provisioner.status(client.id) {
                Some(ProvisionStatus::Pending) => {
                    return BootPrepareOutcome::Provisioning {
                        client_name: client.name.clone(),
                        progress: "queued".into(),
                    };
                }
                Some(ProvisionStatus::InProgress { step }) => {
                    return BootPrepareOutcome::Provisioning {
                        client_name: client.name.clone(),
                        progress: step,
                    };
                }
                Some(ProvisionStatus::Failed { reason }) if from_wait_poll => {
                    return BootPrepareOutcome::Error {
                        message: format!("Provisioning failed: {reason}"),
                    };
                }
                _ => {
                    if let Err(e) =
                        self.enqueue_provision_job(client, &image.slug, &active_ver, &cfg)
                    {
                        return BootPrepareOutcome::Error {
                            message: format!("Failed to start provisioning: {e}"),
                        };
                    }
                    return BootPrepareOutcome::Provisioning {
                        client_name: client.name.clone(),
                        progress: "starting".into(),
                    };
                }
            }
        }

        let Some(layer_path_str) = client.layer_path.as_deref() else {
            return BootPrepareOutcome::Error {
                message: "Client layer path missing".into(),
            };
        };
        let layer_path = Path::new(layer_path_str);
        let l1_dev = match self.images.open_cached_vhdx(layer_path) {
            Ok(d) => d,
            Err(e) => {
                return BootPrepareOutcome::Error {
                    message: format!("Failed to open client layer L1: {e}"),
                };
            }
        };

        let lower_id = compute_lower_id(layer_path, &l1_dev.data_write_guid());
        let l1_block: Arc<dyn BlockDevice> = l1_dev;
        let overlay_mode = match client.mode {
            ClientMode::Restore => OverlayMode::Restore,
            ClientMode::Persistent => OverlayMode::Persistent,
        };
        let l2_dev = match OverlayDevice::open_or_create(
            &wb_path,
            l1_block,
            lower_id,
            overlay_mode,
            cfg.storage.writeback_cluster_size,
        ) {
            Ok(d) => Arc::new(d),
            Err(e) => {
                return BootPrepareOutcome::Error {
                    message: format!("Failed to open writeback L2: {e}"),
                };
            }
        };

        let target_iqn = target_client_iqn(&cfg.iscsi.iqn_prefix, client.id);
        let init_iqn = initiator_iqn(&cfg.iscsi.iqn_prefix, client.mac);

        self.sessions.register_target(TargetEntry {
            iqn: target_iqn.clone(),
            client_id: Some(client.id),
            target_alias: client.name.clone(),
            allowed_ip: ip,
            kind: TargetKind::Client,
            device: l2_dev,
            chap_username: None,
            chap_secret: None,
        });

        {
            let mut rt = self.runtime.write();
            let entry = rt.entry(client.id).or_default();
            entry.status = ClientStatus::Pxe;
            entry.provision = ProvisionStatus::Ready;
            entry.active_image_name = Some(image.slug.clone());
            entry.active_version = Some(active_ver.version);
            entry.last_error = None;
        }

        BootPrepareOutcome::Ready(BootPlan {
            client_id: client.id,
            client_name: client.name.clone(),
            target_iqn,
            initiator_iqn: init_iqn,
            image_slug: image.slug,
            version: active_ver.version,
            mode: client.mode,
            is_install_first_boot: false,
        })
    }

    fn enqueue_provision_job(
        &self,
        client: &ClientRow,
        slug: &str,
        ver: &ictd_db::images::ImageVersionRow,
        cfg: &Config,
    ) -> Result<(), CoreError> {
        if self.sessions.has_live_session_for_client(client.id) {
            return Err(CoreError::ClientInUse(client.id));
        }
        self.sessions.unregister_client_targets(client.id);
        let parsed_name = ClientName::parse(&client.name)?;
        let new_layer_path =
            client_layer_path(&self.paths.clients_dir(), client.id, slug, ver.version);
        if let Some(ref old_p) = client.layer_path {
            self.images.invalidate_cached_vhdx(Path::new(old_p));
        }
        self.images.invalidate_cached_vhdx(&new_layer_path);

        self.set_status(client.id, client.mac, ClientStatus::Provisioning);
        self.provisioner.enqueue(ProvisionRequest {
            client_id: client.id,
            client_name: parsed_name,
            parent_vhdx: PathBuf::from(&ver.file_path),
            layer_path: new_layer_path,
            old_layer_path: client.layer_path.as_ref().map(PathBuf::from),
            server_ip: self.bind_ip().to_string(),
            http_port: cfg.server.http_boot_port,
            agent_token: client.agent_token.clone(),
            volume_timeout: *self.volume_timeout.read(),
        })?;
        Ok(())
    }

    pub fn reprovision_client(&self, client_id: i64) -> Result<(), CoreError> {
        if self.sessions.has_live_session_for_client(client_id) {
            return Err(CoreError::ClientInUse(client_id));
        }
        let client = self
            .db
            .get_client(client_id)?
            .ok_or(CoreError::ClientNotFound(client_id))?;
        let Some((img, Some(ver))) = self.images.resolve_image_for_client(&client)? else {
            return Err(CoreError::InvalidInput(
                "client has no active image assigned".into(),
            ));
        };
        let cfg = self.config.read().clone();
        self.enqueue_provision_job(&client, &img.slug, &ver, &cfg)
    }

    pub fn prepare_all_clients_for_image(&self, image_id: i64) -> Result<usize, CoreError> {
        let cfg = self.config.read().clone();
        let clients = self.db.list_clients()?;
        let mut count = 0usize;
        for client in clients {
            if self.sessions.has_live_session_for_client(client.id) {
                continue;
            }
            if let Ok(Some((img, Some(ver)))) = self.images.resolve_image_for_client(&client) {
                if img.id != image_id {
                    continue;
                }
                let layer_fresh = client.layer_version_id == Some(ver.id)
                    && client.layer_name.as_deref() == Some(client.name.as_str())
                    && client
                        .layer_path
                        .as_deref()
                        .is_some_and(|p| Path::new(p).is_file());
                if !layer_fresh
                    && self
                        .enqueue_provision_job(&client, &img.slug, &ver, &cfg)
                        .is_ok()
                {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    pub fn reset_writeback(&self, client_id: i64) -> Result<(), CoreError> {
        if self.sessions.has_live_session_for_client(client_id) {
            return Err(CoreError::ClientInUse(client_id));
        }
        self.sessions.unregister_client_targets(client_id);
        let wb_path = self.writeback_path(client_id);
        OverlayDevice::reset_files(&wb_path)?;
        self.record_event(
            EventLevel::Info,
            Some(client_id),
            "client.writeback_reset",
            "Reset client writeback overlay",
        );
        Ok(())
    }

    pub fn wake_client(&self, client_id: i64) -> Result<(), CoreError> {
        let client = self
            .db
            .get_client(client_id)?
            .ok_or(CoreError::ClientNotFound(client_id))?;
        send_wol(self.bind_ip(), client.mac)?;
        self.record_event(
            EventLevel::Info,
            Some(client_id),
            "client.wake",
            &format!("Sent Wake-on-LAN packet to {}", client.name),
        );
        Ok(())
    }

    pub fn queue_agent_command(&self, client_id: i64, cmd: AgentCommand) -> Result<(), CoreError> {
        if self.db.get_client(client_id)?.is_none() {
            return Err(CoreError::ClientNotFound(client_id));
        }
        let mut map = self.agent_commands.write();
        let queue = map.entry(client_id).or_default();
        queue.push_back(QueuedCommand {
            command: cmd,
            expires_at: Instant::now() + AGENT_COMMAND_TTL,
        });
        Ok(())
    }

    pub fn handle_agent_heartbeat(
        &self,
        hb: AgentHeartbeatInput,
    ) -> Result<Vec<AgentCommand>, CoreError> {
        let client = self
            .db
            .get_client(hb.client_id)?
            .ok_or(CoreError::ClientNotFound(hb.client_id))?;

        if !constant_time_eq(client.agent_token.as_bytes(), hb.token.as_bytes()) {
            return Err(CoreError::Unauthorized);
        }

        self.last_heartbeat
            .write()
            .insert(client.id, Instant::now());
        let _ = self.db.touch_client_boot_metadata(
            client.id,
            &BootMetadataPatch {
                ip: hb.ip,
                ..Default::default()
            },
        );

        let mismatch = hb.hostname_mismatch || !hb.hostname.eq_ignore_ascii_case(&client.name);
        if mismatch {
            warn!(
                client_id = client.id,
                expected = %client.name,
                actual = %hb.hostname,
                "client agent reported hostname mismatch"
            );
        }

        {
            let mut rt = self.runtime.write();
            let st = rt.entry(client.id).or_default();
            st.logged_in_user = hb.user;
            st.hostname_mismatch = mismatch;
        }
        self.set_status(client.id, client.mac, ClientStatus::Online);

        let now = Instant::now();
        let mut cmds = Vec::new();
        let mut map = self.agent_commands.write();
        if let Some(queue) = map.get_mut(&client.id) {
            while let Some(item) = queue.pop_front() {
                if item.expires_at > now {
                    cmds.push(item.command);
                }
            }
        }
        Ok(cmds)
    }

    pub fn list_clients_view(&self) -> Result<Vec<ClientView>, CoreError> {
        let rows = self.db.list_clients()?;
        let rt = self.runtime.read();
        Ok(rows
            .into_iter()
            .map(|row| {
                let mut runtime = rt.get(&row.id).cloned().unwrap_or_default();
                let (r, w) = self.sessions.client_io_totals(row.id);
                runtime.bytes_read = r;
                runtime.bytes_written = w;
                let wb_path = self.writeback_path(row.id);
                if let Ok(meta) = std::fs::metadata(&wb_path) {
                    runtime.writeback_bytes = meta.len();
                }
                if let Ok(Some((img, ver))) = self.images.resolve_image_for_client(&row) {
                    if runtime.active_image_name.is_none() {
                        runtime.active_image_name = Some(img.display_name);
                    }
                    if runtime.active_version.is_none() {
                        runtime.active_version = ver.map(|v| v.version);
                    }
                }
                ClientView { row, runtime }
            })
            .collect())
    }

    pub fn pre_register_client(
        &self,
        mac: Mac,
        raw_name: &str,
        image_id: Option<i64>,
        mode: Option<ClientMode>,
    ) -> Result<ClientRow, CoreError> {
        let name = ClientName::parse(raw_name)?;
        if self.db.find_client_by_mac(mac)?.is_some() {
            return Err(CoreError::MacTaken(mac.to_string()));
        }
        if let Some(owner) = self.db.find_client_by_name(name.as_str())? {
            return Err(CoreError::NameTaken {
                name: name.to_string(),
                owner_mac: owner.mac.to_string(),
            });
        }
        let default_mode = self.config.read().clients.default_mode;
        let row = self.db.insert_client(&NewClient {
            mac,
            name,
            group_id: None,
            image_id,
            mode: mode.unwrap_or(default_mode),
            enabled: true,
            fixed_ip: None,
            firmware: None,
            smbios_uuid: None,
            manufacturer: None,
            product: None,
            serial: None,
            agent_token: generate_token_hex(),
            last_ip: None,
            notes: None,
        })?;
        self.record_event(
            EventLevel::Info,
            Some(row.id),
            "client.preregistered",
            &format!("Pre-registered {} ({})", row.name, row.mac),
        );
        Ok(row)
    }

    pub fn update_client(&self, id: i64, patch: &ClientUpdate) -> Result<ClientRow, CoreError> {
        if let Some(ref new_name) = patch.name {
            if let Some(owner) = self.db.find_client_by_name(new_name.as_str())? {
                if owner.id != id {
                    return Err(CoreError::NameTaken {
                        name: new_name.to_string(),
                        owner_mac: owner.mac.to_string(),
                    });
                }
            }
        }
        let row = self.db.update_client(id, patch).map_err(|e| match e {
            ictd_db::DbError::NotFound(_) => CoreError::ClientNotFound(id),
            other => CoreError::Db(other),
        })?;
        if patch.image_id.is_some() || patch.group_id.is_some() {
            if let Some(entry) = self.runtime.write().get_mut(&id) {
                entry.active_image_name = None;
                entry.active_version = None;
            }
        }
        Ok(row)
    }

    pub fn delete_client(&self, id: i64) -> Result<(), CoreError> {
        if self.sessions.has_live_session_for_client(id) {
            return Err(CoreError::ClientInUse(id));
        }
        let status = self
            .runtime
            .read()
            .get(&id)
            .map_or(ClientStatus::Offline, |s| s.status);
        if matches!(
            status,
            ClientStatus::Online | ClientStatus::BootingFirmware | ClientStatus::BootingWindows
        ) {
            return Err(CoreError::ClientInUse(id));
        }

        let client = self
            .db
            .get_client(id)?
            .ok_or(CoreError::ClientNotFound(id))?;
        self.sessions.unregister_client_targets(id);
        if let Some(ref p) = client.layer_path {
            self.images.invalidate_cached_vhdx(Path::new(p));
        }

        self.db.delete_client(id).map_err(|e| match e {
            ictd_db::DbError::NotFound(_) => CoreError::ClientNotFound(id),
            other => CoreError::Db(other),
        })?;
        let _ = std::fs::remove_dir_all(self.paths.client_dir(id));
        self.runtime.write().remove(&id);
        self.record_event(
            EventLevel::Info,
            None,
            "client.deleted",
            &format!("Deleted client {} (id={id})", client.name),
        );
        Ok(())
    }

    pub fn list_groups(&self) -> Result<Vec<GroupRow>, CoreError> {
        Ok(self.db.list_groups()?)
    }

    pub fn create_group(
        &self,
        name: &str,
        image_id: Option<i64>,
        default_mode: ClientMode,
    ) -> Result<GroupRow, CoreError> {
        Ok(self.db.insert_group(name, image_id, default_mode)?)
    }

    pub fn update_group(
        &self,
        id: i64,
        name: Option<&str>,
        image_id: Option<Option<i64>>,
        default_mode: Option<ClientMode>,
    ) -> Result<GroupRow, CoreError> {
        Ok(self.db.update_group(id, name, image_id, default_mode)?)
    }

    pub fn delete_group(&self, id: i64) -> Result<(), CoreError> {
        Ok(self.db.delete_group(id)?)
    }

    fn writeback_path(&self, client_id: i64) -> PathBuf {
        self.paths.client_dir(client_id).join("writeback.wb")
    }

    fn set_status(&self, client_id: i64, mac: Mac, status: ClientStatus) {
        let changed = {
            let mut rt = self.runtime.write();
            let entry = rt.entry(client_id).or_default();
            if entry.status == status {
                false
            } else {
                entry.status = status;
                true
            }
        };
        if changed {
            let _ = self.events_tx.send(ServerEvent::ClientStatusChanged {
                client_id,
                mac,
                status,
            });
        }
    }
}

fn format_auto_name(pattern: &str, n: u32) -> String {
    if pattern.contains("{n:02}") {
        pattern.replace("{n:02}", &format!("{n:02}"))
    } else if pattern.contains("{n:03}") {
        pattern.replace("{n:03}", &format!("{n:03}"))
    } else if pattern.contains("{n}") {
        pattern.replace("{n}", &n.to_string())
    } else {
        format!("{pattern}{n:02}")
    }
}

fn generate_token_hex() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::JobManager;
    use ictd_common::AppPaths;
    use ictd_db::images::NewImageV1;
    use ictd_storage::{create_dynamic, ZeroDevice};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn registers_client_handles_heartbeat_and_rejects_duplicate_name() {
        let tmp = tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let mut cfg_val = Config::default();
        cfg_val.server.data_dir = tmp.path().to_path_buf();
        let paths = AppPaths::new(tmp.path().join("cfg"), tmp.path().to_path_buf());
        paths.ensure_dirs().unwrap();
        let cfg = Arc::new(RwLock::new(cfg_val));
        let jobs = Arc::new(JobManager::new());
        let sessions = Arc::new(SessionRegistry::new());
        let images = Arc::new(ImageManager::new(
            db.clone(),
            paths.clone(),
            cfg.clone(),
            jobs,
            sessions.clone(),
        ));
        let mgr = ClientManager::new(db.clone(), cfg, paths.clone(), images, sessions);
        *mgr.volume_timeout.write() = Duration::from_millis(50);

        let m1 = Mac::parse("52-54-00-11-22-33").unwrap();
        let m2 = Mac::parse("52-54-00-aa-bb-cc").unwrap();
        let ip = Ipv4Addr::new(172, 30, 1, 50);

        let c1 = mgr
            .register_client(m1, "lab1-pc01", Some(ip), Some(FirmwareKind::Uefi))
            .unwrap();
        assert_eq!(c1.name, "LAB1-PC01");

        let dup = mgr.register_client(m2, "LAB1-pc01", Some(ip), Some(FirmwareKind::Uefi));
        assert!(matches!(
            dup,
            Err(CoreError::NameTaken { ref owner_mac, .. }) if owner_mac == "52-54-00-11-22-33"
        ));

        // Without an image, prepare_boot returns a clear error
        assert!(matches!(
            mgr.prepare_boot(&c1, ip, Some(FirmwareKind::Uefi), false),
            BootPrepareOutcome::Error { .. }
        ));

        // Queue a command and verify heartbeat auth + delivery + Online transition
        mgr.queue_agent_command(
            c1.id,
            AgentCommand::Message {
                text: "Hello".into(),
            },
        )
        .unwrap();
        let cmds = mgr
            .handle_agent_heartbeat(AgentHeartbeatInput {
                client_id: c1.id,
                token: c1.agent_token.clone(),
                hostname: "LAB1-PC01".into(),
                ip: Some(ip),
                uptime_s: 42,
                user: Some("student01".into()),
                hostname_mismatch: false,
            })
            .unwrap();
        assert_eq!(cmds.len(), 1);
        let views = mgr.list_clients_view().unwrap();
        assert_eq!(views[0].runtime.status, ClientStatus::Online);
        assert_eq!(
            views[0].runtime.logged_in_user.as_deref(),
            Some("student01")
        );

        // Create a valid VHDX and verify prepare_boot triggers provisioning when L1 is missing
        let vhdx = paths.image_dir("win11").join("v001.vhdx");
        fs::create_dir_all(vhdx.parent().unwrap()).unwrap();
        let z = ZeroDevice::new(64 * 1024 * 1024, 512, 4096);
        create_dynamic(&vhdx, 64 * 1024 * 1024, 512, 4096, &z, None).unwrap();
        db.insert_image_with_v1(&NewImageV1 {
            slug: "win11",
            display_name: "Win 11",
            firmware: FirmwareKind::Uefi,
            file_path: &vhdx.to_string_lossy(),
            data_write_guid: "{guid}",
            virtual_size: 64 * 1024 * 1024,
            logical_sector: 512,
        })
        .unwrap();

        assert!(matches!(
            mgr.prepare_boot(&c1, ip, Some(FirmwareKind::Uefi), false),
            BootPrepareOutcome::Provisioning { .. }
        ));
    }
}

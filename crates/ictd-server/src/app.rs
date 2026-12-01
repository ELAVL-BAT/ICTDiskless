//! Server startup, subsystem wiring, diagnostics, dev tools, and graceful shutdown.

use anyhow::Context;
use ictd_api::{build_admin_router, AdminAppState};
use ictd_boot::{build_boot_router, BootAppState};
use ictd_common::config::load_or_create_admin_token;
use ictd_common::logging::init_logging;
use ictd_common::paths::resolve_config_dir;
use ictd_common::{AppPaths, Config, DhcpMode, EventLevel, ServiceHealth};
use ictd_core::{ClientManager, ImageManager, JobManager, ServiceStatuses, SessionRegistry};
use ictd_db::Database;
use ictd_dhcp::start_dhcp_service;
use ictd_iscsi::start_iscsi_service;
use ictd_net::{
    bind_dhcp_socket, bind_udp_unicast, find_by_ip, list_interfaces, pick_default_lab_adapter,
    port_conflict_hint,
};
use ictd_storage::{
    create_differencing, create_dynamic, detect_firmware, sha256_device, BlockDevice,
    RawFileDevice, VhdxChain,
};
use ictd_tftp::{start_tftp_service, sync_tftp_assets};
use parking_lot::RwLock;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

/// Runs `ictd-server` in foreground console mode until Ctrl+C.
pub async fn run_console(config_dir_override: Option<PathBuf>) -> anyhow::Result<()> {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            info!("Ctrl+C received, shutting down...");
            let _ = shutdown_tx.send(true);
        }
    });
    run_server_until_shutdown(config_dir_override, shutdown_rx, None).await
}

/// Runs all server subsystems until `shutdown_rx` receives `true`.
pub async fn run_server_until_shutdown(
    config_dir_override: Option<PathBuf>,
    mut shutdown_rx: watch::Receiver<bool>,
    on_ready: Option<Box<dyn FnOnce() + Send>>,
) -> anyhow::Result<()> {
    let config_dir = resolve_config_dir(config_dir_override.as_deref());
    let config_file = config_dir.join("config.toml");
    let cfg = Config::load_or_create(&config_file)
        .with_context(|| format!("failed to load config from {}", config_file.display()))?;

    let paths = AppPaths::new(config_dir, cfg.server.data_dir.clone());
    paths.ensure_dirs()?;

    let _log_guard = init_logging(&paths.logs_dir(), &cfg.server.log_level)?;
    info!(
        config = %paths.config_file().display(),
        data_dir = %paths.data_dir.display(),
        "starting ICTDiskless server"
    );

    let token_path = paths.admin_token_file();
    let admin_token = load_or_create_admin_token(&token_path)?;
    if let Err(e) = ictd_winapi::restrict_file_to_admins(&token_path) {
        warn!(error = %e, path = %token_path.display(), "could not restrict admin.token ACL");
    }

    let bind_ip = resolve_bind_ip(&cfg);
    info!(%bind_ip, dhcp_mode = ?cfg.dhcp.mode, "resolved lab-facing bind IP");

    let assets_ipxe = resolve_assets_ipxe_dir();
    match sync_tftp_assets(&assets_ipxe, &paths.tftp_dir()) {
        Ok(n) if n > 0 => info!(copied = n, "synced iPXE assets to TFTP root"),
        Ok(_) => {}
        Err(e) => warn!(error = %e, "failed to sync assets/ipxe to TFTP root"),
    }

    let db = Arc::new(Database::open(&paths.db_file())?);
    let cfg_lock = Arc::new(RwLock::new(cfg.clone()));
    let jobs = Arc::new(JobManager::new());
    let sessions = Arc::new(SessionRegistry::new());
    let images = Arc::new(ImageManager::new(
        db.clone(),
        paths.clone(),
        cfg_lock.clone(),
        jobs.clone(),
        sessions.clone(),
    ));
    let clients = ClientManager::new(
        db.clone(),
        cfg_lock,
        paths.clone(),
        images.clone(),
        sessions.clone(),
    );
    clients.set_bind_ip(bind_ip);
    clients.spawn_background_sweeper(shutdown_rx.clone());

    let (dhcp_ev_tx, mut dhcp_ev_rx) = mpsc::unbounded_channel::<ictd_dhcp::DhcpBootEvent>();
    let clients_for_dhcp = clients.clone();
    tokio::spawn(async move {
        while let Some(ev) = dhcp_ev_rx.recv().await {
            clients_for_dhcp.on_dhcp_seen(ev.mac, ev.firmware, ev.kind);
        }
    });

    // 1. DHCP / ProxyDHCP
    let dhcp_handle = start_dhcp_service(
        bind_ip,
        cfg.server.http_boot_port,
        cfg.dhcp.clone(),
        db,
        dhcp_ev_tx,
        shutdown_rx.clone(),
    );

    // 2. TFTP
    let tftp_handle = start_tftp_service(
        bind_ip,
        cfg.tftp.clone(),
        &paths.tftp_dir(),
        shutdown_rx.clone(),
    );

    // 3. iSCSI Target
    let iscsi_health =
        start_iscsi_service(bind_ip, cfg.iscsi.clone(), sessions, shutdown_rx.clone());

    // 4. HTTP Boot API
    let boot_addr = SocketAddr::V4(SocketAddrV4::new(bind_ip, cfg.server.http_boot_port));
    let boot_health = match TcpListener::bind(boot_addr).await {
        Ok(listener) => {
            info!(%boot_addr, "HTTP Boot API listening");
            let router = build_boot_router(BootAppState::new(
                clients.clone(),
                bind_ip,
                cfg.server.http_boot_port,
            ));
            let mut sd = shutdown_rx.clone();
            tokio::spawn(async move {
                let svc = router.into_make_service_with_connect_info::<SocketAddr>();
                let server = axum::serve(listener, svc).with_graceful_shutdown(async move {
                    let _ = sd.changed().await;
                });
                if let Err(e) = server.await {
                    error!(error = %e, "HTTP Boot API server exited with error");
                }
            });
            ServiceHealth::Running {
                bind: boot_addr.to_string(),
            }
        }
        Err(e) => {
            let msg = format!("cannot bind HTTP Boot API on {boot_addr}: {e}");
            error!("{msg}");
            ServiceHealth::Error {
                message: msg,
                hint: Some(port_conflict_hint(cfg.server.http_boot_port, &e)),
            }
        }
    };

    // 5. Admin REST API (strictly 127.0.0.1)
    let admin_addr = SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::LOCALHOST,
        cfg.server.admin_api_port,
    ));
    let admin_health = match TcpListener::bind(admin_addr).await {
        Ok(listener) => {
            info!(%admin_addr, "Admin REST API listening on localhost");
            let router = build_admin_router(AdminAppState {
                clients: clients.clone(),
                images,
                jobs,
                bind_ip,
                started_at: Instant::now(),
                admin_token,
            });
            let mut sd = shutdown_rx.clone();
            tokio::spawn(async move {
                let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                    let _ = sd.changed().await;
                });
                if let Err(e) = server.await {
                    error!(error = %e, "Admin REST API server exited with error");
                }
            });
            ServiceHealth::Running {
                bind: admin_addr.to_string(),
            }
        }
        Err(e) => {
            let msg = format!("cannot bind Admin API on {admin_addr}: {e}");
            error!("{msg}");
            ServiceHealth::Error {
                message: msg,
                hint: None,
            }
        }
    };

    clients.set_service_statuses(ServiceStatuses {
        dhcp: dhcp_handle.health,
        tftp: tftp_handle.health,
        http_boot: boot_health,
        iscsi: iscsi_health,
        admin_api: admin_health,
    });

    clients.record_event(
        EventLevel::Info,
        None,
        "server.started",
        &format!("ICTDiskless server started on {bind_ip}"),
    );

    if let Some(cb) = on_ready {
        cb();
    }

    info!("server ready");
    while !*shutdown_rx.borrow() {
        if shutdown_rx.changed().await.is_err() {
            break;
        }
    }
    info!("shutdown signal received, stopping services...");
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    Ok(())
}

/// Runs diagnostic checks and prints a clear report to stdout.
pub async fn run_check(config_dir_override: Option<PathBuf>) -> anyhow::Result<()> {
    let config_dir = resolve_config_dir(config_dir_override.as_deref());
    let config_file = config_dir.join("config.toml");
    let cfg = Config::load_or_create(&config_file)?;
    let paths = AppPaths::new(config_dir, cfg.server.data_dir.clone());

    println!("ICTDiskless Diagnostics");
    println!("=======================");
    println!("Config file : {}", paths.config_file().display());
    println!("Data dir    : {}", paths.data_dir.display());
    println!("DHCP mode   : {:?}", cfg.dhcp.mode);
    println!("Elevated    : {}", ictd_winapi::is_elevated());
    println!(
        "Firewall    : {}",
        if ictd_winapi::firewall_rules_present() {
            "ICTDiskless rules present"
        } else {
            "Rules missing (run 'ictd-server firewall --add')"
        }
    );
    println!();

    let adapters = list_interfaces()?;
    println!("Network Interfaces:");
    for a in &adapters {
        let mac = a.mac.map_or_else(|| "no-mac".into(), |m| m.to_string());
        let ip_src = if a.dhcp_enabled { "DHCP" } else { "Static" };
        let state = if a.is_up { "UP" } else { "DOWN" };
        println!(
            "  - {} : {}/{} | {} | {} | {} | {}",
            a.friendly_name,
            a.ip,
            a.prefix_len,
            mac,
            a.speed_label(),
            ip_src,
            state
        );
    }

    let bind_ip = resolve_bind_ip(&cfg);
    println!();
    println!("Selected bind_ip: {bind_ip}");
    if let Some(iface) = find_by_ip(&adapters, bind_ip) {
        if iface.dhcp_enabled {
            println!(
                "  WARNING: Selected lab NIC uses DHCP. Assign a static IP before production use."
            );
        }
    }

    println!();
    println!("Port Availability on {bind_ip}:");
    if cfg.dhcp.mode != DhcpMode::Off {
        check_udp_dhcp("DHCP (:67)", bind_ip, 67);
    }
    if cfg.dhcp.mode == DhcpMode::Proxy {
        check_udp_dhcp("ProxyDHCP BINL (:4011)", bind_ip, 4011);
    }
    if cfg.tftp.enabled {
        check_udp_unicast("TFTP (:69)", bind_ip, 69);
    }
    check_tcp("HTTP Boot", bind_ip, cfg.server.http_boot_port).await;
    check_tcp("iSCSI Target", bind_ip, cfg.iscsi.port).await;
    check_tcp(
        "Admin API (localhost)",
        Ipv4Addr::LOCALHOST,
        cfg.server.admin_api_port,
    )
    .await;

    Ok(())
}

/// Generates small dynamic + differencing VHDX test fixtures in `dir` (§14.2).
pub fn run_dev_make_fixtures(dir: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(dir)?;
    let size: u64 = 64 * 1024 * 1024;
    let raw_path = dir.join("source.img");
    {
        let f = fs::File::create(&raw_path)?;
        f.set_len(size)?;
        let dev = RawFileDevice::open(&raw_path, false)?;
        // Write protective MBR (GPT signature 0xEE + EFI PART)
        let mut mbr = vec![0u8; 512];
        mbr[446 + 4] = 0xEE;
        mbr[510] = 0x55;
        mbr[511] = 0xAA;
        dev.write_at(0, &mbr)?;
        let mut gpt = vec![0u8; 512];
        gpt[..8].copy_from_slice(b"EFI PART");
        dev.write_at(512, &gpt)?;
        dev.flush()?;
    }

    let raw_ro = RawFileDevice::open(&raw_path, true)?;
    let dyn_path = dir.join("base-dynamic.vhdx");
    create_dynamic(&dyn_path, size, 512, 4096, &raw_ro, None)?;

    let diff_path = dir.join("child-diff.vhdx");
    let patch_cluster = vec![0xA5u8; 4096];
    create_differencing(
        &dyn_path,
        &diff_path,
        std::iter::once((1024 * 1024, patch_cluster)),
        size,
        512,
        4096,
    )?;

    let dyn_chain = VhdxChain::open(&dyn_path)?;
    let diff_chain = VhdxChain::open(&diff_path)?;
    println!(
        "base-dynamic.vhdx : sha256={}",
        hex::encode(sha256_device(dyn_chain.as_ref())?)
    );
    println!(
        "child-diff.vhdx   : sha256={}",
        hex::encode(sha256_device(diff_chain.as_ref())?)
    );
    let _ = fs::remove_file(&raw_path);
    Ok(())
}

/// Computes and prints metadata and full-disk SHA-256 via `VhdxChain` (P3.6).
pub fn run_dev_hash_disk(path: &Path) -> anyhow::Result<()> {
    let dev = VhdxChain::open(path)?;
    let fw = detect_firmware(dev.as_ref())?;
    let digest = sha256_device(dev.as_ref())?;
    println!("Path           : {}", path.display());
    println!("Virtual size   : {} bytes", dev.size());
    println!(
        "Sector size    : {} / {} bytes",
        dev.logical_sector_size(),
        dev.physical_sector_size()
    );
    println!("DataWriteGuid  : {}", dev.data_write_guid_str());
    println!("Firmware       : {fw}");
    println!("SHA-256        : {}", hex::encode(digest));
    Ok(())
}

fn resolve_assets_ipxe_dir() -> PathBuf {
    let cwd_dir = PathBuf::from("assets").join("ipxe");
    if cwd_dir.is_dir() {
        return cwd_dir;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let sibling = parent.join("assets").join("ipxe");
            if sibling.is_dir() {
                return sibling;
            }
        }
    }
    cwd_dir
}

fn check_udp_dhcp(label: &str, ip: Ipv4Addr, port: u16) {
    match bind_dhcp_socket(ip, port) {
        Ok(_) => println!("  [OK]   {label} ({ip}:{port})"),
        Err(e) => println!("  [FAIL] {label} ({ip}:{port}) -> {e}"),
    }
}

fn check_udp_unicast(label: &str, ip: Ipv4Addr, port: u16) {
    match bind_udp_unicast(ip, port) {
        Ok(_) => println!("  [OK]   {label} ({ip}:{port})"),
        Err(e) => println!("  [FAIL] {label} ({ip}:{port}) -> {e}"),
    }
}

async fn check_tcp(label: &str, ip: Ipv4Addr, port: u16) {
    let addr = SocketAddr::V4(SocketAddrV4::new(ip, port));
    match TcpListener::bind(addr).await {
        Ok(_) => println!("  [OK]   {label} ({addr})"),
        Err(e) => println!(
            "  [FAIL] {label} ({addr}) -> {e}{}",
            port_conflict_hint(port, &e)
        ),
    }
}

fn resolve_bind_ip(cfg: &Config) -> Ipv4Addr {
    if !cfg.server.bind_ip.is_unspecified() {
        return cfg.server.bind_ip;
    }
    match list_interfaces() {
        Ok(list) => {
            if let Some(best) = pick_default_lab_adapter(&list) {
                if best.dhcp_enabled {
                    warn!(
                        iface = %best.friendly_name,
                        ip = %best.ip,
                        "auto-selected NIC is configured via DHCP; a static IP is recommended"
                    );
                }
                best.ip
            } else {
                warn!("no active non-APIPA network adapter found; falling back to 127.0.0.1");
                Ipv4Addr::LOCALHOST
            }
        }
        Err(e) => {
            warn!(error = %e, "failed to enumerate adapters; falling back to 127.0.0.1");
            Ipv4Addr::LOCALHOST
        }
    }
}

//! HTTP Boot API routes, rate limiting, and agent heartbeat endpoint (§9.5, §9.13).

use crate::scripts::{
    render_boot, render_disabled, render_error_retry, render_install, render_register,
    render_register_error, render_wait,
};
use axum::body::Body;
use axum::extract::{ConnectInfo, RawQuery, State};
use axum::http::{header, Extensions, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ictd_common::{FirmwareKind, Mac, RegistrationMode};
use ictd_core::client_manager::BootRequestInfo;
use ictd_core::{AgentCommand, AgentHeartbeatInput, BootPrepareOutcome, ClientManager, CoreError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{info, warn};

#[derive(Clone)]
pub struct BootAppState {
    pub clients: Arc<ClientManager>,
    pub server_ip: Ipv4Addr,
    pub http_port: u16,
    rate_limiter: Arc<Mutex<RegisterRateLimiter>>,
}

impl BootAppState {
    #[must_use]
    pub fn new(clients: Arc<ClientManager>, server_ip: Ipv4Addr, http_port: u16) -> Self {
        Self {
            clients,
            server_ip,
            http_port,
            rate_limiter: Arc::new(Mutex::new(RegisterRateLimiter::default())),
        }
    }
}

#[derive(Default)]
struct RegisterRateLimiter {
    per_mac: HashMap<Mac, Instant>,
    global: VecDeque<Instant>,
}

impl RegisterRateLimiter {
    fn allow(&mut self, mac: Mac, now: Instant) -> bool {
        if let Some(prev) = self.per_mac.get(&mac) {
            if now.duration_since(*prev) < Duration::from_secs(2) {
                return false;
            }
        }
        while let Some(&front) = self.global.front() {
            if now.duration_since(front) >= Duration::from_secs(60) {
                self.global.pop_front();
            } else {
                break;
            }
        }
        if self.global.len() >= 30 {
            return false;
        }
        self.per_mac.insert(mac, now);
        self.global.push_back(now);
        true
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct BootQuery {
    pub mac: Option<String>,
    pub ip: Option<String>,
    pub platform: Option<String>,
    pub arch: Option<String>,
    pub uuid: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
}

impl BootQuery {
    fn from_raw(raw: Option<&str>) -> Self {
        let mut map = parse_raw_query(raw);
        Self {
            mac: map.remove("mac"),
            ip: map.remove("ip"),
            platform: map.remove("platform"),
            arch: map.remove("arch"),
            uuid: map.remove("uuid"),
            manufacturer: map.remove("manufacturer"),
            product: map.remove("product"),
            serial: map.remove("serial"),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RegisterQuery {
    pub mac: Option<String>,
    pub name: Option<String>,
    pub ip: Option<String>,
    pub platform: Option<String>,
}

impl RegisterQuery {
    fn from_raw(raw: Option<&str>) -> Self {
        let mut map = parse_raw_query(raw);
        Self {
            mac: map.remove("mac"),
            name: map.remove("name"),
            ip: map.remove("ip"),
            platform: map.remove("platform"),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct WaitQuery {
    pub mac: Option<String>,
    pub ip: Option<String>,
    pub platform: Option<String>,
}

impl WaitQuery {
    fn from_raw(raw: Option<&str>) -> Self {
        let mut map = parse_raw_query(raw);
        Self {
            mac: map.remove("mac"),
            ip: map.remove("ip"),
            platform: map.remove("platform"),
        }
    }
}

/// Infallible URL query parser that tolerates non-UTF-8 SMBIOS strings or malformed `%` escapes.
fn parse_raw_query(raw: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(raw) = raw else {
        return map;
    };
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        map.insert(pct_decode(k), pct_decode(v));
    }
    map
}

fn pct_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
pub struct AgentHeartbeatRequest {
    pub client_id: i64,
    pub token: String,
    pub hostname: String,
    pub ip: Option<String>,
    pub uptime_s: Option<u64>,
    pub user: Option<String>,
    #[serde(default)]
    pub hostname_mismatch: bool,
}

#[derive(Debug, Serialize)]
struct HeartbeatResponse {
    commands: Vec<AgentCommand>,
}

/// Builds the LAN-facing HTTP boot + agent heartbeat router.
pub fn build_boot_router(state: BootAppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/boot.ipxe", get(boot_ipxe))
        .route("/register.ipxe", get(register_ipxe))
        .route("/wait.ipxe", get(wait_ipxe))
        .route("/agent/v1/heartbeat", post(agent_heartbeat))
        .layer(middleware::from_fn(log_boot_request))
        .with_state(state)
}

async fn log_boot_request(req: Request<Body>, next: Next) -> Response {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let resp = next.run(req).await;
    let status = resp.status();
    if status.is_client_error() || status.is_server_error() {
        warn!(%method, %uri, %status, "HTTP Boot request returned error status");
    } else {
        info!(%method, %uri, %status, "HTTP Boot request served");
    }
    resp
}

async fn health() -> impl IntoResponse {
    (StatusCode::OK, "ok\n")
}

async fn agent_heartbeat(
    State(state): State<BootAppState>,
    ext: Extensions,
    Json(req): Json<AgentHeartbeatRequest>,
) -> Response {
    let parsed_ip = req
        .ip
        .as_deref()
        .and_then(|s| s.trim().parse::<Ipv4Addr>().ok())
        .or_else(|| peer_ipv4(&ext));

    match state.clients.handle_agent_heartbeat(AgentHeartbeatInput {
        client_id: req.client_id,
        token: req.token,
        hostname: req.hostname,
        ip: parsed_ip,
        uptime_s: req.uptime_s.unwrap_or(0),
        user: req.user,
        hostname_mismatch: req.hostname_mismatch,
    }) {
        Ok(commands) => (StatusCode::OK, Json(HeartbeatResponse { commands })).into_response(),
        Err(CoreError::Unauthorized) => (StatusCode::UNAUTHORIZED, "Unauthorized").into_response(),
        Err(CoreError::ClientNotFound(_)) => (StatusCode::NOT_FOUND, "Not found").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn boot_ipxe(State(state): State<BootAppState>, ext: Extensions, raw: RawQuery) -> Response {
    let q = BootQuery::from_raw(raw.0.as_deref());
    // Allow stock iPXE binaries (without custom embed.ipxe) to call `/boot.ipxe` with no query params.
    let Some(mac_raw) = q.mac.as_deref() else {
        let bootstrap = format!(
            "#!ipxe\nchain --autofree http://{}:{}/boot.ipxe?mac=${{netX/mac:hexhyp}}&ip=${{netX/ip}}&platform=${{platform}}&arch=${{buildarch}}&uuid=${{uuid}}&manufacturer=${{manufacturer:uristring}}&product=${{product:uristring}}&serial=${{serial:uristring}}\n",
            state.server_ip, state.http_port
        );
        return ipxe_response(bootstrap);
    };

    let Ok(mac) = Mac::parse(mac_raw) else {
        return ipxe_response("#!ipxe\necho Invalid mac parameter\nsleep 10\nreboot\n".into());
    };

    let client_ip = resolve_client_ip(q.ip.as_deref(), &ext);
    let platform = q.platform.as_deref().unwrap_or("efi");
    let firmware = FirmwareKind::from_platform_str(platform);

    let existing = match state.clients.find_by_mac(mac) {
        Ok(c) => c,
        Err(e) => {
            return ipxe_response(render_error_retry(
                state.server_ip,
                state.http_port,
                mac,
                client_ip,
                platform,
                &e.to_string(),
                10,
            ));
        }
    };

    let cfg = state.clients.config_snapshot();
    let Some(client) = existing else {
        return match cfg.clients.registration {
            RegistrationMode::Prompt => ipxe_response(render_register(
                state.server_ip,
                state.http_port,
                mac,
                client_ip,
                platform,
            )),
            RegistrationMode::Auto => {
                match state
                    .clients
                    .register_auto_client(mac, Some(client_ip), firmware)
                {
                    Ok(created) => ipxe_response(render_wait(
                        state.server_ip,
                        state.http_port,
                        mac,
                        client_ip,
                        platform,
                        &created.name,
                        "preparing",
                    )),
                    Err(e) => ipxe_response(render_error_retry(
                        state.server_ip,
                        state.http_port,
                        mac,
                        client_ip,
                        platform,
                        &e.to_string(),
                        10,
                    )),
                }
            }
            RegistrationMode::Closed => ipxe_response(render_disabled(mac)),
        };
    };

    state.clients.touch_boot_seen(
        &client,
        &BootRequestInfo {
            mac,
            ip: client_ip,
            firmware,
            uuid: q.uuid,
            manufacturer: q.manufacturer,
            product: q.product,
            serial: q.serial,
        },
    );

    let outcome = state
        .clients
        .prepare_boot(&client, client_ip, firmware, false);
    outcome_to_response(&state, mac, client_ip, platform, outcome)
}

async fn register_ipxe(
    State(state): State<BootAppState>,
    ext: Extensions,
    raw: RawQuery,
) -> Response {
    let q = RegisterQuery::from_raw(raw.0.as_deref());
    let Some(mac_raw) = q.mac.as_deref() else {
        return ipxe_response("#!ipxe\necho Missing mac parameter\nsleep 10\nreboot\n".into());
    };
    let Ok(mac) = Mac::parse(mac_raw) else {
        return ipxe_response("#!ipxe\necho Invalid mac parameter\nsleep 10\nreboot\n".into());
    };
    let client_ip = resolve_client_ip(q.ip.as_deref(), &ext);
    let platform = q.platform.as_deref().unwrap_or("efi");
    let firmware = FirmwareKind::from_platform_str(platform);

    {
        let mut limiter = state.rate_limiter.lock();
        if !limiter.allow(mac, Instant::now()) {
            return ipxe_response(render_register_error(
                state.server_ip,
                state.http_port,
                mac,
                client_ip,
                platform,
                "Too many registration attempts. Wait 2 seconds and try again.",
            ));
        }
    }

    let raw_name = q.name.as_deref().unwrap_or("");
    match state
        .clients
        .register_client(mac, raw_name, Some(client_ip), firmware)
    {
        Ok(client) => {
            // Trigger provisioning right away while returning the wait script
            let _ = state
                .clients
                .prepare_boot(&client, client_ip, firmware, false);
            ipxe_response(render_wait(
                state.server_ip,
                state.http_port,
                mac,
                client_ip,
                platform,
                &client.name,
                "provisioning",
            ))
        }
        Err(CoreError::NameTaken { name, owner_mac }) => ipxe_response(render_register_error(
            state.server_ip,
            state.http_port,
            mac,
            client_ip,
            platform,
            &format!("Name {name} is already used by {owner_mac}"),
        )),
        Err(e) => ipxe_response(render_register_error(
            state.server_ip,
            state.http_port,
            mac,
            client_ip,
            platform,
            &e.to_string(),
        )),
    }
}

async fn wait_ipxe(State(state): State<BootAppState>, ext: Extensions, raw: RawQuery) -> Response {
    let q = WaitQuery::from_raw(raw.0.as_deref());
    let Some(mac_raw) = q.mac.as_deref() else {
        return ipxe_response("#!ipxe\necho Missing mac parameter\nsleep 10\nreboot\n".into());
    };
    let Ok(mac) = Mac::parse(mac_raw) else {
        return ipxe_response("#!ipxe\necho Invalid mac parameter\nsleep 10\nreboot\n".into());
    };
    let client_ip = resolve_client_ip(q.ip.as_deref(), &ext);
    let platform = q.platform.as_deref().unwrap_or("efi");
    let firmware = FirmwareKind::from_platform_str(platform);

    let client = match state.clients.find_by_mac(mac) {
        Ok(Some(c)) => c,
        Ok(None) => {
            return ipxe_response(render_register_error(
                state.server_ip,
                state.http_port,
                mac,
                client_ip,
                platform,
                "Client registration was not found",
            ));
        }
        Err(e) => {
            return ipxe_response(render_error_retry(
                state.server_ip,
                state.http_port,
                mac,
                client_ip,
                platform,
                &e.to_string(),
                10,
            ));
        }
    };

    let outcome = state
        .clients
        .prepare_boot(&client, client_ip, firmware, true);
    outcome_to_response(&state, mac, client_ip, platform, outcome)
}

fn outcome_to_response(
    state: &BootAppState,
    mac: Mac,
    client_ip: Ipv4Addr,
    platform: &str,
    outcome: BootPrepareOutcome,
) -> Response {
    match outcome {
        BootPrepareOutcome::Ready(plan) => {
            if plan.is_install_first_boot {
                ipxe_response(render_install(
                    state.server_ip,
                    &plan.image_slug,
                    &plan.initiator_iqn,
                    &plan.target_iqn,
                ))
            } else {
                ipxe_response(render_boot(state.server_ip, &plan))
            }
        }
        BootPrepareOutcome::Provisioning {
            client_name,
            progress,
        } => ipxe_response(render_wait(
            state.server_ip,
            state.http_port,
            mac,
            client_ip,
            platform,
            &client_name,
            &progress,
        )),
        BootPrepareOutcome::Disabled => ipxe_response(render_disabled(mac)),
        BootPrepareOutcome::Error { message } => ipxe_response(render_error_retry(
            state.server_ip,
            state.http_port,
            mac,
            client_ip,
            platform,
            &message,
            30,
        )),
    }
}

fn peer_ipv4(ext: &Extensions) -> Option<Ipv4Addr> {
    if let Some(ConnectInfo(addr)) = ext.get::<ConnectInfo<SocketAddr>>() {
        match addr {
            SocketAddr::V4(v4) => return Some(*v4.ip()),
            SocketAddr::V6(v6) => {
                if let Some(IpAddr::V4(v4)) = v6.ip().to_ipv4_mapped().map(IpAddr::V4) {
                    return Some(v4);
                }
            }
        }
    }
    None
}

fn resolve_client_ip(query_ip: Option<&str>, ext: &Extensions) -> Ipv4Addr {
    if let Some(raw) = query_ip {
        if let Ok(ip) = raw.trim().parse::<Ipv4Addr>() {
            if !ip.is_unspecified() {
                return ip;
            }
        }
    }
    peer_ipv4(ext).unwrap_or(Ipv4Addr::UNSPECIFIED)
}

fn ipxe_response(body: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use ictd_common::{AppPaths, Config};
    use ictd_core::{ImageManager, JobManager, SessionRegistry};
    use ictd_db::images::NewImageV1;
    use ictd_db::Database;
    use ictd_storage::{create_dynamic, ZeroDevice};
    use parking_lot::RwLock;
    use tempfile::TempDir;
    use tower::ServiceExt;

    fn test_state() -> (BootAppState, Arc<Database>, TempDir) {
        let tmp = tempfile::tempdir().unwrap();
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
        let clients = ClientManager::new(db.clone(), cfg, paths, images, sessions);
        (
            BootAppState::new(clients, Ipv4Addr::new(172, 30, 1, 18), 8080),
            db,
            tmp,
        )
    }

    async fn get_text(app: &Router, uri: &str) -> String {
        let res = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn full_http_registration_and_bootstrap_flow() {
        let (state, db, tmp) = test_state();
        let app = build_boot_router(state);

        // 0. /boot.ipxe without mac returns self-bootstrapping script
        let boot_self = get_text(&app, "/boot.ipxe").await;
        assert!(boot_self
            .contains("chain --autofree http://172.30.1.18:8080/boot.ipxe?mac=${netX/mac:hexhyp}"));

        // 1. Unknown MAC -> registration prompt
        let prompt = get_text(
            &app,
            "/boot.ipxe?mac=52-54-00-11-22-33&ip=172.30.1.50&platform=efi",
        )
        .await;
        assert!(prompt.contains("Enter PC name:"));

        // 2. Invalid name -> error script
        let bad = get_text(
            &app,
            "/register.ipxe?mac=52-54-00-11-22-33&ip=172.30.1.50&name=1234",
        )
        .await;
        assert!(bad.contains("ERROR:"));

        // 3. Valid name -> wait script
        let ok = get_text(
            &app,
            "/register.ipxe?mac=52-54-00-11-22-44&ip=172.30.1.51&name=LAB1-PC01",
        )
        .await;
        assert!(ok.contains("Preparing LAB1-PC01"));

        // 4. Duplicate name -> error naming owner MAC
        let dup = get_text(
            &app,
            "/register.ipxe?mac=52-54-00-11-22-55&ip=172.30.1.52&name=lab1-pc01",
        )
        .await;
        assert!(dup.contains("already used by 52-54-00-11-22-44"));

        // 5. Before an image is imported, /wait.ipxe returns clear "No image assigned" error
        let no_img = get_text(&app, "/wait.ipxe?mac=52-54-00-11-22-44&ip=172.30.1.51").await;
        assert!(no_img.contains("No image assigned"));

        // 6. Seed image + pre-provisioned L1 layer and verify direct sanboot
        let img_path = tmp.path().join("images/win11/v001.vhdx");
        std::fs::create_dir_all(img_path.parent().unwrap()).unwrap();
        let z = ZeroDevice::new(64 * 1024 * 1024, 512, 4096);
        create_dynamic(&img_path, 64 * 1024 * 1024, 512, 4096, &z, None).unwrap();
        let (_img, ver) = db
            .insert_image_with_v1(&NewImageV1 {
                slug: "win11",
                display_name: "Win 11",
                firmware: FirmwareKind::Uefi,
                file_path: &img_path.to_string_lossy(),
                data_write_guid: "{guid}",
                virtual_size: 64 * 1024 * 1024,
                logical_sector: 512,
            })
            .unwrap();

        let client = db
            .find_client_by_mac(Mac::parse("52-54-00-11-22-44").unwrap())
            .unwrap()
            .unwrap();
        db.update_client_layer(
            client.id,
            Some(ver.id),
            Some(&img_path.to_string_lossy()),
            Some("LAB1-PC01"),
        )
        .unwrap();

        let boot = get_text(
            &app,
            "/boot.ipxe?mac=52-54-00-11-22-44&ip=172.30.1.51&platform=efi",
        )
        .await;
        assert!(boot
            .contains("sanboot iscsi:172.30.1.18::3260:0:iqn.2026-11.id.ictdiskless:client.0001"));
    }

    #[tokio::test]
    async fn enforces_firmware_mismatch_when_image_present() {
        let (state, db, _tmp) = test_state();
        db.insert_image_with_v1(&NewImageV1 {
            slug: "win11-edu",
            display_name: "Windows 11 Edu",
            firmware: FirmwareKind::Uefi,
            file_path: r"D:\ICTDiskless\images\win11-edu\v001.vhdx",
            data_write_guid: "{guid}",
            virtual_size: 80 * 1024 * 1024 * 1024,
            logical_sector: 512,
        })
        .unwrap();
        let app = build_boot_router(state);

        let _ = get_text(
            &app,
            "/register.ipxe?mac=52-54-00-aa-bb-cc&ip=172.30.1.60&name=LAB1-PC02",
        )
        .await;
        let mismatch = get_text(
            &app,
            "/boot.ipxe?mac=52-54-00-aa-bb-cc&ip=172.30.1.60&platform=pcbios",
        )
        .await;
        assert!(mismatch.contains("Image is uefi but this PC booted bios"));
    }

    #[tokio::test]
    async fn boot_ipxe_accepts_non_utf8_and_weird_smbios_query_values() {
        let (state, _db, _tmp) = test_state();
        let app = build_boot_router(state);

        let prompt = get_text(
            &app,
            "/boot.ipxe?mac=52-54-00-11-22-99&ip=172.30.1.55&platform=pcbios&arch=i386&uuid=%ff%fe%80&manufacturer=ACME+Corp%ZZ&product=&serial=%20",
        )
        .await;
        assert!(prompt.contains("Enter PC name:"));
    }
}

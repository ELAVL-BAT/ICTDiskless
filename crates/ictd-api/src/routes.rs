//! Admin REST API routes (`127.0.0.1:9180`, §9.11).

use crate::auth::require_bearer_token;
use crate::dto::{
    ApiErrorBody, ApiErrorEnvelope, ClientActionRequest, ClientDto, CommitSessionRequest,
    CreateClientRequest, CreateEmptyImageRequest, CreateGroupRequest, EventDto, GroupDto, ImageDto,
    ImageSessionDto, ImageVersionDto, ImportImageRequest, InterfaceDto, JobStartedResponse,
    JobStatusDto, SettingsResponse, StartSessionRequest, StatusResponse, UpdateClientRequest,
};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use ictd_common::{ClientName, ClientStatus, Config, Mac};
use ictd_core::{
    AgentCommand, ClientManager, ClientUpdate, ClientView, CoreError, ImageManager, JobManager,
};
use serde::Deserialize;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone)]
pub struct AdminAppState {
    pub clients: Arc<ClientManager>,
    pub images: Arc<ImageManager>,
    pub jobs: Arc<JobManager>,
    pub bind_ip: Ipv4Addr,
    pub started_at: Instant,
    pub admin_token: String,
}

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    pub after_id: Option<i64>,
    pub limit: Option<usize>,
}

/// Builds the Admin API router protected by Bearer token auth.
pub fn build_admin_router(state: AdminAppState) -> Router {
    let token = state.admin_token.clone();
    Router::new()
        .route("/api/v1/status", get(get_status))
        .route("/api/v1/clients", get(list_clients).post(create_client))
        .route(
            "/api/v1/clients/{id}",
            patch(update_client).delete(delete_client),
        )
        .route("/api/v1/clients/{id}/actions/{action}", post(client_action))
        .route("/api/v1/images", get(list_images).post(create_empty_image))
        .route("/api/v1/images/import", post(import_image))
        .route(
            "/api/v1/images/{id}/versions/{vid}/activate",
            post(activate_version),
        )
        .route(
            "/api/v1/images/{id}/versions/{vid}/retire",
            post(retire_version),
        )
        .route("/api/v1/images/{id}/prepare-clients", post(prepare_clients))
        .route("/api/v1/images/{id}/sessions", post(start_session))
        .route(
            "/api/v1/images/{id}/sessions/{sid}/commit",
            post(commit_session),
        )
        .route(
            "/api/v1/images/{id}/sessions/{sid}/discard",
            post(discard_session),
        )
        .route("/api/v1/jobs/{id}", get(get_job))
        .route("/api/v1/events", get(list_events))
        .route("/api/v1/network/interfaces", get(list_interfaces))
        .route("/api/v1/settings", get(get_settings).put(put_settings))
        .route("/api/v1/groups", get(list_groups).post(create_group))
        .route(
            "/api/v1/groups/{id}",
            patch(update_group).delete(delete_group),
        )
        .layer(middleware::from_fn_with_state(token, require_bearer_token))
        .with_state(state)
}

async fn get_status(State(state): State<AdminAppState>) -> Response {
    let clients = match state.clients.list_clients_view() {
        Ok(list) => list,
        Err(e) => return core_err_response(e),
    };
    let clients_online = clients
        .iter()
        .filter(|c| c.runtime.status == ClientStatus::Online)
        .count();

    Json(StatusResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        uptime_secs: state.started_at.elapsed().as_secs(),
        bind_ip: state.bind_ip,
        services: state.clients.service_statuses(),
        clients_total: clients.len(),
        clients_online,
        live_iscsi_sessions: state.clients.sessions().live_session_count(),
    })
    .into_response()
}

async fn list_clients(State(state): State<AdminAppState>) -> Response {
    match state.clients.list_clients_view() {
        Ok(list) => {
            let dtos: Vec<ClientDto> = list.into_iter().map(view_to_dto).collect();
            Json(dtos).into_response()
        }
        Err(e) => core_err_response(e),
    }
}

async fn create_client(
    State(state): State<AdminAppState>,
    Json(req): Json<CreateClientRequest>,
) -> Response {
    let mac = match Mac::parse(&req.mac) {
        Ok(m) => m,
        Err(e) => return api_err(StatusCode::BAD_REQUEST, "INVALID_MAC", &e.to_string()),
    };
    match state
        .clients
        .pre_register_client(mac, &req.name, req.image_id, req.mode)
    {
        Ok(row) => (
            StatusCode::CREATED,
            Json(view_to_dto(ClientView {
                row,
                runtime: Default::default(),
            })),
        )
            .into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn update_client(
    State(state): State<AdminAppState>,
    Path(id): Path<i64>,
    Json(req): Json<UpdateClientRequest>,
) -> Response {
    let parsed_name = match req.name {
        Some(ref raw) => match ClientName::parse(raw) {
            Ok(n) => Some(n),
            Err(e) => return api_err(StatusCode::BAD_REQUEST, "INVALID_NAME", &e.to_string()),
        },
        None => None,
    };

    let patch = ClientUpdate {
        name: parsed_name,
        mode: req.mode,
        image_id: req.image_id,
        group_id: req.group_id,
        enabled: req.enabled,
        fixed_ip: None,
        notes: req.notes,
    };

    match state.clients.update_client(id, &patch) {
        Ok(row) => Json(view_to_dto(ClientView {
            row,
            runtime: Default::default(),
        }))
        .into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn delete_client(State(state): State<AdminAppState>, Path(id): Path<i64>) -> Response {
    match state.clients.delete_client(id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn client_action(
    State(state): State<AdminAppState>,
    Path((id, action)): Path<(i64, String)>,
    body: Option<Json<ClientActionRequest>>,
) -> Response {
    let res = match action.as_str() {
        "reset-writeback" => state.clients.reset_writeback(id),
        "reprovision" => state.clients.reprovision_client(id),
        "wake" => state.clients.wake_client(id),
        "reboot" => state.clients.queue_agent_command(id, AgentCommand::Reboot),
        "shutdown" => state
            .clients
            .queue_agent_command(id, AgentCommand::Shutdown),
        "logoff" => state.clients.queue_agent_command(id, AgentCommand::Logoff),
        "message" => {
            let text = body
                .and_then(|b| b.0.text)
                .unwrap_or_default()
                .trim()
                .to_string();
            if text.is_empty() {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    "EMPTY_MESSAGE",
                    "Message text cannot be empty",
                );
            }
            state
                .clients
                .queue_agent_command(id, AgentCommand::Message { text })
        }
        other => {
            return api_err(
                StatusCode::BAD_REQUEST,
                "UNKNOWN_ACTION",
                &format!("Unknown client action '{other}'"),
            );
        }
    };
    match res {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn list_images(State(state): State<AdminAppState>) -> Response {
    match state.images.list_images_with_details() {
        Ok(list) => {
            let dtos: Vec<ImageDto> = list
                .into_iter()
                .map(|d| ImageDto {
                    id: d.image.id,
                    slug: d.image.slug,
                    display_name: d.image.display_name,
                    firmware: d.image.firmware,
                    active_version_id: d.image.active_version_id,
                    created_at: d.image.created_at,
                    versions: d
                        .versions
                        .into_iter()
                        .map(|v| ImageVersionDto {
                            id: v.id,
                            image_id: v.image_id,
                            version: v.version,
                            file_path: v.file_path,
                            parent_version_id: v.parent_version_id,
                            virtual_size: v.virtual_size,
                            logical_sector: v.logical_sector,
                            state: v.state,
                            created_at: v.created_at,
                            comment: v.comment,
                        })
                        .collect(),
                    sessions: d
                        .sessions
                        .into_iter()
                        .map(|s| ImageSessionDto {
                            id: s.id,
                            image_id: s.image_id,
                            kind: s.kind,
                            base_version_id: s.base_version_id,
                            client_id: s.client_id,
                            overlay_path: s.overlay_path,
                            virtual_size: s.virtual_size,
                            state: s.state,
                            created_at: s.created_at,
                        })
                        .collect(),
                })
                .collect();
            Json(dtos).into_response()
        }
        Err(e) => core_err_response(e),
    }
}

async fn create_empty_image(
    State(state): State<AdminAppState>,
    Json(req): Json<CreateEmptyImageRequest>,
) -> Response {
    match state
        .images
        .create_empty_image(&req.slug, &req.display_name, req.firmware)
    {
        Ok(img) => (
            StatusCode::CREATED,
            Json(ImageDto {
                id: img.id,
                slug: img.slug,
                display_name: img.display_name,
                firmware: img.firmware,
                active_version_id: img.active_version_id,
                created_at: img.created_at,
                versions: Vec::new(),
                sessions: Vec::new(),
            }),
        )
            .into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn import_image(
    State(state): State<AdminAppState>,
    Json(req): Json<ImportImageRequest>,
) -> Response {
    match state.images.start_import_job(
        PathBuf::from(req.path),
        req.display_name,
        req.slug,
        req.move_file,
        req.skip_validation,
    ) {
        Ok(job_id) => (StatusCode::ACCEPTED, Json(JobStartedResponse { job_id })).into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn activate_version(
    State(state): State<AdminAppState>,
    Path((id, vid)): Path<(i64, i64)>,
) -> Response {
    match state.images.activate_version(id, vid) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn retire_version(
    State(state): State<AdminAppState>,
    Path((id, vid)): Path<(i64, i64)>,
) -> Response {
    match state.images.retire_version(id, vid) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn prepare_clients(State(state): State<AdminAppState>, Path(id): Path<i64>) -> Response {
    match state.clients.prepare_all_clients_for_image(id) {
        Ok(queued) => Json(serde_json::json!({ "queued": queued })).into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn start_session(
    State(state): State<AdminAppState>,
    Path(id): Path<i64>,
    Json(req): Json<StartSessionRequest>,
) -> Response {
    match state
        .images
        .start_session(id, &req.kind, req.client_id, req.size_gb)
    {
        Ok(s) => (
            StatusCode::CREATED,
            Json(ImageSessionDto {
                id: s.id,
                image_id: s.image_id,
                kind: s.kind,
                base_version_id: s.base_version_id,
                client_id: s.client_id,
                overlay_path: s.overlay_path,
                virtual_size: s.virtual_size,
                state: s.state,
                created_at: s.created_at,
            }),
        )
            .into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn commit_session(
    State(state): State<AdminAppState>,
    Path((id, sid)): Path<(i64, i64)>,
    Json(req): Json<CommitSessionRequest>,
) -> Response {
    match state
        .images
        .start_commit_session_job(id, sid, req.comment, req.activate)
    {
        Ok(job_id) => (StatusCode::ACCEPTED, Json(JobStartedResponse { job_id })).into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn discard_session(
    State(state): State<AdminAppState>,
    Path((id, sid)): Path<(i64, i64)>,
) -> Response {
    match state.images.discard_session(id, sid) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn get_job(State(state): State<AdminAppState>, Path(id): Path<String>) -> Response {
    match state.jobs.get(&id) {
        Some(j) => Json(JobStatusDto {
            id: j.id,
            kind: j.kind,
            state: j.state,
            percent: j.percent,
            message: j.message,
        })
        .into_response(),
        None => api_err(StatusCode::NOT_FOUND, "JOB_NOT_FOUND", "Job not found"),
    }
}

async fn list_events(State(state): State<AdminAppState>, Query(q): Query<EventsQuery>) -> Response {
    match state
        .clients
        .recent_events(q.after_id, q.limit.unwrap_or(100))
    {
        Ok(rows) => {
            let dtos: Vec<EventDto> = rows
                .into_iter()
                .map(|r| EventDto {
                    id: r.id,
                    ts: r.ts,
                    level: r.level,
                    client_id: r.client_id,
                    kind: r.kind,
                    message: r.message,
                })
                .collect();
            Json(dtos).into_response()
        }
        Err(e) => core_err_response(e),
    }
}

async fn list_interfaces() -> Response {
    match ictd_net::list_interfaces() {
        Ok(list) => {
            let dtos: Vec<InterfaceDto> = list
                .into_iter()
                .map(|i| InterfaceDto {
                    if_index: i.if_index,
                    speed_label: i.speed_label(),
                    friendly_name: i.friendly_name,
                    description: i.description,
                    ip: i.ip,
                    prefix_len: i.prefix_len,
                    subnet_mask: i.subnet_mask,
                    mac: i.mac.map(|m| m.to_string()),
                    dhcp_enabled: i.dhcp_enabled,
                    is_up: i.is_up,
                })
                .collect();
            Json(dtos).into_response()
        }
        Err(e) => api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "NET_ENUM_ERROR",
            &e.to_string(),
        ),
    }
}

async fn get_settings(State(state): State<AdminAppState>) -> Response {
    Json(SettingsResponse {
        config: state.clients.config_snapshot(),
        restart_required: false,
    })
    .into_response()
}

async fn put_settings(State(state): State<AdminAppState>, Json(new_cfg): Json<Config>) -> Response {
    let old = state.clients.config_snapshot();
    let restart_required = old.server.bind_ip != new_cfg.server.bind_ip
        || old.server.http_boot_port != new_cfg.server.http_boot_port
        || old.server.admin_api_port != new_cfg.server.admin_api_port
        || old.dhcp != new_cfg.dhcp
        || old.tftp != new_cfg.tftp
        || old.iscsi.port != new_cfg.iscsi.port;

    match state.clients.update_config(new_cfg.clone()) {
        Ok(()) => Json(SettingsResponse {
            config: new_cfg,
            restart_required,
        })
        .into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn list_groups(State(state): State<AdminAppState>) -> Response {
    match state.clients.list_groups() {
        Ok(rows) => {
            let dtos: Vec<GroupDto> = rows
                .into_iter()
                .map(|g| GroupDto {
                    id: g.id,
                    name: g.name,
                    image_id: g.image_id,
                    default_mode: g.default_mode,
                })
                .collect();
            Json(dtos).into_response()
        }
        Err(e) => core_err_response(e),
    }
}

async fn create_group(
    State(state): State<AdminAppState>,
    Json(req): Json<CreateGroupRequest>,
) -> Response {
    match state
        .clients
        .create_group(&req.name, req.image_id, req.default_mode)
    {
        Ok(g) => (
            StatusCode::CREATED,
            Json(GroupDto {
                id: g.id,
                name: g.name,
                image_id: g.image_id,
                default_mode: g.default_mode,
            }),
        )
            .into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn update_group(
    State(state): State<AdminAppState>,
    Path(id): Path<i64>,
    Json(req): Json<CreateGroupRequest>,
) -> Response {
    match state.clients.update_group(
        id,
        Some(&req.name),
        Some(req.image_id),
        Some(req.default_mode),
    ) {
        Ok(g) => Json(GroupDto {
            id: g.id,
            name: g.name,
            image_id: g.image_id,
            default_mode: g.default_mode,
        })
        .into_response(),
        Err(e) => core_err_response(e),
    }
}

async fn delete_group(State(state): State<AdminAppState>, Path(id): Path<i64>) -> Response {
    match state.clients.delete_group(id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => core_err_response(e),
    }
}

fn view_to_dto(v: ClientView) -> ClientDto {
    ClientDto {
        id: v.row.id,
        mac: v.row.mac.to_string(),
        name: v.row.name,
        group_id: v.row.group_id,
        mode: v.row.mode,
        enabled: v.row.enabled,
        status: v.runtime.status,
        image_id: v.row.image_id,
        image_name: v.runtime.active_image_name,
        image_version: v.runtime.active_version,
        firmware: v.row.firmware,
        last_ip: v.row.last_ip,
        logged_in_user: v.runtime.logged_in_user,
        hostname_mismatch: v.runtime.hostname_mismatch,
        bytes_read: v.runtime.bytes_read,
        bytes_written: v.runtime.bytes_written,
        writeback_bytes: v.runtime.writeback_bytes,
        last_boot_at: v.row.last_boot_at,
        last_seen_at: v.row.last_seen_at,
        notes: v.row.notes,
    }
}

fn core_err_response(err: CoreError) -> Response {
    match err {
        CoreError::InvalidName(e) => {
            api_err(StatusCode::BAD_REQUEST, "INVALID_NAME", &e.to_string())
        }
        CoreError::InvalidInput(msg) => api_err(StatusCode::BAD_REQUEST, "INVALID_INPUT", &msg),
        CoreError::NameTaken { .. } => {
            api_err(StatusCode::CONFLICT, "NAME_TAKEN", &err.to_string())
        }
        CoreError::MacTaken(_) => api_err(StatusCode::CONFLICT, "MAC_TAKEN", &err.to_string()),
        CoreError::Conflict(msg) => api_err(StatusCode::CONFLICT, "CONFLICT", &msg),
        CoreError::ClientNotFound(_)
        | CoreError::ImageNotFound(_)
        | CoreError::SessionNotFound(_) => {
            api_err(StatusCode::NOT_FOUND, "NOT_FOUND", &err.to_string())
        }
        CoreError::ClientInUse(_) => {
            api_err(StatusCode::CONFLICT, "CLIENT_IN_USE", &err.to_string())
        }
        CoreError::Unauthorized => {
            api_err(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", "Unauthorized")
        }
        CoreError::Db(e) => api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DB_ERROR",
            &e.to_string(),
        ),
        CoreError::Storage(e) => api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "STORAGE_ERROR",
            &e.to_string(),
        ),
        CoreError::Provision(e) => api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PROVISION_ERROR",
            &e.to_string(),
        ),
        CoreError::Io(e) => api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "IO_ERROR",
            &e.to_string(),
        ),
    }
}

fn api_err(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(ApiErrorEnvelope {
            error: ApiErrorBody {
                code: code.to_string(),
                message: message.to_string(),
            },
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Request};
    use http_body_util::BodyExt;
    use ictd_common::{AppPaths, Config};
    use ictd_core::SessionRegistry;
    use ictd_db::Database;
    use parking_lot::RwLock;
    use tower::ServiceExt;

    fn test_router() -> (Router, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let paths = AppPaths::new(tmp.path().join("cfg"), tmp.path().to_path_buf());
        let cfg = Arc::new(RwLock::new(Config::default()));
        let jobs = Arc::new(JobManager::new());
        let sessions = Arc::new(SessionRegistry::new());
        let images = Arc::new(ImageManager::new(
            db.clone(),
            paths.clone(),
            cfg.clone(),
            jobs.clone(),
            sessions.clone(),
        ));
        let clients = ClientManager::new(db, cfg, paths, images.clone(), sessions);
        let router = build_admin_router(AdminAppState {
            clients,
            images,
            jobs,
            bind_ip: Ipv4Addr::new(172, 30, 1, 18),
            started_at: Instant::now(),
            admin_token: "test-secret-token-1234567890abcdef".into(),
        });
        (router, tmp)
    }

    #[tokio::test]
    async fn enforces_bearer_auth_and_serves_status_and_clients() {
        let (app, _tmp) = test_router();

        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let authed = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/status")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer test-secret-token-1234567890abcdef",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authed.status(), StatusCode::OK);
        let body = authed.into_body().collect().await.unwrap().to_bytes();
        let status: StatusResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(status.bind_ip, Ipv4Addr::new(172, 30, 1, 18));
    }
}

//! Shared JSON DTOs for Admin REST API and `ictd-console` (§9.11).

use ictd_common::{ClientMode, ClientStatus, Config, FirmwareKind};
use ictd_core::{JobState, ServiceStatuses};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorEnvelope {
    pub error: ApiErrorBody,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusResponse {
    pub version: String,
    pub uptime_secs: u64,
    pub bind_ip: Ipv4Addr,
    pub services: ServiceStatuses,
    pub clients_total: usize,
    pub clients_online: usize,
    pub live_iscsi_sessions: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientDto {
    pub id: i64,
    pub mac: String,
    pub name: String,
    pub group_id: Option<i64>,
    pub mode: ClientMode,
    pub enabled: bool,
    pub status: ClientStatus,
    pub image_id: Option<i64>,
    pub image_name: Option<String>,
    pub image_version: Option<i64>,
    pub firmware: Option<FirmwareKind>,
    pub last_ip: Option<Ipv4Addr>,
    pub logged_in_user: Option<String>,
    pub hostname_mismatch: bool,
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub writeback_bytes: u64,
    pub last_boot_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateClientRequest {
    pub mac: String,
    pub name: String,
    pub image_id: Option<i64>,
    pub mode: Option<ClientMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UpdateClientRequest {
    pub name: Option<String>,
    pub mode: Option<ClientMode>,
    pub image_id: Option<Option<i64>>,
    pub group_id: Option<Option<i64>>,
    pub enabled: Option<bool>,
    pub notes: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ClientActionRequest {
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageVersionDto {
    pub id: i64,
    pub image_id: i64,
    pub version: i64,
    pub file_path: String,
    pub parent_version_id: Option<i64>,
    pub virtual_size: i64,
    pub logical_sector: i64,
    pub state: String,
    pub created_at: String,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageSessionDto {
    pub id: i64,
    pub image_id: i64,
    pub kind: String,
    pub base_version_id: Option<i64>,
    pub client_id: i64,
    pub overlay_path: String,
    pub virtual_size: i64,
    pub state: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageDto {
    pub id: i64,
    pub slug: String,
    pub display_name: String,
    pub firmware: FirmwareKind,
    pub active_version_id: Option<i64>,
    pub created_at: String,
    pub versions: Vec<ImageVersionDto>,
    pub sessions: Vec<ImageSessionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportImageRequest {
    pub path: String,
    pub display_name: String,
    pub slug: String,
    #[serde(default)]
    pub move_file: bool,
    #[serde(default)]
    pub skip_validation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartSessionRequest {
    pub kind: String,
    pub client_id: i64,
    pub size_gb: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateEmptyImageRequest {
    pub slug: String,
    pub display_name: String,
    pub firmware: FirmwareKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitSessionRequest {
    pub comment: Option<String>,
    #[serde(default = "default_true")]
    pub activate: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobStartedResponse {
    pub job_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobStatusDto {
    pub id: String,
    pub kind: String,
    pub state: JobState,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventDto {
    pub id: i64,
    pub ts: String,
    pub level: String,
    pub client_id: Option<i64>,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterfaceDto {
    pub if_index: u32,
    pub friendly_name: String,
    pub description: String,
    pub ip: Ipv4Addr,
    pub prefix_len: u8,
    pub subnet_mask: Ipv4Addr,
    pub mac: Option<String>,
    pub speed_label: String,
    pub dhcp_enabled: bool,
    pub is_up: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsResponse {
    pub config: Config,
    #[serde(default)]
    pub restart_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupDto {
    pub id: i64,
    pub name: String,
    pub image_id: Option<i64>,
    pub default_mode: ClientMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
    pub image_id: Option<i64>,
    #[serde(default)]
    pub default_mode: ClientMode,
}

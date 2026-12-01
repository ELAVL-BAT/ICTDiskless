//! Runtime client state, boot plan, and service status types (§9.9).

use ictd_common::{ClientMode, ClientStatus, ServiceHealth};
use ictd_provision::ProvisionStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct ClientRuntimeState {
    pub status: ClientStatus,
    pub provision: ProvisionStatus,
    pub active_image_name: Option<String>,
    pub active_version: Option<i64>,
    pub logged_in_user: Option<String>,
    pub hostname_mismatch: bool,
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub writeback_bytes: u64,
    pub last_error: Option<String>,
}

impl Default for ClientRuntimeState {
    fn default() -> Self {
        Self {
            status: ClientStatus::Offline,
            provision: ProvisionStatus::Pending,
            active_image_name: None,
            active_version: None,
            logged_in_user: None,
            hostname_mismatch: false,
            bytes_read: 0,
            bytes_written: 0,
            writeback_bytes: 0,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServiceStatuses {
    pub dhcp: ServiceHealth,
    pub tftp: ServiceHealth,
    pub http_boot: ServiceHealth,
    pub iscsi: ServiceHealth,
    pub admin_api: ServiceHealth,
}

#[derive(Debug, Clone)]
pub struct BootPlan {
    pub client_id: i64,
    pub client_name: String,
    pub target_iqn: String,
    pub initiator_iqn: String,
    pub image_slug: String,
    pub version: i64,
    pub mode: ClientMode,
    pub is_install_first_boot: bool,
}

#[derive(Debug, Clone)]
pub enum BootPrepareOutcome {
    Ready(BootPlan),
    Provisioning {
        client_name: String,
        progress: String,
    },
    Disabled,
    Error {
        message: String,
    },
}

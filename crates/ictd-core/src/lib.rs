//! Core orchestration: `ClientManager`, `ImageManager`, `SessionRegistry`, `JobManager`, `wol`.

#![forbid(unsafe_code)]

pub mod client_manager;
pub mod image_manager;
pub mod jobs;
pub mod sessions;
pub mod state;
pub mod wol;

pub use client_manager::{AgentCommand, AgentHeartbeatInput, ClientManager, ClientView};
pub use ictd_db::clients::ClientUpdate;
pub use ictd_db::groups::GroupRow;
pub use ictd_db::images::{ImageRow, ImageSessionRow, ImageVersionRow};
pub use image_manager::ImageManager;
pub use jobs::{JobManager, JobState, JobStatus};
pub use sessions::{LiveSessionInfo, SessionRegistry, TargetEntry, TargetKind};
pub use state::{BootPlan, BootPrepareOutcome, ClientRuntimeState, ServiceStatuses};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("database error: {0}")]
    Db(#[from] ictd_db::DbError),

    #[error("storage error: {0}")]
    Storage(#[from] ictd_storage::StorageError),

    #[error("provision error: {0}")]
    Provision(#[from] ictd_provision::ProvisionError),

    #[error("invalid client name: {0}")]
    InvalidName(#[from] ictd_common::ClientNameError),

    #[error("Name {name} is already used by {owner_mac}")]
    NameTaken { name: String, owner_mac: String },

    #[error("MAC address {0} is already registered")]
    MacTaken(String),

    #[error("client {0} not found")]
    ClientNotFound(i64),

    #[error("image {0} not found")]
    ImageNotFound(i64),

    #[error("session {0} not found")]
    SessionNotFound(i64),

    #[error("cannot modify client {0} while active session or online state exists")]
    ClientInUse(i64),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("unauthorized agent token")]
    Unauthorized,

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

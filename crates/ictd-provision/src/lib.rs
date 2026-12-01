//! Client L1 provisioning, offline hostname injection, image validation,
//! and serialized worker queue (§9.8, §9.10.1) — Phase 5.

#![forbid(unsafe_code)]

pub mod inject;
pub mod layer;
pub mod queue;
pub mod validate;

pub use inject::{
    provision_client_layer, provision_client_layer_with_progress, ClientIdentityJson,
    ProvisionRequest, DEFAULT_VOLUME_TIMEOUT,
};
pub use layer::client_layer_path;
pub use queue::{CompletionCallback, ProvisionOutcome, ProvisionQueue};
pub use validate::{validate_windows_image, ImageValidationReport};

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;

/// Errors emitted during client L1 provisioning and image validation.
#[derive(Debug, Error)]
pub enum ProvisionError {
    #[error("failed to create virtual disk: {0}")]
    CreateVhd(String),
    #[error("failed to attach virtual disk: {0}")]
    Attach(String),
    #[error("failed to bring virtual disk online: {0}")]
    DiskOnline(String),
    #[error("no Windows system volume found on attached disk")]
    NoWindowsVolume,
    #[error("failed to load offline SYSTEM hive: {0}")]
    HiveLoad(String),
    #[error("failed to write hostname to offline hive: {0}")]
    HiveWrite(String),
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to serialize client identity JSON: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("failed to detach virtual disk: {0}")]
    Detach(String),
    #[error("provision worker queue is closed")]
    QueueClosed,
    #[error("client {0} is currently running an active iSCSI session")]
    ClientRunning(i64),
}

/// Progress state for client provisioning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProvisionStatus {
    Pending,
    InProgress { step: String },
    Ready,
    Failed { reason: String },
}

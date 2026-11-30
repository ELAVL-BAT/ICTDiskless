//! Runtime events, client lifecycle statuses, and service health types.

use crate::mac::Mac;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Runtime lifecycle status of a diskless client (§9.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClientStatus {
    #[default]
    Offline,
    Pxe,
    Registering,
    Provisioning,
    BootingFirmware,
    BootingWindows,
    Online,
    Error,
}

impl fmt::Display for ClientStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Offline => "Offline",
            Self::Pxe => "PXE",
            Self::Registering => "Registering",
            Self::Provisioning => "Provisioning",
            Self::BootingFirmware => "Booting (Firmware)",
            Self::BootingWindows => "Booting (Windows)",
            Self::Online => "Online",
            Self::Error => "Error",
        };
        f.write_str(s)
    }
}

/// Client firmware architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FirmwareKind {
    Bios,
    Uefi,
}

impl FirmwareKind {
    /// Parses iPXE `${platform}` or DB string (`bios`, `pcbios`, `uefi`, `efi`).
    #[must_use]
    pub fn from_platform_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "bios" | "pcbios" => Some(Self::Bios),
            "uefi" | "efi" => Some(Self::Uefi),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_db_str(&self) -> &'static str {
        match self {
            Self::Bios => "bios",
            Self::Uefi => "uefi",
        }
    }
}

impl fmt::Display for FirmwareKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_db_str())
    }
}

/// Severity level for persisted and streamed events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventLevel {
    Info,
    Warn,
    Error,
}

impl EventLevel {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Broadcast event emitted on the internal server event bus.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    ClientStatusChanged {
        client_id: i64,
        mac: Mac,
        status: ClientStatus,
    },
    ClientRegistered {
        client_id: i64,
        mac: Mac,
        name: String,
    },
    Log {
        level: EventLevel,
        client_id: Option<i64>,
        kind: String,
        message: String,
    },
}

/// Live operational status of a network subsystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ServiceHealth {
    #[default]
    Stopped,
    Disabled,
    Running {
        bind: String,
    },
    Error {
        message: String,
        hint: Option<String>,
    },
}

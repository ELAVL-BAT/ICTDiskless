//! Shared types, configuration, validation, paths, and logging for ICTDiskless.

#![forbid(unsafe_code)]

pub mod client_name;
pub mod config;
pub mod error;
pub mod events;
pub mod iqn;
pub mod logging;
pub mod mac;
pub mod paths;

pub use client_name::{ClientName, ClientNameError};
pub use config::{
    ClientMode, ClientsConfig, Config, DhcpConfig, DhcpMode, IscsiConfig, RegistrationMode,
    ServerConfig, StorageConfig, TftpConfig, UnknownClientAction,
};
pub use error::CommonError;
pub use events::{ClientStatus, EventLevel, FirmwareKind, ServerEvent, ServiceHealth};
pub use mac::{Mac, MacParseError};
pub use paths::AppPaths;

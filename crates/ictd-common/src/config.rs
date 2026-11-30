//! TOML configuration loading, defaults, validation, and atomic persistence per §7.1.

use crate::error::CommonError;
use crate::paths::DEFAULT_DATA_DIR;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

/// Top-level ICTDiskless server configuration (`config.toml`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub server: ServerConfig,
    pub dhcp: DhcpConfig,
    pub tftp: TftpConfig,
    pub iscsi: IscsiConfig,
    pub storage: StorageConfig,
    pub clients: ClientsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ServerConfig {
    pub data_dir: PathBuf,
    pub bind_ip: Ipv4Addr,
    pub http_boot_port: u16,
    pub admin_api_port: u16,
    pub log_level: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from(DEFAULT_DATA_DIR),
            bind_ip: Ipv4Addr::UNSPECIFIED,
            http_boot_port: 8080,
            admin_api_port: 9180,
            log_level: "info".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DhcpMode {
    Off,
    #[default]
    Proxy,
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DhcpConfig {
    pub mode: DhcpMode,
    pub pool_start: Ipv4Addr,
    pub pool_end: Ipv4Addr,
    pub subnet_mask: Ipv4Addr,
    pub router: Ipv4Addr,
    pub dns: Vec<Ipv4Addr>,
    pub lease_seconds: u32,
    pub fixed_ip_per_client: bool,
}

impl Default for DhcpConfig {
    fn default() -> Self {
        Self {
            mode: DhcpMode::Proxy,
            pool_start: Ipv4Addr::new(192, 168, 100, 100),
            pool_end: Ipv4Addr::new(192, 168, 100, 250),
            subnet_mask: Ipv4Addr::new(255, 255, 255, 0),
            router: Ipv4Addr::new(192, 168, 100, 1),
            dns: vec![Ipv4Addr::new(192, 168, 100, 1), Ipv4Addr::new(8, 8, 8, 8)],
            lease_seconds: 86_400,
            fixed_ip_per_client: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TftpConfig {
    pub enabled: bool,
    pub max_block_size: u16,
    pub max_window_size: u16,
}

impl Default for TftpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_block_size: 1468,
            max_window_size: 16,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct IscsiConfig {
    pub port: u16,
    pub iqn_prefix: String,
    pub max_recv_data_segment_length: u32,
    pub max_burst_length: u32,
    pub first_burst_length: u32,
    pub require_chap: bool,
    pub nop_interval_secs: u64,
    pub session_timeout_secs: u64,
}

impl Default for IscsiConfig {
    fn default() -> Self {
        Self {
            port: 3260,
            iqn_prefix: "iqn.2026-11.id.ictdiskless".to_string(),
            max_recv_data_segment_length: 262_144,
            max_burst_length: 1_048_576,
            first_burst_length: 262_144,
            require_chap: false,
            nop_interval_secs: 10,
            session_timeout_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StorageConfig {
    pub writeback_cluster_size: u32,
    pub io_threads: usize,
    pub app_cache_mb: usize,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            writeback_cluster_size: 4096,
            io_threads: 8,
            app_cache_mb: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RegistrationMode {
    #[default]
    Prompt,
    Auto,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClientMode {
    #[default]
    Restore,
    Persistent,
}

impl ClientMode {
    #[must_use]
    pub const fn as_db_str(&self) -> &'static str {
        match self {
            Self::Restore => "restore",
            Self::Persistent => "persistent",
        }
    }

    #[must_use]
    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "restore" => Some(Self::Restore),
            "persistent" => Some(Self::Persistent),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnknownClientAction {
    #[default]
    Prompt,
    LocalBoot,
    Poweroff,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ClientsConfig {
    pub registration: RegistrationMode,
    pub auto_name_pattern: String,
    pub default_mode: ClientMode,
    pub allow_rename_at_boot: bool,
    pub unknown_client_action: UnknownClientAction,
}

impl Default for ClientsConfig {
    fn default() -> Self {
        Self {
            registration: RegistrationMode::Prompt,
            auto_name_pattern: "PC-{n:02}".to_string(),
            default_mode: ClientMode::Restore,
            allow_rename_at_boot: false,
            unknown_client_action: UnknownClientAction::Prompt,
        }
    }
}

impl Config {
    /// Loads `config.toml` from `path`, or writes default config if the file does not exist.
    pub fn load_or_create(path: &Path) -> Result<Self, CommonError> {
        if !path.exists() {
            let cfg = Self::default();
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|source| CommonError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            cfg.save_atomic(path)?;
            return Ok(cfg);
        }
        let raw = fs::read_to_string(path).map_err(|source| CommonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let cfg: Self = toml::from_str(&raw).map_err(|source| CommonError::ConfigParse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validates configuration invariants.
    pub fn validate(&self) -> Result<(), CommonError> {
        if self.server.http_boot_port == 0 || self.server.admin_api_port == 0 {
            return Err(CommonError::InvalidConfig(
                "HTTP and admin ports must be non-zero".into(),
            ));
        }
        if self.server.http_boot_port == self.server.admin_api_port {
            return Err(CommonError::InvalidConfig(
                "http_boot_port and admin_api_port cannot be identical".into(),
            ));
        }
        if self.dhcp.mode == DhcpMode::Full {
            if u32::from(self.dhcp.pool_start) > u32::from(self.dhcp.pool_end) {
                return Err(CommonError::InvalidConfig(
                    "dhcp.pool_start must be <= dhcp.pool_end".into(),
                ));
            }
            if self.dhcp.lease_seconds < 60 {
                return Err(CommonError::InvalidConfig(
                    "dhcp.lease_seconds must be at least 60".into(),
                ));
            }
        }
        if self.tftp.max_block_size < 512 || self.tftp.max_block_size > 65464 {
            return Err(CommonError::InvalidConfig(
                "tftp.max_block_size must be between 512 and 65464".into(),
            ));
        }
        if self.tftp.max_window_size == 0 {
            return Err(CommonError::InvalidConfig(
                "tftp.max_window_size must be >= 1".into(),
            ));
        }
        if self.iscsi.iqn_prefix.trim().is_empty() {
            return Err(CommonError::InvalidConfig(
                "iscsi.iqn_prefix cannot be empty".into(),
            ));
        }
        if !self.storage.writeback_cluster_size.is_power_of_two()
            || self.storage.writeback_cluster_size < 512
        {
            return Err(CommonError::InvalidConfig(
                "storage.writeback_cluster_size must be a power of 2 >= 512".into(),
            ));
        }
        Ok(())
    }

    /// Atomically writes the config TOML to `path` via a temporary file + rename.
    pub fn save_atomic(&self, path: &Path) -> Result<(), CommonError> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| CommonError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let content = toml::to_string_pretty(self)?;
        let tmp_path = path.with_extension("toml.tmp");
        fs::write(&tmp_path, content).map_err(|source| CommonError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp_path, path).map_err(|source| CommonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    }
}

/// Loads `admin.token` from `path`, or creates a new random 32-byte hex token if missing.
pub fn load_or_create_admin_token(path: &Path) -> Result<String, CommonError> {
    if path.exists() {
        let content = fs::read_to_string(path).map_err(|source| CommonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let token = content.trim().to_string();
        if token.len() < 32 {
            return Err(CommonError::InvalidToken(path.to_path_buf()));
        }
        return Ok(token);
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| CommonError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = hex::encode(bytes);
    let tmp = path.with_extension("token.tmp");
    fs::write(&tmp, format!("{token}\n")).map_err(|source| CommonError::Io {
        path: tmp.clone(),
        source,
    })?;
    fs::rename(&tmp, path).map_err(|source| CommonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn partial_toml_fills_all_defaults() {
        let partial = r#"
[server]
http_boot_port = 8081
"#;
        let cfg: Config = toml::from_str(partial).unwrap();
        assert_eq!(cfg.server.http_boot_port, 8081);
        assert_eq!(cfg.server.admin_api_port, 9180);
        assert_eq!(cfg.dhcp.mode, DhcpMode::Proxy);
        assert_eq!(cfg.iscsi.port, 3260);
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn save_atomic_and_reload_round_trip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut cfg = Config::default();
        cfg.server.bind_ip = Ipv4Addr::new(172, 30, 1, 18);
        cfg.save_atomic(&path).unwrap();
        let loaded = Config::load_or_create(&path).unwrap();
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn creates_and_reloads_admin_token() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("admin.token");
        let t1 = load_or_create_admin_token(&path).unwrap();
        let t2 = load_or_create_admin_token(&path).unwrap();
        assert_eq!(t1.len(), 64);
        assert_eq!(t1, t2);
    }
}

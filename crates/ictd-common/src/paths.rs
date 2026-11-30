//! Standard directory and file path resolution per §7.

use crate::error::CommonError;
use std::fs;
use std::path::{Path, PathBuf};

/// Default configuration directory on Windows.
pub const DEFAULT_CONFIG_DIR: &str = r"C:\ProgramData\ICTDiskless";
/// Default data directory on Windows.
pub const DEFAULT_DATA_DIR: &str = r"D:\ICTDiskless";
/// Environment variable that overrides the configuration directory.
pub const ENV_CONFIG_DIR: &str = "ICTD_CONFIG_DIR";

/// Resolves the configuration directory from an explicit CLI override, `ICTD_CONFIG_DIR`, or default.
#[must_use]
pub fn resolve_config_dir(override_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = override_dir {
        return dir.to_path_buf();
    }
    if let Ok(val) = std::env::var(ENV_CONFIG_DIR) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    PathBuf::from(DEFAULT_CONFIG_DIR)
}

/// Manages all configuration and data directory paths for the server.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl AppPaths {
    #[must_use]
    pub fn new(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            config_dir,
            data_dir,
        }
    }

    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    #[must_use]
    pub fn admin_token_file(&self) -> PathBuf {
        self.config_dir.join("admin.token")
    }

    #[must_use]
    pub fn images_dir(&self) -> PathBuf {
        self.data_dir.join("images")
    }

    #[must_use]
    pub fn image_dir(&self, slug: &str) -> PathBuf {
        self.images_dir().join(slug)
    }

    #[must_use]
    pub fn clients_dir(&self) -> PathBuf {
        self.data_dir.join("clients")
    }

    #[must_use]
    pub fn client_dir(&self, client_id: i64) -> PathBuf {
        self.clients_dir().join(format!("{client_id:04}"))
    }

    #[must_use]
    pub fn tftp_dir(&self) -> PathBuf {
        self.data_dir.join("tftp")
    }

    #[must_use]
    pub fn db_dir(&self) -> PathBuf {
        self.data_dir.join("db")
    }

    #[must_use]
    pub fn db_file(&self) -> PathBuf {
        self.db_dir().join("ictd.sqlite3")
    }

    #[must_use]
    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    #[must_use]
    pub fn tmp_dir(&self) -> PathBuf {
        self.data_dir.join("tmp")
    }

    /// Creates all required configuration and data subdirectories if they do not exist.
    pub fn ensure_dirs(&self) -> Result<(), CommonError> {
        for dir in [
            self.config_dir.as_path(),
            self.data_dir.as_path(),
            &self.images_dir(),
            &self.clients_dir(),
            &self.tftp_dir(),
            &self.db_dir(),
            &self.logs_dir(),
            &self.tmp_dir(),
        ] {
            fs::create_dir_all(dir).map_err(|source| CommonError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        Ok(())
    }
}

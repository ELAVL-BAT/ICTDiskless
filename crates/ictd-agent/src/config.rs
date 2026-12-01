//! Client identity loading (`client.json`) for `ictd-agent` (§9.13).

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Default client identity file path injected by the server provisioner into L1.
pub const DEFAULT_CLIENT_JSON_PATH: &str = r"C:\ProgramData\ICTDiskless\client.json";

/// Returns the default configuration directory shared with `ictd-common`.
#[must_use]
pub fn default_config_dir() -> &'static str {
    ictd_common::paths::DEFAULT_CONFIG_DIR
}

/// Environment variable overriding the `client.json` path (used for testing).
pub const ENV_CLIENT_JSON: &str = "ICTD_CLIENT_JSON";

const fn default_http_port() -> u16 {
    8080
}

/// Identity written to `C:\ProgramData\ICTDiskless\client.json` during provisioning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientIdentity {
    pub server: String,
    #[serde(default = "default_http_port")]
    pub port: u16,
    pub client_id: i64,
    pub name: String,
    pub token: String,
}

impl ClientIdentity {
    /// Returns the full heartbeat endpoint URL (`http://{server}:{port}/agent/v1/heartbeat`).
    #[must_use]
    pub fn heartbeat_url(&self) -> String {
        format!(
            "http://{}:{}/agent/v1/heartbeat",
            self.server.trim(),
            self.port
        )
    }

    /// Validates that required fields are present and non-empty.
    pub fn validate(&self) -> Result<()> {
        if self.server.trim().is_empty() {
            bail!("client.json: 'server' must not be empty");
        }
        if self.port == 0 {
            bail!("client.json: 'port' must be non-zero");
        }
        if self.client_id <= 0 {
            bail!("client.json: 'client_id' must be positive");
        }
        if self.name.trim().is_empty() {
            bail!("client.json: 'name' must not be empty");
        }
        if self.token.trim().is_empty() {
            bail!("client.json: 'token' must not be empty");
        }
        Ok(())
    }
}

/// Resolves the `client.json` path from `ICTD_CLIENT_JSON` or the default Windows path.
#[must_use]
pub fn resolve_identity_path() -> PathBuf {
    if let Ok(override_path) = std::env::var(ENV_CLIENT_JSON) {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    PathBuf::from(DEFAULT_CLIENT_JSON_PATH)
}

/// Loads and validates `ClientIdentity` from `path`.
///
/// Returns `Ok(None)` when the file does not exist (indicating edit/master mode).
pub fn load_identity_from(path: &Path) -> Result<Option<ClientIdentity>> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to read client identity at {}", path.display()))
        }
    };

    let identity: ClientIdentity = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse JSON in {}", path.display()))?;
    identity.validate()?;
    Ok(Some(identity))
}

/// Loads `ClientIdentity` from the configured path (`ICTD_CLIENT_JSON` or default).
pub fn load_identity() -> Result<Option<ClientIdentity>> {
    load_identity_from(&resolve_identity_path())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_valid_client_identity_json() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("client.json");
        let raw = r#"{
            "server": "172.30.1.18",
            "port": 8080,
            "client_id": 7,
            "name": "LAB1-PC07",
            "token": "abc123token"
        }"#;
        fs::write(&path, raw).unwrap();

        let id = load_identity_from(&path).unwrap().unwrap();
        assert_eq!(id.server, "172.30.1.18");
        assert_eq!(id.port, 8080);
        assert_eq!(id.client_id, 7);
        assert_eq!(id.name, "LAB1-PC07");
        assert_eq!(id.token, "abc123token");
        assert_eq!(
            id.heartbeat_url(),
            "http://172.30.1.18:8080/agent/v1/heartbeat"
        );
    }

    #[test]
    fn missing_client_json_returns_none_for_edit_mode() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("does-not-exist.json");
        let loaded = load_identity_from(&path).unwrap();
        assert!(loaded.is_none());
    }

    #[test]
    fn rejects_invalid_client_identity_fields() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("client.json");
        fs::write(
            &path,
            r#"{"server": "", "port": 8080, "client_id": 1, "name": "PC01", "token": "t"}"#,
        )
        .unwrap();
        assert!(load_identity_from(&path).is_err());

        fs::write(
            &path,
            r#"{"server": "172.30.1.18", "port": 0, "client_id": 1, "name": "PC01", "token": "t"}"#,
        )
        .unwrap();
        assert!(load_identity_from(&path).is_err());
    }

    #[test]
    fn default_port_is_8080_when_omitted() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("client.json");
        fs::write(
            &path,
            r#"{"server": "192.168.100.1", "client_id": 2, "name": "PC02", "token": "tok"}"#,
        )
        .unwrap();
        let id = load_identity_from(&path).unwrap().unwrap();
        assert_eq!(id.port, 8080);
    }
}

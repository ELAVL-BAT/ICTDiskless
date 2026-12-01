//! Client L1 differencing VHDX creation, offline registry hostname injection,
//! and `client.json` identity writing (§9.8 steps 3–9).

use crate::ProvisionError;
use ictd_common::ClientName;
use ictd_winapi::disk_ioctl::{bring_disk_online, get_disk_number};
use ictd_winapi::hive::inject_hostname;
use ictd_winapi::virtdisk::{create_differencing_vhdx, open_vhdx};
use ictd_winapi::volume::find_windows_volume;
use ictd_winapi::WinApiError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{debug, info};

/// Default timeout when polling for the attached Windows volume to come online (§9.8 step 6).
pub const DEFAULT_VOLUME_TIMEOUT: Duration = Duration::from_secs(15);

/// Identity file written to `<vol>\ProgramData\ICTDiskless\client.json` inside L1 (§9.8 step 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientIdentityJson {
    pub server: String,
    pub port: u16,
    pub client_id: i64,
    pub name: String,
    pub token: String,
}

/// Parameters required to provision a client's L1 differencing VHDX.
#[derive(Debug, Clone)]
pub struct ProvisionRequest {
    pub client_id: i64,
    pub client_name: ClientName,
    pub parent_vhdx: PathBuf,
    pub layer_path: PathBuf,
    pub old_layer_path: Option<PathBuf>,
    pub server_ip: String,
    pub http_port: u16,
    pub agent_token: String,
    pub volume_timeout: Duration,
}

/// Provisions a client L1 differencing VHDX through §9.8 steps 3–9.
pub fn provision_client_layer(req: &ProvisionRequest) -> Result<PathBuf, ProvisionError> {
    provision_client_layer_with_progress(req, |_| {})
}

/// Provisions a client L1 differencing VHDX while reporting progress step names.
pub fn provision_client_layer_with_progress<F>(
    req: &ProvisionRequest,
    mut on_step: F,
) -> Result<PathBuf, ProvisionError>
where
    F: FnMut(&str),
{
    on_step("creating differencing layer");
    if let Some(old_path) = &req.old_layer_path {
        if old_path != &req.layer_path && old_path.exists() {
            fs::remove_file(old_path).map_err(|source| ProvisionError::Io {
                path: old_path.clone(),
                source,
            })?;
        }
    }
    if req.layer_path.exists() {
        fs::remove_file(&req.layer_path).map_err(|source| ProvisionError::Io {
            path: req.layer_path.clone(),
            source,
        })?;
    }
    if let Some(parent_dir) = req.layer_path.parent() {
        fs::create_dir_all(parent_dir).map_err(|source| ProvisionError::Io {
            path: parent_dir.to_path_buf(),
            source,
        })?;
    }

    create_differencing_vhdx(&req.parent_vhdx, &req.layer_path)
        .map_err(|e| ProvisionError::CreateVhd(e.to_string()))?;

    on_step("attaching virtual disk");
    let mut vhd =
        open_vhdx(&req.layer_path, false).map_err(|e| ProvisionError::Attach(e.to_string()))?;
    vhd.attach(false, true)
        .map_err(|e| ProvisionError::Attach(e.to_string()))?;

    on_step("bringing disk online");
    let phys_path = vhd
        .physical_path()
        .map_err(|e| ProvisionError::DiskOnline(e.to_string()))?;
    let disk_number =
        get_disk_number(&phys_path).map_err(|e| ProvisionError::DiskOnline(e.to_string()))?;
    bring_disk_online(&phys_path).map_err(|e| ProvisionError::DiskOnline(e.to_string()))?;

    on_step("waiting for Windows volume");
    let volume_root =
        find_windows_volume(disk_number, req.volume_timeout).map_err(|e| match e {
            WinApiError::Timeout { .. } => ProvisionError::NoWindowsVolume,
            other => ProvisionError::DiskOnline(other.to_string()),
        })?;
    let vol_path = Path::new(&volume_root);
    debug!(client_id = req.client_id, volume = %volume_root, "located offline Windows volume");

    on_step("injecting hostname");
    let system_hive = vol_path.join(r"Windows\System32\config\SYSTEM");
    inject_hostname(&system_hive, req.client_name.as_str()).map_err(|e| match &e {
        WinApiError::Win32 {
            call: "RegLoadAppKeyW" | "RegLoadKeyW",
            ..
        } => ProvisionError::HiveLoad(e.to_string()),
        _ => ProvisionError::HiveWrite(e.to_string()),
    })?;

    on_step("writing client identity");
    let identity = ClientIdentityJson {
        server: req.server_ip.clone(),
        port: req.http_port,
        client_id: req.client_id,
        name: req.client_name.as_str().to_string(),
        token: req.agent_token.clone(),
    };
    write_client_identity(vol_path, &identity)?;

    on_step("detaching virtual disk");
    vhd.detach()
        .map_err(|e| ProvisionError::Detach(e.to_string()))?;
    drop(vhd);

    info!(
        client_id = req.client_id,
        name = %req.client_name,
        layer = %req.layer_path.display(),
        "provisioned client L1 layer"
    );

    Ok(req.layer_path.clone())
}

/// Writes `<volume_root>\ProgramData\ICTDiskless\client.json` and flushes it to disk.
pub(crate) fn write_client_identity(
    volume_root: &Path,
    identity: &ClientIdentityJson,
) -> Result<PathBuf, ProvisionError> {
    let dir = volume_root.join(r"ProgramData\ICTDiskless");
    fs::create_dir_all(&dir).map_err(|source| ProvisionError::Io {
        path: dir.clone(),
        source,
    })?;
    let file_path = dir.join("client.json");
    let json = serde_json::to_vec_pretty(identity)?;
    let mut file = fs::File::create(&file_path).map_err(|source| ProvisionError::Io {
        path: file_path.clone(),
        source,
    })?;
    file.write_all(&json).map_err(|source| ProvisionError::Io {
        path: file_path.clone(),
        source,
    })?;
    file.sync_all().map_err(|source| ProvisionError::Io {
        path: file_path.clone(),
        source,
    })?;
    Ok(file_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn writes_and_roundtrips_client_identity_json() {
        let dir = tempdir().unwrap();
        let identity = ClientIdentityJson {
            server: "192.168.100.1".into(),
            port: 8080,
            client_id: 7,
            name: "LAB1-PC01".into(),
            token: "secret-token".into(),
        };

        let path = write_client_identity(dir.path(), &identity).unwrap();
        assert_eq!(
            path,
            dir.path().join(r"ProgramData\ICTDiskless\client.json")
        );

        let raw = fs::read_to_string(&path).unwrap();
        let parsed: ClientIdentityJson = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, identity);
    }
}

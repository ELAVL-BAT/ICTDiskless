//! Windows master image validation (§9.10.1 step 4).

use crate::inject::DEFAULT_VOLUME_TIMEOUT;
use crate::ProvisionError;
use ictd_winapi::disk_ioctl::{bring_disk_online, get_disk_number};
use ictd_winapi::hive::{inspect_system_hive, SystemHiveInfo};
use ictd_winapi::virtdisk::open_vhdx;
use ictd_winapi::volume::find_windows_volume;
use ictd_winapi::WinApiError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Result of inspecting an imported Windows VHDX image for diskless boot readiness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageValidationReport {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub has_agent: bool,
}

impl ImageValidationReport {
    /// Returns `true` when no blocking validation errors were found.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Mounts `vhdx_path` read-only via `virtdisk` and validates iSCSI boot readiness (§9.10.1 step 4).
pub fn validate_windows_image(vhdx_path: &Path) -> Result<ImageValidationReport, ProvisionError> {
    let mut vhd = open_vhdx(vhdx_path, true).map_err(|e| ProvisionError::Attach(e.to_string()))?;
    vhd.attach(true, true)
        .map_err(|e| ProvisionError::Attach(e.to_string()))?;

    let phys_path = vhd
        .physical_path()
        .map_err(|e| ProvisionError::DiskOnline(e.to_string()))?;
    let disk_number =
        get_disk_number(&phys_path).map_err(|e| ProvisionError::DiskOnline(e.to_string()))?;
    bring_disk_online(&phys_path).map_err(|e| ProvisionError::DiskOnline(e.to_string()))?;

    let volume_root =
        find_windows_volume(disk_number, DEFAULT_VOLUME_TIMEOUT).map_err(|e| match e {
            WinApiError::Timeout { .. } => ProvisionError::NoWindowsVolume,
            other => ProvisionError::DiskOnline(other.to_string()),
        })?;
    let vol_path = Path::new(&volume_root);

    let hive_info = inspect_system_hive_ro(vol_path)?;
    let has_hiberfil = vol_path.join("hiberfil.sys").exists();
    let has_pagefile = vol_path.join("pagefile.sys").exists();
    let has_agent = vol_path
        .join(r"Program Files\ICTDiskless\ictd-agent.exe")
        .is_file();

    vhd.detach()
        .map_err(|e| ProvisionError::Detach(e.to_string()))?;
    drop(vhd);

    Ok(evaluate_image_checks(
        &hive_info,
        has_hiberfil,
        has_pagefile,
        has_agent,
    ))
}

fn inspect_system_hive_ro(vol_path: &Path) -> Result<SystemHiveInfo, ProvisionError> {
    let system_path = vol_path.join(r"Windows\System32\config\SYSTEM");

    // Copy SYSTEM (+ optional .LOG1/.LOG2) to a writable temp directory because RegLoadKeyW
    // refuses read-only media or read-only file attributes when replaying dirty hive logs.
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dir =
        std::env::temp_dir().join(format!("ictd-hive-inspect-{}-{seq}", std::process::id()));
    fs::create_dir_all(&tmp_dir).map_err(|source| ProvisionError::Io {
        path: tmp_dir.clone(),
        source,
    })?;
    let _guard = TempDirGuard(tmp_dir.clone());

    let tmp_system = tmp_dir.join("SYSTEM");
    fs::copy(&system_path, &tmp_system).map_err(|source| ProvisionError::Io {
        path: system_path.clone(),
        source,
    })?;
    clear_readonly(&tmp_system)?;

    for log_name in ["SYSTEM.LOG1", "SYSTEM.LOG2"] {
        let src = vol_path.join(r"Windows\System32\config").join(log_name);
        if src.is_file() {
            let dst = tmp_dir.join(log_name);
            fs::copy(&src, &dst).map_err(|source| ProvisionError::Io {
                path: src.clone(),
                source,
            })?;
            clear_readonly(&dst)?;
        }
    }

    inspect_system_hive(&tmp_system).map_err(|e| ProvisionError::HiveLoad(e.to_string()))
}

#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(path: &Path) -> Result<(), ProvisionError> {
    let mut perms = fs::metadata(path)
        .map_err(|source| ProvisionError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .permissions();
    if perms.readonly() {
        perms.set_readonly(false);
        fs::set_permissions(path, perms).map_err(|source| ProvisionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    }
    Ok(())
}

pub(crate) fn evaluate_image_checks(
    hive_info: &SystemHiveInfo,
    has_hiberfil: bool,
    has_pagefile: bool,
    has_agent: bool,
) -> ImageValidationReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if hive_info.msiscsi_start != Some(0) {
        errors.push(
            "Image is not prepared for iSCSI boot (Services\\iScsiPrt\\Start != 0). See §10."
                .to_string(),
        );
    }

    if hive_info.hiberboot_enabled != Some(0) {
        errors.push(
            "Fast Startup is enabled or HiberbootEnabled != 0 (Control\\Session Manager\\Power\\HiberbootEnabled must be 0)."
                .to_string(),
        );
    }

    if has_hiberfil {
        errors.push(
            "hiberfil.sys exists on the system volume (run 'powercfg /h off' in the master)."
                .to_string(),
        );
    }

    if has_pagefile {
        warnings.push(
            "pagefile.sys exists on the system volume; disabling or minimizing pagefile is recommended for diskless boot."
                .to_string(),
        );
    }

    if !has_agent {
        warnings.push(
            "ictd-agent.exe not found in Program Files\\ICTDiskless; online status and remote power/message controls will be unavailable."
                .to_string(),
        );
    }

    ImageValidationReport {
        errors,
        warnings,
        has_agent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_image_with_agent_passes_with_no_errors_or_warnings() {
        let report = evaluate_image_checks(
            &SystemHiveInfo {
                msiscsi_start: Some(0),
                hiberboot_enabled: Some(0),
            },
            false,
            false,
            true,
        );
        assert!(report.is_valid());
        assert!(report.errors.is_empty());
        assert!(report.warnings.is_empty());
        assert!(report.has_agent);
    }

    #[test]
    fn flags_missing_msiscsi_fast_startup_and_hiberfil_as_errors() {
        let report = evaluate_image_checks(
            &SystemHiveInfo {
                msiscsi_start: Some(3),
                hiberboot_enabled: Some(1),
            },
            true,
            true,
            false,
        );
        assert!(!report.is_valid());
        assert_eq!(report.errors.len(), 3);
        assert_eq!(report.warnings.len(), 2);
        assert!(!report.has_agent);
    }

    #[test]
    #[ignore = "requires elevated Administrator prompt and ICTD_TEST_VHDX pointing to a prepared Windows VHDX"]
    fn validates_vhdx_from_env_elevated() {
        let Ok(path) = std::env::var("ICTD_TEST_VHDX") else {
            return;
        };
        let report = validate_windows_image(Path::new(&path))
            .expect("validate_windows_image should load SYSTEM hive and succeed");
        eprintln!("Validation report for {path}: {report:?}");
        assert!(
            report.is_valid(),
            "expected valid image, got errors: {:?}",
            report.errors
        );
    }
}

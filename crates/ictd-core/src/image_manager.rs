//! Image management, import/validation, version lifecycle, and edit/install sessions (§9.10).

use crate::jobs::{JobManager, JobState};
use crate::sessions::SessionRegistry;
use crate::CoreError;
use ictd_common::{AppPaths, Config, FirmwareKind};
use ictd_db::clients::ClientRow;
use ictd_db::images::{
    ImageRow, ImageSessionRow, ImageVersionRow, NewImageSession, NewImageV1, NewImageVersion,
};
use ictd_db::Database;
use ictd_provision::validate_windows_image;
use ictd_storage::overlay::format::{wbj_path_for, wbm_path_for};
use ictd_storage::{
    create_differencing, create_dynamic, detect_firmware, BlockDevice, OverlayDevice, OverlayMode,
    StorageError, VhdxChain, VhdxDevice, ZeroDevice,
};
use parking_lot::RwLock;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

const ONE_GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ImageWithDetails {
    pub image: ImageRow,
    pub versions: Vec<ImageVersionRow>,
    pub sessions: Vec<ImageSessionRow>,
}

pub struct ImageManager {
    db: Arc<Database>,
    paths: AppPaths,
    config: Arc<RwLock<Config>>,
    jobs: Arc<JobManager>,
    sessions: Arc<SessionRegistry>,
    vhdx_cache: RwLock<HashMap<PathBuf, Arc<VhdxDevice>>>,
}

impl ImageManager {
    #[must_use]
    pub fn new(
        db: Arc<Database>,
        paths: AppPaths,
        config: Arc<RwLock<Config>>,
        jobs: Arc<JobManager>,
        sessions: Arc<SessionRegistry>,
    ) -> Self {
        Self {
            db,
            paths,
            config,
            jobs,
            sessions,
            vhdx_cache: RwLock::new(HashMap::new()),
        }
    }

    pub fn list_images(&self) -> Result<Vec<ImageRow>, CoreError> {
        Ok(self.db.list_images()?)
    }

    pub fn create_empty_image(
        &self,
        slug: &str,
        display_name: &str,
        firmware: FirmwareKind,
    ) -> Result<ImageRow, CoreError> {
        validate_slug(slug)?;
        Ok(self.db.create_empty_image(slug, display_name, firmware)?)
    }

    pub fn list_images_with_details(&self) -> Result<Vec<ImageWithDetails>, CoreError> {
        let images = self.db.list_images()?;
        let mut out = Vec::with_capacity(images.len());
        for image in images {
            let versions = self.db.list_image_versions(image.id)?;
            let sessions = self.db.list_image_sessions(Some(image.id))?;
            out.push(ImageWithDetails {
                image,
                versions,
                sessions,
            });
        }
        Ok(out)
    }

    pub fn resolve_image_for_client(
        &self,
        client: &ClientRow,
    ) -> Result<Option<(ImageRow, Option<ImageVersionRow>)>, CoreError> {
        let img = if let Some(img_id) = client.image_id {
            self.db.get_image(img_id)?
        } else if let Some(gid) = client.group_id {
            if let Some(grp) = self.db.get_group(gid)? {
                if let Some(g_img) = grp.image_id {
                    self.db.get_image(g_img)?
                } else {
                    self.db.get_default_image()?
                }
            } else {
                self.db.get_default_image()?
            }
        } else {
            self.db.get_default_image()?
        };
        let Some(img) = img else {
            return Ok(None);
        };
        let ver = match img.active_version_id {
            Some(vid) => self.db.get_image_version(vid)?,
            None => None,
        };
        Ok(Some((img, ver)))
    }

    pub fn find_open_session_for_client(
        &self,
        client_id: i64,
    ) -> Result<Option<ImageSessionRow>, CoreError> {
        Ok(self.db.find_open_session_for_client(client_id)?)
    }

    /// Opens a VHDX chain once and shares the `Arc<VhdxDevice>` across all callers (ADR-007).
    pub fn open_cached_vhdx(&self, path: &Path) -> Result<Arc<VhdxDevice>, CoreError> {
        let key = path.to_path_buf();
        if let Some(existing) = self.vhdx_cache.read().get(&key).cloned() {
            return Ok(existing);
        }
        let dev = VhdxChain::open(path)?;
        let mut guard = self.vhdx_cache.write();
        let entry = guard.entry(key).or_insert_with(|| dev);
        Ok(Arc::clone(entry))
    }

    pub fn invalidate_cached_vhdx(&self, path: &Path) {
        self.vhdx_cache.write().remove(path);
    }

    /// Starts an asynchronous image import job (§9.10.1).
    pub fn start_import_job(
        self: &Arc<Self>,
        source_path: PathBuf,
        display_name: String,
        slug: String,
        move_file: bool,
        skip_validation: bool,
    ) -> Result<String, CoreError> {
        validate_slug(&slug)?;
        if !source_path.is_file() {
            return Err(CoreError::InvalidInput(format!(
                "source VHDX does not exist: {}",
                source_path.display()
            )));
        }
        if self.db.find_image_by_slug(&slug)?.is_some() {
            return Err(CoreError::Conflict(format!(
                "image slug '{slug}' already exists"
            )));
        }

        let this = Arc::clone(self);
        let job_id = self.jobs.spawn_blocking_job(
            "image.import",
            "Queued image import",
            move |jobs, jid| {
                this.run_import_job(
                    jobs,
                    jid,
                    &source_path,
                    &display_name,
                    &slug,
                    move_file,
                    skip_validation,
                )
                .map_err(|e| e.to_string())
            },
        );
        Ok(job_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_import_job(
        &self,
        jobs: &Arc<JobManager>,
        jid: &str,
        source_path: &Path,
        display_name: &str,
        slug: &str,
        move_file: bool,
        skip_validation: bool,
    ) -> Result<String, CoreError> {
        jobs.update(jid, JobState::Running, 5, "Checking VHDX headers...");
        let dev = match VhdxChain::open(source_path) {
            Ok(d) => d,
            Err(StorageError::PendingLog(_)) => {
                jobs.update(jid, JobState::Running, 10, "Replaying pending VHDX log...");
                ictd_winapi::normalize_vhdx_log(source_path).map_err(|e| {
                    CoreError::InvalidInput(format!("log normalization failed: {e}"))
                })?;
                VhdxChain::open(source_path)?
            }
            Err(e) => return Err(e.into()),
        };

        if dev.has_parent() {
            return Err(CoreError::InvalidInput(
                "cannot import a differencing child VHDX directly; consolidate to a base VHDX first"
                    .into(),
            ));
        }
        if dev.logical_sector_size() != 512 {
            return Err(CoreError::InvalidInput(
                "4Kn images are not supported in MVP (logical sector size must be 512)".into(),
            ));
        }

        let firmware = detect_firmware(dev.as_ref())?;
        let data_write_guid = dev.data_write_guid_str();
        let virtual_size = dev.size();
        drop(dev);

        let image_dir = self.paths.image_dir(slug);
        fs::create_dir_all(&image_dir)?;
        let dest = image_dir.join("v001.vhdx");
        let tmp_dest = image_dir.join("v001.vhdx.tmp");

        if dest.exists() {
            let _ = set_readonly(&dest, false);
            fs::remove_file(&dest)?;
        }

        if move_file {
            jobs.update(jid, JobState::Running, 30, "Moving image into library...");
            if fs::rename(source_path, &dest).is_err() {
                copy_with_progress(source_path, &tmp_dest, jobs, jid, 30, 80)?;
                fs::rename(&tmp_dest, &dest)?;
                let _ = fs::remove_file(source_path);
            }
        } else {
            jobs.update(jid, JobState::Running, 30, "Copying image into library...");
            copy_with_progress(source_path, &tmp_dest, jobs, jid, 30, 80)?;
            fs::rename(&tmp_dest, &dest)?;
        }

        // Mark base image read-only
        set_readonly(&dest, true)?;

        if !skip_validation {
            jobs.update(
                jid,
                JobState::Running,
                85,
                "Validating Windows iSCSI boot readiness...",
            );
            let report = match validate_windows_image(&dest) {
                Ok(report) => report,
                Err(e) => {
                    let _ = set_readonly(&dest, false);
                    let _ = fs::remove_file(&dest);
                    let _ = fs::remove_dir(&image_dir);
                    return Err(e.into());
                }
            };
            if !report.is_valid() {
                let _ = set_readonly(&dest, false);
                let _ = fs::remove_file(&dest);
                let _ = fs::remove_dir(&image_dir);
                return Err(CoreError::InvalidInput(format!(
                    "Image validation failed: {}",
                    report.errors.join("; ")
                )));
            }
            for w in report.warnings {
                warn!(slug, warning = %w, "image validation warning");
            }
        }

        jobs.update(jid, JobState::Running, 95, "Saving image metadata...");
        let (img, ver) = self.db.insert_image_with_v1(&NewImageV1 {
            slug,
            display_name,
            firmware,
            file_path: &dest.to_string_lossy(),
            data_write_guid: &data_write_guid,
            virtual_size: virtual_size as i64,
            logical_sector: 512,
        })?;

        info!(slug = %img.slug, version = ver.version, ?firmware, "imported master image");
        Ok(format!("Imported {} v001 ({firmware})", img.display_name))
    }

    pub fn activate_version(&self, image_id: i64, version_id: i64) -> Result<(), CoreError> {
        self.db.activate_image_version(image_id, version_id)?;
        Ok(())
    }

    pub fn retire_version(&self, image_id: i64, version_id: i64) -> Result<(), CoreError> {
        let ver = self
            .db
            .get_image_version(version_id)?
            .ok_or(CoreError::ImageNotFound(image_id))?;
        self.db.retire_image_version(image_id, version_id)?;
        let path = PathBuf::from(&ver.file_path);
        self.invalidate_cached_vhdx(&path);
        Ok(())
    }

    /// Opens an `install` or `edit` session on an image (§9.10.3–9.10.4).
    pub fn start_session(
        &self,
        image_id: i64,
        kind: &str,
        client_id: i64,
        size_gb: Option<u64>,
    ) -> Result<ImageSessionRow, CoreError> {
        if kind != "install" && kind != "edit" {
            return Err(CoreError::InvalidInput(
                "session kind must be 'install' or 'edit'".into(),
            ));
        }
        let image = self
            .db
            .get_image(image_id)?
            .ok_or(CoreError::ImageNotFound(image_id))?;
        let _client = self
            .db
            .get_client(client_id)?
            .ok_or(CoreError::ClientNotFound(client_id))?;

        if self.sessions.has_live_session_for_client(client_id) {
            return Err(CoreError::ClientInUse(client_id));
        }
        if self.db.find_open_session_for_image(image_id)?.is_some() {
            return Err(CoreError::Conflict(
                "image already has an open install/edit session".into(),
            ));
        }
        if self.db.find_open_session_for_client(client_id)?.is_some() {
            return Err(CoreError::Conflict(
                "client is already assigned to another image session".into(),
            ));
        }

        let session_dir = self.paths.image_dir(&image.slug).join("session");
        fs::create_dir_all(&session_dir)?;

        let (base_version_id, virtual_size, overlay_path) = if kind == "edit" {
            let vid = image.active_version_id.ok_or_else(|| {
                CoreError::InvalidInput(
                    "cannot start edit session on image with no active version".into(),
                )
            })?;
            let ver = self
                .db
                .get_image_version(vid)?
                .ok_or(CoreError::ImageNotFound(image_id))?;
            (
                Some(vid),
                ver.virtual_size as u64,
                session_dir.join("edit.wb"),
            )
        } else {
            let gb = size_gb.unwrap_or(80).clamp(16, 2048);
            (None, gb * ONE_GIB, session_dir.join("install.wb"))
        };

        // Ensure clean overlay file for new session
        OverlayDevice::reset_files(&overlay_path)?;

        let row = self.db.create_image_session(&NewImageSession {
            image_id,
            kind,
            base_version_id,
            client_id,
            overlay_path: &overlay_path.to_string_lossy(),
            virtual_size: virtual_size as i64,
        })?;

        info!(session_id = row.id, %kind, image = %image.slug, client_id, "started image session");
        Ok(row)
    }

    /// Commits an open `install` or `edit` session into a sealed VHDX version (§9.10.3–9.10.4).
    pub fn start_commit_session_job(
        self: &Arc<Self>,
        image_id: i64,
        session_id: i64,
        comment: Option<String>,
        activate: bool,
    ) -> Result<String, CoreError> {
        let session = self
            .db
            .get_image_session(session_id)?
            .ok_or(CoreError::SessionNotFound(session_id))?;
        if session.image_id != image_id {
            return Err(CoreError::SessionNotFound(session_id));
        }
        if session.state != "open" {
            return Err(CoreError::Conflict(format!(
                "session {session_id} is in state '{}', expected 'open'",
                session.state
            )));
        }
        if self.sessions.has_live_session_for_client(session.client_id) {
            return Err(CoreError::ClientInUse(session.client_id));
        }

        self.db
            .update_image_session_state(session_id, "committing")?;
        let this = Arc::clone(self);
        let jid = self.jobs.spawn_blocking_job(
            "session.commit",
            "Committing image session...",
            move |jobs, job_id| {
                let res = this.run_commit_session(
                    jobs,
                    job_id,
                    image_id,
                    &session,
                    comment.as_deref(),
                    activate,
                );
                if res.is_err() {
                    let _ = this.db.update_image_session_state(session.id, "open");
                }
                res.map_err(|e| e.to_string())
            },
        );
        Ok(jid)
    }

    fn run_commit_session(
        &self,
        jobs: &Arc<JobManager>,
        jid: &str,
        image_id: i64,
        session: &ImageSessionRow,
        comment: Option<&str>,
        activate: bool,
    ) -> Result<String, CoreError> {
        let image = self
            .db
            .get_image(image_id)?
            .ok_or(CoreError::ImageNotFound(image_id))?;
        let cfg = self.config.read().clone();
        let cluster_size = cfg.storage.writeback_cluster_size;
        let overlay_path = PathBuf::from(&session.overlay_path);
        let target_iqn = ictd_common::iqn::target_session_iqn(&cfg.iscsi.iqn_prefix, session.id);
        self.sessions.unregister_target(&target_iqn);

        jobs.update(jid, JobState::Running, 10, "Reading modified clusters...");
        let versions = self.db.list_image_versions(image_id)?;
        let next_ver_num = versions.iter().map(|v| v.version).max().unwrap_or(0) + 1;
        let out_path = self
            .paths
            .image_dir(&image.slug)
            .join(format!("v{next_ver_num:03}.vhdx"));

        if session.kind == "edit" {
            let base_vid = session.base_version_id.ok_or_else(|| {
                CoreError::InvalidInput("edit session missing base version".into())
            })?;
            let base_ver = self
                .db
                .get_image_version(base_vid)?
                .ok_or(CoreError::ImageNotFound(image_id))?;
            let base_path = PathBuf::from(&base_ver.file_path);
            let lower = self.open_cached_vhdx(&base_path)?;
            let lower_id = compute_lower_id(&base_path, &lower.data_write_guid());
            let lower_dev: Arc<dyn BlockDevice> = lower;

            let ov = OverlayDevice::open_or_create(
                &overlay_path,
                lower_dev,
                lower_id,
                OverlayMode::Session,
                cluster_size,
            )?;
            let dirty = ov.iter_dirty_clusters()?;
            drop(ov);

            jobs.update(jid, JobState::Running, 45, "Writing differencing VHDX...");
            create_differencing(
                &base_path,
                &out_path,
                dirty.into_iter(),
                session.virtual_size as u64,
                512,
                4096,
            )?;
            set_readonly(&out_path, true)?;

            jobs.update(jid, JobState::Running, 85, "Verifying new VHDX chain...");
            let new_dev = VhdxChain::open(&out_path)?;
            let guid = new_dev.data_write_guid_str();
            let ver_row = self.db.insert_new_version(&NewImageVersion {
                image_id,
                version: next_ver_num,
                file_path: &out_path.to_string_lossy(),
                parent_version_id: Some(base_vid),
                data_write_guid: &guid,
                virtual_size: session.virtual_size,
                logical_sector: 512,
                comment,
            })?;
            if activate {
                self.db.activate_image_version(image_id, ver_row.id)?;
            }
        } else {
            // install mode -> create dynamic base VHDX
            let lower: Arc<dyn BlockDevice> =
                Arc::new(ZeroDevice::new(session.virtual_size as u64, 512, 4096));
            let lower_id = [0u8; 32];
            let ov = OverlayDevice::open_or_create(
                &overlay_path,
                lower,
                lower_id,
                OverlayMode::Session,
                cluster_size,
            )?;
            jobs.update(jid, JobState::Running, 30, "Writing dynamic VHDX...");
            create_dynamic(&out_path, session.virtual_size as u64, 512, 4096, &ov, None)?;
            drop(ov);
            set_readonly(&out_path, true)?;

            jobs.update(jid, JobState::Running, 85, "Verifying new VHDX...");
            let new_dev = VhdxChain::open(&out_path)?;
            let detected_fw = detect_firmware(new_dev.as_ref())?;
            let guid = new_dev.data_write_guid_str();
            self.db.update_image_firmware(image_id, detected_fw)?;
            let ver_row = self.db.insert_new_version(&NewImageVersion {
                image_id,
                version: next_ver_num,
                file_path: &out_path.to_string_lossy(),
                parent_version_id: None,
                data_write_guid: &guid,
                virtual_size: session.virtual_size,
                logical_sector: 512,
                comment,
            })?;
            if activate || image.active_version_id.is_none() {
                self.db.activate_image_version(image_id, ver_row.id)?;
            }
        }

        self.db
            .update_image_session_state(session.id, "committed")?;
        let _ = OverlayDevice::reset_files(&overlay_path);
        let _ = fs::remove_file(wbj_path_for(&overlay_path));
        let _ = fs::remove_file(wbm_path_for(&overlay_path));

        Ok(format!(
            "Committed {} v{next_ver_num:03}",
            image.display_name
        ))
    }

    pub fn discard_session(&self, image_id: i64, session_id: i64) -> Result<(), CoreError> {
        let session = self
            .db
            .get_image_session(session_id)?
            .ok_or(CoreError::SessionNotFound(session_id))?;
        if session.image_id != image_id {
            return Err(CoreError::SessionNotFound(session_id));
        }
        if self.sessions.has_live_session_for_client(session.client_id) {
            return Err(CoreError::ClientInUse(session.client_id));
        }
        let cfg = self.config.read().clone();
        let target_iqn = ictd_common::iqn::target_session_iqn(&cfg.iscsi.iqn_prefix, session.id);
        self.sessions.unregister_target(&target_iqn);
        let _ = OverlayDevice::reset_files(Path::new(&session.overlay_path));
        self.db
            .update_image_session_state(session_id, "discarded")?;
        Ok(())
    }

    /// Opens the read-write `OverlayDevice` for an open `install` or `edit` session.
    pub fn open_session_device(
        &self,
        session: &ImageSessionRow,
    ) -> Result<(Arc<dyn BlockDevice>, bool), CoreError> {
        let cluster_size = self.config.read().storage.writeback_cluster_size;
        let overlay_path = PathBuf::from(&session.overlay_path);

        let (lower, lower_id): (Arc<dyn BlockDevice>, [u8; 32]) = if session.kind == "edit" {
            let vid = session.base_version_id.ok_or_else(|| {
                CoreError::InvalidInput("edit session missing base version".into())
            })?;
            let ver = self
                .db
                .get_image_version(vid)?
                .ok_or(CoreError::ImageNotFound(session.image_id))?;
            let path = PathBuf::from(&ver.file_path);
            let vhdx = self.open_cached_vhdx(&path)?;
            let id = compute_lower_id(&path, &vhdx.data_write_guid());
            (vhdx, id)
        } else {
            (
                Arc::new(ZeroDevice::new(session.virtual_size as u64, 512, 4096)),
                [0u8; 32],
            )
        };

        let ov = OverlayDevice::open_or_create(
            &overlay_path,
            lower,
            lower_id,
            OverlayMode::Session,
            cluster_size,
        )?;
        let is_first_install_boot =
            session.kind == "install" && ov.iter_dirty_clusters()?.is_empty();
        Ok((Arc::new(ov), is_first_install_boot))
    }
}

/// Computes the deterministic `lower_id` SHA-256 of `(layer_path + DataWriteGuid)`.
#[must_use]
pub fn compute_lower_id(path: &Path, data_write_guid: &[u8; 16]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(path.to_string_lossy().as_bytes());
    hasher.update(data_write_guid);
    hasher.finalize().into()
}

fn validate_slug(slug: &str) -> Result<(), CoreError> {
    if slug.is_empty()
        || slug.len() > 64
        || !slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(CoreError::InvalidInput(
            "image slug must be 1–64 chars of [A-Za-z0-9_-]".into(),
        ));
    }
    Ok(())
}

fn set_readonly(path: &Path, readonly: bool) -> Result<(), CoreError> {
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_readonly(readonly);
    fs::set_permissions(path, perms)?;
    Ok(())
}

fn copy_with_progress(
    src: &Path,
    dst: &Path,
    jobs: &Arc<JobManager>,
    jid: &str,
    pct_start: u8,
    pct_end: u8,
) -> Result<(), CoreError> {
    let total = fs::metadata(src)?.len().max(1);
    let mut reader = File::open(src)?;
    let mut writer = File::create(dst)?;
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    let mut copied = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        copied += n as u64;
        let frac = (copied as f64 / total as f64).clamp(0.0, 1.0);
        let pct = pct_start + ((f64::from(pct_end - pct_start)) * frac) as u8;
        jobs.update(jid, JobState::Running, pct, "Copying image into library...");
    }
    writer.sync_all()?;
    Ok(())
}

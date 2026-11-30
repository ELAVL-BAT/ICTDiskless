//! Image, image version, and image session repository (`images`, `image_versions`, `image_sessions`).

use crate::{now_rfc3339, Database, DbError};
use ictd_common::FirmwareKind;
use rusqlite::{params, OptionalExtension};

#[derive(Debug, Clone)]
pub struct ImageRow {
    pub id: i64,
    pub slug: String,
    pub display_name: String,
    pub firmware: FirmwareKind,
    pub active_version_id: Option<i64>,
    pub created_at: String,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImageVersionRow {
    pub id: i64,
    pub image_id: i64,
    pub version: i64,
    pub file_path: String,
    pub parent_version_id: Option<i64>,
    pub data_write_guid: String,
    pub virtual_size: i64,
    pub logical_sector: i64,
    pub state: String,
    pub created_at: String,
    pub comment: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImageSessionRow {
    pub id: i64,
    pub image_id: i64,
    pub kind: String,
    pub base_version_id: Option<i64>,
    pub client_id: i64,
    pub overlay_path: String,
    pub virtual_size: i64,
    pub state: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewImageV1<'a> {
    pub slug: &'a str,
    pub display_name: &'a str,
    pub firmware: FirmwareKind,
    pub file_path: &'a str,
    pub data_write_guid: &'a str,
    pub virtual_size: i64,
    pub logical_sector: i64,
}

#[derive(Debug, Clone)]
pub struct NewImageVersion<'a> {
    pub image_id: i64,
    pub version: i64,
    pub file_path: &'a str,
    pub parent_version_id: Option<i64>,
    pub data_write_guid: &'a str,
    pub virtual_size: i64,
    pub logical_sector: i64,
    pub comment: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct NewImageSession<'a> {
    pub image_id: i64,
    pub kind: &'a str,
    pub base_version_id: Option<i64>,
    pub client_id: i64,
    pub overlay_path: &'a str,
    pub virtual_size: i64,
}

fn row_to_image(r: &rusqlite::Row<'_>) -> Result<ImageRow, rusqlite::Error> {
    let fw_str: String = r.get(3)?;
    let firmware = FirmwareKind::from_platform_str(&fw_str).unwrap_or(FirmwareKind::Uefi);
    Ok(ImageRow {
        id: r.get(0)?,
        slug: r.get(1)?,
        display_name: r.get(2)?,
        firmware,
        active_version_id: r.get(4)?,
        created_at: r.get(5)?,
        notes: r.get(6)?,
    })
}

fn row_to_version(r: &rusqlite::Row<'_>) -> Result<ImageVersionRow, rusqlite::Error> {
    Ok(ImageVersionRow {
        id: r.get(0)?,
        image_id: r.get(1)?,
        version: r.get(2)?,
        file_path: r.get(3)?,
        parent_version_id: r.get(4)?,
        data_write_guid: r.get(5)?,
        virtual_size: r.get(6)?,
        logical_sector: r.get(7)?,
        state: r.get(8)?,
        created_at: r.get(9)?,
        comment: r.get(10)?,
    })
}

fn row_to_session(r: &rusqlite::Row<'_>) -> Result<ImageSessionRow, rusqlite::Error> {
    Ok(ImageSessionRow {
        id: r.get(0)?,
        image_id: r.get(1)?,
        kind: r.get(2)?,
        base_version_id: r.get(3)?,
        client_id: r.get(4)?,
        overlay_path: r.get(5)?,
        virtual_size: r.get(6)?,
        state: r.get(7)?,
        created_at: r.get(8)?,
    })
}

impl Database {
    pub fn list_images(&self) -> Result<Vec<ImageRow>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, slug, display_name, firmware, active_version_id, created_at, notes
                 FROM images ORDER BY id ASC",
            )?;
            let rows = stmt.query_map([], row_to_image)?;
            let mut out = Vec::new();
            for item in rows {
                out.push(item?);
            }
            Ok(out)
        })
    }

    pub fn get_image(&self, id: i64) -> Result<Option<ImageRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, slug, display_name, firmware, active_version_id, created_at, notes
                     FROM images WHERE id = ?1",
                    [id],
                    row_to_image,
                )
                .optional()?)
        })
    }

    pub fn find_image_by_slug(&self, slug: &str) -> Result<Option<ImageRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, slug, display_name, firmware, active_version_id, created_at, notes
                     FROM images WHERE slug = ?1",
                    [slug],
                    row_to_image,
                )
                .optional()?)
        })
    }

    pub fn get_default_image(&self) -> Result<Option<ImageRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, slug, display_name, firmware, active_version_id, created_at, notes
                     FROM images WHERE active_version_id IS NOT NULL ORDER BY id ASC LIMIT 1",
                    [],
                    row_to_image,
                )
                .optional()?)
        })
    }

    pub fn list_image_versions(&self, image_id: i64) -> Result<Vec<ImageVersionRow>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, image_id, version, file_path, parent_version_id, data_write_guid,
                        virtual_size, logical_sector, state, created_at, comment
                 FROM image_versions WHERE image_id = ?1 ORDER BY version ASC",
            )?;
            let rows = stmt.query_map([image_id], row_to_version)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn get_image_version(&self, version_id: i64) -> Result<Option<ImageVersionRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, image_id, version, file_path, parent_version_id, data_write_guid,
                            virtual_size, logical_sector, state, created_at, comment
                     FROM image_versions WHERE id = ?1",
                    [version_id],
                    row_to_version,
                )
                .optional()?)
        })
    }

    pub fn create_empty_image(
        &self,
        slug: &str,
        display_name: &str,
        firmware: FirmwareKind,
    ) -> Result<ImageRow, DbError> {
        let now = now_rfc3339();
        let img_id = self.with_conn(|conn| {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM images WHERE slug = ?1)",
                [slug],
                |r| r.get(0),
            )?;
            if exists {
                return Err(DbError::Conflict(format!("image slug '{slug}' already exists")));
            }
            conn.execute(
                "INSERT INTO images (slug, display_name, firmware, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![slug, display_name, firmware.as_db_str(), now],
            )?;
            Ok(conn.last_insert_rowid())
        })?;
        self.get_image(img_id)?
            .ok_or_else(|| DbError::NotFound(format!("image {img_id}")))
    }

    pub fn insert_image_with_v1(
        &self,
        input: &NewImageV1<'_>,
    ) -> Result<(ImageRow, ImageVersionRow), DbError> {
        let now = now_rfc3339();
        let (img_id, ver_id) = self.with_conn(|conn| {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM images WHERE slug = ?1)",
                [input.slug],
                |r| r.get(0),
            )?;
            if exists {
                return Err(DbError::Conflict(format!(
                    "image slug '{}' already exists",
                    input.slug
                )));
            }
            conn.execute(
                "INSERT INTO images (slug, display_name, firmware, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![input.slug, input.display_name, input.firmware.as_db_str(), now],
            )?;
            let img_id = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO image_versions (
                    image_id, version, file_path, parent_version_id, data_write_guid,
                    virtual_size, logical_sector, state, created_at
                 ) VALUES (?1, 1, ?2, NULL, ?3, ?4, ?5, 'sealed', ?6)",
                params![
                    img_id,
                    input.file_path,
                    input.data_write_guid,
                    input.virtual_size,
                    input.logical_sector,
                    now
                ],
            )?;
            let ver_id = conn.last_insert_rowid();
            conn.execute(
                "UPDATE images SET active_version_id = ?1 WHERE id = ?2",
                params![ver_id, img_id],
            )?;
            Ok((img_id, ver_id))
        })?;
        let img = self
            .get_image(img_id)?
            .ok_or_else(|| DbError::NotFound(format!("image {img_id}")))?;
        let ver = self
            .get_image_version(ver_id)?
            .ok_or_else(|| DbError::NotFound(format!("image_version {ver_id}")))?;
        Ok((img, ver))
    }

    pub fn insert_new_version(
        &self,
        input: &NewImageVersion<'_>,
    ) -> Result<ImageVersionRow, DbError> {
        let now = now_rfc3339();
        let ver_id = self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO image_versions (
                    image_id, version, file_path, parent_version_id, data_write_guid,
                    virtual_size, logical_sector, state, created_at, comment
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'sealed', ?8, ?9)",
                params![
                    input.image_id,
                    input.version,
                    input.file_path,
                    input.parent_version_id,
                    input.data_write_guid,
                    input.virtual_size,
                    input.logical_sector,
                    now,
                    input.comment
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })?;
        self.get_image_version(ver_id)?
            .ok_or_else(|| DbError::NotFound(format!("image_version {ver_id}")))
    }

    pub fn activate_image_version(&self, image_id: i64, version_id: i64) -> Result<(), DbError> {
        self.with_conn(|conn| {
            let valid: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM image_versions WHERE id = ?1 AND image_id = ?2 AND state = 'sealed')",
                params![version_id, image_id],
                |r| r.get(0),
            )?;
            if !valid {
                return Err(DbError::NotFound(format!(
                    "sealed version {version_id} for image {image_id}"
                )));
            }
            conn.execute(
                "UPDATE images SET active_version_id = ?1 WHERE id = ?2",
                params![version_id, image_id],
            )?;
            Ok(())
        })
    }

    pub fn update_image_firmware(
        &self,
        image_id: i64,
        firmware: FirmwareKind,
    ) -> Result<(), DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE images SET firmware = ?1 WHERE id = ?2",
                params![firmware.as_db_str(), image_id],
            )?;
            Ok(())
        })
    }

    pub fn retire_image_version(&self, image_id: i64, version_id: i64) -> Result<(), DbError> {
        self.with_conn(|conn| {
            let is_active: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM images WHERE id = ?1 AND active_version_id = ?2)",
                params![image_id, version_id],
                |r| r.get(0),
            )?;
            if is_active {
                return Err(DbError::Conflict(
                    "cannot retire the currently active image version".into(),
                ));
            }
            let has_client_layer: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM clients WHERE layer_version_id = ?1)",
                [version_id],
                |r| r.get(0),
            )?;
            if has_client_layer {
                return Err(DbError::Conflict(
                    "cannot retire version while a client layer still references it".into(),
                ));
            }
            let has_open_session: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM image_sessions WHERE base_version_id = ?1 AND state IN ('open','committing'))",
                [version_id],
                |r| r.get(0),
            )?;
            if has_open_session {
                return Err(DbError::Conflict(
                    "cannot retire version while an open session uses it".into(),
                ));
            }
            let has_active_child: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM image_versions WHERE parent_version_id = ?1 AND state != 'retired')",
                [version_id],
                |r| r.get(0),
            )?;
            if has_active_child {
                return Err(DbError::Conflict(
                    "cannot retire version while a non-retired child version depends on it".into(),
                ));
            }

            let n = conn.execute(
                "UPDATE image_versions SET state = 'retired' WHERE id = ?1 AND image_id = ?2",
                params![version_id, image_id],
            )?;
            if n == 0 {
                return Err(DbError::NotFound(format!(
                    "version {version_id} for image {image_id}"
                )));
            }
            Ok(())
        })
    }

    pub fn list_image_sessions(
        &self,
        image_id: Option<i64>,
    ) -> Result<Vec<ImageSessionRow>, DbError> {
        self.with_conn(|conn| {
            let mut out = Vec::new();
            if let Some(id) = image_id {
                let mut stmt = conn.prepare(
                    "SELECT id, image_id, kind, base_version_id, client_id, overlay_path,
                            virtual_size, state, created_at
                     FROM image_sessions WHERE image_id = ?1 ORDER BY id DESC",
                )?;
                for row in stmt.query_map([id], row_to_session)? {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, image_id, kind, base_version_id, client_id, overlay_path,
                            virtual_size, state, created_at
                     FROM image_sessions ORDER BY id DESC",
                )?;
                for row in stmt.query_map([], row_to_session)? {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    pub fn get_image_session(&self, session_id: i64) -> Result<Option<ImageSessionRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, image_id, kind, base_version_id, client_id, overlay_path,
                            virtual_size, state, created_at
                     FROM image_sessions WHERE id = ?1",
                    [session_id],
                    row_to_session,
                )
                .optional()?)
        })
    }

    pub fn find_open_session_for_image(
        &self,
        image_id: i64,
    ) -> Result<Option<ImageSessionRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, image_id, kind, base_version_id, client_id, overlay_path,
                            virtual_size, state, created_at
                     FROM image_sessions
                     WHERE image_id = ?1 AND state IN ('open','committing')
                     LIMIT 1",
                    [image_id],
                    row_to_session,
                )
                .optional()?)
        })
    }

    pub fn find_open_session_for_client(
        &self,
        client_id: i64,
    ) -> Result<Option<ImageSessionRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, image_id, kind, base_version_id, client_id, overlay_path,
                            virtual_size, state, created_at
                     FROM image_sessions
                     WHERE client_id = ?1 AND state IN ('open','committing')
                     LIMIT 1",
                    [client_id],
                    row_to_session,
                )
                .optional()?)
        })
    }

    pub fn create_image_session(
        &self,
        input: &NewImageSession<'_>,
    ) -> Result<ImageSessionRow, DbError> {
        let now = now_rfc3339();
        let sid = self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO image_sessions (
                    image_id, kind, base_version_id, client_id, overlay_path,
                    virtual_size, state, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', ?7)",
                params![
                    input.image_id,
                    input.kind,
                    input.base_version_id,
                    input.client_id,
                    input.overlay_path,
                    input.virtual_size,
                    now
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })?;
        self.get_image_session(sid)?
            .ok_or_else(|| DbError::NotFound(format!("image_session {sid}")))
    }

    pub fn update_image_session_state(&self, session_id: i64, state: &str) -> Result<(), DbError> {
        self.with_conn(|conn| {
            let n = conn.execute(
                "UPDATE image_sessions SET state = ?1 WHERE id = ?2",
                params![state, session_id],
            )?;
            if n == 0 {
                return Err(DbError::NotFound(format!("image_session {session_id}")));
            }
            Ok(())
        })
    }
}

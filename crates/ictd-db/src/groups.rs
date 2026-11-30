//! Client groups repository (`groups` table).

use crate::{Database, DbError};
use ictd_common::ClientMode;
use rusqlite::{params, OptionalExtension};

#[derive(Debug, Clone)]
pub struct GroupRow {
    pub id: i64,
    pub name: String,
    pub image_id: Option<i64>,
    pub default_mode: ClientMode,
}

impl Database {
    pub fn list_groups(&self) -> Result<Vec<GroupRow>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, image_id, default_mode FROM groups ORDER BY name ASC")?;
            let rows = stmt.query_map([], |r| {
                let mode_str: String = r.get(3)?;
                Ok(GroupRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    image_id: r.get(2)?,
                    default_mode: ClientMode::from_db_str(&mode_str).unwrap_or(ClientMode::Restore),
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn get_group(&self, id: i64) -> Result<Option<GroupRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, name, image_id, default_mode FROM groups WHERE id = ?1",
                    [id],
                    |r| {
                        let mode_str: String = r.get(3)?;
                        Ok(GroupRow {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            image_id: r.get(2)?,
                            default_mode: ClientMode::from_db_str(&mode_str)
                                .unwrap_or(ClientMode::Restore),
                        })
                    },
                )
                .optional()?)
        })
    }

    pub fn insert_group(
        &self,
        name: &str,
        image_id: Option<i64>,
        default_mode: ClientMode,
    ) -> Result<GroupRow, DbError> {
        let id = self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO groups (name, image_id, default_mode) VALUES (?1, ?2, ?3)",
                params![name, image_id, default_mode.as_db_str()],
            )?;
            Ok(conn.last_insert_rowid())
        })?;
        self.get_group(id)?
            .ok_or_else(|| DbError::NotFound(format!("group {id}")))
    }

    pub fn update_group(
        &self,
        id: i64,
        name: Option<&str>,
        image_id: Option<Option<i64>>,
        default_mode: Option<ClientMode>,
    ) -> Result<GroupRow, DbError> {
        let current = self
            .get_group(id)?
            .ok_or_else(|| DbError::NotFound(format!("group {id}")))?;
        let next_name = name.unwrap_or(&current.name).to_string();
        let next_image = image_id.unwrap_or(current.image_id);
        let next_mode = default_mode.unwrap_or(current.default_mode);
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE groups SET name = ?1, image_id = ?2, default_mode = ?3 WHERE id = ?4",
                params![next_name, next_image, next_mode.as_db_str(), id],
            )?;
            Ok(())
        })?;
        self.get_group(id)?
            .ok_or_else(|| DbError::NotFound(format!("group {id}")))
    }

    pub fn delete_group(&self, id: i64) -> Result<(), DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE clients SET group_id = NULL WHERE group_id = ?1",
                [id],
            )?;
            let n = conn.execute("DELETE FROM groups WHERE id = ?1", [id])?;
            if n == 0 {
                return Err(DbError::NotFound(format!("group {id}")));
            }
            Ok(())
        })
    }
}

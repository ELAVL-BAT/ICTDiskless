//! Client repository (`clients` table).

use crate::{now_rfc3339, Database, DbError};
use ictd_common::{ClientMode, ClientName, FirmwareKind, Mac};
use rusqlite::{params, OptionalExtension, Row};
use std::net::Ipv4Addr;

#[derive(Debug, Clone)]
pub struct ClientRow {
    pub id: i64,
    pub mac: Mac,
    pub name: String,
    pub group_id: Option<i64>,
    pub image_id: Option<i64>,
    pub mode: ClientMode,
    pub enabled: bool,
    pub fixed_ip: Option<Ipv4Addr>,
    pub firmware: Option<FirmwareKind>,
    pub smbios_uuid: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub layer_version_id: Option<i64>,
    pub layer_path: Option<String>,
    pub layer_name: Option<String>,
    pub agent_token: String,
    pub created_at: String,
    pub last_boot_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub last_ip: Option<Ipv4Addr>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewClient {
    pub mac: Mac,
    pub name: ClientName,
    pub group_id: Option<i64>,
    pub image_id: Option<i64>,
    pub mode: ClientMode,
    pub enabled: bool,
    pub fixed_ip: Option<Ipv4Addr>,
    pub firmware: Option<FirmwareKind>,
    pub smbios_uuid: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub agent_token: String,
    pub last_ip: Option<Ipv4Addr>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ClientUpdate {
    pub name: Option<ClientName>,
    pub mode: Option<ClientMode>,
    pub image_id: Option<Option<i64>>,
    pub group_id: Option<Option<i64>>,
    pub enabled: Option<bool>,
    pub fixed_ip: Option<Option<Ipv4Addr>>,
    pub notes: Option<Option<String>>,
}

const SELECT_COLS: &str = "id, mac, name, group_id, image_id, mode, enabled, fixed_ip, firmware,
    smbios_uuid, manufacturer, product, serial, layer_version_id, layer_path, layer_name,
    agent_token, created_at, last_boot_at, last_seen_at, last_ip, notes";

fn row_to_client(row: &Row<'_>) -> Result<ClientRow, rusqlite::Error> {
    let mac_str: String = row.get(1)?;
    let mac = Mac::parse(&mac_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let mode_str: String = row.get(5)?;
    let mode = ClientMode::from_db_str(&mode_str).unwrap_or(ClientMode::Restore);
    let enabled_int: i64 = row.get(6)?;
    let fixed_ip_str: Option<String> = row.get(7)?;
    let fixed_ip = fixed_ip_str.and_then(|s| s.parse::<Ipv4Addr>().ok());
    let firmware_str: Option<String> = row.get(8)?;
    let firmware = firmware_str.and_then(|s| FirmwareKind::from_platform_str(&s));
    let last_ip_str: Option<String> = row.get(20)?;
    let last_ip = last_ip_str.and_then(|s| s.parse::<Ipv4Addr>().ok());

    Ok(ClientRow {
        id: row.get(0)?,
        mac,
        name: row.get(2)?,
        group_id: row.get(3)?,
        image_id: row.get(4)?,
        mode,
        enabled: enabled_int != 0,
        fixed_ip,
        firmware,
        smbios_uuid: row.get(9)?,
        manufacturer: row.get(10)?,
        product: row.get(11)?,
        serial: row.get(12)?,
        layer_version_id: row.get(13)?,
        layer_path: row.get(14)?,
        layer_name: row.get(15)?,
        agent_token: row.get(16)?,
        created_at: row.get(17)?,
        last_boot_at: row.get(18)?,
        last_seen_at: row.get(19)?,
        last_ip,
        notes: row.get(21)?,
    })
}

#[derive(Debug, Clone, Default)]
pub struct BootMetadataPatch<'a> {
    pub ip: Option<Ipv4Addr>,
    pub firmware: Option<FirmwareKind>,
    pub smbios_uuid: Option<&'a str>,
    pub manufacturer: Option<&'a str>,
    pub product: Option<&'a str>,
    pub serial: Option<&'a str>,
    pub mark_boot: bool,
}

impl Database {
    pub fn list_clients(&self) -> Result<Vec<ClientRow>, DbError> {
        self.with_conn(|conn| {
            let sql = format!("SELECT {SELECT_COLS} FROM clients ORDER BY name ASC");
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map([], row_to_client)?;
            let mut out = Vec::new();
            for item in rows {
                out.push(item?);
            }
            Ok(out)
        })
    }

    pub fn get_client(&self, id: i64) -> Result<Option<ClientRow>, DbError> {
        self.with_conn(|conn| {
            let sql = format!("SELECT {SELECT_COLS} FROM clients WHERE id = ?1");
            Ok(conn.query_row(&sql, [id], row_to_client).optional()?)
        })
    }

    pub fn find_client_by_mac(&self, mac: Mac) -> Result<Option<ClientRow>, DbError> {
        self.with_conn(|conn| {
            let sql = format!("SELECT {SELECT_COLS} FROM clients WHERE mac = ?1");
            Ok(conn
                .query_row(&sql, [mac.to_string()], row_to_client)
                .optional()?)
        })
    }

    pub fn find_client_by_name(&self, name: &str) -> Result<Option<ClientRow>, DbError> {
        self.with_conn(|conn| {
            let sql = format!("SELECT {SELECT_COLS} FROM clients WHERE name = ?1 COLLATE NOCASE");
            Ok(conn.query_row(&sql, [name], row_to_client).optional()?)
        })
    }

    pub fn insert_client(&self, input: &NewClient) -> Result<ClientRow, DbError> {
        let now = now_rfc3339();
        let id = self.with_conn(|conn| {
            if conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM clients WHERE mac = ?1)",
                    [input.mac.to_string()],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(DbError::MacTaken {
                    mac: input.mac.to_string(),
                });
            }
            if conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM clients WHERE name = ?1 COLLATE NOCASE)",
                    [input.name.as_str()],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(DbError::NameTaken {
                    name: input.name.to_string(),
                });
            }

            conn.execute(
                "INSERT INTO clients (
                    mac, name, group_id, image_id, mode, enabled, fixed_ip, firmware,
                    smbios_uuid, manufacturer, product, serial, agent_token, created_at,
                    last_seen_at, last_ip, notes
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                params![
                    input.mac.to_string(),
                    input.name.as_str(),
                    input.group_id,
                    input.image_id,
                    input.mode.as_db_str(),
                    i64::from(input.enabled),
                    input.fixed_ip.map(|ip| ip.to_string()),
                    input.firmware.map(|f| f.as_db_str()),
                    input.smbios_uuid.as_deref(),
                    input.manufacturer.as_deref(),
                    input.product.as_deref(),
                    input.serial.as_deref(),
                    input.agent_token,
                    now,
                    now,
                    input.last_ip.map(|ip| ip.to_string()),
                    input.notes.as_deref(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })?;

        self.get_client(id)?
            .ok_or_else(|| DbError::NotFound(format!("client {id}")))
    }

    pub fn update_client(&self, id: i64, patch: &ClientUpdate) -> Result<ClientRow, DbError> {
        let current = self
            .get_client(id)?
            .ok_or_else(|| DbError::NotFound(format!("client {id}")))?;

        let new_name = patch
            .name
            .as_ref()
            .map_or_else(|| current.name.clone(), |n| n.as_str().to_string());
        let new_mode = patch.mode.unwrap_or(current.mode);
        let new_image_id = patch.image_id.unwrap_or(current.image_id);
        let new_group_id = patch.group_id.unwrap_or(current.group_id);
        let new_enabled = patch.enabled.unwrap_or(current.enabled);
        let new_fixed_ip = patch.fixed_ip.unwrap_or(current.fixed_ip);
        let new_notes = patch
            .notes
            .as_ref()
            .map_or_else(|| current.notes.clone(), Clone::clone);

        self.with_conn(|conn| {
            if let Some(ref target_name) = patch.name {
                let conflict: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM clients WHERE name = ?1 COLLATE NOCASE AND id != ?2)",
                    params![target_name.as_str(), id],
                    |r| r.get(0),
                )?;
                if conflict {
                    return Err(DbError::NameTaken {
                        name: target_name.to_string(),
                    });
                }
            }
            conn.execute(
                "UPDATE clients SET
                    name = ?1, mode = ?2, image_id = ?3, group_id = ?4,
                    enabled = ?5, fixed_ip = ?6, notes = ?7
                 WHERE id = ?8",
                params![
                    new_name,
                    new_mode.as_db_str(),
                    new_image_id,
                    new_group_id,
                    i64::from(new_enabled),
                    new_fixed_ip.map(|ip| ip.to_string()),
                    new_notes,
                    id,
                ],
            )?;
            Ok(())
        })?;

        self.get_client(id)?
            .ok_or_else(|| DbError::NotFound(format!("client {id}")))
    }

    pub fn touch_client_boot_metadata(
        &self,
        id: i64,
        patch: &BootMetadataPatch<'_>,
    ) -> Result<(), DbError> {
        let now = now_rfc3339();
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE clients SET
                    last_ip = COALESCE(?1, last_ip),
                    firmware = COALESCE(?2, firmware),
                    smbios_uuid = COALESCE(?3, smbios_uuid),
                    manufacturer = COALESCE(?4, manufacturer),
                    product = COALESCE(?5, product),
                    serial = COALESCE(?6, serial),
                    last_seen_at = ?7,
                    last_boot_at = CASE WHEN ?8 THEN ?7 ELSE last_boot_at END
                 WHERE id = ?9",
                params![
                    patch.ip.map(|v| v.to_string()),
                    patch.firmware.map(|f| f.as_db_str()),
                    patch.smbios_uuid,
                    patch.manufacturer,
                    patch.product,
                    patch.serial,
                    now,
                    patch.mark_boot,
                    id,
                ],
            )?;
            Ok(())
        })
    }

    pub fn update_client_layer(
        &self,
        id: i64,
        layer_version_id: Option<i64>,
        layer_path: Option<&str>,
        layer_name: Option<&str>,
    ) -> Result<(), DbError> {
        self.with_conn(|conn| {
            let n = conn.execute(
                "UPDATE clients SET layer_version_id = ?1, layer_path = ?2, layer_name = ?3 WHERE id = ?4",
                params![layer_version_id, layer_path, layer_name, id],
            )?;
            if n == 0 {
                return Err(DbError::NotFound(format!("client {id}")));
            }
            Ok(())
        })
    }

    pub fn delete_client(&self, id: i64) -> Result<(), DbError> {
        self.with_conn(|conn| {
            let affected = conn.execute("DELETE FROM clients WHERE id = ?1", [id])?;
            if affected == 0 {
                return Err(DbError::NotFound(format!("client {id}")));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_new_client(mac: &str, name: &str) -> NewClient {
        NewClient {
            mac: Mac::parse(mac).unwrap(),
            name: ClientName::parse(name).unwrap(),
            group_id: None,
            image_id: None,
            mode: ClientMode::Restore,
            enabled: true,
            fixed_ip: None,
            firmware: Some(FirmwareKind::Uefi),
            smbios_uuid: None,
            manufacturer: None,
            product: None,
            serial: None,
            agent_token: "0123456789abcdef".into(),
            last_ip: Some(Ipv4Addr::new(172, 30, 1, 50)),
            notes: None,
        }
    }

    #[test]
    fn crud_and_case_insensitive_name_uniqueness() {
        let db = Database::open_in_memory().unwrap();
        let c1 = db
            .insert_client(&sample_new_client("52:54:00:11:22:33", "lab1-pc01"))
            .unwrap();
        assert_eq!(c1.name, "LAB1-PC01");
        assert_eq!(c1.mac.to_string(), "52-54-00-11-22-33");

        let dup_name = db.insert_client(&sample_new_client("52:54:00:11:22:44", "LAB1-pc01"));
        assert!(matches!(dup_name, Err(DbError::NameTaken { .. })));

        let dup_mac = db.insert_client(&sample_new_client("52-54-00-11-22-33", "LAB1-PC02"));
        assert!(matches!(dup_mac, Err(DbError::MacTaken { .. })));

        let updated = db
            .update_client(
                c1.id,
                &ClientUpdate {
                    name: Some(ClientName::parse("LAB1-PC99").unwrap()),
                    mode: Some(ClientMode::Persistent),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.name, "LAB1-PC99");
        assert_eq!(updated.mode, ClientMode::Persistent);

        assert!(db.find_client_by_name("lab1-pc99").unwrap().is_some());
        db.delete_client(c1.id).unwrap();
        assert!(db.list_clients().unwrap().is_empty());
    }
}

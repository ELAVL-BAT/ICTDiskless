//! DHCP lease persistence (`dhcp_leases` table).

use crate::{Database, DbError};
use ictd_common::Mac;
use rusqlite::{params, OptionalExtension};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DhcpLeaseRow {
    pub mac: Mac,
    pub ip: Ipv4Addr,
    pub expires_at: String,
}

impl Database {
    pub fn list_leases(&self) -> Result<Vec<DhcpLeaseRow>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT mac, ip, expires_at FROM dhcp_leases")?;
            let rows = stmt.query_map([], |r| {
                let mac_str: String = r.get(0)?;
                let ip_str: String = r.get(1)?;
                let mac = Mac::parse(&mac_str).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?;
                let ip = ip_str.parse::<Ipv4Addr>().map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        1,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?;
                Ok(DhcpLeaseRow {
                    mac,
                    ip,
                    expires_at: r.get(2)?,
                })
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn get_lease_by_mac(&self, mac: Mac) -> Result<Option<DhcpLeaseRow>, DbError> {
        self.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT mac, ip, expires_at FROM dhcp_leases WHERE mac = ?1",
                    [mac.to_string()],
                    |r| {
                        let ip_str: String = r.get(1)?;
                        let ip = ip_str.parse::<Ipv4Addr>().map_err(|e| {
                            rusqlite::Error::FromSqlConversionFailure(
                                1,
                                rusqlite::types::Type::Text,
                                Box::new(e),
                            )
                        })?;
                        Ok(DhcpLeaseRow {
                            mac,
                            ip,
                            expires_at: r.get(2)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    pub fn upsert_lease(&self, mac: Mac, ip: Ipv4Addr, expires_at: &str) -> Result<(), DbError> {
        self.with_conn(|conn| {
            // Remove any stale owner of `ip` first so UNIQUE(ip) never blocks reassignment.
            conn.execute(
                "DELETE FROM dhcp_leases WHERE ip = ?1 AND mac != ?2",
                params![ip.to_string(), mac.to_string()],
            )?;
            conn.execute(
                "INSERT INTO dhcp_leases (mac, ip, expires_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(mac) DO UPDATE SET ip = excluded.ip, expires_at = excluded.expires_at",
                params![mac.to_string(), ip.to_string(), expires_at],
            )?;
            Ok(())
        })
    }

    pub fn delete_lease_by_mac(&self, mac: Mac) -> Result<(), DbError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM dhcp_leases WHERE mac = ?1", [mac.to_string()])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_and_reassign_leases() {
        let db = Database::open_in_memory().unwrap();
        let m1 = Mac::parse("52-54-00-00-00-01").unwrap();
        let m2 = Mac::parse("52-54-00-00-00-02").unwrap();
        let ip = Ipv4Addr::new(172, 30, 1, 100);

        db.upsert_lease(m1, ip, "2099-01-01T00:00:00Z").unwrap();
        assert_eq!(db.get_lease_by_mac(m1).unwrap().unwrap().ip, ip);

        db.upsert_lease(m2, ip, "2099-01-01T00:00:00Z").unwrap();
        assert!(db.get_lease_by_mac(m1).unwrap().is_none());
        assert_eq!(db.get_lease_by_mac(m2).unwrap().unwrap().ip, ip);
    }
}

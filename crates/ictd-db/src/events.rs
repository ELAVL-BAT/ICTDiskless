//! Persisted event log repository (`events` table).

use crate::{now_rfc3339, Database, DbError};
use ictd_common::EventLevel;
use rusqlite::params;

#[derive(Debug, Clone)]
pub struct EventRow {
    pub id: i64,
    pub ts: String,
    pub level: String,
    pub client_id: Option<i64>,
    pub kind: String,
    pub message: String,
}

impl Database {
    pub fn insert_event(
        &self,
        level: EventLevel,
        client_id: Option<i64>,
        kind: &str,
        message: &str,
    ) -> Result<i64, DbError> {
        let now = now_rfc3339();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO events (ts, level, client_id, kind, message) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![now, level.as_str(), client_id, kind, message],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    pub fn list_events(
        &self,
        after_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<EventRow>, DbError> {
        let cap = limit.clamp(1, 500) as i64;
        self.with_conn(|conn| {
            let mut out = Vec::new();
            if let Some(after) = after_id {
                let mut stmt = conn.prepare(
                    "SELECT id, ts, level, client_id, kind, message
                     FROM events WHERE id > ?1 ORDER BY id ASC LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![after, cap], |r| {
                    Ok(EventRow {
                        id: r.get(0)?,
                        ts: r.get(1)?,
                        level: r.get(2)?,
                        client_id: r.get(3)?,
                        kind: r.get(4)?,
                        message: r.get(5)?,
                    })
                })?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, ts, level, client_id, kind, message
                     FROM events ORDER BY id DESC LIMIT ?1",
                )?;
                let rows = stmt.query_map([cap], |r| {
                    Ok(EventRow {
                        id: r.get(0)?,
                        ts: r.get(1)?,
                        level: r.get(2)?,
                        client_id: r.get(3)?,
                        kind: r.get(4)?,
                        message: r.get(5)?,
                    })
                })?;
                for row in rows {
                    out.push(row?);
                }
                out.reverse();
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_and_pages_events() {
        let db = Database::open_in_memory().unwrap();
        let id1 = db
            .insert_event(EventLevel::Info, None, "server.start", "started")
            .unwrap();
        let id2 = db
            .insert_event(EventLevel::Warn, None, "dhcp.warn", "test warn")
            .unwrap();
        let all = db.list_events(None, 50).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, id1);
        let after = db.list_events(Some(id1), 50).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, id2);
    }
}

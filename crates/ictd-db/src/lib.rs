//! SQLite persistence and repositories (§8).

#![forbid(unsafe_code)]

pub mod clients;
pub mod events;
pub mod groups;
pub mod images;
pub mod leases;

use chrono::Utc;
use parking_lot::Mutex;
use rusqlite::Connection;
use std::fs;
use std::path::Path;
use thiserror::Error;

const MIGRATION_0001: &str = include_str!("migrations/0001_init.sql");

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("database IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("client name '{name}' is already taken")]
    NameTaken { name: String },

    #[error("MAC address '{mac}' is already registered")]
    MacTaken { mac: String },

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("record not found: {0}")]
    NotFound(String),

    #[error("invalid data in database: {0}")]
    CorruptData(String),
}

/// Thread-safe handle to the SQLite database.
pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    /// Opens (or creates) the SQLite database at `path` and applies migrations.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init_conn(conn)
    }

    /// Opens an in-memory SQLite database (for unit/integration tests).
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> Result<Self, DbError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        apply_migrations(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub(crate) fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let guard = self.conn.lock();
        f(&guard)
    }
}

fn apply_migrations(conn: &Connection) -> Result<(), DbError> {
    let has_version_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_version')",
        [],
        |row| row.get(0),
    )?;
    if !has_version_table {
        conn.execute_batch(MIGRATION_0001)?;
    }
    Ok(())
}

/// Current UTC timestamp formatted as RFC 3339.
#[must_use]
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

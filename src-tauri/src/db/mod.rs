mod aggregator;
mod billing;
mod dashboard;
mod floor;
mod kot;
mod menu;
mod payments;
mod printing;
mod profile;
mod schema;
mod settings;
mod staff;
mod stations;

pub use aggregator::*;
pub use billing::*;
pub use dashboard::*;
pub use floor::*;
pub use kot::*;
pub use menu::*;
pub use payments::*;
pub use printing::*;
pub use profile::*;
pub use settings::*;
pub use staff::*;
pub use stations::*;

use crate::gst::{GstError, GstPriceMode, GstRegistration};
use crate::time;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::fmt;
use std::path::Path;

pub const SCHEMA_VERSION: i64 = schema::MIGRATIONS.len() as i64;

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    Gst(GstError),
    Invalid(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DbError::Sqlite(err) => write!(f, "database error: {err}"),
            DbError::Gst(err) => write!(f, "{err}"),
            DbError::Invalid(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(err: rusqlite::Error) -> Self {
        DbError::Sqlite(err)
    }
}

impl From<GstError> for DbError {
    fn from(err: GstError) -> Self {
        DbError::Gst(err)
    }
}

pub type Result<T> = std::result::Result<T, DbError>;

fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(DbError::Invalid(msg.into()))
}

fn require_timestamp(value: &str) -> Result<()> {
    if time::is_valid_timestamp(value) {
        Ok(())
    } else {
        invalid(format!(
            "timestamp {value:?} is not Asia/Kolkata civil time in YYYY-MM-DDTHH:MM:SS form"
        ))
    }
}

fn require_name(value: &str, what: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        invalid(format!("{what} cannot be empty"))
    } else {
        Ok(trimmed.to_string())
    }
}

pub fn open(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    configure(&conn)?;
    Ok(conn)
}

pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure(&conn)?;
    Ok(conn)
}

fn configure(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "busy_timeout", 5_000)?;
    // In-memory databases report "memory" and ignore WAL; that's fine.
    let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    Ok(())
}

pub fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

pub fn sqlite_version(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("SELECT sqlite_version()", [], |row| row.get(0))?)
}

/// Brings the database to `SCHEMA_VERSION`. Safe to call on every start.
pub fn migrate(conn: &mut Connection, now: &str) -> Result<()> {
    migrate_to(conn, SCHEMA_VERSION, now)
}

/// Applies migrations up to `target`, each in its own transaction.
pub fn migrate_to(conn: &mut Connection, target: i64, now: &str) -> Result<()> {
    require_timestamp(now)?;
    if !(1..=SCHEMA_VERSION).contains(&target) {
        return invalid(format!("unknown schema version {target}"));
    }
    let current = schema_version(conn)?;
    if current > SCHEMA_VERSION {
        return invalid(format!(
            "database schema version {current} is newer than this app supports ({SCHEMA_VERSION})"
        ));
    }

    for &(version, sql) in schema::MIGRATIONS {
        if version <= current || version > target {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        if version == 1 {
            tx.execute(
                "INSERT INTO shop_settings (id, gst_price_mode, updated_at) VALUES (1, NULL, ?1)",
                params![now],
            )?;
        }
        let sqlite = sqlite_version(&tx)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at, sqlite_version) VALUES (?1, ?2, ?3)",
            params![version, now, sqlite],
        )?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct DbStatus {
    pub path: Option<String>,
    pub schema_version: Option<i64>,
    pub sqlite_version: Option<String>,
    pub gst_registration_type: Option<GstRegistration>,
    pub gst_price_mode: Option<GstPriceMode>,
    pub gst_rate_bps: Option<i64>,
    pub error: Option<String>,
}

pub fn status(conn: &Connection, path: Option<&Path>) -> Result<DbStatus> {
    let settings = load_gst_settings(conn)?;
    Ok(DbStatus {
        path: path.map(|p| p.display().to_string()),
        schema_version: Some(schema_version(conn)?),
        sqlite_version: Some(sqlite_version(conn)?),
        gst_registration_type: Some(settings.gst_registration_type),
        gst_price_mode: settings.gst_price_mode,
        gst_rate_bps: Some(settings.gst_rate_bps),
        error: None,
    })
}

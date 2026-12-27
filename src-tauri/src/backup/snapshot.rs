//! Consistent SQLite copies of the live database, and summaries of them.

use super::{invalid, BackupError, Result};
use crate::db::{self, SCHEMA_VERSION};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use std::fs;
use std::path::Path;

#[derive(Clone, Copy)]
enum Merge {
    Upsert(&'static str),
    InsertMissing,
}

/// Settings, profile, menu, tables and payment methods, in an order that
/// satisfies foreign keys. Everything else is order data.
const MASTER_TABLES: &[(&str, Merge)] = &[
    ("shop_settings", Merge::Upsert("id")),
    ("shop_profiles", Merge::InsertMissing),
    ("payment_methods", Merge::Upsert("code")),
    ("dining_tables", Merge::Upsert("id")),
    ("kitchen_stations", Merge::Upsert("id")),
    ("menu_categories", Merge::Upsert("id")),
    ("menu_items", Merge::Upsert("id")),
    ("aggregator_channels", Merge::Upsert("code")),
    ("menu_item_map", Merge::Upsert("id")),
    ("aggregator_connections", Merge::Upsert("channel")),
    ("staff", Merge::Upsert("id")),
];

pub fn table_exists(conn: &Connection, schema: &str, table: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        &format!("SELECT count(*) FROM \"{schema}\".sqlite_master WHERE type = 'table' AND name = ?1"),
        params![table],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn columns(conn: &Connection, schema: &str, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1, ?2)")?;
    let names = stmt
        .query_map(params![table, schema], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(names)
}

/// Copies master rows from one attached schema into another, inserting new
/// rows and updating existing ones. Columns present in only one side keep
/// their defaults, so an older file can be merged into a newer schema.
pub fn copy_master_tables(conn: &Connection, from: &str, to: &str) -> Result<()> {
    for &(table, merge) in MASTER_TABLES {
        if !table_exists(conn, from, table)? || !table_exists(conn, to, table)? {
            continue;
        }
        let target = columns(conn, to, table)?;
        let shared: Vec<String> = columns(conn, from, table)?
            .into_iter()
            .filter(|c| target.contains(c))
            .collect();
        let list = shared.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
        let conflict = match merge {
            Merge::InsertMissing => "ON CONFLICT DO NOTHING".to_string(),
            Merge::Upsert(key) => {
                let updates = shared
                    .iter()
                    .filter(|c| c.as_str() != key)
                    .map(|c| format!("\"{c}\" = excluded.\"{c}\""))
                    .collect::<Vec<_>>();
                if updates.is_empty() {
                    "ON CONFLICT DO NOTHING".to_string()
                } else {
                    format!("ON CONFLICT (\"{key}\") DO UPDATE SET {}", updates.join(", "))
                }
            }
        };
        conn.execute(
            &format!(
                "INSERT INTO \"{to}\".{table} ({list}) SELECT {list} FROM \"{from}\".{table} WHERE true {conflict}"
            ),
            [],
        )?;
    }
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

/// The whole database, copied in one transaction.
pub fn full_snapshot(conn: &Connection, dest: &Path) -> Result<()> {
    remove_if_exists(dest)?;
    conn.execute("VACUUM INTO ?1", params![dest.display().to_string()])?;
    finish_copy(dest)
}

/// A valid database of the current schema holding only master data.
pub fn settings_snapshot(conn: &Connection, dest: &Path, now: &str) -> Result<()> {
    remove_if_exists(dest)?;
    {
        let mut snap = Connection::open(dest)?;
        snap.pragma_update(None, "foreign_keys", true)?;
        db::migrate(&mut snap, now)?;
    }
    conn.execute("ATTACH DATABASE ?1 AS snap", params![dest.display().to_string()])?;
    let copied = conn
        .execute_batch("BEGIN")
        .map_err(BackupError::from)
        .and_then(|_| copy_master_tables(conn, "main", "snap"))
        .and_then(|_| Ok(conn.execute_batch("COMMIT")?));
    if copied.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    conn.execute_batch("DETACH DATABASE snap")?;
    copied?;
    finish_copy(dest)
}

/// Rollback-journal mode (so the copy is one self-contained file), then checks.
fn finish_copy(path: &Path) -> Result<()> {
    {
        let conn = Connection::open(path)?;
        let _: String = conn.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
    }
    verify_database(path).map(drop)
}

/// Refuses files that are damaged, not a POS database, or from a newer app.
pub fn verify_database(path: &Path) -> Result<i64> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| BackupError::NotABackup("the backup does not contain a database".into()))?;
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|_| BackupError::NotABackup("the backup does not contain a database".into()))?;
    if check != "ok" {
        return Err(BackupError::NotABackup(format!("the database in the backup is damaged ({check})")));
    }
    if !table_exists(&conn, "main", "shop_settings")? || !table_exists(&conn, "main", "bills")? {
        return Err(BackupError::NotABackup("the backup is not a Restaurent POS database".into()));
    }
    let version = db::schema_version(&conn)?;
    if version > SCHEMA_VERSION {
        return invalid(format!(
            "this backup is from a newer version of the app (data version {version}); update the app first"
        ));
    }
    if version < 1 {
        return Err(BackupError::NotABackup("the backup is not a Restaurent POS database".into()));
    }
    Ok(version)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DataSummary {
    pub schema_version: i64,
    pub restaurant_name: String,
    pub bill_count: i64,
    pub first_bill_at: Option<String>,
    pub last_bill_number: Option<String>,
    pub last_bill_at: Option<String>,
    pub open_orders: i64,
    pub menu_items: i64,
    pub tables: i64,
}

pub fn summarize(conn: &Connection, schema: &str) -> Result<DataSummary> {
    let count = |table: &str, filter: &str| -> Result<i64> {
        Ok(conn.query_row(&format!("SELECT count(*) FROM \"{schema}\".{table} {filter}"), [], |row| {
            row.get(0)
        })?)
    };
    let schema_version: i64 =
        conn.query_row(&format!("PRAGMA \"{schema}\".user_version"), [], |row| row.get(0))?;
    let last: Option<(String, String)> = conn
        .query_row(
            &format!(
                "SELECT bill_number, finalized_at FROM \"{schema}\".bills ORDER BY finalized_at DESC, id DESC LIMIT 1"
            ),
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let first_bill_at: Option<String> = conn.query_row(
        &format!("SELECT min(finalized_at) FROM \"{schema}\".bills"),
        [],
        |row| row.get(0),
    )?;
    let restaurant_name = if table_exists(conn, schema, "shop_profiles")? {
        conn.query_row(
            &format!(
                "SELECT CASE WHEN trim(trade_name) <> '' THEN trade_name ELSE legal_name END
                 FROM \"{schema}\".shop_profiles ORDER BY id DESC LIMIT 1"
            ),
            [],
            |row| row.get(0),
        )
        .optional()?
    } else {
        None
    };
    let restaurant_name = match restaurant_name {
        Some(name) => name,
        None => conn
            .query_row(&format!("SELECT shop_name FROM \"{schema}\".shop_settings WHERE id = 1"), [], |row| {
                row.get(0)
            })
            .optional()?
            .unwrap_or_default(),
    };
    let (last_bill_number, last_bill_at) = last.unzip();
    Ok(DataSummary {
        schema_version,
        restaurant_name,
        bill_count: count("bills", "")?,
        first_bill_at,
        last_bill_number,
        last_bill_at,
        open_orders: count("order_sessions", "WHERE status = 'open'")?,
        menu_items: count("menu_items", "")?,
        tables: count("dining_tables", "")?,
    })
}

pub fn inspect(path: &Path) -> Result<DataSummary> {
    verify_database(path)?;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    summarize(&conn, "main")
}

/// Nothing entered yet: no profile, menu, tables or orders.
pub fn is_fresh_install(conn: &Connection) -> Result<bool> {
    let any = |table: &str| -> Result<bool> {
        Ok(conn.query_row(&format!("SELECT EXISTS (SELECT 1 FROM {table})"), [], |row| row.get(0))?)
    };
    for table in ["bills", "order_sessions", "menu_items", "menu_categories", "dining_tables", "shop_profiles"] {
        if any(table)? {
            return Ok(false);
        }
    }
    Ok(true)
}

//! Full restore: everything in the live database is replaced by the backup.
//!
//! Preparing decrypts and checks the files and shows what will change; the
//! restore itself then needs the typed confirmation, an acknowledgement if
//! bills would be lost, and a short wait. A copy of the current database is
//! always kept first.

use super::crypto::open_file;
use super::snapshot::{copy_master_tables, summarize, verify_database, DataSummary};
use super::{invalid, BackupError, BackupKind, FileHeader, Result};
use crate::db;
use rusqlite::{params, Connection, MAIN_DB};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LOST_BILLS_SHOWN: usize = 20;
pub const NO_BILLS_CONFIRMATION: &str = "RESTORE";

#[derive(Debug, Clone, Serialize)]
pub struct RestorePreview {
    pub token: String,
    pub file: String,
    pub kind: BackupKind,
    pub created_at: String,
    pub backup: DataSummary,
    pub settings_file: Option<String>,
    pub settings_created_at: Option<String>,
    pub settings_applied: bool,
    pub current: DataSummary,
    pub lost_bill_count: usize,
    pub lost_bills: Vec<String>,
    pub confirm_text: String,
    pub wait_seconds: u64,
    pub notes: Vec<String>,
}

#[derive(Debug)]
pub struct PreparedRestore {
    pub preview: RestorePreview,
    prepared_at: Instant,
    main_db: PathBuf,
    settings_db: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreOutcome {
    pub safety_copy: String,
    pub settings_applied: bool,
    pub notes: Vec<String>,
}

fn decrypt_to(path: &Path, secret: &str, out: &Path) -> Result<FileHeader> {
    let bytes = fs::read(path)
        .map_err(|e| BackupError::Invalid(format!("cannot read {}: {e}", path.display())))?;
    let (header, plaintext) = open_file(&bytes, secret)?;
    fs::write(out, plaintext)?;
    verify_database(out)?;
    Ok(header)
}

fn lost_bills(conn: &Connection, backup_db: &Path) -> Result<Vec<String>> {
    conn.execute("ATTACH DATABASE ?1 AS bk", params![backup_db.display().to_string()])?;
    let lost = (|| -> Result<Vec<String>> {
        let mut stmt = conn.prepare(
            "SELECT bill_number FROM main.bills
             WHERE bill_number NOT IN (SELECT bill_number FROM bk.bills)
             ORDER BY finalized_at, id",
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    })();
    conn.execute_batch("DETACH DATABASE bk")?;
    lost
}

/// `file` may be an orders backup (optionally with the settings file from the
/// same folder layered on top when it is newer) or a settings backup alone.
pub fn prepare_restore(
    conn: &Connection,
    file: &Path,
    settings_file: Option<&Path>,
    secret: &str,
    work_dir: &Path,
    wait: Duration,
    token: String,
) -> Result<PreparedRestore> {
    if secret.trim().is_empty() {
        return invalid("enter the backup password or recovery key");
    }
    fs::create_dir_all(work_dir)?;
    let main_db = work_dir.join("restore-main.sqlite3");
    let header = decrypt_to(file, secret, &main_db)?;
    let backup = {
        let snap = Connection::open(&main_db)?;
        summarize(&snap, "main")?
    };

    let mut notes = Vec::new();
    let mut settings_db = None;
    let mut settings_created_at = None;
    let mut settings_name = None;
    if let (BackupKind::Orders, Some(path)) = (header.kind, settings_file) {
        let out = work_dir.join("restore-settings.sqlite3");
        match decrypt_to(path, secret, &out) {
            Ok(h) if h.kind != BackupKind::Settings => {
                notes.push(format!("{} is not a settings backup; ignored", path.display()));
            }
            Ok(h) => {
                settings_name = Some(path.display().to_string());
                if h.created_at > header.created_at {
                    settings_db = Some(out);
                } else {
                    notes.push("the settings file is older than the orders file, so the settings inside the orders file are used".into());
                }
                settings_created_at = Some(h.created_at);
            }
            Err(err) => notes.push(format!("settings file not used: {err}")),
        }
    }

    let current = summarize(conn, "main")?;
    let lost = lost_bills(conn, &main_db)?;
    let confirm_text = backup
        .last_bill_number
        .clone()
        .unwrap_or_else(|| NO_BILLS_CONFIRMATION.to_string());

    Ok(PreparedRestore {
        preview: RestorePreview {
            token,
            file: file.display().to_string(),
            kind: header.kind,
            created_at: header.created_at,
            backup,
            settings_file: settings_name,
            settings_created_at,
            settings_applied: settings_db.is_some(),
            current,
            lost_bill_count: lost.len(),
            lost_bills: lost.into_iter().take(LOST_BILLS_SHOWN).collect(),
            confirm_text,
            wait_seconds: wait.as_secs(),
            notes,
        },
        prepared_at: Instant::now(),
        main_db,
        settings_db,
    })
}

impl PreparedRestore {
    pub fn discard(self) {
        let _ = fs::remove_file(&self.main_db);
        if let Some(path) = &self.settings_db {
            let _ = fs::remove_file(path);
        }
    }

    pub fn check_confirmation(&self, typed: &str, accept_lost_bills: bool) -> Result<()> {
        if typed.trim() != self.preview.confirm_text {
            return invalid(format!(
                "type {} exactly to confirm the restore",
                self.preview.confirm_text
            ));
        }
        if self.preview.lost_bill_count > 0 && !accept_lost_bills {
            return invalid("tick the box to confirm that bills not in the backup will be lost");
        }
        let waited = self.prepared_at.elapsed();
        let wait = Duration::from_secs(self.preview.wait_seconds);
        if waited < wait {
            return invalid(format!(
                "please wait {} more seconds",
                (wait - waited).as_secs().max(1)
            ));
        }
        Ok(())
    }
}

/// Marks tables occupied exactly when they have an open order.
pub fn sync_table_status(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "UPDATE dining_tables SET status = 'occupied'
         WHERE status <> 'occupied'
           AND id IN (SELECT table_id FROM order_sessions WHERE status = 'open' AND table_id IS NOT NULL);
         UPDATE dining_tables SET status = 'free'
         WHERE status = 'occupied'
           AND id NOT IN (SELECT table_id FROM order_sessions WHERE status = 'open' AND table_id IS NOT NULL);",
    )?;
    Ok(())
}

fn foreign_key_problems(conn: &Connection) -> Result<usize> {
    let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = stmt.query([])?;
    let mut count = 0;
    while rows.next()?.is_some() {
        count += 1;
    }
    Ok(count)
}

fn apply_settings(conn: &Connection, settings_db: &Path, now: &str) -> Result<()> {
    {
        let mut snap = Connection::open(settings_db)?;
        db::migrate(&mut snap, now)?;
    }
    conn.execute("ATTACH DATABASE ?1 AS snap", params![settings_db.display().to_string()])?;
    let applied = (|| -> Result<()> {
        conn.execute_batch("BEGIN")?;
        copy_master_tables(conn, "snap", "main")?;
        sync_table_status(conn)?;
        if foreign_key_problems(conn)? > 0 {
            return invalid("the settings file does not match the orders file");
        }
        conn.execute_batch("COMMIT")?;
        Ok(())
    })();
    if applied.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    conn.execute_batch("DETACH DATABASE snap")?;
    applied
}

/// Copies the live database aside, then replaces it with the backup.
pub fn execute_restore(
    conn: &mut Connection,
    prepared: PreparedRestore,
    safety_dir: &Path,
    now: &str,
) -> Result<RestoreOutcome> {
    if !prepared.main_db.exists() {
        return invalid("the prepared backup is gone; start the restore again");
    }
    fs::create_dir_all(safety_dir)?;
    let safety = safety_dir.join(format!("before-restore-{}.sqlite3", now.replace(':', "")));
    conn.execute("VACUUM INTO ?1", params![safety.display().to_string()])?;

    conn.restore(MAIN_DB, &prepared.main_db, None::<fn(rusqlite::backup::Progress)>)?;
    db::migrate(conn, now)?;

    let mut notes = prepared.preview.notes.clone();
    let mut settings_applied = false;
    if let Some(settings_db) = &prepared.settings_db {
        match apply_settings(conn, settings_db, now) {
            Ok(()) => settings_applied = true,
            Err(err) => notes.push(format!("newer settings could not be applied ({err}); settings from the orders file were kept")),
        }
    }
    sync_table_status(conn)?;
    let problems = foreign_key_problems(conn)?;
    if problems > 0 {
        notes.push(format!("{problems} records refer to missing data"));
    }
    prepared.discard();
    Ok(RestoreOutcome {
        safety_copy: safety.display().to_string(),
        settings_applied,
        notes,
    })
}

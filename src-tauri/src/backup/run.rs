//! Writing backup files to every destination, and deciding when they're due.

use super::config::{BackupConfig, Destination, DestinationResult};
use super::crypto::{open_file_with_key, BackupKey};
use super::{BackupError, BackupKind, Result, FILE_EXTENSION};
use crate::time::TIMESTAMP_FORMAT;
use chrono::NaiveDateTime;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

pub const FILE_PREFIX: &str = "RestaurentPOS";
const RETRY_AFTER_MINUTES: i64 = 30;

/// `RestaurentPOS-settings.rpbak` or `RestaurentPOS-orders-2026-12.rpbak`.
pub fn backup_file_name(kind: BackupKind, now: &str) -> String {
    match kind {
        BackupKind::Settings => format!("{FILE_PREFIX}-settings.{FILE_EXTENSION}"),
        BackupKind::Orders => format!("{FILE_PREFIX}-orders-{}.{FILE_EXTENSION}", &now[..7]),
    }
}

pub fn previous_file_name(name: &str) -> String {
    let stem = name.strip_suffix(&format!(".{FILE_EXTENSION}")).unwrap_or(name);
    format!("{stem}.prev.{FILE_EXTENSION}")
}

/// Writes `bytes` as `name` into every enabled destination. A destination
/// that isn't there (pendrive unplugged, cloud folder removed) is reported and
/// skipped; the others still get the file.
pub fn write_to_destinations(
    destinations: &[Destination],
    name: &str,
    bytes: &[u8],
    key: &BackupKey,
) -> Vec<DestinationResult> {
    destinations
        .iter()
        .filter(|d| d.enabled)
        .map(|dest| {
            let outcome = write_one(Path::new(&dest.path), name, bytes, key);
            DestinationResult {
                destination_id: dest.id.clone(),
                label: dest.label.clone(),
                ok: outcome.is_ok(),
                message: match outcome {
                    Ok(()) => format!("saved to {}", Path::new(&dest.path).join(name).display()),
                    Err(err) => err.to_string(),
                },
            }
        })
        .collect()
}

/// Creates the folder only when its parent exists, so a missing drive is
/// reported instead of silently written somewhere else.
pub fn prepare_folder(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    match dir.parent() {
        Some(parent) if parent.is_dir() => Ok(fs::create_dir(dir)?),
        _ => Err(BackupError::Invalid(format!(
            "{} is not available (unplugged drive or removed folder?)",
            dir.display()
        ))),
    }
}

fn write_one(dir: &Path, name: &str, bytes: &[u8], key: &BackupKey) -> Result<()> {
    prepare_folder(dir)?;
    let final_path = dir.join(name);
    let tmp_path = dir.join(format!("{name}.tmp"));
    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    let written = fs::read(&tmp_path)?;
    if written != bytes || open_file_with_key(&written, key).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(BackupError::Invalid("the written file did not read back correctly".into()));
    }
    if final_path.exists() {
        fs::rename(&final_path, dir.join(previous_file_name(name)))?;
    }
    fs::rename(&tmp_path, &final_path)?;
    Ok(())
}

fn parse(ts: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(ts, TIMESTAMP_FORMAT).ok()
}

fn minutes_between(earlier: &str, later: &str) -> Option<i64> {
    Some((parse(later)? - parse(earlier)?).num_minutes())
}

fn retry_allowed(last_attempt: Option<&str>, now: &str) -> bool {
    last_attempt
        .and_then(|at| minutes_between(at, now))
        .is_none_or(|m| m >= RETRY_AFTER_MINUTES)
}

/// Automatic backups due at `now`.
pub fn due_backups(config: &BackupConfig, now: &str) -> Vec<BackupKind> {
    let mut due = Vec::new();
    if !config.options.automatic || !config.is_set_up() {
        return due;
    }
    let today = &now[..10];
    let done_today = config.last_orders_ok.as_deref().is_some_and(|at| at.get(..10) == Some(today));
    if config.options.daily && !done_today && retry_allowed(config.last_orders_attempt.as_deref(), now) {
        due.push(BackupKind::Orders);
    }
    if let Some(changed) = config.settings_changed_at.as_deref() {
        let pending = config.last_settings_ok.as_deref().is_none_or(|ok| ok < changed);
        let settled = minutes_between(changed, now).is_some_and(|m| m >= config.options.settings_delay_minutes);
        let attempt_is_old = config
            .last_settings_attempt
            .as_deref()
            .is_none_or(|at| at < changed || retry_allowed(Some(at), now));
        if pending && settled && attempt_is_old {
            due.push(BackupKind::Settings);
        }
    }
    due
}

/// Settings changed since the last good settings backup.
pub fn settings_pending(config: &BackupConfig) -> bool {
    match config.settings_changed_at.as_deref() {
        Some(changed) => config.last_settings_ok.as_deref().is_none_or(|ok| ok < changed),
        None => false,
    }
}

pub fn is_overdue(config: &BackupConfig, now: &str) -> bool {
    match config.last_orders_ok.as_deref().and_then(|at| minutes_between(at, now)) {
        Some(minutes) => minutes >= config.options.overdue_after_days * 24 * 60,
        None => true,
    }
}

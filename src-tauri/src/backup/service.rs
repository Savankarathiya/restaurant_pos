//! Backup setup, runs and restores for one installation.

use super::config::{
    config_path, guess_destination_kind, random_id, BackupConfig, BackupOptions, BackupRun,
    Destination, DestinationKind, RunStatus,
};
use super::crypto::{generate_recovery_key, open_slots, read_header, seal_file, BackupKey, KeySlot, NewFile, SlotKind};
use super::restore::{execute_restore, prepare_restore, PreparedRestore, RestoreOutcome, RestorePreview};
use super::run::{backup_file_name, due_backups, is_overdue, prepare_folder, settings_pending, write_to_destinations, FILE_PREFIX};
use super::secret::SecretStore;
use super::snapshot::{full_snapshot, inspect, settings_snapshot};
use super::{invalid, BackupError, BackupKind, Result, FILE_EXTENSION};
use rusqlite::Connection;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MIN_PASSWORD_LEN: usize = 8;
pub const RESTORE_WAIT: Duration = Duration::from_secs(10);
const RECENT_RUNS: usize = 20;
const WORK_DIR: &str = "tmp";
const RESTORE_DIR: &str = "restore-tmp";
const SAFETY_DIR: &str = "restore-safety";

#[derive(Debug, Clone, Serialize)]
pub struct DestinationStatus {
    #[serde(flatten)]
    pub destination: Destination,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupStatus {
    pub set_up: bool,
    pub unlocked: bool,
    pub options: BackupOptions,
    pub destinations: Vec<DestinationStatus>,
    pub last_orders_ok: Option<String>,
    pub last_settings_ok: Option<String>,
    pub settings_pending: bool,
    pub overdue: bool,
    pub last_run: Option<BackupRun>,
    pub recent: Vec<BackupRun>,
    /// Short text for the header badge; `None` when all is well.
    pub warning: Option<String>,
    /// Whether this build of the app carries a vendor backup key.
    pub vendor_recovery_available: bool,
    pub vendor_recovery_enabled: bool,
}

pub struct BackupService {
    data_dir: PathBuf,
    config: BackupConfig,
    secrets: Box<dyn SecretStore>,
    pending: Option<PreparedRestore>,
    adopt: Option<(Vec<KeySlot>, BackupKey)>,
    restore_wait: Duration,
    vendor_key: Option<[u8; 32]>,
}

impl BackupService {
    pub fn open(data_dir: &Path, secrets: Box<dyn SecretStore>) -> Result<Self> {
        let config = BackupConfig::load_or_default(&config_path(data_dir), data_dir)?;
        // Unencrypted working copies must not outlive the run that made them.
        for dir in [WORK_DIR, RESTORE_DIR] {
            let _ = fs::remove_dir_all(data_dir.join(dir));
        }
        Ok(BackupService {
            data_dir: data_dir.to_path_buf(),
            config,
            secrets,
            pending: None,
            adopt: None,
            restore_wait: RESTORE_WAIT,
            vendor_key: crate::license::vendor_keys().backup_key(),
        })
    }

    pub fn set_vendor_key(&mut self, key: Option<[u8; 32]>) {
        self.vendor_key = key;
    }

    /// Tests shorten the pause before a restore runs.
    pub fn set_restore_wait(&mut self, wait: Duration) {
        self.restore_wait = wait;
    }

    pub fn config(&self) -> &BackupConfig {
        &self.config
    }

    fn save(&self) -> Result<()> {
        self.config.save(&config_path(&self.data_dir))
    }

    fn key(&self) -> Result<BackupKey> {
        let key_id = self.config.key_id.as_deref().filter(|_| self.config.is_set_up());
        let key_id = key_id.ok_or(BackupError::NotSetUp)?;
        self.secrets.get(key_id).ok_or(BackupError::Locked)
    }

    pub fn status(&self, now: &str) -> BackupStatus {
        let set_up = self.config.is_set_up();
        let unlocked = self.key().is_ok();
        let destinations: Vec<DestinationStatus> = self
            .config
            .destinations
            .iter()
            .map(|d| DestinationStatus {
                destination: d.clone(),
                available: Path::new(&d.path).is_dir()
                    || Path::new(&d.path).parent().is_some_and(Path::is_dir),
            })
            .collect();
        let last_run = self.config.history.last().cloned();
        let overdue = is_overdue(&self.config, now);
        let warning = if !set_up {
            Some("Backup not set up".to_string())
        } else if !unlocked {
            Some("Backup locked".to_string())
        } else if !destinations.iter().any(|d| d.destination.enabled) {
            Some("No backup location".to_string())
        } else if last_run.as_ref().is_some_and(|r| r.status == RunStatus::Failed) {
            Some("Backup failed".to_string())
        } else if overdue {
            Some("Backup overdue".to_string())
        } else if destinations.iter().any(|d| d.destination.enabled && !d.available) {
            Some("Backup drive missing".to_string())
        } else {
            None
        };
        BackupStatus {
            set_up,
            unlocked,
            options: self.config.options.clone(),
            destinations,
            last_orders_ok: self.config.last_orders_ok.clone(),
            last_settings_ok: self.config.last_settings_ok.clone(),
            settings_pending: settings_pending(&self.config),
            overdue,
            last_run,
            recent: self.config.history.iter().rev().take(RECENT_RUNS).cloned().collect(),
            warning,
            vendor_recovery_available: self.vendor_key.is_some(),
            vendor_recovery_enabled: self.config.slots.iter().any(|s| s.kind == SlotKind::Vendor),
        }
    }

    fn store_key(&mut self, key: &BackupKey) -> Result<()> {
        let key_id = match &self.config.key_id {
            Some(id) => id.clone(),
            None => {
                let id = format!("backup-{}", random_id());
                self.config.key_id = Some(id.clone());
                id
            }
        };
        self.secrets.set(&key_id, key)
    }

    /// First-time setup. Returns the recovery key, which is shown only once.
    pub fn set_up(&mut self, password: &str) -> Result<String> {
        if self.config.is_set_up() {
            return invalid("backups are already set up; use Change password instead");
        }
        check_password(password)?;
        let key = BackupKey::generate();
        let recovery = generate_recovery_key();
        self.config.slots = vec![
            KeySlot::seal(SlotKind::Password, password, &key)?,
            KeySlot::seal(SlotKind::Recovery, &recovery, &key)?,
        ];
        self.config.key_id = None;
        self.store_key(&key)?;
        self.save()?;
        Ok(recovery)
    }

    fn open_key(&self, secret: &str) -> Result<BackupKey> {
        if !self.config.is_set_up() {
            return Err(BackupError::NotSetUp);
        }
        open_slots(&self.config.slots, secret).ok_or(BackupError::WrongSecret)
    }

    /// Lets this computer run automatic backups again (e.g. after Windows
    /// lost the saved key).
    pub fn unlock(&mut self, secret: &str) -> Result<()> {
        let key = self.open_key(secret)?;
        self.store_key(&key)?;
        self.save()
    }

    fn replace_slot(&mut self, slot: KeySlot) {
        self.config.slots.retain(|s| s.kind != slot.kind);
        self.config.slots.push(slot);
    }

    /// New files use the new password; files already written keep the old one.
    pub fn change_password(&mut self, current: &str, new_password: &str) -> Result<()> {
        check_password(new_password)?;
        let key = self.open_key(current)?;
        self.replace_slot(KeySlot::seal(SlotKind::Password, new_password, &key)?);
        self.store_key(&key)?;
        self.save()
    }

    pub fn new_recovery_key(&mut self, current: &str) -> Result<String> {
        let key = self.open_key(current)?;
        let recovery = generate_recovery_key();
        self.replace_slot(KeySlot::seal(SlotKind::Recovery, &recovery, &key)?);
        self.save()?;
        Ok(recovery)
    }

    /// Checks the backup password or recovery key without changing anything.
    pub fn verify_secret(&self, secret: &str) -> Result<()> {
        self.open_key(secret).map(drop)
    }

    /// Turns vendor recovery on or off for backups written from now on.
    pub fn set_vendor_recovery(&mut self, current: &str, enabled: bool) -> Result<()> {
        let key = self.open_key(current)?;
        if enabled {
            let vendor = self.vendor_key.ok_or_else(|| {
                BackupError::Invalid("this version of the app does not offer vendor recovery".into())
            })?;
            self.replace_slot(KeySlot::seal_for_vendor(&vendor, &key)?);
        } else {
            self.config.slots.retain(|s| s.kind != SlotKind::Vendor);
        }
        self.save()
    }

    pub fn add_destination(&mut self, path: &str, label: &str, kind: Option<DestinationKind>) -> Result<Destination> {
        let path = path.trim();
        if !Path::new(path).is_absolute() {
            return invalid("choose a full folder path, e.g. E:\\Backups");
        }
        if self.config.destinations.iter().any(|d| same_path(&d.path, path)) {
            return invalid("that folder is already a backup location");
        }
        let kind = kind.unwrap_or_else(|| guess_destination_kind(path));
        let label = match label.trim() {
            "" => default_label(kind).to_string(),
            text => text.to_string(),
        };
        let dest = Destination {
            id: random_id(),
            label,
            path: path.to_string(),
            kind,
            enabled: true,
        };
        self.config.destinations.push(dest.clone());
        self.save()?;
        Ok(dest)
    }

    pub fn update_destination(&mut self, id: &str, label: &str, kind: DestinationKind, enabled: bool) -> Result<()> {
        let dest = self.config.destination_mut(id)?;
        let label = label.trim();
        let kept_default = label == default_label(dest.kind) && kind != dest.kind;
        dest.label = if label.is_empty() || kept_default {
            default_label(kind).to_string()
        } else {
            label.to_string()
        };
        dest.kind = kind;
        dest.enabled = enabled;
        self.save()
    }

    pub fn remove_destination(&mut self, id: &str) -> Result<()> {
        self.config.destination_mut(id)?;
        self.config.destinations.retain(|d| d.id != id);
        self.save()
    }

    /// Writes and deletes a small file to prove the folder works.
    pub fn test_destination(&self, id: &str) -> Result<String> {
        let dest = self
            .config
            .destinations
            .iter()
            .find(|d| d.id == id)
            .ok_or_else(|| BackupError::Invalid("that backup location no longer exists".into()))?;
        let dir = Path::new(&dest.path);
        prepare_folder(dir)?;
        let probe = dir.join(".restaurent-pos-test");
        fs::write(&probe, b"ok")?;
        fs::remove_file(&probe)?;
        Ok(format!("{} is working", dest.path))
    }

    pub fn save_options(&mut self, options: BackupOptions) -> Result<()> {
        options.validate()?;
        self.config.options = options;
        self.save()
    }

    pub fn mark_settings_changed(&mut self, now: &str) {
        self.config.settings_changed_at = Some(now.to_string());
        let _ = self.save();
    }

    pub fn due(&self, now: &str) -> Vec<BackupKind> {
        due_backups(&self.config, now)
    }

    /// Takes a snapshot and writes it to every enabled destination. Failures
    /// are recorded in the history as well as returned.
    pub fn run(&mut self, conn: &Connection, kind: BackupKind, trigger: &str, now: &str) -> Result<BackupRun> {
        let outcome = self.try_run(conn, kind, trigger, now);
        let run = match &outcome {
            Ok(run) => run.clone(),
            Err(err) => BackupRun {
                at: now.to_string(),
                kind,
                trigger: trigger.to_string(),
                status: RunStatus::Failed,
                file_name: backup_file_name(kind, now),
                size_bytes: 0,
                bill_count: 0,
                message: err.to_string(),
                destinations: Vec::new(),
            },
        };
        self.config.record(run);
        self.save()?;
        outcome
    }

    fn try_run(&self, conn: &Connection, kind: BackupKind, trigger: &str, now: &str) -> Result<BackupRun> {
        let key = self.key()?;
        if !self.config.destinations.iter().any(|d| d.enabled) {
            return invalid("add a backup location first");
        }
        let work = self.data_dir.join(WORK_DIR);
        fs::create_dir_all(&work)?;
        let snapshot = work.join(format!("backup-{}.sqlite3", kind.label()));
        match kind {
            BackupKind::Orders => full_snapshot(conn, &snapshot)?,
            BackupKind::Settings => settings_snapshot(conn, &snapshot, now)?,
        }
        let summary = inspect(&snapshot)?;
        let plaintext = fs::read(&snapshot)?;
        let _ = fs::remove_file(&snapshot);
        let sealed = seal_file(
            NewFile {
                kind,
                created_at: now,
                schema_version: summary.schema_version,
                slots: &self.config.slots,
            },
            &key,
            &plaintext,
        )?;
        let file_name = backup_file_name(kind, now);
        let destinations = write_to_destinations(&self.config.destinations, &file_name, &sealed, &key);
        let saved = destinations.iter().filter(|d| d.ok).count();
        let status = match saved {
            0 => RunStatus::Failed,
            n if n == destinations.len() => RunStatus::Ok,
            _ => RunStatus::Partial,
        };
        let message = match status {
            RunStatus::Ok => format!("saved to {saved} location(s)"),
            RunStatus::Partial => format!("saved to {saved} of {} locations", destinations.len()),
            RunStatus::Failed => "could not save to any location".to_string(),
        };
        Ok(BackupRun {
            at: now.to_string(),
            kind,
            trigger: trigger.to_string(),
            status,
            file_name,
            size_bytes: sealed.len() as u64,
            bill_count: if kind == BackupKind::Orders { summary.bill_count } else { 0 },
            message,
            destinations,
        })
    }

    pub fn prepare_restore(&mut self, conn: &Connection, file: &Path, secret: &str) -> Result<RestorePreview> {
        self.cancel_restore();
        let settings_file = companion_settings_file(file);
        let prepared = prepare_restore(
            conn,
            file,
            settings_file.as_deref(),
            secret,
            &self.data_dir.join(RESTORE_DIR),
            self.restore_wait,
            random_id(),
        )?;
        let header = read_header(&fs::read(file)?)?;
        let rescued = !header.slots.iter().any(|s| s.kind == SlotKind::Password)
            && header.slots.iter().any(|s| s.kind == SlotKind::Vendor);
        if !self.config.is_set_up() || rescued {
            self.adopt = open_slots(&header.slots, secret).map(|key| (header.slots, key));
        }
        let preview = prepared.preview.clone();
        self.pending = Some(prepared);
        Ok(preview)
    }

    pub fn cancel_restore(&mut self) {
        if let Some(prepared) = self.pending.take() {
            prepared.discard();
        }
        self.adopt = None;
    }

    pub fn execute_restore(
        &mut self,
        conn: &mut Connection,
        token: &str,
        typed: &str,
        accept_lost_bills: bool,
        now: &str,
    ) -> Result<RestoreOutcome> {
        let prepared = match self.pending.take() {
            Some(p) if p.preview.token == token => p,
            other => {
                self.pending = other;
                return invalid("this restore was cancelled or replaced; start again");
            }
        };
        if let Err(err) = prepared.check_confirmation(typed, accept_lost_bills) {
            self.pending = Some(prepared);
            return Err(err);
        }
        let outcome = execute_restore(conn, prepared, &self.data_dir.join(SAFETY_DIR), now)?;
        // A reinstalled computer carries on with the same password and recovery key.
        if let Some((slots, key)) = self.adopt.take() {
            if !self.config.is_set_up() {
                self.config.slots = slots;
                self.config.key_id = None;
                self.store_key(&key)?;
                self.save()?;
            } else {
                // A vendor-rescued backup brings a new recovery key for this install.
                match self.key() {
                    Ok(current) if current == key => {
                        for slot in slots.into_iter().filter(|s| s.kind == SlotKind::Recovery) {
                            self.replace_slot(slot);
                        }
                        self.save()?;
                    }
                    Err(BackupError::Locked) => {
                        self.config.slots = slots;
                        self.store_key(&key)?;
                        self.save()?;
                    }
                    _ => {}
                }
            }
        }
        Ok(outcome)
    }
}

fn check_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return invalid(format!("the backup password needs at least {MIN_PASSWORD_LEN} characters"));
    }
    Ok(())
}

fn default_label(kind: DestinationKind) -> &'static str {
    match kind {
        DestinationKind::ThisComputer => "This computer",
        DestinationKind::Removable => "Pendrive",
        DestinationKind::Synced => "Cloud folder",
    }
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |p: &str| p.trim_end_matches(['\\', '/']).to_lowercase();
    norm(a) == norm(b)
}

/// The settings file written alongside an orders file.
fn companion_settings_file(file: &Path) -> Option<PathBuf> {
    let name = file.file_name()?.to_str()?;
    if !name.starts_with(&format!("{FILE_PREFIX}-orders-")) {
        return None;
    }
    let sibling = file.with_file_name(format!("{FILE_PREFIX}-settings.{FILE_EXTENSION}"));
    sibling.is_file().then_some(sibling)
}

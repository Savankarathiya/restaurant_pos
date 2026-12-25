//! Backup setup for this computer, kept in `backup.json` beside the database
//! rather than inside it: destinations and history belong to the machine and
//! must not be overwritten by a restore.

use super::crypto::KeySlot;
use super::{invalid, BackupKind, Result};
use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::OsRng;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const CONFIG_FILE_NAME: &str = "backup.json";
pub const MAX_HISTORY: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DestinationKind {
    ThisComputer,
    Removable,
    Synced,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Destination {
    pub id: String,
    pub label: String,
    pub path: String,
    pub kind: DestinationKind,
    pub enabled: bool,
}

/// A best guess from the folder path; the owner can change it.
pub fn guess_destination_kind(path: &str) -> DestinationKind {
    let lower = path.to_lowercase();
    let synced = ["onedrive", "google drive", "googledrive", "my drive", "dropbox", "icloud"];
    if synced.iter().any(|marker| lower.contains(marker)) {
        DestinationKind::Synced
    } else if is_removable_drive(path) {
        DestinationKind::Removable
    } else {
        DestinationKind::ThisComputer
    }
}

#[cfg(windows)]
fn is_removable_drive(path: &str) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    const DRIVE_REMOVABLE: u32 = 2;
    let mut chars = path.chars();
    let (Some(letter), Some(':')) = (chars.next(), chars.next()) else {
        return false;
    };
    let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain([0]).collect();
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOVABLE }
}

#[cfg(not(windows))]
fn is_removable_drive(_path: &str) -> bool {
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupOptions {
    pub automatic: bool,
    pub on_close: bool,
    pub daily: bool,
    pub settings_delay_minutes: i64,
    pub overdue_after_days: i64,
}

impl Default for BackupOptions {
    fn default() -> Self {
        BackupOptions {
            automatic: true,
            on_close: true,
            daily: true,
            settings_delay_minutes: 2,
            overdue_after_days: 2,
        }
    }
}

impl BackupOptions {
    pub fn validate(&self) -> Result<()> {
        if !(1..=60).contains(&self.settings_delay_minutes) {
            return invalid("settings backup delay must be 1 to 60 minutes");
        }
        if !(1..=30).contains(&self.overdue_after_days) {
            return invalid("overdue warning must be 1 to 30 days");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Ok,
    Partial,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationResult {
    pub destination_id: String,
    pub label: String,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRun {
    pub at: String,
    pub kind: BackupKind,
    pub trigger: String,
    pub status: RunStatus,
    pub file_name: String,
    pub size_bytes: u64,
    pub bill_count: i64,
    pub message: String,
    pub destinations: Vec<DestinationResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupConfig {
    pub key_id: Option<String>,
    pub slots: Vec<KeySlot>,
    pub destinations: Vec<Destination>,
    pub options: BackupOptions,
    pub history: Vec<BackupRun>,
    pub last_orders_ok: Option<String>,
    pub last_settings_ok: Option<String>,
    pub last_orders_attempt: Option<String>,
    pub last_settings_attempt: Option<String>,
    pub settings_changed_at: Option<String>,
}

pub fn random_id() -> String {
    let mut bytes = [0u8; 8];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl BackupConfig {
    /// First run: one destination in the app's own data folder.
    pub fn new_default(data_dir: &Path) -> Self {
        BackupConfig {
            destinations: vec![Destination {
                id: random_id(),
                label: "This computer".into(),
                path: data_dir.join("backups").display().to_string(),
                kind: DestinationKind::ThisComputer,
                enabled: true,
            }],
            ..BackupConfig::default()
        }
    }

    pub fn is_set_up(&self) -> bool {
        self.key_id.is_some() && !self.slots.is_empty()
    }

    pub fn load_or_default(path: &Path, data_dir: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .or_else(|e| invalid(format!("{} is damaged: {e}", path.display()))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(BackupConfig::new_default(data_dir))
            }
            Err(err) => Err(err.into()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_vec_pretty(self)
            .or_else(|e| invalid(format!("cannot write backup settings: {e}")))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn record(&mut self, run: BackupRun) {
        let ok = run.status != RunStatus::Failed;
        match run.kind {
            BackupKind::Orders => {
                self.last_orders_attempt = Some(run.at.clone());
                if ok {
                    self.last_orders_ok = Some(run.at.clone());
                }
            }
            BackupKind::Settings => {
                self.last_settings_attempt = Some(run.at.clone());
                if ok {
                    self.last_settings_ok = Some(run.at.clone());
                }
            }
        }
        self.history.push(run);
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(..excess);
        }
    }

    pub fn destination_mut(&mut self, id: &str) -> Result<&mut Destination> {
        match self.destinations.iter_mut().find(|d| d.id == id) {
            Some(dest) => Ok(dest),
            None => invalid("that backup location no longer exists"),
        }
    }
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CONFIG_FILE_NAME)
}

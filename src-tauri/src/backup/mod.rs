//! Encrypted backups and full restore.
//!
//! Two kinds of file are written to every enabled destination:
//! - `RestaurentPOS-settings.rpbak`: profile, settings, menu, tables and
//!   payment methods, refreshed shortly after any of them change.
//! - `RestaurentPOS-orders-YYYY-MM.rpbak`: a complete snapshot (everything
//!   from the first day, not just that month), rewritten at least daily and on
//!   close. A new file starts each month, so older months stay as history.
//!
//! Each rewrite keeps the file it replaces as `<name>.prev.rpbak`.

mod config;
use rpos_shared::backup as crypto;
mod restore;
mod run;
mod secret;
mod service;
mod snapshot;

pub use config::*;
pub use crypto::{
    generate_recovery_key, normalize_recovery_key, read_header, BackupKey, BackupKind, FileHeader,
};
pub use restore::*;
pub use run::*;
pub use secret::*;
pub use service::*;
pub use snapshot::*;

use crate::db::DbError;
use std::fmt;

pub const FILE_EXTENSION: &str = "rpbak";


#[derive(Debug)]
pub enum BackupError {
    NotSetUp,
    Locked,
    WrongSecret,
    Damaged,
    NotABackup(String),
    Invalid(String),
    Io(std::io::Error),
    Db(DbError),
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackupError::NotSetUp => write!(f, "backups are not set up yet; choose a backup password first"),
            BackupError::Locked => write!(f, "backups are locked on this computer; enter the backup password"),
            BackupError::WrongSecret => write!(f, "wrong backup password or recovery key"),
            BackupError::Damaged => write!(f, "the backup file is damaged or has been altered"),
            BackupError::NotABackup(msg) | BackupError::Invalid(msg) => write!(f, "{msg}"),
            BackupError::Io(err) => write!(f, "file error: {err}"),
            BackupError::Db(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<std::io::Error> for BackupError {
    fn from(err: std::io::Error) -> Self {
        BackupError::Io(err)
    }
}

impl From<crypto::BackupError> for BackupError {
    fn from(err: crypto::BackupError) -> Self {
        use crypto::BackupError as E;
        match err {
            E::WrongSecret => BackupError::WrongSecret,
            E::Damaged => BackupError::Damaged,
            E::NotABackup(m) => BackupError::NotABackup(m),
            E::Invalid(m) => BackupError::Invalid(m),
            E::Io(e) => BackupError::Io(e),
        }
    }
}

impl From<DbError> for BackupError {
    fn from(err: DbError) -> Self {
        BackupError::Db(err)
    }
}

impl From<rusqlite::Error> for BackupError {
    fn from(err: rusqlite::Error) -> Self {
        BackupError::Db(DbError::Sqlite(err))
    }
}

pub type Result<T> = std::result::Result<T, BackupError>;

fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(BackupError::Invalid(msg.into()))
}

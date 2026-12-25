//! Where this computer keeps the unlocked backup key, so automatic backups run
//! without asking for the password.

use super::{BackupError, BackupKey, Result};
use std::collections::HashMap;
use std::sync::Mutex;

pub trait SecretStore: Send + Sync {
    fn get(&self, key_id: &str) -> Option<BackupKey>;
    fn set(&self, key_id: &str, key: &BackupKey) -> Result<()>;
    fn delete(&self, key_id: &str);
}

/// Windows Credential Manager.
pub struct SystemSecretStore;

const SERVICE: &str = "Restaurent POS backup";

impl SecretStore for SystemSecretStore {
    fn get(&self, key_id: &str) -> Option<BackupKey> {
        let entry = keyring::Entry::new(SERVICE, key_id).ok()?;
        BackupKey::from_hex(&entry.get_password().ok()?)
    }

    fn set(&self, key_id: &str, key: &BackupKey) -> Result<()> {
        keyring::Entry::new(SERVICE, key_id)
            .and_then(|entry| entry.set_password(&key.to_hex()))
            .map_err(|e| BackupError::Invalid(format!("cannot save the backup key on this computer: {e}")))
    }

    fn delete(&self, key_id: &str) {
        if let Ok(entry) = keyring::Entry::new(SERVICE, key_id) {
            let _ = entry.delete_credential();
        }
    }
}

#[derive(Default)]
pub struct MemorySecretStore(Mutex<HashMap<String, BackupKey>>);

impl SecretStore for MemorySecretStore {
    fn get(&self, key_id: &str) -> Option<BackupKey> {
        self.0.lock().ok()?.get(key_id).cloned()
    }

    fn set(&self, key_id: &str, key: &BackupKey) -> Result<()> {
        if let Ok(mut map) = self.0.lock() {
            map.insert(key_id.to_string(), key.clone());
        }
        Ok(())
    }

    fn delete(&self, key_id: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(key_id);
        }
    }
}

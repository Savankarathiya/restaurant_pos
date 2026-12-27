//! Encrypted backup file format.
//!
//! ```text
//! "RPOSBAK\0" | format u16 LE | header length u32 LE | header JSON | ciphertext
//! ```
//!
//! The payload is the zlib-compressed SQLite file, encrypted with AES-256-GCM
//! under a random backup key. The header (authenticated, not encrypted) holds
//! key slots: the backup key sealed under the password and under the recovery
//! key. Further slots (e.g. a vendor master key) can be added without changing
//! the format.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupKind {
    Settings,
    Orders,
}

impl BackupKind {
    pub fn label(self) -> &'static str {
        match self {
            BackupKind::Settings => "settings",
            BackupKind::Orders => "orders",
        }
    }
}

#[derive(Debug)]
pub enum BackupError {
    WrongSecret,
    Damaged,
    NotABackup(String),
    Invalid(String),
    Io(std::io::Error),
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackupError::WrongSecret => write!(f, "wrong backup password or recovery key"),
            BackupError::Damaged => write!(f, "the backup file is damaged or has been altered"),
            BackupError::NotABackup(msg) | BackupError::Invalid(msg) => write!(f, "{msg}"),
            BackupError::Io(err) => write!(f, "file error: {err}"),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<std::io::Error> for BackupError {
    fn from(err: std::io::Error) -> Self {
        BackupError::Io(err)
    }
}

pub type Result<T> = std::result::Result<T, BackupError>;
use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

const MAGIC: &[u8; 8] = b"RPOSBAK\0";
const FORMAT_VERSION: u16 = 1;
const PREFIX_LEN: usize = 8 + 2 + 4;
const MAX_HEADER_LEN: usize = 64 * 1024;

/// The random key that encrypts backup payloads.
#[derive(Clone, PartialEq, Eq)]
pub struct BackupKey([u8; 32]);

impl BackupKey {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        BackupKey(bytes)
    }

    pub fn to_hex(&self) -> String {
        to_hex(&self.0)
    }

    pub fn from_hex(text: &str) -> Option<Self> {
        from_hex(text)?.try_into().ok().map(BackupKey)
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.0))
    }
}

impl std::fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BackupKey(..)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        KdfParams {
            m_kib: 19 * 1024,
            t: 2,
            p: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotKind {
    Password,
    Recovery,
    /// Opened only by the vendor's private backup key. `salt` holds the
    /// one-time public key used to seal it.
    Vendor,
}

/// The backup key sealed under a key derived (Argon2id) from a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySlot {
    pub kind: SlotKind,
    pub kdf: KdfParams,
    pub salt: String,
    pub nonce: String,
    pub sealed: String,
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

fn derive(secret: &str, salt: &[u8], kdf: KdfParams) -> Result<BackupKey> {
    let params = Params::new(kdf.m_kib, kdf.t, kdf.p, Some(32))
        .map_err(|e| BackupError::Invalid(format!("bad key derivation settings: {e}")))?;
    let mut out = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(secret.as_bytes(), salt, &mut out)
        .map_err(|e| BackupError::Invalid(format!("key derivation failed: {e}")))?;
    Ok(BackupKey(out))
}

impl KeySlot {
    pub fn seal(kind: SlotKind, secret: &str, key: &BackupKey) -> Result<Self> {
        let kdf = KdfParams::default();
        let salt: [u8; 16] = random();
        let nonce: [u8; 12] = random();
        let wrapping = derive(&slot_secret(kind, secret), &salt, kdf)?;
        let sealed = wrapping
            .cipher()
            .encrypt(Nonce::from_slice(&nonce), key.0.as_slice())
            .map_err(|_| BackupError::Invalid("could not seal the backup key".into()))?;
        Ok(KeySlot {
            kind,
            kdf,
            salt: to_hex(&salt),
            nonce: to_hex(&nonce),
            sealed: to_hex(&sealed),
        })
    }

    /// The backup key, if `secret` is right for this slot.
    pub fn open(&self, secret: &str) -> Option<BackupKey> {
        if self.kind == SlotKind::Vendor {
            return None;
        }
        let salt = from_hex(&self.salt)?;
        let nonce = from_hex(&self.nonce)?;
        let sealed = from_hex(&self.sealed)?;
        if nonce.len() != 12 {
            return None;
        }
        let wrapping = derive(&slot_secret(self.kind, secret), &salt, self.kdf).ok()?;
        let key = wrapping
            .cipher()
            .decrypt(Nonce::from_slice(&nonce), sealed.as_slice())
            .ok()?;
        key.try_into().ok().map(BackupKey)
    }

    /// Seals the backup key so that only the holder of the vendor's private
    /// key can open it.
    pub fn seal_for_vendor(vendor_public: &[u8; 32], key: &BackupKey) -> Result<Self> {
        let once = x25519_dalek::StaticSecret::from(random::<32>());
        let once_public = x25519_dalek::PublicKey::from(&once);
        let vendor = x25519_dalek::PublicKey::from(*vendor_public);
        let wrapping = vendor_wrapping_key(&once, &vendor, &once_public, &vendor)
            .ok_or_else(|| BackupError::Invalid("the vendor backup key is not valid".into()))?;
        let nonce: [u8; 12] = random();
        let sealed = wrapping
            .cipher()
            .encrypt(Nonce::from_slice(&nonce), key.0.as_slice())
            .map_err(|_| BackupError::Invalid("could not seal the backup key".into()))?;
        Ok(KeySlot {
            kind: SlotKind::Vendor,
            kdf: KdfParams { m_kib: 0, t: 0, p: 0 },
            salt: to_hex(once_public.as_bytes()),
            nonce: to_hex(&nonce),
            sealed: to_hex(&sealed),
        })
    }

    #[cfg(feature = "vendor")]
    pub fn open_as_vendor(&self, vendor_secret: &[u8; 32]) -> Option<BackupKey> {
        if self.kind != SlotKind::Vendor {
            return None;
        }
        let once: [u8; 32] = from_hex(&self.salt)?.try_into().ok()?;
        let once = x25519_dalek::PublicKey::from(once);
        let nonce = from_hex(&self.nonce).filter(|n| n.len() == 12)?;
        let sealed = from_hex(&self.sealed)?;
        let secret = x25519_dalek::StaticSecret::from(*vendor_secret);
        let vendor = x25519_dalek::PublicKey::from(&secret);
        let wrapping = vendor_wrapping_key(&secret, &once, &once, &vendor)?;
        let key = wrapping
            .cipher()
            .decrypt(Nonce::from_slice(&nonce), sealed.as_slice())
            .ok()?;
        key.try_into().ok().map(BackupKey)
    }
}

fn vendor_wrapping_key(
    mine: &x25519_dalek::StaticSecret,
    theirs: &x25519_dalek::PublicKey,
    once: &x25519_dalek::PublicKey,
    vendor: &x25519_dalek::PublicKey,
) -> Option<BackupKey> {
    use blake2::{Blake2s256, Digest};
    let shared = mine.diffie_hellman(theirs);
    if !shared.was_contributory() {
        return None;
    }
    let mut hash = Blake2s256::new();
    hash.update(b"restaurent-pos vendor backup slot v1");
    hash.update(shared.as_bytes());
    hash.update(once.as_bytes());
    hash.update(vendor.as_bytes());
    Some(BackupKey(hash.finalize().into()))
}

/// Re-seals a backup that has a vendor slot under `recovery`, keeping its
/// contents. Used by the vendor tool when a restaurant lost both secrets.
#[cfg(feature = "vendor")]
pub fn rescue_file(bytes: &[u8], vendor_secret: &[u8; 32], recovery: &str) -> Result<Vec<u8>> {
    let parsed = parse(bytes)?;
    let key = parsed
        .header
        .slots
        .iter()
        .find_map(|slot| slot.open_as_vendor(vendor_secret))
        .ok_or_else(|| {
            BackupError::Invalid("this backup does not allow vendor recovery with that key".into())
        })?;
    let plaintext = decrypt(&parsed, &key)?;
    let mut slots: Vec<KeySlot> =
        parsed.header.slots.iter().filter(|s| s.kind == SlotKind::Vendor).cloned().collect();
    slots.insert(0, KeySlot::seal(SlotKind::Recovery, recovery, &key)?);
    seal_file(
        NewFile {
            kind: parsed.header.kind,
            created_at: &parsed.header.created_at,
            schema_version: parsed.header.schema_version,
            slots: &slots,
        },
        &key,
        &plaintext,
    )
}

fn slot_secret(kind: SlotKind, secret: &str) -> String {
    match kind {
        SlotKind::Password | SlotKind::Vendor => secret.to_string(),
        SlotKind::Recovery => normalize_recovery_key(secret),
    }
}

/// Opens the backup key from whichever slot `secret` fits.
pub fn open_slots(slots: &[KeySlot], secret: &str) -> Option<BackupKey> {
    slots.iter().find_map(|slot| slot.open(secret))
}

const BASE32: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 160 random bits as 32 Crockford base-32 characters in groups of four.
pub fn generate_recovery_key() -> String {
    let bytes: [u8; 20] = random();
    let mut chars = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            chars.push(BASE32[((buffer >> bits) & 31) as usize] as char);
        }
    }
    chars
        .as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("-")
}

/// Uppercase, without separators, with look-alike letters mapped to digits.
pub fn normalize_recovery_key(input: &str) -> String {
    input
        .chars()
        .filter(|c| !matches!(c, '-' | ' ' | '\t'))
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHeader {
    pub kind: BackupKind,
    pub created_at: String,
    pub schema_version: i64,
    pub app_version: String,
    pub slots: Vec<KeySlot>,
    pub nonce: String,
}

pub struct NewFile<'a> {
    pub kind: BackupKind,
    pub created_at: &'a str,
    pub schema_version: i64,
    pub slots: &'a [KeySlot],
}

pub fn seal_file(file: NewFile<'_>, key: &BackupKey, plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(plaintext)?;
    let compressed = encoder.finish()?;

    let nonce: [u8; 12] = random();
    let header = FileHeader {
        kind: file.kind,
        created_at: file.created_at.to_string(),
        schema_version: file.schema_version,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        slots: file.slots.to_vec(),
        nonce: to_hex(&nonce),
    };
    let header_json = serde_json::to_vec(&header)
        .map_err(|e| BackupError::Invalid(format!("cannot write header: {e}")))?;
    let ciphertext = key
        .cipher()
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &compressed,
                aad: &header_json,
            },
        )
        .map_err(|_| BackupError::Invalid("encryption failed".into()))?;

    let mut out = Vec::with_capacity(PREFIX_LEN + header_json.len() + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&(header_json.len() as u32).to_le_bytes());
    out.extend_from_slice(&header_json);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

struct Parsed<'a> {
    header: FileHeader,
    header_json: &'a [u8],
    ciphertext: &'a [u8],
}

fn parse(bytes: &[u8]) -> Result<Parsed<'_>> {
    let not_backup = || BackupError::NotABackup("this is not a Restaurent POS backup file".into());
    if bytes.len() < PREFIX_LEN || &bytes[..8] != MAGIC {
        return Err(not_backup());
    }
    let format = u16::from_le_bytes([bytes[8], bytes[9]]);
    if format != FORMAT_VERSION {
        return Err(BackupError::NotABackup(format!(
            "this backup uses format {format}; update the app to open it"
        )));
    }
    let len = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    if len > MAX_HEADER_LEN || bytes.len() < PREFIX_LEN + len {
        return Err(not_backup());
    }
    let header_json = &bytes[PREFIX_LEN..PREFIX_LEN + len];
    let header: FileHeader = serde_json::from_slice(header_json).map_err(|_| not_backup())?;
    Ok(Parsed {
        header,
        header_json,
        ciphertext: &bytes[PREFIX_LEN + len..],
    })
}

/// Reads the unencrypted header without needing a password.
pub fn read_header(bytes: &[u8]) -> Result<FileHeader> {
    Ok(parse(bytes)?.header)
}

fn decrypt(parsed: &Parsed<'_>, key: &BackupKey) -> Result<Vec<u8>> {
    let nonce = from_hex(&parsed.header.nonce)
        .filter(|n| n.len() == 12)
        .ok_or_else(|| BackupError::NotABackup("damaged backup header".into()))?;
    let compressed = key
        .cipher()
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: parsed.ciphertext,
                aad: parsed.header_json,
            },
        )
        .map_err(|_| BackupError::Damaged)?;
    let mut plaintext = Vec::new();
    ZlibDecoder::new(compressed.as_slice()).read_to_end(&mut plaintext)?;
    Ok(plaintext)
}

/// Decrypts with the password or recovery key.
pub fn open_file(bytes: &[u8], secret: &str) -> Result<(FileHeader, Vec<u8>)> {
    let parsed = parse(bytes)?;
    let key = open_slots(&parsed.header.slots, secret).ok_or(BackupError::WrongSecret)?;
    let plaintext = decrypt(&parsed, &key)?;
    Ok((parsed.header, plaintext))
}

/// Decrypts with an already-unlocked backup key (used to verify new files).
pub fn open_file_with_key(bytes: &[u8], key: &BackupKey) -> Result<(FileHeader, Vec<u8>)> {
    let parsed = parse(bytes)?;
    let plaintext = decrypt(&parsed, key)?;
    Ok((parsed.header, plaintext))
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(key: &BackupKey, recovery: &str) -> Vec<KeySlot> {
        vec![
            KeySlot::seal(SlotKind::Password, "correct horse", key).unwrap(),
            KeySlot::seal(SlotKind::Recovery, recovery, key).unwrap(),
        ]
    }

    #[test]
    fn round_trip_with_password_or_recovery_key() {
        let key = BackupKey::generate();
        let recovery = generate_recovery_key();
        let slots = slots(&key, &recovery);
        let data = b"SQLite format 3\0 pretend database".repeat(100);
        let file = seal_file(
            NewFile {
                kind: BackupKind::Orders,
                created_at: "2026-12-25T23:30:00",
                schema_version: 3,
                slots: &slots,
            },
            &key,
            &data,
        )
        .unwrap();

        let (header, plain) = open_file(&file, "correct horse").unwrap();
        assert_eq!(plain, data);
        assert_eq!(header.kind, BackupKind::Orders);
        let typed = recovery.to_lowercase().replace('-', " ");
        assert_eq!(open_file(&file, &typed).unwrap().1, data);
        assert!(matches!(open_file(&file, "wrong"), Err(BackupError::WrongSecret)));
        assert_eq!(open_file_with_key(&file, &key).unwrap().1, data);
        assert!(!file.windows(15).any(|w| w == b"pretend databas"), "payload is encrypted");
    }

    #[test]
    fn tampering_is_detected() {
        let key = BackupKey::generate();
        let slots = slots(&key, &generate_recovery_key());
        let file = seal_file(
            NewFile {
                kind: BackupKind::Settings,
                created_at: "2026-12-25T23:30:00",
                schema_version: 3,
                slots: &slots,
            },
            &key,
            b"data",
        )
        .unwrap();

        let mut body = file.clone();
        *body.last_mut().unwrap() ^= 1;
        assert!(matches!(open_file_with_key(&body, &key), Err(BackupError::Damaged)));

        let mut header = file.clone();
        let at = header.windows(19).position(|w| w == b"2026-12-25T23:30:00").unwrap();
        header[at + 9] = b'6';
        assert!(matches!(open_file_with_key(&header, &key), Err(BackupError::Damaged)));

        assert!(matches!(read_header(b"SQLite format 3\0"), Err(BackupError::NotABackup(_))));
    }

    #[test]
    fn recovery_keys_are_32_chars_in_groups() {
        let key = generate_recovery_key();
        assert_eq!(key.len(), 39);
        assert_eq!(key.split('-').count(), 8);
        assert_eq!(normalize_recovery_key(&key).len(), 32);
        assert_eq!(normalize_recovery_key("ab-cd oi l"), "ABCD011");
        assert_ne!(generate_recovery_key(), key);
    }
}

//! Offline subscription licenses. The vendor signs a license with a private
//! key; the app checks it with the public key built into it.
//!
//! A license looks like `RPOS2.<payload>.<signature>`, both parts base64url.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{Months, NaiveDate, NaiveDateTime};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "RPOS2";
pub const WARNING_DAYS: i64 = 15;
pub const GRACE_DAYS: u64 = 3;
const MAX_COMPUTERS: usize = 50;
const TIMESTAMP_FORMAT: &str = "%Y-%m-%dT%H:%M:%S";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Module {
    Floor,
    Printing,
    Aggregators,
    Dashboard,
    Staff,
}

impl Module {
    pub const ALL: [Module; 5] =
        [Module::Floor, Module::Printing, Module::Aggregators, Module::Dashboard, Module::Staff];

    pub fn as_str(self) -> &'static str {
        match self {
            Module::Floor => "floor",
            Module::Printing => "printing",
            Module::Aggregators => "aggregators",
            Module::Dashboard => "dashboard",
            Module::Staff => "staff",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Module::Floor => "Floor service",
            Module::Printing => "Printing",
            Module::Aggregators => "Aggregators",
            Module::Dashboard => "Dashboard",
            Module::Staff => "Staff logins",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Module::ALL.into_iter().find(|m| m.as_str() == value)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VendorKeys {
    pub license_public_key: String,
    pub backup_public_key: String,
}

pub fn key_from_hex(text: &str) -> Option<[u8; 32]> {
    let text = text.trim();
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

pub fn key_to_hex(key: &[u8]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

impl VendorKeys {
    pub fn backup_key(&self) -> Option<[u8; 32]> {
        key_from_hex(&self.backup_public_key)
    }

    pub fn enforced(&self) -> bool {
        !self.license_public_key.trim().is_empty()
    }

    #[cfg(feature = "vendor")]
    pub fn from_secrets(license: &[u8; 32], backup: &[u8; 32]) -> Self {
        VendorKeys {
            license_public_key: key_to_hex(
                &ed25519_dalek::SigningKey::from_bytes(license).verifying_key().to_bytes(),
            ),
            backup_public_key: key_to_hex(
                x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(*backup)).as_bytes(),
            ),
        }
    }
}

pub fn parse_date(date: &str) -> Option<NaiveDate> {
    let parsed = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    (format_date(parsed) == date).then_some(parsed)
}

pub fn format_date(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

/// The last day of a subscription of `months` starting on `start`.
pub fn subscription_end(start: NaiveDate, months: u32) -> Option<NaiveDate> {
    if months == 0 || months > 120 {
        return None;
    }
    start.checked_add_months(Months::new(months))?.pred_opt()
}

/// Normalizes a computer ID to `XXXX-XXXX-XXXX-XXXX`.
pub fn normalize_computer_id(text: &str) -> Option<String> {
    let hex: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if hex.len() != 16 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("{}-{}-{}-{}", &hex[0..4], &hex[4..8], &hex[8..12], &hex[12..16]))
}

pub fn computer_id_from(seed: &str) -> String {
    use blake2::{Blake2s256, Digest};
    let mut hash = Blake2s256::new();
    hash.update(b"restaurant-pos computer id\0");
    hash.update(seed.trim().to_ascii_lowercase().as_bytes());
    normalize_computer_id(&key_to_hex(&hash.finalize()[..8])).expect("hex of 8 bytes")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct License {
    pub restaurant_id: String,
    pub restaurant: String,
    /// Computer IDs this key activates.
    pub computers: Vec<String>,
    pub modules: Vec<Module>,
    pub issued_at: String,
    pub starts_on: String,
    /// Last day the subscription works, `YYYY-MM-DD`.
    pub expires_on: String,
}

impl License {
    fn validate(&self) -> Result<(), String> {
        if self.restaurant.trim().is_empty() {
            return Err("the license needs a restaurant name".into());
        }
        let id = self.restaurant_id.trim();
        if id.is_empty() || id.len() > 40 || id != self.restaurant_id {
            return Err("the license needs a restaurant ID".into());
        }
        if self.computers.is_empty() {
            return Err("add at least one computer ID".into());
        }
        if self.computers.len() > MAX_COMPUTERS {
            return Err(format!("a license can cover at most {MAX_COMPUTERS} computers"));
        }
        for computer in &self.computers {
            if normalize_computer_id(computer).as_deref() != Some(computer.as_str()) {
                return Err(format!("{computer} is not a computer ID"));
            }
        }
        let issued = NaiveDateTime::parse_from_str(&self.issued_at, TIMESTAMP_FORMAT)
            .is_ok_and(|t| t.format(TIMESTAMP_FORMAT).to_string() == self.issued_at);
        if !issued {
            return Err("the license issue time is not valid".into());
        }
        let start = parse_date(&self.starts_on).ok_or("the start date must look like 2027-01-01")?;
        let end = parse_date(&self.expires_on).ok_or("the expiry date must look like 2027-12-31")?;
        if end < start {
            return Err("the expiry date is before the start date".into());
        }
        Ok(())
    }

    pub fn issued_on(&self) -> NaiveDate {
        parse_date(&self.issued_at[..10]).expect("validated")
    }

    pub fn end(&self) -> NaiveDate {
        parse_date(&self.expires_on).expect("validated")
    }
}

pub fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

#[cfg(feature = "vendor")]
pub fn issue_license(license: &License, secret: &[u8; 32]) -> Result<String, String> {
    use ed25519_dalek::{Signer, SigningKey};
    license.validate()?;
    let payload = serde_json::to_vec(license).map_err(|e| e.to_string())?;
    let body = format!("{PREFIX}.{}", URL_SAFE_NO_PAD.encode(payload));
    let signature = SigningKey::from_bytes(secret).sign(body.as_bytes());
    Ok(format!("{body}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes())))
}

/// Checks the signature and reads the license. Expiry is judged by the app.
pub fn verify_license(text: &str, public: &[u8; 32]) -> Result<License, String> {
    let bad = || "this is not a valid Restaurent POS subscription key".to_string();
    let text = compact(text);
    let (body, signature) = text.rsplit_once('.').ok_or_else(bad)?;
    let payload = body.strip_prefix(PREFIX).and_then(|r| r.strip_prefix('.')).ok_or_else(bad)?;
    let signature: [u8; 64] =
        URL_SAFE_NO_PAD.decode(signature).map_err(|_| bad())?.try_into().map_err(|_| bad())?;
    VerifyingKey::from_bytes(public)
        .map_err(|_| bad())?
        .verify_strict(body.as_bytes(), &Signature::from_bytes(&signature))
        .map_err(|_| bad())?;
    let payload = URL_SAFE_NO_PAD.decode(payload).map_err(|_| bad())?;
    let license: License = serde_json::from_slice(&payload).map_err(|_| bad())?;
    license.validate().map_err(|_| bad())?;
    Ok(license)
}

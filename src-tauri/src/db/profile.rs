use super::{invalid, require_timestamp, Result};
use crate::gst::GstRegistration;
use crate::gstin;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// What the restaurant enters in Settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileInput {
    pub legal_name: String,
    pub trade_name: String,
    pub address: String,
    pub state_code: Option<String>,
    pub phone: String,
    pub gstin: Option<String>,
    pub fssai_number: String,
    pub sac_code: String,
    pub header_text: String,
    pub footer_text: String,
}

/// A saved, immutable version of the business profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShopProfile {
    pub id: i64,
    pub legal_name: String,
    pub trade_name: String,
    pub address: String,
    pub state_code: Option<String>,
    pub state_name: Option<String>,
    pub phone: String,
    pub gstin: Option<String>,
    pub fssai_number: String,
    pub sac_code: String,
    pub header_text: String,
    pub footer_text: String,
    pub created_at: String,
}

impl ShopProfile {
    /// Name printed at the top of bills: trade name if set, else legal name.
    pub fn display_name(&self) -> &str {
        if self.trade_name.is_empty() {
            &self.legal_name
        } else {
            &self.trade_name
        }
    }

    /// Fields still needed before bills can be issued under `registration`.
    pub fn missing_fields(&self, registration: GstRegistration) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if self.legal_name.is_empty() {
            missing.push("legal name");
        }
        if registration.needs_gstin() {
            if self.address.is_empty() {
                missing.push("address");
            }
            if self.state_code.is_none() {
                missing.push("state");
            }
            if self.gstin.is_none() {
                missing.push("GSTIN");
            }
        }
        missing
    }
}

fn clean(value: &str) -> String {
    value.trim().to_string()
}

fn optional(value: &Option<String>) -> Option<String> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string)
}

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ShopProfile> {
    let state_code: Option<String> = row.get(4)?;
    Ok(ShopProfile {
        id: row.get(0)?,
        legal_name: row.get(1)?,
        trade_name: row.get(2)?,
        address: row.get(3)?,
        state_name: state_code
            .as_deref()
            .and_then(gstin::state_by_code)
            .map(|s| s.name.to_string()),
        state_code,
        phone: row.get(5)?,
        gstin: row.get(6)?,
        fssai_number: row.get(7)?,
        sac_code: row.get(8)?,
        header_text: row.get(9)?,
        footer_text: row.get(10)?,
        created_at: row.get(11)?,
    })
}

const SELECT: &str = "SELECT id, legal_name, trade_name, address, state_code, phone, gstin,
    fssai_number, sac_code, header_text, footer_text, created_at FROM shop_profiles";

pub fn current_profile(conn: &Connection) -> Result<Option<ShopProfile>> {
    let sql = format!("{SELECT} ORDER BY id DESC LIMIT 1");
    Ok(conn.query_row(&sql, [], from_row).optional()?)
}

pub fn get_profile(conn: &Connection, profile_id: i64) -> Result<ShopProfile> {
    let sql = format!("{SELECT} WHERE id = ?1");
    match conn.query_row(&sql, params![profile_id], from_row).optional()? {
        Some(profile) => Ok(profile),
        None => invalid(format!("business profile {profile_id} does not exist")),
    }
}

/// The oldest saved version, used for bills issued before profiles existed.
pub fn first_profile(conn: &Connection) -> Result<Option<ShopProfile>> {
    let sql = format!("{SELECT} ORDER BY id LIMIT 1");
    Ok(conn.query_row(&sql, [], from_row).optional()?)
}

/// Validates and saves a new profile version. Returns the current version
/// unchanged if nothing differs. Existing bills keep the version they were
/// issued under.
pub fn save_profile(conn: &Connection, input: &ProfileInput, now: &str) -> Result<ShopProfile> {
    require_timestamp(now)?;
    let gstin = match optional(&input.gstin) {
        Some(raw) => Some(gstin::validate(&raw).map_err(super::DbError::Invalid)?),
        None => None,
    };
    let state_code = optional(&input.state_code);
    if let Some(code) = &state_code {
        if gstin::state_by_code(code).is_none() {
            return invalid(format!("unknown state code {code:?}"));
        }
    }
    if let (Some(g), Some(code)) = (&gstin, &state_code) {
        if &g[..2] != code {
            return invalid("the GSTIN's first two digits must match the selected state");
        }
    }
    let state_code = state_code.or_else(|| gstin.as_ref().map(|g| g[..2].to_string()));
    let sac_code = match clean(&input.sac_code) {
        sac if sac.is_empty() => "996331".to_string(),
        sac if sac.chars().all(|c| c.is_ascii_digit()) && (4..=8).contains(&sac.len()) => sac,
        _ => return invalid("SAC code must be 4 to 8 digits"),
    };
    let fssai = clean(&input.fssai_number);
    if !fssai.is_empty() && !(fssai.len() == 14 && fssai.chars().all(|c| c.is_ascii_digit())) {
        return invalid("FSSAI licence number must be 14 digits");
    }

    let candidate = ProfileInput {
        legal_name: clean(&input.legal_name),
        trade_name: clean(&input.trade_name),
        address: clean(&input.address),
        state_code,
        phone: clean(&input.phone),
        gstin,
        fssai_number: fssai,
        sac_code,
        header_text: clean(&input.header_text),
        footer_text: clean(&input.footer_text),
    };
    if candidate.legal_name.is_empty() {
        return invalid("legal name cannot be empty");
    }

    if let Some(current) = current_profile(conn)? {
        let unchanged = current.legal_name == candidate.legal_name
            && current.trade_name == candidate.trade_name
            && current.address == candidate.address
            && current.state_code == candidate.state_code
            && current.phone == candidate.phone
            && current.gstin == candidate.gstin
            && current.fssai_number == candidate.fssai_number
            && current.sac_code == candidate.sac_code
            && current.header_text == candidate.header_text
            && current.footer_text == candidate.footer_text;
        if unchanged {
            return Ok(current);
        }
    }

    let c = &candidate;
    conn.execute(
        "INSERT INTO shop_profiles (legal_name, trade_name, address, state_code, phone, gstin,
                                    fssai_number, sac_code, header_text, footer_text, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            c.legal_name,
            c.trade_name,
            c.address,
            c.state_code,
            c.phone,
            c.gstin,
            c.fssai_number,
            c.sac_code,
            c.header_text,
            c.footer_text,
            now
        ],
    )?;
    get_profile(conn, conn.last_insert_rowid())
}

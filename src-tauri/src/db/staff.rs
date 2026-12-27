//! Staff accounts and PIN sign-in. Sign-in stays off until the first owner
//! account is created.

use super::{invalid, require_name, require_timestamp, DbError, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Cashier,
    Manager,
    Owner,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Cashier => "cashier",
            Role::Manager => "manager",
            Role::Owner => "owner",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "cashier" => Some(Role::Cashier),
            "manager" => Some(Role::Manager),
            "owner" => Some(Role::Owner),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StaffMember {
    pub id: i64,
    pub name: String,
    pub role: Role,
    pub active: bool,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

fn check_pin(pin: &str) -> Result<()> {
    if !(4..=8).contains(&pin.len()) || !pin.chars().all(|c| c.is_ascii_digit()) {
        return invalid("the PIN must be 4 to 8 digits");
    }
    Ok(())
}

fn hash_pin(pin: &str, salt: &[u8]) -> Result<Vec<u8>> {
    let params = Params::new(8 * 1024, 2, 1, Some(32))
        .map_err(|e| DbError::Invalid(format!("bad PIN settings: {e}")))?;
    let mut out = vec![0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(pin.as_bytes(), salt, &mut out)
        .map_err(|e| DbError::Invalid(format!("cannot protect the PIN: {e}")))?;
    Ok(out)
}

fn new_pin(pin: &str) -> Result<(String, String)> {
    check_pin(pin)?;
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| DbError::Invalid(format!("cannot protect the PIN: {e}")))?;
    Ok((hex(&salt), hex(&hash_pin(pin, &salt)?)))
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn duplicate(err: rusqlite::Error, name: &str) -> DbError {
    match err {
        rusqlite::Error::SqliteFailure(_, Some(message)) if message.contains("UNIQUE") => {
            DbError::Invalid(format!("a staff member named {name} already exists"))
        }
        other => other.into(),
    }
}

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, String, String, bool)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn member((id, name, role, active): (i64, String, String, bool)) -> Result<StaffMember> {
    Ok(StaffMember {
        id,
        name,
        role: Role::parse(&role).ok_or_else(|| DbError::Invalid(format!("unknown role {role:?}")))?,
        active,
    })
}

pub fn list_staff(conn: &Connection, active_only: bool) -> Result<Vec<StaffMember>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, role, active FROM staff WHERE ?1 = 0 OR active = 1 ORDER BY name",
    )?;
    let rows = stmt
        .query_map(params![active_only], from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(member).collect()
}

pub fn get_staff(conn: &Connection, staff_id: i64) -> Result<StaffMember> {
    let row = conn
        .query_row(
            "SELECT id, name, role, active FROM staff WHERE id = ?1",
            params![staff_id],
            from_row,
        )
        .optional()?
        .ok_or_else(|| DbError::Invalid("that staff member does not exist".into()))?;
    member(row)
}

fn active_owners(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM staff WHERE role = 'owner' AND active = 1",
        [],
        |row| row.get(0),
    )?)
}

/// Whether staff must sign in. Never true without an active owner.
pub fn staff_login_enabled(conn: &Connection) -> Result<bool> {
    let on: bool = conn.query_row(
        "SELECT staff_login_enabled FROM shop_settings WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    Ok(on && active_owners(conn)? > 0)
}

pub fn set_staff_login_enabled(conn: &Connection, enabled: bool, now: &str) -> Result<()> {
    require_timestamp(now)?;
    if enabled && active_owners(conn)? == 0 {
        return invalid("add an owner account before turning on staff sign-in");
    }
    conn.execute(
        "UPDATE shop_settings SET staff_login_enabled = ?1, updated_at = ?2 WHERE id = 1",
        params![enabled, now],
    )?;
    Ok(())
}

/// Adds a staff member. The first account must be an owner and turns sign-in on.
pub fn add_staff(conn: &Connection, name: &str, role: Role, pin: &str, now: &str) -> Result<StaffMember> {
    require_timestamp(now)?;
    let name = require_name(name, "staff name")?;
    let first = active_owners(conn)? == 0;
    if first && role != Role::Owner {
        return invalid("add an owner account first");
    }
    let (salt, hash) = new_pin(pin)?;
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO staff (name, role, pin_salt, pin_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, role.as_str(), salt, hash, now],
    )
    .map_err(|err| duplicate(err, &name))?;
    let id = tx.last_insert_rowid();
    if first {
        set_staff_login_enabled(&tx, true, now)?;
    }
    tx.commit()?;
    get_staff(conn, id)
}

pub fn update_staff(
    conn: &Connection,
    staff_id: i64,
    name: &str,
    role: Role,
    active: bool,
) -> Result<StaffMember> {
    let name = require_name(name, "staff name")?;
    let current = get_staff(conn, staff_id)?;
    let was_owner = current.role == Role::Owner && current.active;
    let stays_owner = role == Role::Owner && active;
    if was_owner && !stays_owner && active_owners(conn)? <= 1 {
        return invalid("keep at least one active owner");
    }
    conn.execute(
        "UPDATE staff SET name = ?2, role = ?3, active = ?4 WHERE id = ?1",
        params![staff_id, name, role.as_str(), active],
    )
    .map_err(|err| duplicate(err, &name))?;
    get_staff(conn, staff_id)
}

pub fn set_staff_pin(conn: &Connection, staff_id: i64, pin: &str) -> Result<()> {
    get_staff(conn, staff_id)?;
    let (salt, hash) = new_pin(pin)?;
    conn.execute(
        "UPDATE staff SET pin_salt = ?2, pin_hash = ?3 WHERE id = ?1",
        params![staff_id, salt, hash],
    )?;
    Ok(())
}

pub fn verify_staff_pin(conn: &Connection, staff_id: i64, pin: &str) -> Result<StaffMember> {
    let wrong = || DbError::Invalid("wrong PIN".into());
    let staff = get_staff(conn, staff_id)?;
    if !staff.active {
        return invalid("this staff account is turned off");
    }
    let (salt, hash): (String, String) = conn.query_row(
        "SELECT pin_salt, pin_hash FROM staff WHERE id = ?1",
        params![staff_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let (Some(salt), Some(hash)) = (unhex(&salt), unhex(&hash)) else {
        return Err(wrong());
    };
    if check_pin(pin).is_err() || !same(&hash_pin(pin, &salt)?, &hash) {
        return Err(wrong());
    }
    Ok(staff)
}

/// Remembers who finalized a bill.
pub fn record_bill_staff(conn: &Connection, bill_id: i64, staff: &StaffMember) -> Result<()> {
    conn.execute(
        "INSERT INTO bill_staff (bill_id, staff_id, staff_name) VALUES (?1, ?2, ?3)",
        params![bill_id, staff.id, staff.name],
    )?;
    Ok(())
}

pub fn bill_staff_name(conn: &Connection, bill_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT staff_name FROM bill_staff WHERE bill_id = ?1",
            params![bill_id],
            |row| row.get(0),
        )
        .optional()?)
}

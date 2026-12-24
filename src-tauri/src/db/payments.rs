use super::{invalid, require_name, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

/// Code of the system method used for aggregator sales. Never offered at the
/// counter.
pub const AGGREGATOR_PAYMENT: &str = "aggregator";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PaymentMethodInfo {
    pub code: String,
    pub label: String,
    pub asks_cash_tendered: bool,
    pub enabled: bool,
    pub system: bool,
}

fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PaymentMethodInfo> {
    Ok(PaymentMethodInfo {
        code: row.get(0)?,
        label: row.get(1)?,
        asks_cash_tendered: row.get(2)?,
        enabled: row.get(3)?,
        system: row.get(4)?,
    })
}

const SELECT: &str = "SELECT code, label, asks_cash_tendered, enabled, system FROM payment_methods";

/// Methods the restaurant can manage (excludes system methods).
pub fn list_payment_methods(conn: &Connection, enabled_only: bool) -> Result<Vec<PaymentMethodInfo>> {
    let sql = format!(
        "{SELECT} WHERE system = 0 AND (?1 = 0 OR enabled = 1) ORDER BY sort_order, label"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![enabled_only], from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn get_payment_method(conn: &Connection, code: &str) -> Result<PaymentMethodInfo> {
    let sql = format!("{SELECT} WHERE code = ?1");
    match conn.query_row(&sql, params![code], from_row).optional()? {
        Some(method) => Ok(method),
        None => invalid(format!("unknown payment method {code:?}")),
    }
}

fn code_from_label(label: &str) -> String {
    let mut code = String::new();
    for c in label.to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            code.push(c);
        } else if !code.ends_with('_') && !code.is_empty() {
            code.push('_');
        }
    }
    code.trim_end_matches('_').chars().take(24).collect()
}

/// Adds a custom payment method, e.g. "Wallet" or "Credit (tab)".
pub fn add_payment_method(conn: &Connection, label: &str, asks_cash_tendered: bool) -> Result<String> {
    let label = require_name(label, "payment method name")?;
    let base = match code_from_label(&label) {
        code if code.is_empty() => "method".to_string(),
        code => code,
    };
    let mut code = base.clone();
    let mut n = 2;
    while conn
        .query_row("SELECT 1 FROM payment_methods WHERE code = ?1", params![code], |_| Ok(()))
        .optional()?
        .is_some()
    {
        code = format!("{base}_{n}");
        n += 1;
    }
    conn.execute(
        "INSERT INTO payment_methods (code, label, asks_cash_tendered, sort_order)
         VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(sort_order), 0) + 1 FROM payment_methods WHERE system = 0))",
        params![code, label, asks_cash_tendered],
    )?;
    Ok(code)
}

/// Methods are never deleted (bills refer to them); disable them instead.
pub fn update_payment_method(
    conn: &Connection,
    code: &str,
    label: &str,
    asks_cash_tendered: bool,
    enabled: bool,
) -> Result<()> {
    let label = require_name(label, "payment method name")?;
    let method = get_payment_method(conn, code)?;
    if method.system {
        return invalid(format!("{} is managed by the system", method.label));
    }
    if !enabled {
        let others: i64 = conn.query_row(
            "SELECT COUNT(*) FROM payment_methods WHERE system = 0 AND enabled = 1 AND code <> ?1",
            params![code],
            |row| row.get(0),
        )?;
        if others == 0 {
            return invalid("at least one payment method must stay enabled");
        }
    }
    conn.execute(
        "UPDATE payment_methods SET label = ?2, asks_cash_tendered = ?3, enabled = ?4 WHERE code = ?1",
        params![code, label, asks_cash_tendered, enabled],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::code_from_label;

    #[test]
    fn codes_from_labels() {
        assert_eq!(code_from_label("Wallet"), "wallet");
        assert_eq!(code_from_label("Credit (tab)"), "credit_tab");
        assert_eq!(code_from_label("  Paytm / PhonePe "), "paytm_phonepe");
        assert_eq!(code_from_label("₹₹"), "");
    }
}

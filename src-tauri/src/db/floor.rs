use super::{
    get_menu_item, invalid, load_operation_settings, require_name, require_timestamp, DbError,
    Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TableStatus {
    Free,
    Occupied,
    Reserved,
    Inactive,
}

impl TableStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TableStatus::Free => "free",
            TableStatus::Occupied => "occupied",
            TableStatus::Reserved => "reserved",
            TableStatus::Inactive => "inactive",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "free" => Some(TableStatus::Free),
            "occupied" => Some(TableStatus::Occupied),
            "reserved" => Some(TableStatus::Reserved),
            "inactive" => Some(TableStatus::Inactive),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    DineIn,
    Takeaway,
    Aggregator,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionKind::DineIn => "dine_in",
            SessionKind::Takeaway => "takeaway",
            SessionKind::Aggregator => "aggregator",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "dine_in" => Some(SessionKind::DineIn),
            "takeaway" => Some(SessionKind::Takeaway),
            "aggregator" => Some(SessionKind::Aggregator),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Open,
    Billed,
    Cancelled,
}

impl SessionStatus {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "open" => Some(SessionStatus::Open),
            "billed" => Some(SessionStatus::Billed),
            "cancelled" => Some(SessionStatus::Cancelled),
            _ => None,
        }
    }
}

fn parse_or_invalid<T>(value: &str, parse: fn(&str) -> Option<T>, what: &str) -> Result<T> {
    parse(value).ok_or_else(|| DbError::Invalid(format!("unknown {what} {value:?}")))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiningTable {
    pub id: i64,
    pub name: String,
    pub seats: i64,
    pub status: TableStatus,
    pub open_session_id: Option<i64>,
    pub opened_at: Option<String>,
    pub line_count: i64,
    pub items_subtotal_paise: i64,
}

pub fn add_dining_table(conn: &Connection, name: &str, seats: i64) -> Result<i64> {
    let name = require_name(name, "table name")?;
    if seats <= 0 {
        return invalid("seats must be positive");
    }
    conn.execute(
        "INSERT INTO dining_tables (name, seats) VALUES (?1, ?2)",
        params![name, seats],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn update_dining_table(conn: &Connection, table_id: i64, name: &str, seats: i64) -> Result<()> {
    let name = require_name(name, "table name")?;
    if seats <= 0 {
        return invalid("seats must be positive");
    }
    let changed = conn.execute(
        "UPDATE dining_tables SET name = ?2, seats = ?3 WHERE id = ?1",
        params![table_id, name, seats],
    )?;
    if changed == 0 {
        return invalid(format!("table {table_id} does not exist"));
    }
    Ok(())
}

fn open_session_on_table(conn: &Connection, table_id: i64) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM order_sessions WHERE table_id = ?1 AND status = 'open'",
            params![table_id],
            |row| row.get(0),
        )
        .optional()?)
}

fn table_status(conn: &Connection, table_id: i64) -> Result<TableStatus> {
    let status: Option<String> = conn
        .query_row(
            "SELECT status FROM dining_tables WHERE id = ?1",
            params![table_id],
            |row| row.get(0),
        )
        .optional()?;
    match status {
        Some(status) => parse_or_invalid(&status, TableStatus::parse, "table status"),
        None => invalid(format!("table {table_id} does not exist")),
    }
}

/// Sets a table to free, reserved or inactive. `occupied` is only ever set by
/// opening a dine-in session, and a table with an open session can't change.
pub fn set_table_status(conn: &Connection, table_id: i64, status: TableStatus) -> Result<()> {
    if status == TableStatus::Occupied {
        return invalid("a table becomes occupied by opening a dine-in session");
    }
    table_status(conn, table_id)?;
    if open_session_on_table(conn, table_id)?.is_some() {
        return invalid("this table has an open session; bill or cancel it first");
    }
    conn.execute(
        "UPDATE dining_tables SET status = ?2 WHERE id = ?1",
        params![table_id, status.as_str()],
    )?;
    Ok(())
}

pub fn list_dining_tables(conn: &Connection) -> Result<Vec<DiningTable>> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.name, t.seats, t.status, s.id, s.opened_at,
                (SELECT COUNT(*) FROM order_lines l WHERE l.session_id = s.id),
                (SELECT COALESCE(SUM(line_total_paise), 0) FROM order_lines l WHERE l.session_id = s.id)
         FROM dining_tables t
         LEFT JOIN order_sessions s ON s.table_id = t.id AND s.status = 'open'
         ORDER BY t.name COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(3)?,
            DiningTable {
                id: row.get(0)?,
                name: row.get(1)?,
                seats: row.get(2)?,
                status: TableStatus::Free,
                open_session_id: row.get(4)?,
                opened_at: row.get(5)?,
                line_count: row.get(6)?,
                items_subtotal_paise: row.get(7)?,
            },
        ))
    })?;
    let mut tables = Vec::new();
    for row in rows {
        let (status, mut table) = row?;
        table.status = parse_or_invalid(&status, TableStatus::parse, "table status")?;
        tables.push(table);
    }
    Ok(tables)
}

pub fn open_session(
    conn: &Connection,
    kind: SessionKind,
    table_id: Option<i64>,
    now: &str,
) -> Result<i64> {
    require_timestamp(now)?;
    match (kind, table_id) {
        (SessionKind::DineIn, None) => return invalid("a dine-in session needs a table"),
        (SessionKind::Aggregator, Some(_)) => {
            return invalid("an aggregator session cannot have a table")
        }
        (SessionKind::Takeaway, Some(_)) => {
            return invalid("a takeaway session cannot have a table")
        }
        _ => {}
    }
    let operations = load_operation_settings(conn)?;
    match kind {
        SessionKind::DineIn if !operations.dine_in_enabled => {
            return invalid("dine-in orders are turned off in Settings")
        }
        SessionKind::Takeaway if !operations.takeaway_enabled => {
            return invalid("takeaway orders are turned off in Settings")
        }
        _ => {}
    }

    let tx = conn.unchecked_transaction()?;
    if let Some(table_id) = table_id {
        match table_status(&tx, table_id)? {
            TableStatus::Inactive => return invalid("this table is inactive"),
            TableStatus::Occupied => return invalid("this table already has an open session"),
            TableStatus::Free | TableStatus::Reserved => {}
        }
        if open_session_on_table(&tx, table_id)?.is_some() {
            return invalid("this table already has an open session");
        }
    }
    tx.execute(
        "INSERT INTO order_sessions (kind, table_id, opened_at) VALUES (?1, ?2, ?3)",
        params![kind.as_str(), table_id, now],
    )?;
    let session_id = tx.last_insert_rowid();
    if let Some(table_id) = table_id {
        tx.execute(
            "UPDATE dining_tables SET status = 'occupied' WHERE id = ?1",
            params![table_id],
        )?;
    }
    tx.commit()?;
    Ok(session_id)
}

/// Returns the kind of an open session, or an error if it's missing or closed.
pub(super) fn require_open_session(conn: &Connection, session_id: i64) -> Result<SessionKind> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT kind, status FROM order_sessions WHERE id = ?1",
            params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((kind, status)) = row else {
        return invalid(format!("session {session_id} does not exist"));
    };
    if status != "open" {
        return invalid(format!("session {session_id} is {status}, not open"));
    }
    parse_or_invalid(&kind, SessionKind::parse, "session kind")
}

pub(super) fn release_table(conn: &Connection, session_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE dining_tables SET status = 'free'
         WHERE status = 'occupied'
           AND id = (SELECT table_id FROM order_sessions WHERE id = ?1)",
        params![session_id],
    )?;
    Ok(())
}

pub(super) fn session_line_totals(conn: &Connection, session_id: i64) -> Result<Vec<i64>> {
    let mut stmt =
        conn.prepare("SELECT line_total_paise FROM order_lines WHERE session_id = ?1 ORDER BY id")?;
    let rows = stmt.query_map(params![session_id], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn require_quantity(quantity: i64) -> Result<()> {
    if quantity <= 0 {
        invalid("quantity must be positive")
    } else {
        Ok(())
    }
}

fn line_total(quantity: i64, unit_price_paise: i64) -> Result<i64> {
    quantity
        .checked_mul(unit_price_paise)
        .ok_or_else(|| DbError::Invalid("line total is too large".into()))
}

/// Adds a free-text line at the given price.
pub fn add_order_line(
    conn: &Connection,
    session_id: i64,
    item_name: &str,
    quantity: i64,
    unit_price_paise: i64,
    now: &str,
) -> Result<i64> {
    require_timestamp(now)?;
    let item_name = require_name(item_name, "item name")?;
    require_quantity(quantity)?;
    if unit_price_paise < 0 {
        return invalid("unit price cannot be negative");
    }
    let total = line_total(quantity, unit_price_paise)?;
    require_open_session(conn, session_id)?;
    conn.execute(
        "INSERT INTO order_lines (session_id, item_name, quantity, unit_price_paise, line_total_paise, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![session_id, item_name, quantity, unit_price_paise, total, now],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Adds a menu item, copying its current name and price onto the line. If the
/// session already has a line for the same item at the same price, its
/// quantity is increased instead.
pub fn add_menu_item_to_session(
    conn: &Connection,
    session_id: i64,
    menu_item_id: i64,
    quantity: i64,
    now: &str,
) -> Result<i64> {
    require_timestamp(now)?;
    require_quantity(quantity)?;
    let tx = conn.unchecked_transaction()?;
    require_open_session(&tx, session_id)?;
    let item = get_menu_item(&tx, menu_item_id)?;
    if !item.active {
        return invalid(format!("{} is not active on the menu", item.name));
    }

    let existing: Option<(i64, i64)> = tx
        .query_row(
            "SELECT id, quantity FROM order_lines
             WHERE session_id = ?1 AND menu_item_id = ?2 AND item_name = ?3 AND unit_price_paise = ?4
             ORDER BY id LIMIT 1",
            params![session_id, item.id, item.name, item.price_paise],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    let line_id = match existing {
        Some((line_id, current)) => {
            let quantity = current
                .checked_add(quantity)
                .ok_or_else(|| DbError::Invalid("quantity is too large".into()))?;
            let total = line_total(quantity, item.price_paise)?;
            tx.execute(
                "UPDATE order_lines SET quantity = ?2, line_total_paise = ?3 WHERE id = ?1",
                params![line_id, quantity, total],
            )?;
            line_id
        }
        None => {
            let total = line_total(quantity, item.price_paise)?;
            tx.execute(
                "INSERT INTO order_lines
                    (session_id, menu_item_id, item_name, quantity, unit_price_paise, line_total_paise, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![session_id, item.id, item.name, quantity, item.price_paise, total, now],
            )?;
            tx.last_insert_rowid()
        }
    };
    tx.commit()?;
    Ok(line_id)
}

fn line_session_and_price(conn: &Connection, line_id: i64) -> Result<(i64, i64)> {
    let row = conn
        .query_row(
            "SELECT session_id, unit_price_paise FROM order_lines WHERE id = ?1",
            params![line_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match row {
        Some(row) => Ok(row),
        None => invalid(format!("order line {line_id} does not exist")),
    }
}

pub fn set_line_quantity(conn: &Connection, line_id: i64, quantity: i64) -> Result<()> {
    require_quantity(quantity)?;
    let (session_id, unit_price) = line_session_and_price(conn, line_id)?;
    require_open_session(conn, session_id)?;
    let total = line_total(quantity, unit_price)?;
    conn.execute(
        "UPDATE order_lines SET quantity = ?2, line_total_paise = ?3 WHERE id = ?1",
        params![line_id, quantity, total],
    )?;
    Ok(())
}

pub fn remove_order_line(conn: &Connection, line_id: i64) -> Result<()> {
    let (session_id, _) = line_session_and_price(conn, line_id)?;
    require_open_session(conn, session_id)?;
    conn.execute("DELETE FROM order_lines WHERE id = ?1", params![line_id])?;
    Ok(())
}

/// Cancels an open session and frees its table. A reason is required when
/// the session has any lines, unless turned off in Settings.
pub fn cancel_session(
    conn: &Connection,
    session_id: i64,
    reason: Option<&str>,
    now: &str,
) -> Result<()> {
    require_timestamp(now)?;
    let reason = reason.map(str::trim).filter(|r| !r.is_empty());
    let tx = conn.unchecked_transaction()?;
    require_open_session(&tx, session_id)?;
    let has_lines = !session_line_totals(&tx, session_id)?.is_empty();
    let reason_required = load_operation_settings(&tx)?.cancel_reason_required;
    if has_lines && reason_required && reason.is_none() {
        return invalid("cancelling a session with items needs a reason");
    }
    tx.execute(
        "UPDATE order_sessions SET status = 'cancelled', closed_at = ?2, cancel_reason = ?3 WHERE id = ?1",
        params![session_id, now, reason],
    )?;
    release_table(&tx, session_id)?;
    tx.commit()?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderLine {
    pub id: i64,
    pub menu_item_id: Option<i64>,
    pub item_name: String,
    pub quantity: i64,
    pub unit_price_paise: i64,
    pub line_total_paise: i64,
}

pub fn list_order_lines(conn: &Connection, session_id: i64) -> Result<Vec<OrderLine>> {
    let mut stmt = conn.prepare(
        "SELECT id, menu_item_id, item_name, quantity, unit_price_paise, line_total_paise
         FROM order_lines WHERE session_id = ?1 ORDER BY id",
    )?;
    let rows = stmt.query_map(params![session_id], |row| {
        Ok(OrderLine {
            id: row.get(0)?,
            menu_item_id: row.get(1)?,
            item_name: row.get(2)?,
            quantity: row.get(3)?,
            unit_price_paise: row.get(4)?,
            line_total_paise: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionView {
    pub id: i64,
    pub kind: SessionKind,
    pub status: SessionStatus,
    pub table_id: Option<i64>,
    pub table_name: Option<String>,
    pub opened_at: String,
    pub closed_at: Option<String>,
    pub cancel_reason: Option<String>,
    pub bill_id: Option<i64>,
    pub items_subtotal_paise: i64,
    pub lines: Vec<OrderLine>,
}

pub fn get_session(conn: &Connection, session_id: i64) -> Result<SessionView> {
    let row = conn
        .query_row(
            "SELECT s.kind, s.status, s.table_id, t.name, s.opened_at, s.closed_at, s.cancel_reason,
                    (SELECT b.id FROM bills b WHERE b.session_id = s.id)
             FROM order_sessions s LEFT JOIN dining_tables t ON t.id = s.table_id
             WHERE s.id = ?1",
            params![session_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((kind, status, table_id, table_name, opened_at, closed_at, cancel_reason, bill_id)) =
        row
    else {
        return invalid(format!("session {session_id} does not exist"));
    };
    let lines = list_order_lines(conn, session_id)?;
    Ok(SessionView {
        id: session_id,
        kind: parse_or_invalid(&kind, SessionKind::parse, "session kind")?,
        status: parse_or_invalid(&status, SessionStatus::parse, "session status")?,
        table_id,
        table_name,
        opened_at,
        closed_at,
        cancel_reason,
        bill_id,
        items_subtotal_paise: lines.iter().map(|l| l.line_total_paise).sum(),
        lines,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionSummary {
    pub id: i64,
    pub kind: SessionKind,
    pub table_name: Option<String>,
    pub opened_at: String,
    pub line_count: i64,
    pub items_subtotal_paise: i64,
}

pub fn list_open_sessions(conn: &Connection) -> Result<Vec<SessionSummary>> {
    let mut stmt = conn.prepare(
        "SELECT s.id, s.kind, t.name, s.opened_at,
                (SELECT COUNT(*) FROM order_lines l WHERE l.session_id = s.id),
                (SELECT COALESCE(SUM(line_total_paise), 0) FROM order_lines l WHERE l.session_id = s.id)
         FROM order_sessions s LEFT JOIN dining_tables t ON t.id = s.table_id
         WHERE s.status = 'open'
         ORDER BY s.opened_at, s.id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(1)?,
            SessionSummary {
                id: row.get(0)?,
                kind: SessionKind::Takeaway,
                table_name: row.get(2)?,
                opened_at: row.get(3)?,
                line_count: row.get(4)?,
                items_subtotal_paise: row.get(5)?,
            },
        ))
    })?;
    let mut sessions = Vec::new();
    for row in rows {
        let (kind, mut summary) = row?;
        summary.kind = parse_or_invalid(&kind, SessionKind::parse, "session kind")?;
        sessions.push(summary);
    }
    Ok(sessions)
}

fn table_name(conn: &Connection, table_id: i64) -> Result<String> {
    conn.query_row(
        "SELECT name FROM dining_tables WHERE id = ?1",
        params![table_id],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| DbError::Invalid(format!("table {table_id} does not exist")))
}

fn dine_in_table(conn: &Connection, session_id: i64) -> Result<i64> {
    if require_open_session(conn, session_id)? != SessionKind::DineIn {
        return invalid("only a dine-in order can be moved or merged");
    }
    conn.query_row(
        "SELECT table_id FROM order_sessions WHERE id = ?1",
        params![session_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

/// Moves an open dine-in order to a free table. Returns the kitchen note KOT
/// when KOTs are on.
pub fn move_session(
    conn: &Connection,
    session_id: i64,
    table_id: i64,
    now: &str,
) -> Result<Option<i64>> {
    require_timestamp(now)?;
    let tx = conn.unchecked_transaction()?;
    let from_id = dine_in_table(&tx, session_id)?;
    if from_id == table_id {
        return invalid("the order is already on that table");
    }
    match table_status(&tx, table_id)? {
        TableStatus::Free => {}
        TableStatus::Reserved => return invalid("that table is reserved"),
        TableStatus::Occupied => return invalid("that table already has an open order"),
        TableStatus::Inactive => return invalid("that table is inactive"),
    }
    let from = table_name(&tx, from_id)?;
    let to = table_name(&tx, table_id)?;
    tx.execute(
        "UPDATE order_sessions SET table_id = ?2 WHERE id = ?1",
        params![session_id, table_id],
    )?;
    tx.execute(
        "UPDATE dining_tables SET status = 'free' WHERE id = ?1 AND status = 'occupied'",
        params![from_id],
    )?;
    tx.execute(
        "UPDATE dining_tables SET status = 'occupied' WHERE id = ?1",
        params![table_id],
    )?;
    let note = super::record_kot_note(&tx, session_id, &format!("{from} moved to {to}"), now)?;
    tx.commit()?;
    Ok(note)
}

/// Adds `from_session`'s items to `into_session`, closes the first order as
/// merged, and frees its table. Returns the destination session and the
/// kitchen note KOT when KOTs are on.
pub fn merge_sessions(
    conn: &Connection,
    from_session: i64,
    into_session: i64,
    now: &str,
) -> Result<(i64, Option<i64>)> {
    require_timestamp(now)?;
    if from_session == into_session {
        return invalid("choose a different table to merge with");
    }
    let tx = conn.unchecked_transaction()?;
    let from_table = dine_in_table(&tx, from_session)?;
    let into_table = dine_in_table(&tx, into_session)?;
    let from_name = table_name(&tx, from_table)?;
    let into_name = table_name(&tx, into_table)?;

    let lines = list_order_lines(&tx, from_session)?;
    for line in &lines {
        let existing: Option<(i64, i64)> = tx
            .query_row(
                "SELECT id, quantity FROM order_lines
                 WHERE session_id = ?1 AND menu_item_id IS ?2 AND item_name = ?3
                   AND unit_price_paise = ?4
                 ORDER BY id LIMIT 1",
                params![into_session, line.menu_item_id, line.item_name, line.unit_price_paise],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match existing {
            Some((id, quantity)) => {
                let quantity = quantity + line.quantity;
                let total = quantity
                    .checked_mul(line.unit_price_paise)
                    .ok_or_else(|| DbError::Invalid("line total is too large".into()))?;
                tx.execute(
                    "UPDATE order_lines SET quantity = ?2, line_total_paise = ?3 WHERE id = ?1",
                    params![id, quantity, total],
                )?;
                tx.execute("DELETE FROM order_lines WHERE id = ?1", params![line.id])?;
            }
            None => {
                tx.execute(
                    "UPDATE order_lines SET session_id = ?2 WHERE id = ?1",
                    params![line.id, into_session],
                )?;
            }
        }
    }

    // Carry what the kitchen already received for the first table, so the
    // merged order does not send those items again.
    let sent = super::kot_sent_quantities(&tx, from_session)?;
    if !sent.is_empty() {
        super::insert_kot(
            &tx,
            into_session,
            Some(&format!("Already sent on {from_name}")),
            &sent,
            now,
        )?;
    }

    tx.execute(
        "UPDATE order_sessions SET status = 'cancelled', closed_at = ?2, cancel_reason = ?3
         WHERE id = ?1",
        params![from_session, now, format!("Merged into {into_name}")],
    )?;
    release_table(&tx, from_session)?;
    let note = super::record_kot_note(
        &tx,
        into_session,
        &format!("{from_name} merged into {into_name}"),
        now,
    )?;
    tx.commit()?;
    Ok((into_session, note))
}

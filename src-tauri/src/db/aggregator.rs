//! Swiggy, Zomato and other aggregator orders. Sales are recorded only when
//! the order is delivered, with no restaurant GST.

use super::{
    add_order_line, cancel_session, create_kot, finalize_aggregator_sale, invalid, load_operation_settings,
    open_session, require_name, require_timestamp, DbError, Result, SessionKind,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const STATUSES: &[&str] = &[
    "received",
    "accepted",
    "preparing",
    "ready",
    "picked_up",
    "delivered",
    "cancelled",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AggregatorChannel {
    pub code: String,
    pub label: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregatorLineInput {
    pub external_id: Option<String>,
    pub item_name: String,
    pub quantity: i64,
    pub unit_price_paise: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregatorOrderInput {
    pub channel: String,
    pub external_order_id: String,
    pub lines: Vec<AggregatorLineInput>,
    /// When omitted, the food value is the sum of the lines.
    pub food_value_paise: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AggregatorOrderLine {
    pub id: i64,
    pub external_id: Option<String>,
    pub item_name: String,
    pub kitchen_name: String,
    pub menu_item_id: Option<i64>,
    pub quantity: i64,
    pub unit_price_paise: i64,
    pub line_total_paise: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AggregatorOrder {
    pub id: i64,
    pub channel: String,
    pub channel_label: String,
    pub external_order_id: String,
    pub session_id: Option<i64>,
    pub status: String,
    pub food_value_paise: i64,
    pub food_value_overridden: bool,
    pub received_at: String,
    pub lines: Vec<AggregatorOrderLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregatorLinkSettings {
    pub enabled: bool,
    pub port: i64,
    pub pairing_code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MenuMapping {
    pub id: i64,
    pub channel: String,
    pub external_id: String,
    pub external_name: String,
    pub menu_item_id: i64,
    pub menu_item_name: String,
}

pub fn list_aggregator_channels(conn: &Connection, enabled_only: bool) -> Result<Vec<AggregatorChannel>> {
    let mut stmt = conn.prepare(
        "SELECT code, label, enabled FROM aggregator_channels
         WHERE ?1 = 0 OR enabled = 1
         ORDER BY label",
    )?;
    let rows = stmt.query_map(params![enabled_only], |row| {
        Ok(AggregatorChannel {
            code: row.get(0)?,
            label: row.get(1)?,
            enabled: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn set_aggregator_channel_enabled(conn: &Connection, code: &str, enabled: bool) -> Result<()> {
    let changed = conn.execute(
        "UPDATE aggregator_channels SET enabled = ?2 WHERE code = ?1",
        params![code, enabled],
    )?;
    if changed == 0 {
        return invalid(format!("unknown aggregator channel {code:?}"));
    }
    Ok(())
}

pub fn add_aggregator_channel(conn: &Connection, label: &str) -> Result<String> {
    let label = require_name(label, "channel name")?;
    let mut code = String::new();
    for c in label.to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            code.push(c);
        } else if !code.ends_with('_') && !code.is_empty() {
            code.push('_');
        }
    }
    let code = code.trim_matches('_').to_string();
    if code.is_empty() || code.len() > 32 {
        return invalid("channel name must contain letters or digits");
    }
    conn.execute(
        "INSERT INTO aggregator_channels (code, label, enabled) VALUES (?1, ?2, 1)",
        params![code, label],
    )
    .map_err(|err| match err {
        rusqlite::Error::SqliteFailure(_, Some(message)) if message.contains("UNIQUE") => {
            DbError::Invalid(format!("a channel named {label} already exists"))
        }
        other => other.into(),
    })?;
    Ok(code)
}

pub fn load_aggregator_link(conn: &Connection) -> Result<AggregatorLinkSettings> {
    Ok(conn.query_row(
        "SELECT enabled, port, pairing_code FROM aggregator_link WHERE id = 1",
        [],
        |row| {
            Ok(AggregatorLinkSettings {
                enabled: row.get(0)?,
                port: row.get(1)?,
                pairing_code: row.get(2)?,
            })
        },
    )?)
}

pub fn save_aggregator_link(conn: &Connection, settings: &AggregatorLinkSettings) -> Result<()> {
    if !(1024..=65535).contains(&settings.port) {
        return invalid("the tablet port must be between 1024 and 65535");
    }
    let code = settings.pairing_code.trim();
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return invalid("the pairing code must be 6 digits");
    }
    conn.execute(
        "UPDATE aggregator_link SET enabled = ?1, port = ?2, pairing_code = ?3 WHERE id = 1",
        params![settings.enabled, settings.port, code],
    )?;
    Ok(())
}

/// Replaces the placeholder pairing code created by the migration.
pub fn ensure_pairing_code(conn: &Connection) -> Result<String> {
    let current = load_aggregator_link(conn)?;
    if current.pairing_code != "000000" {
        return Ok(current.pairing_code);
    }
    let code = new_pairing_code();
    conn.execute(
        "UPDATE aggregator_link SET pairing_code = ?1 WHERE id = 1",
        params![code],
    )?;
    Ok(code)
}

pub fn new_pairing_code() -> String {
    let mut bytes = [0u8; 4];
    if getrandom::fill(&mut bytes).is_err() {
        bytes = [1, 2, 3, 4];
    }
    let value = u32::from_le_bytes(bytes) % 1_000_000;
    let code = format!("{value:06}");
    if code == "000000" {
        "000001".into()
    } else {
        code
    }
}

pub fn list_menu_mappings(conn: &Connection) -> Result<Vec<MenuMapping>> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.channel, m.external_id, m.external_name, m.menu_item_id, i.name
         FROM menu_item_map m
         JOIN menu_items i ON i.id = m.menu_item_id
         ORDER BY m.channel, m.external_name, m.external_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(MenuMapping {
            id: row.get(0)?,
            channel: row.get(1)?,
            external_id: row.get(2)?,
            external_name: row.get(3)?,
            menu_item_id: row.get(4)?,
            menu_item_name: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn save_menu_mapping(
    conn: &Connection,
    channel: &str,
    external_id: &str,
    external_name: &str,
    menu_item_id: i64,
) -> Result<()> {
    require_channel(conn, channel, false)?;
    let external_id = require_name(external_id, "aggregator item id")?;
    let external_name = external_name.trim();
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM menu_items WHERE id = ?1)",
        params![menu_item_id],
        |row| row.get(0),
    )?;
    if !exists {
        return invalid("that menu item does not exist");
    }
    conn.execute(
        "INSERT INTO menu_item_map (channel, external_id, external_name, menu_item_id)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (channel, external_id) DO UPDATE SET
            external_name = excluded.external_name,
            menu_item_id = excluded.menu_item_id",
        params![channel, external_id, external_name, menu_item_id],
    )?;
    Ok(())
}

pub fn delete_menu_mapping(conn: &Connection, mapping_id: i64) -> Result<()> {
    let changed = conn.execute("DELETE FROM menu_item_map WHERE id = ?1", params![mapping_id])?;
    if changed == 0 {
        return invalid("that menu mapping does not exist");
    }
    Ok(())
}

pub fn receive_aggregator_order(
    conn: &Connection,
    input: &AggregatorOrderInput,
    now: &str,
) -> Result<AggregatorOrder> {
    require_timestamp(now)?;
    let channel = require_channel(conn, input.channel.trim(), true)?;
    let external_order_id = require_name(&input.external_order_id, "aggregator order number")?;
    if input.lines.is_empty() {
        return invalid("an aggregator order needs at least one item");
    }

    let mut lines = Vec::new();
    let mut sum = 0i64;
    for line in &input.lines {
        let item_name = require_name(&line.item_name, "item name")?;
        if line.quantity <= 0 {
            return invalid("quantity must be at least 1");
        }
        if line.unit_price_paise < 0 {
            return invalid("item price cannot be negative");
        }
        let total = line
            .quantity
            .checked_mul(line.unit_price_paise)
            .ok_or_else(|| DbError::Invalid("line total is too large".into()))?;
        sum = sum
            .checked_add(total)
            .ok_or_else(|| DbError::Invalid("food value is too large".into()))?;
        let external_id = line
            .external_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let mapped = lookup_mapping(conn, &channel, external_id.as_deref(), &item_name)?;
        lines.push((external_id, item_name, mapped, line.quantity, line.unit_price_paise, total));
    }

    let (food_value, overridden) = match input.food_value_paise {
        Some(value) if value < 0 => return invalid("food value cannot be negative"),
        Some(value) => (value, value != sum),
        None => (sum, false),
    };

    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO aggregator_orders
            (channel, external_order_id, status, food_value_paise, food_value_overridden, received_at)
         VALUES (?1, ?2, 'received', ?3, ?4, ?5)",
        params![channel, external_order_id, food_value, overridden, now],
    )
    .map_err(|err| match err {
        rusqlite::Error::SqliteFailure(_, Some(message)) if message.contains("UNIQUE") => {
            DbError::Invalid(format!(
                "order {external_order_id} is already recorded for this channel"
            ))
        }
        other => other.into(),
    })?;
    let order_id = tx.last_insert_rowid();
    for (external_id, item_name, mapped, quantity, price, total) in lines {
        tx.execute(
            "INSERT INTO aggregator_order_lines
                (order_id, external_id, item_name, menu_item_id, quantity, unit_price_paise, line_total_paise)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![order_id, external_id, item_name, mapped, quantity, price, total],
        )?;
    }
    tx.commit()?;
    get_aggregator_order(conn, order_id)
}

pub fn set_aggregator_food_value(conn: &Connection, order_id: i64, food_value_paise: i64) -> Result<()> {
    if food_value_paise < 0 {
        return invalid("food value cannot be negative");
    }
    let order = get_aggregator_order(conn, order_id)?;
    if matches!(order.status.as_str(), "delivered" | "cancelled") {
        return invalid("this order can no longer be changed");
    }
    let sum: i64 = order.lines.iter().map(|line| line.line_total_paise).sum();
    conn.execute(
        "UPDATE aggregator_orders SET food_value_paise = ?2, food_value_overridden = ?3 WHERE id = ?1",
        params![order_id, food_value_paise, food_value_paise != sum],
    )?;
    Ok(())
}

/// Accepts the order, opens a kitchen session, and sends a KOT when KOTs are on.
/// Returns the KOT id when one was recorded.
pub fn accept_aggregator_order(conn: &Connection, order_id: i64, now: &str) -> Result<Option<i64>> {
    require_timestamp(now)?;
    let order = get_aggregator_order(conn, order_id)?;
    if order.status != "received" {
        return invalid("only a received order can be accepted");
    }
    let session_id = open_session(conn, SessionKind::Aggregator, None, now)?;
    for line in &order.lines {
        let line_id = add_order_line(
            conn,
            session_id,
            &line.kitchen_name,
            line.quantity,
            line.unit_price_paise,
            now,
        )?;
        if let Some(menu_item_id) = line.menu_item_id {
            conn.execute(
                "UPDATE order_lines SET menu_item_id = ?2 WHERE id = ?1",
                params![line_id, menu_item_id],
            )?;
        }
    }
    conn.execute(
        "UPDATE aggregator_orders SET status = 'accepted', session_id = ?2 WHERE id = ?1",
        params![order_id, session_id],
    )?;
    if load_operation_settings(conn)?.kot_enabled {
        let kot = create_kot(conn, session_id, now)?;
        Ok(Some(kot.id))
    } else {
        Ok(None)
    }
}

pub fn advance_aggregator_order(conn: &Connection, order_id: i64, now: &str) -> Result<AggregatorOrder> {
    require_timestamp(now)?;
    let order = get_aggregator_order(conn, order_id)?;
    let next = match order.status.as_str() {
        "accepted" => "preparing",
        "preparing" => "ready",
        "ready" => "picked_up",
        "picked_up" => "delivered",
        other => {
            return invalid(format!("an order that is {other} cannot move to the next step"));
        }
    };
    if next == "delivered" {
        let session_id = order
            .session_id
            .ok_or_else(|| DbError::Invalid("this order has no kitchen session".into()))?;
        finalize_aggregator_sale(conn, session_id, order.food_value_paise, now)?;
    }
    conn.execute(
        "UPDATE aggregator_orders SET status = ?2 WHERE id = ?1",
        params![order_id, next],
    )?;
    get_aggregator_order(conn, order_id)
}

pub fn cancel_aggregator_order(
    conn: &Connection,
    order_id: i64,
    reason: Option<&str>,
    now: &str,
) -> Result<()> {
    require_timestamp(now)?;
    let order = get_aggregator_order(conn, order_id)?;
    if matches!(order.status.as_str(), "delivered" | "cancelled") {
        return invalid("this order can no longer be cancelled");
    }
    if let Some(session_id) = order.session_id {
        cancel_session(conn, session_id, reason, now)?;
    } else if load_operation_settings(conn)?.cancel_reason_required
        && reason.map(str::trim).unwrap_or("").is_empty()
    {
        return invalid("cancelling an order needs a reason");
    }
    conn.execute(
        "UPDATE aggregator_orders SET status = 'cancelled' WHERE id = ?1",
        params![order_id],
    )?;
    Ok(())
}

pub fn list_aggregator_orders(conn: &Connection, include_closed: bool) -> Result<Vec<AggregatorOrder>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM aggregator_orders
         WHERE ?1 = 1 OR status NOT IN ('delivered', 'cancelled')
         ORDER BY received_at DESC, id DESC
         LIMIT 200",
    )?;
    let ids = stmt
        .query_map(params![include_closed], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ids.into_iter().map(|id| get_aggregator_order(conn, id)).collect()
}

pub fn get_aggregator_order(conn: &Connection, order_id: i64) -> Result<AggregatorOrder> {
    let mut order = conn
        .query_row(
            "SELECT o.id, o.channel, c.label, o.external_order_id, o.session_id, o.status,
                    o.food_value_paise, o.food_value_overridden, o.received_at
             FROM aggregator_orders o
             JOIN aggregator_channels c ON c.code = o.channel
             WHERE o.id = ?1",
            params![order_id],
            |row| {
                Ok(AggregatorOrder {
                    id: row.get(0)?,
                    channel: row.get(1)?,
                    channel_label: row.get(2)?,
                    external_order_id: row.get(3)?,
                    session_id: row.get(4)?,
                    status: row.get(5)?,
                    food_value_paise: row.get(6)?,
                    food_value_overridden: row.get(7)?,
                    received_at: row.get(8)?,
                    lines: Vec::new(),
                })
            },
        )
        .optional()?
        .ok_or_else(|| DbError::Invalid(format!("aggregator order {order_id} does not exist")))?;
    if !STATUSES.contains(&order.status.as_str()) {
        return invalid(format!("unknown aggregator status {:?}", order.status));
    }
    let mut stmt = conn.prepare(
        "SELECT l.id, l.external_id, l.item_name, l.menu_item_id, l.quantity, l.unit_price_paise,
                l.line_total_paise, i.name
         FROM aggregator_order_lines l
         LEFT JOIN menu_items i ON i.id = l.menu_item_id
         WHERE l.order_id = ?1
         ORDER BY l.id",
    )?;
    let rows = stmt.query_map(params![order_id], |row| {
        let item_name: String = row.get(2)?;
        let menu_name: Option<String> = row.get(7)?;
        Ok(AggregatorOrderLine {
            id: row.get(0)?,
            external_id: row.get(1)?,
            kitchen_name: menu_name.clone().unwrap_or_else(|| item_name.clone()),
            item_name,
            menu_item_id: row.get(3)?,
            quantity: row.get(4)?,
            unit_price_paise: row.get(5)?,
            line_total_paise: row.get(6)?,
        })
    })?;
    order.lines = rows.collect::<rusqlite::Result<_>>()?;
    Ok(order)
}

/// A live order feed the POS checks on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AggregatorConnection {
    pub channel: String,
    pub channel_label: String,
    pub url: String,
    pub enabled: bool,
    pub interval_seconds: i64,
    pub last_checked_at: Option<String>,
    pub last_error: Option<String>,
    /// Whether an API key is saved on this computer.
    pub has_api_key: bool,
}

pub fn list_aggregator_connections(conn: &Connection) -> Result<Vec<AggregatorConnection>> {
    let mut stmt = conn.prepare(
        "SELECT c.code, c.label, COALESCE(x.url, ''), COALESCE(x.enabled, 0),
                COALESCE(x.interval_seconds, 30), x.last_checked_at, x.last_error
         FROM aggregator_channels c
         LEFT JOIN aggregator_connections x ON x.channel = c.code
         WHERE c.enabled = 1
         ORDER BY c.label",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(AggregatorConnection {
            channel: row.get(0)?,
            channel_label: row.get(1)?,
            url: row.get(2)?,
            enabled: row.get(3)?,
            interval_seconds: row.get(4)?,
            last_checked_at: row.get(5)?,
            last_error: row.get(6)?,
            has_api_key: false,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn save_aggregator_connection(
    conn: &Connection,
    channel: &str,
    url: &str,
    enabled: bool,
    interval_seconds: i64,
) -> Result<()> {
    let channel = require_channel(conn, channel, false)?;
    let url = url.trim();
    if !url.is_empty() || enabled {
        crate::feed::check_feed_url(url).map_err(DbError::Invalid)?;
    }
    if !(10..=3600).contains(&interval_seconds) {
        return invalid("check for orders every 10 to 3600 seconds");
    }
    conn.execute(
        "INSERT INTO aggregator_connections (channel, url, enabled, interval_seconds)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (channel) DO UPDATE SET url = excluded.url, enabled = excluded.enabled,
            interval_seconds = excluded.interval_seconds, last_error = NULL",
        params![channel, url, enabled, interval_seconds],
    )?;
    Ok(())
}

pub fn record_aggregator_check(
    conn: &Connection,
    channel: &str,
    error: Option<&str>,
    now: &str,
) -> Result<()> {
    require_timestamp(now)?;
    conn.execute(
        "UPDATE aggregator_connections SET last_checked_at = ?2, last_error = ?3 WHERE channel = ?1",
        params![channel, now, error],
    )?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FeedImport {
    pub added: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

/// Adds new orders from a feed. Orders already recorded are skipped, and one
/// bad order does not stop the rest.
pub fn import_feed_orders(
    conn: &Connection,
    channel: &str,
    orders: Vec<crate::feed::FeedOrder>,
    now: &str,
) -> Result<FeedImport> {
    require_timestamp(now)?;
    let channel = require_channel(conn, channel.trim(), true)?;
    let mut result = FeedImport::default();
    for order in orders {
        let id = order.external_order_id.trim().to_string();
        let known: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM aggregator_orders WHERE channel = ?1 AND external_order_id = ?2)",
            params![channel, id],
            |row| row.get(0),
        )?;
        if known {
            result.skipped += 1;
            continue;
        }
        let input = AggregatorOrderInput {
            channel: channel.clone(),
            external_order_id: id.clone(),
            lines: order.lines,
            food_value_paise: order.food_value_paise,
        };
        match receive_aggregator_order(conn, &input, now) {
            Ok(_) => result.added += 1,
            Err(DbError::Invalid(message)) => result.errors.push(format!("order {id}: {message}")),
            Err(other) => return Err(other),
        }
    }
    Ok(result)
}

fn require_channel(conn: &Connection, code: &str, must_be_enabled: bool) -> Result<String> {
    let row: Option<(String, bool)> = conn
        .query_row(
            "SELECT code, enabled FROM aggregator_channels WHERE code = ?1",
            params![code],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match row {
        Some((code, true)) => Ok(code),
        Some((_, false)) if must_be_enabled => invalid("this aggregator channel is turned off"),
        Some((code, false)) => Ok(code),
        None => invalid(format!("unknown aggregator channel {code:?}")),
    }
}

fn lookup_mapping(
    conn: &Connection,
    channel: &str,
    external_id: Option<&str>,
    item_name: &str,
) -> Result<Option<i64>> {
    if let Some(external_id) = external_id {
        let mapped = conn
            .query_row(
                "SELECT menu_item_id FROM menu_item_map WHERE channel = ?1 AND external_id = ?2",
                params![channel, external_id],
                |row| row.get(0),
            )
            .optional()?;
        if mapped.is_some() {
            return Ok(mapped);
        }
    }
    Ok(conn
        .query_row(
            "SELECT menu_item_id FROM menu_item_map
             WHERE channel = ?1 AND external_name = ?2 COLLATE NOCASE
             ORDER BY id LIMIT 1",
            params![channel, item_name],
            |row| row.get(0),
        )
        .optional()?)
}

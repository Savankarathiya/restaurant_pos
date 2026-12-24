use super::{
    invalid, load_operation_settings, require_open_session, require_timestamp, DbError, Result,
    SessionKind,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KotLine {
    pub item_name: String,
    /// Positive for newly ordered quantity, negative for reductions or removals.
    pub quantity_delta: i64,
}

/// A kitchen order ticket: what changed in a session since its previous KOT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kot {
    pub id: i64,
    pub session_id: i64,
    pub kot_number: i64,
    pub printed_at: String,
    pub kind: SessionKind,
    pub table_name: Option<String>,
    pub lines: Vec<KotLine>,
}

/// Quantities ordered so far minus what earlier KOTs already sent, per item
/// name, in the order items were first added.
pub fn pending_kot_lines(conn: &Connection, session_id: i64) -> Result<Vec<KotLine>> {
    let mut stmt = conn.prepare(
        "WITH current AS (
             SELECT item_name, SUM(quantity) AS qty, MIN(id) AS first_seen
             FROM order_lines WHERE session_id = ?1 GROUP BY item_name
         ),
         sent AS (
             SELECT kl.item_name, SUM(kl.quantity_delta) AS qty, MIN(kl.id) AS first_seen
             FROM kot_lines kl JOIN kots k ON k.id = kl.kot_id
             WHERE k.session_id = ?1 GROUP BY kl.item_name
         ),
         names AS (
             SELECT item_name, 0 AS src, first_seen FROM current
             UNION ALL
             SELECT item_name, 1 AS src, first_seen FROM sent
             WHERE item_name NOT IN (SELECT item_name FROM current)
         )
         SELECT n.item_name, COALESCE(c.qty, 0) - COALESCE(s.qty, 0)
         FROM names n
         LEFT JOIN current c ON c.item_name = n.item_name
         LEFT JOIN sent s ON s.item_name = n.item_name
         WHERE COALESCE(c.qty, 0) <> COALESCE(s.qty, 0)
         ORDER BY n.src, n.first_seen",
    )?;
    let rows = stmt.query_map(params![session_id], |row| {
        Ok(KotLine {
            item_name: row.get(0)?,
            quantity_delta: row.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Saves a KOT for everything not yet sent to the kitchen. Refuses when KOTs
/// are turned off or nothing changed.
pub fn create_kot(conn: &Connection, session_id: i64, now: &str) -> Result<Kot> {
    require_timestamp(now)?;
    if !load_operation_settings(conn)?.kot_enabled {
        return invalid("KOT printing is turned off in Settings");
    }
    let tx = conn.unchecked_transaction()?;
    require_open_session(&tx, session_id)?;
    let lines = pending_kot_lines(&tx, session_id)?;
    if lines.is_empty() {
        return invalid("nothing new to send to the kitchen");
    }
    let kot_number: i64 = tx.query_row(
        "SELECT COALESCE(MAX(kot_number), 0) + 1 FROM kots WHERE session_id = ?1",
        params![session_id],
        |row| row.get(0),
    )?;
    tx.execute(
        "INSERT INTO kots (session_id, kot_number, printed_at) VALUES (?1, ?2, ?3)",
        params![session_id, kot_number, now],
    )?;
    let kot_id = tx.last_insert_rowid();
    for line in &lines {
        tx.execute(
            "INSERT INTO kot_lines (kot_id, item_name, quantity_delta) VALUES (?1, ?2, ?3)",
            params![kot_id, line.item_name, line.quantity_delta],
        )?;
    }
    tx.commit()?;
    get_kot(conn, kot_id)
}

/// A stored KOT, for reprinting exactly as it was sent.
pub fn get_kot(conn: &Connection, kot_id: i64) -> Result<Kot> {
    let row = conn
        .query_row(
            "SELECT k.session_id, k.kot_number, k.printed_at, s.kind, t.name
             FROM kots k JOIN order_sessions s ON s.id = k.session_id
             LEFT JOIN dining_tables t ON t.id = s.table_id
             WHERE k.id = ?1",
            params![kot_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((session_id, kot_number, printed_at, kind, table_name)) = row else {
        return invalid(format!("KOT {kot_id} does not exist"));
    };
    let mut stmt = conn
        .prepare("SELECT item_name, quantity_delta FROM kot_lines WHERE kot_id = ?1 ORDER BY id")?;
    let lines = stmt
        .query_map(params![kot_id], |row| {
            Ok(KotLine {
                item_name: row.get(0)?,
                quantity_delta: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Kot {
        id: kot_id,
        session_id,
        kot_number,
        printed_at,
        kind: SessionKind::parse(&kind)
            .ok_or_else(|| DbError::Invalid(format!("unknown session kind {kind:?}")))?,
        table_name,
        lines,
    })
}

pub fn list_kots(conn: &Connection, session_id: i64) -> Result<Vec<Kot>> {
    let mut stmt = conn.prepare("SELECT id FROM kots WHERE session_id = ?1 ORDER BY kot_number")?;
    let ids: Vec<i64> = stmt
        .query_map(params![session_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    ids.into_iter().map(|id| get_kot(conn, id)).collect()
}

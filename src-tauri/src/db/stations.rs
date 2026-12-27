//! Kitchen stations: each menu category can print its KOT lines on its own
//! printer, such as a separate bar printer.

use super::settings::clean_printer;
use super::{invalid, require_name, DbError, Kot, KotLine, PrintSettings, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KitchenStation {
    pub id: i64,
    pub name: String,
    /// Empty means the default KOT printer.
    pub printer: String,
    pub active: bool,
}

/// One ticket to print for a KOT.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KotRoute {
    pub station_name: Option<String>,
    pub printer: String,
    pub lines: Vec<KotLine>,
}

fn duplicate(err: rusqlite::Error, name: &str) -> DbError {
    match err {
        rusqlite::Error::SqliteFailure(_, Some(message)) if message.contains("UNIQUE") => {
            DbError::Invalid(format!("a kitchen station named {name} already exists"))
        }
        other => other.into(),
    }
}

pub fn list_kitchen_stations(conn: &Connection) -> Result<Vec<KitchenStation>> {
    let mut stmt =
        conn.prepare("SELECT id, name, printer, active FROM kitchen_stations ORDER BY name")?;
    let rows = stmt.query_map([], |row| {
        Ok(KitchenStation {
            id: row.get(0)?,
            name: row.get(1)?,
            printer: row.get(2)?,
            active: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn add_kitchen_station(conn: &Connection, name: &str, printer: &str) -> Result<i64> {
    let name = require_name(name, "station name")?;
    let printer = clean_printer(printer)?;
    conn.execute(
        "INSERT INTO kitchen_stations (name, printer) VALUES (?1, ?2)",
        params![name, printer],
    )
    .map_err(|err| duplicate(err, &name))?;
    Ok(conn.last_insert_rowid())
}

pub fn update_kitchen_station(
    conn: &Connection,
    station_id: i64,
    name: &str,
    printer: &str,
    active: bool,
) -> Result<()> {
    let name = require_name(name, "station name")?;
    let printer = clean_printer(printer)?;
    let changed = conn
        .execute(
            "UPDATE kitchen_stations SET name = ?2, printer = ?3, active = ?4 WHERE id = ?1",
            params![station_id, name, printer, active],
        )
        .map_err(|err| duplicate(err, &name))?;
    if changed == 0 {
        return invalid("that kitchen station does not exist");
    }
    Ok(())
}

pub fn set_category_station(
    conn: &Connection,
    category_id: i64,
    station_id: Option<i64>,
) -> Result<()> {
    if let Some(id) = station_id {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM kitchen_stations WHERE id = ?1)",
            params![id],
            |row| row.get(0),
        )?;
        if !exists {
            return invalid("that kitchen station does not exist");
        }
    }
    let changed = conn.execute(
        "UPDATE menu_categories SET kitchen_station_id = ?2 WHERE id = ?1",
        params![category_id, station_id],
    )?;
    if changed == 0 {
        return invalid(format!("category {category_id} does not exist"));
    }
    Ok(())
}

pub fn default_kot_printer(settings: &PrintSettings) -> String {
    if settings.kot_printer.is_empty() {
        settings.bill_printer.clone()
    } else {
        settings.kot_printer.clone()
    }
}

fn station_for_item(conn: &Connection, session_id: i64, item_name: &str) -> Result<Option<i64>> {
    let from_line: Option<Option<i64>> = conn
        .query_row(
            "SELECT c.kitchen_station_id
             FROM order_lines l
             JOIN menu_items i ON i.id = l.menu_item_id
             JOIN menu_categories c ON c.id = i.category_id
             WHERE l.session_id = ?1 AND l.item_name = ?2
             ORDER BY l.id LIMIT 1",
            params![session_id, item_name],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(station) = from_line {
        return Ok(station);
    }
    // A removed line is gone from the order; fall back to the menu name.
    Ok(conn
        .query_row(
            "SELECT c.kitchen_station_id
             FROM menu_items i JOIN menu_categories c ON c.id = i.category_id
             WHERE i.name = ?1
             ORDER BY i.active DESC, i.id LIMIT 1",
            params![item_name],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten())
}

/// Splits a KOT across kitchen stations. Items without an active station go
/// to the default KOT printer. A note-only KOT goes to every station.
pub fn route_kot(conn: &Connection, kot: &Kot, settings: &PrintSettings) -> Result<Vec<KotRoute>> {
    let fallback = default_kot_printer(settings);
    let stations: Vec<KitchenStation> =
        list_kitchen_stations(conn)?.into_iter().filter(|s| s.active).collect();
    let printer_of = |s: &KitchenStation| {
        if s.printer.is_empty() {
            fallback.clone()
        } else {
            s.printer.clone()
        }
    };

    if kot.lines.is_empty() {
        let mut routes = vec![KotRoute {
            station_name: None,
            printer: fallback.clone(),
            lines: Vec::new(),
        }];
        for station in &stations {
            let printer = printer_of(station);
            if routes.iter().any(|r| r.printer == printer) {
                continue;
            }
            routes.push(KotRoute {
                station_name: Some(station.name.clone()),
                printer,
                lines: Vec::new(),
            });
        }
        return Ok(routes);
    }

    let mut main = Vec::new();
    let mut grouped: Vec<Vec<KotLine>> = vec![Vec::new(); stations.len()];
    for line in &kot.lines {
        let station = if stations.is_empty() {
            None
        } else {
            station_for_item(conn, kot.session_id, &line.item_name)?
        };
        match station.and_then(|id| stations.iter().position(|s| s.id == id)) {
            Some(index) => grouped[index].push(line.clone()),
            None => main.push(line.clone()),
        }
    }

    let mut routes = Vec::new();
    if !main.is_empty() {
        routes.push(KotRoute {
            station_name: None,
            printer: fallback.clone(),
            lines: main,
        });
    }
    for (station, lines) in stations.iter().zip(grouped) {
        if !lines.is_empty() {
            routes.push(KotRoute {
                station_name: Some(station.name.clone()),
                printer: printer_of(station),
                lines,
            });
        }
    }
    Ok(routes)
}

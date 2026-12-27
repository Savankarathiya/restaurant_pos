use super::{invalid, require_name, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MenuCategory {
    pub id: i64,
    pub name: String,
    pub sort_order: i64,
    pub kitchen_station_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MenuItem {
    pub id: i64,
    pub category_id: i64,
    pub category_name: String,
    pub name: String,
    pub price_paise: i64,
    pub active: bool,
}

fn require_price(price_paise: i64) -> Result<()> {
    if price_paise < 0 {
        invalid("price cannot be negative")
    } else {
        Ok(())
    }
}

pub fn add_menu_category(conn: &Connection, name: &str) -> Result<i64> {
    let name = require_name(name, "category name")?;
    conn.execute(
        "INSERT INTO menu_categories (name, sort_order)
         VALUES (?1, (SELECT COALESCE(MAX(sort_order), 0) + 1 FROM menu_categories))",
        params![name],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn rename_menu_category(conn: &Connection, category_id: i64, name: &str) -> Result<()> {
    let name = require_name(name, "category name")?;
    let changed = conn.execute(
        "UPDATE menu_categories SET name = ?2 WHERE id = ?1",
        params![category_id, name],
    )?;
    if changed == 0 {
        return invalid(format!("category {category_id} does not exist"));
    }
    Ok(())
}

pub fn list_menu_categories(conn: &Connection) -> Result<Vec<MenuCategory>> {
    let mut stmt =
        conn.prepare(
            "SELECT id, name, sort_order, kitchen_station_id FROM menu_categories ORDER BY sort_order, name",
        )?;
    let rows = stmt.query_map([], |row| {
        Ok(MenuCategory {
            id: row.get(0)?,
            name: row.get(1)?,
            sort_order: row.get(2)?,
            kitchen_station_id: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn add_menu_item(
    conn: &Connection,
    category_id: i64,
    name: &str,
    price_paise: i64,
) -> Result<i64> {
    let name = require_name(name, "item name")?;
    require_price(price_paise)?;
    conn.execute(
        "INSERT INTO menu_items (category_id, name, price_paise) VALUES (?1, ?2, ?3)",
        params![category_id, name, price_paise],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Order lines already taken keep the name and price they were added with.
pub fn update_menu_item(
    conn: &Connection,
    item_id: i64,
    category_id: i64,
    name: &str,
    price_paise: i64,
    active: bool,
) -> Result<()> {
    let name = require_name(name, "item name")?;
    require_price(price_paise)?;
    let changed = conn.execute(
        "UPDATE menu_items SET category_id = ?2, name = ?3, price_paise = ?4, active = ?5 WHERE id = ?1",
        params![item_id, category_id, name, price_paise, active],
    )?;
    if changed == 0 {
        return invalid(format!("menu item {item_id} does not exist"));
    }
    Ok(())
}

const ITEM_SELECT: &str = "SELECT i.id, i.category_id, c.name, i.name, i.price_paise, i.active
     FROM menu_items i JOIN menu_categories c ON c.id = i.category_id";

fn item_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MenuItem> {
    Ok(MenuItem {
        id: row.get(0)?,
        category_id: row.get(1)?,
        category_name: row.get(2)?,
        name: row.get(3)?,
        price_paise: row.get(4)?,
        active: row.get(5)?,
    })
}

pub fn list_menu_items(conn: &Connection, active_only: bool) -> Result<Vec<MenuItem>> {
    let sql = format!(
        "{ITEM_SELECT} WHERE (?1 = 0 OR i.active = 1) ORDER BY c.sort_order, c.name, i.name"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![active_only], item_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn get_menu_item(conn: &Connection, item_id: i64) -> Result<MenuItem> {
    let sql = format!("{ITEM_SELECT} WHERE i.id = ?1");
    match conn.query_row(&sql, params![item_id], item_from_row).optional()? {
        Some(item) => Ok(item),
        None => invalid(format!("menu item {item_id} does not exist")),
    }
}

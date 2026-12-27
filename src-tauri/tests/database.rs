mod common;

use restaurant_pos_lib::db::{self, DbError, Payment, SessionKind};
use restaurant_pos_lib::gst::{Discount, GstError, GstPriceMode, TaxMode};
use rusqlite::Connection;

const NOW: &str = "2026-12-22T10:33:00";
const LATER: &str = "2026-12-22T11:05:00";

fn migrated() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    conn
}

fn index_names(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_%' ORDER BY name")
        .unwrap();
    stmt.query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn index_columns(conn: &Connection, index: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
        .unwrap();
    stmt.query_map([index], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn migration_leaves_gst_mode_null_schema_v1_sqlite_3_55_0() {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate_to(&mut conn, 1, NOW).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap(), 1);
    assert_eq!(db::sqlite_version(&conn).unwrap(), "3.55.0");

    let raw: Option<String> = conn
        .query_row("SELECT gst_price_mode FROM shop_settings WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(raw, None);

    let (version, applied_at, sqlite): (i64, String, String) = conn
        .query_row(
            "SELECT version, applied_at, sqlite_version FROM schema_migrations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((version, applied_at.as_str(), sqlite.as_str()), (1, NOW, "3.55.0"));
}

#[test]
fn full_migration_reaches_current_schema_with_gst_mode_still_null() {
    let conn = migrated();
    assert_eq!(db::schema_version(&conn).unwrap(), db::SCHEMA_VERSION);
    assert_eq!(db::SCHEMA_VERSION, 9);
    assert_eq!(db::load_gst_settings(&conn).unwrap().gst_price_mode, None);
    let status = db::status(&conn, None).unwrap();
    assert_eq!(status.schema_version, Some(9));
    assert_eq!(status.gst_price_mode, None);
    let versions: Vec<i64> = conn
        .prepare("SELECT version FROM schema_migrations ORDER BY version")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(versions, vec![1, 2, 3, 4, 5, 6, 7, 8, 9]);
}

#[test]
fn migration_is_idempotent() {
    let mut conn = migrated();
    db::migrate(&mut conn, LATER).unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, db::SCHEMA_VERSION);
    assert_eq!(db::schema_version(&conn).unwrap(), db::SCHEMA_VERSION);
}

#[test]
fn migration_creates_required_indexes() {
    let conn = migrated();
    let names = index_names(&conn);
    let expected = [
        ("idx_dining_tables_status", vec!["status"]),
        ("idx_order_sessions_table_status", vec!["table_id", "status"]),
        ("idx_bills_bill_number", vec!["bill_number"]),
        ("idx_bills_finalized_at", vec!["finalized_at"]),
        ("idx_bills_tax_mode", vec!["tax_mode"]),
        ("idx_menu_items_category_active", vec!["category_id", "active"]),
        ("idx_aggregator_orders_status", vec!["status"]),
        ("idx_menu_item_map_channel_external", vec!["channel", "external_id"]),
    ];
    for (index, columns) in expected {
        assert!(names.iter().any(|n| n == index), "missing index {index}");
        assert_eq!(index_columns(&conn, index), columns, "columns of {index}");
    }
}

#[test]
fn rejects_timestamps_not_in_kolkata_civil_form() {
    let conn = migrated();
    let err = db::open_session(&conn, SessionKind::Takeaway, None, "2026-12-22 10:33:00");
    assert!(matches!(err, Err(DbError::Invalid(_))));
    let err = conn.execute(
        "INSERT INTO order_sessions (kind, opened_at) VALUES ('takeaway', '2026-12-22T05:03:00Z')",
        [],
    );
    assert!(err.is_err());
}

#[test]
fn dine_in_without_table_is_rejected() {
    let conn = migrated();
    let err = db::open_session(&conn, SessionKind::DineIn, None, NOW);
    assert!(matches!(err, Err(DbError::Invalid(_))), "{err:?}");

    let direct = conn.execute(
        "INSERT INTO order_sessions (kind, table_id, opened_at) VALUES ('dine_in', NULL, ?1)",
        [NOW],
    );
    assert!(direct.is_err(), "schema must also reject it");

    let table = db::add_dining_table(&conn, "T1", 4).unwrap();
    db::open_session(&conn, SessionKind::DineIn, Some(table), NOW).unwrap();
}

#[test]
fn aggregator_with_table_is_rejected() {
    let conn = migrated();
    let table = db::add_dining_table(&conn, "T1", 4).unwrap();
    let err = db::open_session(&conn, SessionKind::Aggregator, Some(table), NOW);
    assert!(matches!(err, Err(DbError::Invalid(_))), "{err:?}");

    let direct = conn.execute(
        "INSERT INTO order_sessions (kind, table_id, opened_at) VALUES ('aggregator', ?1, ?2)",
        rusqlite::params![table, NOW],
    );
    assert!(direct.is_err(), "schema must also reject it");

    db::open_session(&conn, SessionKind::Aggregator, None, NOW).unwrap();
}

#[test]
fn finalizing_with_null_gst_mode_is_refused() {
    let conn = migrated();
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_order_line(&conn, session, "Masala Dosa", 2, 12_000, NOW).unwrap();
    let err = db::finalize_bill(&conn, session, Discount::None, 0, Payment::cash(100_000), LATER);
    assert!(
        matches!(err, Err(DbError::Gst(GstError::GstModeNotChosen))),
        "{err:?}"
    );
    let bills: i64 = conn.query_row("SELECT COUNT(*) FROM bills", [], |r| r.get(0)).unwrap();
    assert_eq!(bills, 0);
    let status: String = conn
        .query_row("SELECT status FROM order_sessions WHERE id = ?1", [session], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "open");
}

#[test]
fn finalized_bill_snapshot_survives_settings_change() {
    let conn = migrated();
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();
    common::save_profile(&conn, NOW);

    let table = db::add_dining_table(&conn, "T4", 4).unwrap();
    let session = db::open_session(&conn, SessionKind::DineIn, Some(table), NOW).unwrap();
    db::add_order_line(&conn, session, "Paneer Tikka", 1, 28_000, NOW).unwrap();
    db::add_order_line(&conn, session, "Butter Naan", 3, 4_000, NOW).unwrap();

    let bill = db::finalize_bill(&conn, session, Discount::Fixed(5_000), 0, Payment::upi(), LATER)
        .unwrap();
    assert_eq!(bill.bill_number, "2026-27/000001");
    assert_eq!(bill.finalized_at, LATER);
    assert_eq!(bill.totals.tax_mode, TaxMode::TaxExclusive);
    assert_eq!(bill.totals.gst_rate_bps, 500);
    assert_eq!(bill.totals.items_subtotal, 40_000);
    assert_eq!(bill.totals.taxable, 35_000);
    assert_eq!(bill.totals.gst, 1_750);
    assert_eq!(bill.totals.grand_total, 36_750);

    let before = db::get_bill(&conn, bill.id).unwrap();
    assert_eq!(before, bill);

    db::update_gst_settings(&conn, GstPriceMode::TaxInclusive, 1_800, false, "2026-12-23T09:00:00")
        .unwrap();
    let settings = db::load_gst_settings(&conn).unwrap();
    assert_eq!(settings.gst_price_mode, Some(GstPriceMode::TaxInclusive));
    assert_eq!(settings.gst_rate_bps, 1_800);

    let after = db::get_bill(&conn, bill.id).unwrap();
    assert_eq!(after, before);

    let rewrite = conn.execute("UPDATE bills SET gst_rate_bps = 1800 WHERE id = ?1", [bill.id]);
    assert!(rewrite.is_err(), "finalized bills must be immutable");
    let delete = conn.execute("DELETE FROM bills WHERE id = ?1", [bill.id]);
    assert!(delete.is_err(), "finalized bills must not be deleted");
    assert_eq!(db::get_bill(&conn, bill.id).unwrap(), before);
}

#[test]
fn aggregator_sale_does_not_add_restaurant_gst() {
    let conn = migrated();
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();

    let session = db::open_session(&conn, SessionKind::Aggregator, None, NOW).unwrap();
    let bill = db::finalize_aggregator_sale(&conn, session, 45_000, LATER).unwrap();
    assert_eq!(bill.payment_method, db::AGGREGATOR_PAYMENT);
    assert_eq!(bill.totals.tax_mode, TaxMode::AggregatorEco);
    assert_eq!(bill.totals.gst_rate_bps, 0);
    assert_eq!(bill.totals.gst, 0);
    assert_eq!(bill.totals.grand_total, 45_000);
    assert_eq!(db::get_bill(&conn, bill.id).unwrap(), bill);

    let (mode, rate, gst, total, payment): (String, i64, i64, i64, String) = conn
        .query_row(
            "SELECT tax_mode, gst_rate_bps, gst_paise, grand_total_paise, payment_method FROM bills WHERE id = ?1",
            [bill.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!(
        (mode.as_str(), rate, gst, total, payment.as_str()),
        ("aggregator_eco", 0, 0, 45_000, "aggregator")
    );
}

#[test]
fn aggregator_sale_works_before_gst_mode_is_chosen() {
    let conn = migrated();
    let session = db::open_session(&conn, SessionKind::Aggregator, None, NOW).unwrap();
    let bill = db::finalize_aggregator_sale(&conn, session, 30_000, LATER).unwrap();
    assert_eq!(bill.totals.gst, 0);
    assert_eq!(bill.totals.grand_total, 30_000);
}

#[test]
fn aggregator_and_restaurant_billing_paths_do_not_cross() {
    let conn = migrated();
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();

    let agg = db::open_session(&conn, SessionKind::Aggregator, None, NOW).unwrap();
    db::add_order_line(&conn, agg, "Veg Biryani", 1, 20_000, NOW).unwrap();
    let err = db::finalize_bill(&conn, agg, Discount::None, 0, Payment::cash(50_000), LATER);
    assert!(matches!(err, Err(DbError::Invalid(_))));

    let takeaway = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    let err = db::finalize_aggregator_sale(&conn, takeaway, 10_000, LATER);
    assert!(matches!(err, Err(DbError::Invalid(_))));
}

mod common;

use restaurant_pos_lib::db::{self, DbError, Payment, SessionKind, SessionStatus, TableStatus};
use restaurant_pos_lib::gst::{Discount, GstError, GstPriceMode, TaxMode};
use rusqlite::{params, Connection};

const NOW: &str = "2026-12-22T19:30:00";
const LATER: &str = "2026-12-22T20:45:00";

fn shop() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();
    common::save_profile(&conn, NOW);
    conn
}

struct Menu {
    dosa: i64,
    coffee: i64,
}

fn menu(conn: &Connection) -> Menu {
    let south = db::add_menu_category(conn, "South Indian").unwrap();
    let drinks = db::add_menu_category(conn, "Drinks").unwrap();
    Menu {
        dosa: db::add_menu_item(conn, south, "Masala Dosa", 12_000).unwrap(),
        coffee: db::add_menu_item(conn, drinks, "Filter Coffee", 4_000).unwrap(),
    }
}

fn table(conn: &Connection, table_id: i64) -> db::DiningTable {
    db::list_dining_tables(conn)
        .unwrap()
        .into_iter()
        .find(|t| t.id == table_id)
        .unwrap()
}

#[test]
fn dine_in_occupies_table_and_billing_frees_it() {
    let conn = shop();
    let m = menu(&conn);
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    assert_eq!(table(&conn, t1).status, TableStatus::Free);

    let session = db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();
    let t = table(&conn, t1);
    assert_eq!(t.status, TableStatus::Occupied);
    assert_eq!(t.open_session_id, Some(session));

    db::add_menu_item_to_session(&conn, session, m.dosa, 2, NOW).unwrap();
    db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), LATER).unwrap();

    let t = table(&conn, t1);
    assert_eq!(t.status, TableStatus::Free);
    assert_eq!(t.open_session_id, None);
    assert_eq!(db::get_session(&conn, session).unwrap().status, SessionStatus::Billed);
}

#[test]
fn cancelling_frees_the_table() {
    let conn = shop();
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    let session = db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();
    db::cancel_session(&conn, session, None, LATER).unwrap();
    assert_eq!(table(&conn, t1).status, TableStatus::Free);
    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.status, SessionStatus::Cancelled);
    assert_eq!(view.closed_at.as_deref(), Some(LATER));
}

#[test]
fn second_open_session_on_a_table_is_rejected() {
    let conn = shop();
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();

    let err = db::open_session(&conn, SessionKind::DineIn, Some(t1), LATER);
    assert!(matches!(err, Err(DbError::Invalid(_))), "{err:?}");

    let direct = conn.execute(
        "INSERT INTO order_sessions (kind, table_id, opened_at) VALUES ('dine_in', ?1, ?2)",
        params![t1, LATER],
    );
    assert!(direct.is_err(), "schema must also reject a second open session");
}

#[test]
fn table_can_be_reused_after_its_session_closes() {
    let conn = shop();
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    let first = db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();
    db::cancel_session(&conn, first, None, NOW).unwrap();
    db::open_session(&conn, SessionKind::DineIn, Some(t1), LATER).unwrap();
    assert_eq!(table(&conn, t1).status, TableStatus::Occupied);
}

#[test]
fn inactive_table_cannot_be_opened_but_reserved_can() {
    let conn = shop();
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    let t2 = db::add_dining_table(&conn, "T2", 2).unwrap();

    db::set_table_status(&conn, t1, TableStatus::Inactive).unwrap();
    let err = db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW);
    assert!(matches!(err, Err(DbError::Invalid(_))), "{err:?}");
    assert_eq!(table(&conn, t1).status, TableStatus::Inactive);

    db::set_table_status(&conn, t2, TableStatus::Reserved).unwrap();
    db::open_session(&conn, SessionKind::DineIn, Some(t2), NOW).unwrap();
    assert_eq!(table(&conn, t2).status, TableStatus::Occupied);
}

#[test]
fn table_status_rules() {
    let conn = shop();
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    let err = db::set_table_status(&conn, t1, TableStatus::Occupied);
    assert!(matches!(err, Err(DbError::Invalid(_))));

    db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();
    let err = db::set_table_status(&conn, t1, TableStatus::Inactive);
    assert!(matches!(err, Err(DbError::Invalid(_))));
    assert_eq!(table(&conn, t1).status, TableStatus::Occupied);
}

#[test]
fn line_keeps_its_price_after_menu_price_changes() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.dosa, 1, NOW).unwrap();

    let item = db::get_menu_item(&conn, m.dosa).unwrap();
    db::update_menu_item(&conn, m.dosa, item.category_id, "Ghee Masala Dosa", 15_000, true).unwrap();

    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.lines.len(), 1);
    assert_eq!(view.lines[0].item_name, "Masala Dosa");
    assert_eq!(view.lines[0].unit_price_paise, 12_000);

    // Adding the item again uses the new price on a separate line.
    db::add_menu_item_to_session(&conn, session, m.dosa, 1, LATER).unwrap();
    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.lines.len(), 2);
    assert_eq!(view.lines[1].item_name, "Ghee Masala Dosa");
    assert_eq!(view.lines[1].unit_price_paise, 15_000);
    assert_eq!(view.items_subtotal_paise, 27_000);
}

#[test]
fn adding_the_same_item_again_increases_quantity() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    let first = db::add_menu_item_to_session(&conn, session, m.coffee, 1, NOW).unwrap();
    let second = db::add_menu_item_to_session(&conn, session, m.coffee, 2, NOW).unwrap();
    assert_eq!(first, second);
    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.lines.len(), 1);
    assert_eq!(view.lines[0].quantity, 3);
    assert_eq!(view.lines[0].line_total_paise, 12_000);
}

#[test]
fn inactive_item_cannot_be_added() {
    let conn = shop();
    let m = menu(&conn);
    let item = db::get_menu_item(&conn, m.coffee).unwrap();
    db::update_menu_item(&conn, m.coffee, item.category_id, &item.name, item.price_paise, false)
        .unwrap();
    assert_eq!(db::list_menu_items(&conn, true).unwrap().len(), 1);

    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    let err = db::add_menu_item_to_session(&conn, session, m.coffee, 1, NOW);
    assert!(matches!(err, Err(DbError::Invalid(_))), "{err:?}");
    assert!(db::get_session(&conn, session).unwrap().lines.is_empty());
}

#[test]
fn quantity_change_and_removal_while_open() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    let dosa = db::add_menu_item_to_session(&conn, session, m.dosa, 1, NOW).unwrap();
    let coffee = db::add_menu_item_to_session(&conn, session, m.coffee, 1, NOW).unwrap();

    db::set_line_quantity(&conn, dosa, 3).unwrap();
    db::remove_order_line(&conn, coffee).unwrap();
    assert!(matches!(db::set_line_quantity(&conn, dosa, 0), Err(DbError::Invalid(_))));

    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.lines.len(), 1);
    assert_eq!(view.lines[0].quantity, 3);
    assert_eq!(view.items_subtotal_paise, 36_000);
}

#[test]
fn lines_are_locked_after_billing_even_with_direct_sql() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    let line = db::add_menu_item_to_session(&conn, session, m.dosa, 1, NOW).unwrap();
    db::finalize_bill(&conn, session, Discount::None, 0, Payment::upi(), LATER).unwrap();

    assert!(matches!(db::set_line_quantity(&conn, line, 5), Err(DbError::Invalid(_))));
    assert!(matches!(db::remove_order_line(&conn, line), Err(DbError::Invalid(_))));
    assert!(matches!(
        db::add_menu_item_to_session(&conn, session, m.coffee, 1, LATER),
        Err(DbError::Invalid(_))
    ));

    assert!(conn
        .execute("UPDATE order_lines SET quantity = 5, line_total_paise = 60000 WHERE id = ?1", [line])
        .is_err());
    assert!(conn.execute("DELETE FROM order_lines WHERE id = ?1", [line]).is_err());
    assert!(conn
        .execute(
            "INSERT INTO order_lines (session_id, item_name, quantity, unit_price_paise, line_total_paise, created_at)
             VALUES (?1, 'Extra', 1, 100, 100, ?2)",
            params![session, LATER],
        )
        .is_err());
    assert!(
        conn.execute("UPDATE order_sessions SET status = 'open' WHERE id = ?1", [session])
            .is_err(),
        "a billed session must not be reopened"
    );

    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.lines.len(), 1);
    assert_eq!(view.lines[0].quantity, 1);
}

#[test]
fn empty_session_cannot_be_billed_but_can_be_cancelled() {
    let conn = shop();
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    let err = db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), LATER);
    assert!(matches!(err, Err(DbError::Invalid(_))), "{err:?}");
    let err = db::preview_bill(&conn, session, Discount::None, 0);
    assert!(matches!(err, Err(DbError::Invalid(_))), "{err:?}");

    db::cancel_session(&conn, session, None, LATER).unwrap();
    assert_eq!(db::get_session(&conn, session).unwrap().status, SessionStatus::Cancelled);
}

#[test]
fn cancelling_a_session_with_items_needs_a_reason() {
    let conn = shop();
    let m = menu(&conn);
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    let session = db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.dosa, 1, NOW).unwrap();

    for reason in [None, Some(""), Some("   ")] {
        let err = db::cancel_session(&conn, session, reason, LATER);
        assert!(matches!(err, Err(DbError::Invalid(_))), "{reason:?}: {err:?}");
    }
    assert!(
        conn.execute(
            "UPDATE order_sessions SET status = 'cancelled', closed_at = ?2 WHERE id = ?1",
            params![session, LATER],
        )
        .is_err(),
        "schema must also require a reason"
    );
    assert_eq!(table(&conn, t1).status, TableStatus::Occupied);

    db::cancel_session(&conn, session, Some("  Customer left  "), LATER).unwrap();
    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.status, SessionStatus::Cancelled);
    assert_eq!(view.cancel_reason.as_deref(), Some("Customer left"));
    assert_eq!(table(&conn, t1).status, TableStatus::Free);
}

#[test]
fn cash_payment_checks_tendered_and_records_change() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.dosa, 1, NOW).unwrap();
    // 12_000 + 5% GST = 12_600.

    let err = db::finalize_bill(&conn, session, Discount::None, 0, Payment::cash(12_599), LATER);
    assert!(matches!(err, Err(DbError::Invalid(_))), "{err:?}");
    let missing = Payment::other("cash");
    assert!(db::finalize_bill(&conn, session, Discount::None, 0, missing, LATER).is_err());
    let card_with_cash = Payment {
        method: "card".into(),
        cash_tendered_paise: Some(20_000),
    };
    assert!(db::finalize_bill(&conn, session, Discount::None, 0, card_with_cash, LATER).is_err());
    assert_eq!(db::get_session(&conn, session).unwrap().status, SessionStatus::Open);

    let bill =
        db::finalize_bill(&conn, session, Discount::None, 0, Payment::cash(20_000), LATER).unwrap();
    assert_eq!(bill.totals.grand_total, 12_600);
    assert_eq!(bill.cash_tendered_paise, Some(20_000));
    assert_eq!(bill.change_paise, Some(7_400));
    assert_eq!(db::get_bill(&conn, bill.id).unwrap(), bill);
}

#[test]
fn exact_cash_gives_zero_change() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.coffee, 1, NOW).unwrap();
    let bill =
        db::finalize_bill(&conn, session, Discount::None, 0, Payment::cash(4_200), LATER).unwrap();
    assert_eq!(bill.change_paise, Some(0));
}

#[test]
fn billing_waits_for_gst_mode_then_works() {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.dosa, 1, NOW).unwrap();

    let err = db::preview_bill(&conn, session, Discount::None, 0);
    assert!(matches!(err, Err(DbError::Gst(GstError::GstModeNotChosen))), "{err:?}");
    let err = db::finalize_bill(&conn, session, Discount::None, 0, Payment::upi(), LATER);
    assert!(matches!(err, Err(DbError::Gst(GstError::GstModeNotChosen))), "{err:?}");

    db::update_gst_settings(&conn, GstPriceMode::TaxInclusive, 500, true, LATER).unwrap();
    common::save_profile(&conn, LATER);
    let preview = db::preview_bill(&conn, session, Discount::None, 0).unwrap();
    let bill = db::finalize_bill(&conn, session, Discount::None, 0, Payment::upi(), LATER).unwrap();
    assert_eq!(bill.totals, preview);
    assert_eq!(bill.totals.tax_mode, TaxMode::TaxInclusive);
    assert_eq!(bill.totals.grand_total, 12_000);
    assert_eq!(bill.totals.gst, 571);
}

#[test]
fn preview_matches_finalized_bill_with_discount() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.dosa, 2, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.coffee, 2, NOW).unwrap();

    let discount = Discount::PercentBps(1_000);
    let preview = db::preview_bill(&conn, session, discount, 0).unwrap();
    assert_eq!(preview.items_subtotal, 32_000);
    assert_eq!(preview.discount, 3_200);
    assert_eq!(preview.gst, 1_440);
    assert_eq!(preview.grand_total, 30_240);
    let bill = db::finalize_bill(&conn, session, discount, 0, Payment::card(), LATER).unwrap();
    assert_eq!(bill.totals, preview);
}

#[test]
fn bill_numbers_restart_each_financial_year() {
    let conn = shop();
    let m = menu(&conn);
    let bill_at = |when: &str| {
        let session = db::open_session(&conn, SessionKind::Takeaway, None, when).unwrap();
        db::add_menu_item_to_session(&conn, session, m.coffee, 1, when).unwrap();
        db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), when)
            .unwrap()
            .bill_number
    };
    assert_eq!(bill_at("2027-03-31T22:00:00"), "2026-27/000001");
    assert_eq!(bill_at("2027-03-31T23:59:59"), "2026-27/000002");
    assert_eq!(bill_at("2027-04-01T00:00:00"), "2027-28/000001");
    assert_eq!(bill_at("2027-04-01T12:00:00"), "2027-28/000002");
    assert!(bill_at("2027-04-01T12:30:00").len() <= 16);
}

#[test]
fn bills_list_and_detail() {
    let conn = shop();
    let m = menu(&conn);
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    let dine = db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();
    db::add_menu_item_to_session(&conn, dine, m.dosa, 1, NOW).unwrap();
    let first = db::finalize_bill(&conn, dine, Discount::None, 0, Payment::upi(), NOW).unwrap();

    let take = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, take, m.coffee, 2, NOW).unwrap();
    let second = db::finalize_bill(&conn, take, Discount::None, 0, Payment::card(), LATER).unwrap();

    let list = db::list_bills(&conn, 50).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].bill.id, second.id);
    assert_eq!(list[1].bill.id, first.id);
    assert_eq!(list[1].table_name.as_deref(), Some("T1"));
    assert_eq!(list[0].kind, SessionKind::Takeaway);

    let detail = db::get_bill_detail(&conn, first.id).unwrap();
    assert_eq!(detail.bill, first);
    assert_eq!(detail.kind, SessionKind::DineIn);
    assert_eq!(detail.lines.len(), 1);
    assert_eq!(detail.lines[0].item_name, "Masala Dosa");
}

#[test]
fn open_sessions_are_listed() {
    let conn = shop();
    let m = menu(&conn);
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    let dine = db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();
    db::add_menu_item_to_session(&conn, dine, m.dosa, 2, NOW).unwrap();
    let take = db::open_session(&conn, SessionKind::Takeaway, None, LATER).unwrap();
    let closed = db::open_session(&conn, SessionKind::Takeaway, None, LATER).unwrap();
    db::cancel_session(&conn, closed, None, LATER).unwrap();

    let open = db::list_open_sessions(&conn).unwrap();
    assert_eq!(open.iter().map(|s| s.id).collect::<Vec<_>>(), vec![dine, take]);
    assert_eq!(open[0].table_name.as_deref(), Some("T1"));
    assert_eq!(open[0].items_subtotal_paise, 24_000);
    assert_eq!(open[1].line_count, 0);
}

#[test]
fn menu_and_table_validation() {
    let conn = shop();
    assert!(matches!(db::add_menu_category(&conn, "  "), Err(DbError::Invalid(_))));
    let cat = db::add_menu_category(&conn, "Mains").unwrap();
    assert!(matches!(db::add_menu_item(&conn, cat, "Thali", -1), Err(DbError::Invalid(_))));
    assert!(matches!(db::add_menu_item(&conn, cat, "", 100), Err(DbError::Invalid(_))));
    assert!(db::add_menu_item(&conn, 999, "Ghost", 100).is_err());
    assert!(matches!(db::add_dining_table(&conn, "T1", 0), Err(DbError::Invalid(_))));
    db::add_dining_table(&conn, "T1", 4).unwrap();
    assert!(db::add_dining_table(&conn, "T1", 2).is_err(), "table names are unique");
}

/// Builds a v1 database holding one cash bill and one open dine-in session,
/// written the way v1 stored them.
fn v1_database_with_data() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate_to(&mut conn, 1, NOW).unwrap();
    conn.execute_batch(
        "UPDATE shop_settings SET gst_price_mode = 'tax_exclusive', gst_rate_bps = 500;
         INSERT INTO dining_tables (id, name, seats) VALUES (1, 'T1', 4), (2, 'T2', 4);
         INSERT INTO order_sessions (id, kind, table_id, status, opened_at, closed_at)
             VALUES (1, 'dine_in', 1, 'billed', '2026-12-22T12:00:00', '2026-12-22T13:00:00'),
                    (2, 'dine_in', 2, 'open', '2026-12-22T13:30:00', NULL);
         INSERT INTO order_lines (session_id, item_name, quantity, unit_price_paise, line_total_paise, created_at)
             VALUES (1, 'Thali', 2, 20000, 40000, '2026-12-22T12:05:00');
         INSERT INTO bills (id, bill_number, session_id, finalized_at, tax_mode, gst_rate_bps,
                            items_subtotal_paise, discount_paise, discount_clamped, adjustments_paise,
                            amount_paise, taxable_paise, gst_paise, cgst_paise, sgst_paise,
                            grand_total_paise, payment_method)
             VALUES (1, 'B000001', 1, '2026-12-22T13:00:00', 'tax_exclusive', 500,
                     40000, 0, 0, 0, 40000, 40000, 2000, 1000, 1000, 42000, 'cash');",
    )
    .unwrap();
    conn
}

/// The bill columns as v1 stored them, by name, so later column additions
/// don't affect the comparison.
fn v1_bill_rows(conn: &Connection) -> Vec<String> {
    conn.prepare(
        "SELECT id, bill_number, session_id, finalized_at, tax_mode, gst_rate_bps,
                items_subtotal_paise, discount_paise, discount_clamped, adjustments_paise,
                amount_paise, taxable_paise, gst_paise, cgst_paise, sgst_paise,
                grand_total_paise, payment_method
         FROM bills ORDER BY id",
    )
    .unwrap()
    .query_map([], |row| {
        Ok((0..17)
            .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
            .collect::<Vec<_>>()
            .join("|"))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

#[test]
fn migrating_v1_to_current_keeps_existing_bills_unchanged() {
    let mut conn = v1_database_with_data();
    let before = v1_bill_rows(&conn);

    db::migrate(&mut conn, LATER).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap(), db::SCHEMA_VERSION);
    assert_eq!(v1_bill_rows(&conn), before);

    let bill = db::get_bill(&conn, 1).unwrap();
    assert_eq!(bill.bill_number, "B000001");
    assert_eq!(bill.totals.grand_total, 42_000);
    assert_eq!(bill.totals.round_off, 0);
    assert_eq!(bill.gst_registration_type, restaurant_pos_lib::gst::GstRegistration::Regular);
    assert_eq!(bill.payment_method, "cash");
    assert_eq!(bill.profile_id, None);
    assert_eq!(bill.customer, None);
    assert_eq!(bill.cash_tendered_paise, None);
    assert_eq!(bill.change_paise, None);
    assert!(conn.execute("DELETE FROM bills WHERE id = 1", []).is_err());

    // The open v1 session's table is now marked occupied, and the old
    // session's lines are locked.
    assert_eq!(table(&conn, 2).status, TableStatus::Occupied);
    assert_eq!(table(&conn, 1).status, TableStatus::Free);
    assert!(conn.execute("DELETE FROM order_lines WHERE session_id = 1", []).is_err());

    // New bills use financial-year numbering alongside the old one.
    common::save_profile(&conn, LATER);
    db::add_order_line(&conn, 2, "Lassi", 1, 6_000, LATER).unwrap();
    let new_bill = db::finalize_bill(&conn, 2, Discount::None, 0, Payment::card(), LATER).unwrap();
    assert_eq!(new_bill.bill_number, "2026-27/000001");
    assert_eq!(table(&conn, 2).status, TableStatus::Free);
}

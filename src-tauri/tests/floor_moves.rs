mod common;

use restaurant_pos_lib::db::{
    self, LinePick, Payment, PaymentPart, SessionKind, SessionStatus, TableStatus,
};
use restaurant_pos_lib::gst::{Discount, GstPriceMode};
use rusqlite::Connection;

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

fn table(conn: &Connection, name: &str) -> i64 {
    db::add_dining_table(conn, name, 4).unwrap()
}

fn status(conn: &Connection, table_id: i64) -> TableStatus {
    db::list_dining_tables(conn)
        .unwrap()
        .into_iter()
        .find(|t| t.id == table_id)
        .unwrap()
        .status
}

fn dine_in(conn: &Connection, table_id: i64) -> i64 {
    db::open_session(conn, SessionKind::DineIn, Some(table_id), NOW).unwrap()
}

#[test]
fn move_puts_the_order_on_a_free_table_and_notes_the_kitchen() {
    let conn = shop();
    let m = menu(&conn);
    let t1 = table(&conn, "T1");
    let t2 = table(&conn, "T2");
    let session = dine_in(&conn, t1);
    db::add_menu_item_to_session(&conn, session, m.dosa, 2, NOW).unwrap();
    db::create_kot(&conn, session, NOW).unwrap();

    let note = db::move_session(&conn, session, t2, LATER).unwrap().unwrap();
    let kot = db::get_kot(&conn, note).unwrap();
    assert_eq!(kot.note.as_deref(), Some("T1 moved to T2"));
    assert!(kot.lines.is_empty());
    assert_eq!(kot.table_name.as_deref(), Some("T2"));

    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.table_name.as_deref(), Some("T2"));
    assert_eq!(view.lines.len(), 1);
    assert_eq!(view.lines[0].quantity, 2);
    assert_eq!(status(&conn, t1), TableStatus::Free);
    assert_eq!(status(&conn, t2), TableStatus::Occupied);
    assert!(db::pending_kot_lines(&conn, session).unwrap().is_empty());
}

#[test]
fn move_refuses_reserved_occupied_inactive_and_the_same_table() {
    let conn = shop();
    let t1 = table(&conn, "T1");
    let t2 = table(&conn, "T2");
    let t3 = table(&conn, "T3");
    let t4 = table(&conn, "T4");
    let session = dine_in(&conn, t1);
    dine_in(&conn, t2);
    db::set_table_status(&conn, t3, TableStatus::Reserved).unwrap();
    db::set_table_status(&conn, t4, TableStatus::Inactive).unwrap();

    for target in [t1, t2, t3, t4] {
        assert!(db::move_session(&conn, session, target, LATER).is_err());
    }
    assert_eq!(db::get_session(&conn, session).unwrap().table_id, Some(t1));
    assert_eq!(status(&conn, t1), TableStatus::Occupied);
    assert_eq!(status(&conn, t3), TableStatus::Reserved);
}

#[test]
fn takeaway_orders_cannot_be_moved() {
    let conn = shop();
    let t1 = table(&conn, "T1");
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    assert!(db::move_session(&conn, session, t1, LATER).is_err());
}

#[test]
fn merge_combines_items_and_does_not_resend_what_the_kitchen_has() {
    let conn = shop();
    let m = menu(&conn);
    let t1 = table(&conn, "T1");
    let t2 = table(&conn, "T2");
    let from = dine_in(&conn, t1);
    let into = dine_in(&conn, t2);
    db::add_menu_item_to_session(&conn, from, m.dosa, 1, NOW).unwrap();
    db::add_menu_item_to_session(&conn, from, m.coffee, 1, NOW).unwrap();
    db::create_kot(&conn, from, NOW).unwrap();
    db::add_menu_item_to_session(&conn, from, m.coffee, 1, NOW).unwrap();
    db::add_menu_item_to_session(&conn, into, m.dosa, 2, NOW).unwrap();

    let (session, note) = db::merge_sessions(&conn, from, into, LATER).unwrap();
    assert_eq!(session, into);
    let note = db::get_kot(&conn, note.unwrap()).unwrap();
    assert_eq!(note.note.as_deref(), Some("T1 merged into T2"));

    let view = db::get_session(&conn, into).unwrap();
    let dosa = view.lines.iter().find(|l| l.item_name == "Masala Dosa").unwrap();
    let coffee = view.lines.iter().find(|l| l.item_name == "Filter Coffee").unwrap();
    assert_eq!(dosa.quantity, 3);
    assert_eq!(coffee.quantity, 2);

    let pending = db::pending_kot_lines(&conn, into).unwrap();
    assert_eq!(pending.len(), 2, "{pending:?}");
    assert!(pending.iter().any(|l| l.item_name == "Masala Dosa" && l.quantity_delta == 2));
    assert!(pending.iter().any(|l| l.item_name == "Filter Coffee" && l.quantity_delta == 1));

    let closed = db::get_session(&conn, from).unwrap();
    assert_eq!(closed.status, SessionStatus::Cancelled);
    assert_eq!(closed.cancel_reason.as_deref(), Some("Merged into T2"));
    assert_eq!(status(&conn, t1), TableStatus::Free);
    assert_eq!(status(&conn, t2), TableStatus::Occupied);

    let bill = db::finalize_bill(&conn, into, Discount::None, 0, Payment::upi(), LATER).unwrap();
    assert_eq!(bill.totals.items_subtotal, 3 * 12_000 + 2 * 4_000);
}

#[test]
fn merge_needs_two_different_open_dine_in_orders() {
    let conn = shop();
    let t1 = table(&conn, "T1");
    let t2 = table(&conn, "T2");
    let a = dine_in(&conn, t1);
    let b = dine_in(&conn, t2);
    let takeaway = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    assert!(db::merge_sessions(&conn, a, a, LATER).is_err());
    assert!(db::merge_sessions(&conn, takeaway, b, LATER).is_err());
    db::cancel_session(&conn, b, None, LATER).unwrap();
    assert!(db::merge_sessions(&conn, a, b, LATER).is_err());
}

#[test]
fn split_payment_records_each_method_and_cash_change() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.dosa, 1, NOW).unwrap();
    // 12_000 + 5% = 12_600.
    let bill = db::finalize_bill_with_payments(
        &conn,
        session,
        Discount::None,
        0,
        &[
            PaymentPart {
                method: "cash".into(),
                amount_paise: 5_000,
                cash_tendered_paise: Some(5_000),
            },
            PaymentPart {
                method: "upi".into(),
                amount_paise: 7_600,
                cash_tendered_paise: None,
            },
        ],
        &db::Customer::default(),
        LATER,
    )
    .unwrap();
    assert_eq!(bill.payment_label, "Cash + UPI");
    assert_eq!(bill.payments.len(), 2);
    assert_eq!(bill.payments[0].change_paise, Some(0));
    assert_eq!(bill.cash_tendered_paise, None);
    assert_eq!(db::get_bill(&conn, bill.id).unwrap().payments[1].amount_paise, 7_600);
}

#[test]
fn split_payment_must_add_up_and_can_be_turned_off() {
    let conn = shop();
    let m = menu(&conn);
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.dosa, 1, NOW).unwrap();
    let short = [
        PaymentPart { method: "cash".into(), amount_paise: 5_000, cash_tendered_paise: Some(5_000) },
        PaymentPart { method: "upi".into(), amount_paise: 7_000, cash_tendered_paise: None },
    ];
    assert!(db::finalize_bill_with_payments(
        &conn, session, Discount::None, 0, &short, &db::Customer::default(), LATER
    )
    .is_err());

    let twice = [
        PaymentPart { method: "upi".into(), amount_paise: 6_000, cash_tendered_paise: None },
        PaymentPart { method: "upi".into(), amount_paise: 6_600, cash_tendered_paise: None },
    ];
    assert!(db::finalize_bill_with_payments(
        &conn, session, Discount::None, 0, &twice, &db::Customer::default(), LATER
    )
    .is_err());

    let mut ops = db::load_operation_settings(&conn).unwrap();
    ops.split_payment_enabled = false;
    db::save_operation_settings(&conn, &ops, LATER).unwrap();
    let split = [
        PaymentPart { method: "cash".into(), amount_paise: 5_000, cash_tendered_paise: Some(5_000) },
        PaymentPart { method: "upi".into(), amount_paise: 7_600, cash_tendered_paise: None },
    ];
    let err = db::finalize_bill_with_payments(
        &conn, session, Discount::None, 0, &split, &db::Customer::default(), LATER,
    )
    .unwrap_err();
    assert!(err.to_string().contains("turned off"), "{err}");

    let bill = db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), LATER).unwrap();
    assert_eq!(bill.payments.len(), 1);
    assert_eq!(bill.payment_label, "Card");
}

#[test]
fn move_note_is_skipped_when_kots_are_off() {
    let conn = shop();
    let mut ops = db::load_operation_settings(&conn).unwrap();
    ops.kot_enabled = false;
    db::save_operation_settings(&conn, &ops, NOW).unwrap();
    let t1 = table(&conn, "T1");
    let t2 = table(&conn, "T2");
    let session = dine_in(&conn, t1);
    assert!(db::move_session(&conn, session, t2, LATER).unwrap().is_none());
    assert_eq!(status(&conn, t2), TableStatus::Occupied);
}

#[test]
fn split_bill_leaves_the_rest_on_the_table_and_can_be_returned() {
    let conn = shop();
    let m = menu(&conn);
    let t1 = table(&conn, "T1");
    let session = dine_in(&conn, t1);
    db::add_menu_item_to_session(&conn, session, m.dosa, 2, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, m.coffee, 1, NOW).unwrap();
    db::create_kot(&conn, session, NOW).unwrap();
    let coffee = db::get_session(&conn, session)
        .unwrap()
        .lines
        .into_iter()
        .find(|line| line.item_name == "Filter Coffee")
        .unwrap();

    let child = db::split_bill(
        &conn,
        session,
        &[LinePick { line_id: coffee.id, quantity: 1 }],
        LATER,
    )
    .unwrap();
    let parent = db::get_session(&conn, session).unwrap();
    assert_eq!(parent.lines.len(), 1);
    assert_eq!(parent.lines[0].item_name, "Masala Dosa");
    let split = db::get_session(&conn, child).unwrap();
    assert_eq!(split.split_from_session_id, Some(session));
    assert_eq!(split.table_name.as_deref(), Some("T1"));
    assert_eq!(split.lines[0].quantity, 1);
    assert!(db::pending_kot_lines(&conn, session).unwrap().is_empty());
    assert!(db::pending_kot_lines(&conn, child).unwrap().is_empty());
    assert_eq!(status(&conn, t1), TableStatus::Occupied);
    assert_eq!(
        db::list_dining_tables(&conn).unwrap()[0].open_session_id,
        Some(session)
    );
    assert!(db::cancel_session(&conn, session, Some("guests left"), LATER).is_err());

    let bill = db::finalize_bill(&conn, child, Discount::None, 0, Payment::cash(4_200), LATER).unwrap();
    assert_eq!(bill.totals.grand_total, 4_200);
    assert_eq!(status(&conn, t1), TableStatus::Occupied);
    let again = db::split_bill(
        &conn,
        session,
        &[LinePick {
            line_id: parent.lines[0].id,
            quantity: 1,
        }],
        LATER,
    )
    .unwrap();
    db::cancel_session(&conn, again, None, LATER).unwrap();
    let restored = db::get_session(&conn, session).unwrap();
    assert_eq!(restored.lines.iter().map(|line| line.quantity).sum::<i64>(), 2);
    assert!(db::pending_kot_lines(&conn, session).unwrap().is_empty());

    let all = db::get_session(&conn, session).unwrap().lines[0].id;
    assert!(db::split_bill(&conn, session, &[LinePick { line_id: all, quantity: 2 }], LATER).is_err());
}

#[test]
fn moving_items_to_a_free_or_occupied_table_keeps_kitchen_quantities() {
    let conn = shop();
    let m = menu(&conn);
    let t1 = table(&conn, "T1");
    let t2 = table(&conn, "T2");
    let t3 = table(&conn, "T3");
    let source = dine_in(&conn, t1);
    db::add_menu_item_to_session(&conn, source, m.dosa, 2, NOW).unwrap();
    db::create_kot(&conn, source, NOW).unwrap();
    let dosa = db::get_session(&conn, source).unwrap().lines[0].id;

    let (dest, notes) = db::move_order_lines(
        &conn,
        source,
        t2,
        &[LinePick { line_id: dosa, quantity: 1 }],
        LATER,
    )
    .unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(db::get_session(&conn, source).unwrap().lines[0].quantity, 1);
    assert_eq!(db::get_session(&conn, dest).unwrap().lines[0].quantity, 1);
    assert!(db::pending_kot_lines(&conn, source).unwrap().is_empty());
    assert!(db::pending_kot_lines(&conn, dest).unwrap().is_empty());
    assert_eq!(status(&conn, t1), TableStatus::Occupied);
    assert_eq!(status(&conn, t2), TableStatus::Occupied);

    let other = dine_in(&conn, t3);
    db::add_menu_item_to_session(&conn, other, m.coffee, 1, NOW).unwrap();
    let left = db::get_session(&conn, source).unwrap().lines[0].id;
    let (into, _) = db::move_order_lines(
        &conn,
        source,
        t3,
        &[LinePick { line_id: left, quantity: 1 }],
        LATER,
    )
    .unwrap();
    assert_eq!(into, other);
    assert_eq!(db::get_session(&conn, source).unwrap().status, SessionStatus::Cancelled);
    assert_eq!(status(&conn, t1), TableStatus::Free);
    let merged = db::get_session(&conn, other).unwrap();
    assert_eq!(merged.lines.len(), 2);
    assert!(db::pending_kot_lines(&conn, other).unwrap().iter().any(|line| line.item_name == "Filter Coffee"));
    assert!(!db::pending_kot_lines(&conn, other).unwrap().iter().any(|line| line.item_name == "Masala Dosa"));
}

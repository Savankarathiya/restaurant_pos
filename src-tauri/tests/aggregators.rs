mod common;

use restaurant_pos_lib::db::{self, AggregatorLineInput, AggregatorOrderInput, SessionKind};
use restaurant_pos_lib::gst::GstPriceMode;
use rusqlite::Connection;

const NOW: &str = "2026-12-26T12:00:00";
const LATER: &str = "2026-12-26T12:20:00";

fn shop() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();
    common::save_profile(&conn, NOW);
    conn
}

fn dosa(conn: &Connection) -> i64 {
    let category = db::add_menu_category(conn, "South Indian").unwrap();
    db::add_menu_item(conn, category, "Masala Dosa", 12_000).unwrap()
}

fn order(channel: &str, number: &str, name: &str, price: i64) -> AggregatorOrderInput {
    AggregatorOrderInput {
        channel: channel.into(),
        external_order_id: number.into(),
        lines: vec![AggregatorLineInput {
            external_id: Some("SW-1".into()),
            item_name: name.into(),
            quantity: 2,
            unit_price_paise: price,
        }],
        food_value_paise: None,
    }
}

#[test]
fn received_order_uses_line_sum_and_mapping_sets_the_kitchen_name() {
    let conn = shop();
    let item = dosa(&conn);
    db::save_menu_mapping(&conn, "swiggy", "SW-1", "Masala Dosa", item).unwrap();

    let saved = db::receive_aggregator_order(&conn, &order("swiggy", "S-100", "Masala Dosa", 15_000), NOW).unwrap();
    assert_eq!(saved.status, "received");
    assert_eq!(saved.food_value_paise, 30_000);
    assert!(!saved.food_value_overridden);
    assert_eq!(saved.lines[0].kitchen_name, "Masala Dosa");
    assert_eq!(saved.lines[0].menu_item_id, Some(item));

    db::set_aggregator_food_value(&conn, saved.id, 28_000).unwrap();
    let updated = db::get_aggregator_order(&conn, saved.id).unwrap();
    assert_eq!(updated.food_value_paise, 28_000);
    assert!(updated.food_value_overridden);

    let again = db::receive_aggregator_order(&conn, &order("swiggy", "S-100", "Masala Dosa", 15_000), NOW);
    assert!(again.is_err());
}

#[test]
fn accept_sends_a_kot_and_delivery_records_the_sale_without_gst() {
    let conn = shop();
    let item = dosa(&conn);
    db::save_menu_mapping(&conn, "zomato", "SW-1", "Dosa", item).unwrap();
    let saved = db::receive_aggregator_order(&conn, &order("zomato", "Z-9", "Dosa", 11_000), NOW).unwrap();

    let kot_id = db::accept_aggregator_order(&conn, saved.id, LATER).unwrap().unwrap();
    let kot = db::get_kot(&conn, kot_id).unwrap();
    assert_eq!(kot.lines[0].item_name, "Masala Dosa");
    assert_eq!(kot.lines[0].quantity_delta, 2);

    let accepted = db::get_aggregator_order(&conn, saved.id).unwrap();
    assert_eq!(accepted.status, "accepted");
    let session = db::get_session(&conn, accepted.session_id.unwrap()).unwrap();
    assert_eq!(session.kind, SessionKind::Aggregator);
    assert_eq!(session.lines[0].unit_price_paise, 11_000);

    for _ in 0..3 {
        db::advance_aggregator_order(&conn, saved.id, LATER).unwrap();
    }
    let delivered = db::advance_aggregator_order(&conn, saved.id, LATER).unwrap();
    assert_eq!(delivered.status, "delivered");

    let bill = db::list_bills(&conn, 1).unwrap().remove(0).bill;
    assert_eq!(bill.totals.grand_total, 22_000);
    assert_eq!(bill.totals.gst, 0);
    assert_eq!(bill.payment_method, "aggregator");

    let report = db::dashboard_report(&conn, "2026-12-26", "2026-12-26").unwrap();
    assert_eq!(report.sales.bill_count, 0);
    assert_eq!(report.aggregator.bill_count, 1);
    assert_eq!(report.aggregator.grand_total_paise, 22_000);
}

#[test]
fn cancelled_order_is_not_sold_and_disabled_channel_is_refused() {
    let conn = shop();
    let saved = db::receive_aggregator_order(&conn, &order("swiggy", "S-2", "Idli", 4_000), NOW).unwrap();
    db::cancel_aggregator_order(&conn, saved.id, Some("customer cancelled"), LATER).unwrap();
    assert_eq!(db::get_aggregator_order(&conn, saved.id).unwrap().status, "cancelled");
    assert!(db::list_bills(&conn, 10).unwrap().is_empty());

    db::set_aggregator_channel_enabled(&conn, "swiggy", false).unwrap();
    let err = db::receive_aggregator_order(&conn, &order("swiggy", "S-3", "Idli", 4_000), NOW).unwrap_err();
    assert!(err.to_string().contains("turned off"), "{err}");
}

#[test]
fn pairing_code_is_replaced_and_link_settings_are_checked() {
    let conn = shop();
    assert_eq!(db::load_aggregator_link(&conn).unwrap().pairing_code, "000000");
    let code = db::ensure_pairing_code(&conn).unwrap();
    assert_ne!(code, "000000");
    assert_eq!(code.len(), 6);

    let mut settings = db::load_aggregator_link(&conn).unwrap();
    settings.port = 80;
    assert!(db::save_aggregator_link(&conn, &settings).is_err());
}

mod common;

use restaurant_pos_lib::db::{
    self, Payment, PaymentPart, SessionKind,
};
use restaurant_pos_lib::gst::{Discount, GstPriceMode, GstRegistration};
use restaurant_pos_lib::register;
use rusqlite::Connection;
use std::fs;

const NOW: &str = "2026-12-22T19:30:00";

fn shop() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();
    common::save_profile(&conn, NOW);
    conn
}

fn menu_item(conn: &Connection) -> i64 {
    let category = db::add_menu_category(conn, "South Indian").unwrap();
    db::add_menu_item(conn, category, "Masala Dosa", 12_000).unwrap()
}

fn takeaway_bill(conn: &Connection, item: i64, payment: Payment, when: &str) -> db::Bill {
    let session = db::open_session(conn, SessionKind::Takeaway, None, when).unwrap();
    db::add_menu_item_to_session(conn, session, item, 1, when).unwrap();
    db::finalize_bill(conn, session, Discount::None, 0, payment, when).unwrap()
}

#[test]
fn periods_use_kolkata_dates_and_the_april_financial_year() {
    let december = db::dashboard_periods("2026-12-26T00:10:00").unwrap();
    assert_eq!(december.today.from, "2026-12-26");
    assert_eq!(december.this_month.from, "2026-12-01");
    assert_eq!(december.this_month.to, "2026-12-31");
    assert_eq!(december.this_financial_year.from, "2026-04-01");
    assert_eq!(december.this_financial_year.to, "2027-03-31");

    let march = db::dashboard_periods("2027-03-31T23:59:59").unwrap();
    assert_eq!(march.this_financial_year.from, "2026-04-01");
    assert_eq!(march.this_financial_year.to, "2027-03-31");

    let april = db::dashboard_periods("2027-04-01T00:00:00").unwrap();
    assert_eq!(april.this_financial_year.from, "2027-04-01");
    assert_eq!(april.this_financial_year.to, "2028-03-31");
}

#[test]
fn empty_period_is_zeros_and_bad_dates_are_refused() {
    let conn = shop();
    let report = db::dashboard_report(&conn, "2026-12-01", "2026-12-31").unwrap();
    assert_eq!(report.sales.bill_count, 0);
    assert_eq!(report.sales.grand_total_paise, 0);
    assert_eq!(report.aggregator.bill_count, 0);
    assert_eq!(report.cancelled_orders, 0);
    assert!(report.bills.is_empty());
    assert_eq!(report.restaurant_name, "Udupi Corner");
    assert_eq!(report.gstin.as_deref(), Some(common::GSTIN));
    assert!(report.show_gst);
    assert!(report.show_cgst_sgst);

    assert!(db::dashboard_report(&conn, "2026-12-31", "2026-12-01").is_err());
    assert!(db::dashboard_report(&conn, "22-12-2026", "2026-12-22").is_err());
    assert!(db::dashboard_report(&conn, "2026-02-30", "2026-03-01").is_err());
}

#[test]
fn restaurant_sales_exclude_aggregator_bills_and_count_split_payments() {
    let conn = shop();
    let item = menu_item(&conn);
    let table = db::add_dining_table(&conn, "T1", 4).unwrap();

    let dine = db::open_session(&conn, SessionKind::DineIn, Some(table), NOW).unwrap();
    db::add_menu_item_to_session(&conn, dine, item, 1, NOW).unwrap();
    let dine_bill = db::finalize_bill(&conn, dine, Discount::Fixed(1_000), 0, Payment::cash(20_000), NOW).unwrap();

    let split_session = db::open_session(&conn, SessionKind::Takeaway, None, "2026-12-22T20:00:00").unwrap();
    db::add_menu_item_to_session(&conn, split_session, item, 1, "2026-12-22T20:00:00").unwrap();
    let split_preview = db::preview_bill(&conn, split_session, Discount::None, 0).unwrap();
    let half = split_preview.grand_total / 2;
    db::finalize_bill_with_payments(
        &conn,
        split_session,
        Discount::None,
        0,
        &[
            PaymentPart {
                method: "cash".into(),
                amount_paise: half,
                cash_tendered_paise: Some(half),
            },
            PaymentPart {
                method: "upi".into(),
                amount_paise: split_preview.grand_total - half,
                cash_tendered_paise: None,
            },
        ],
        &db::Customer::default(),
        "2026-12-22T20:00:00",
    )
    .unwrap();

    takeaway_bill(&conn, item, Payment::card(), "2026-12-23T12:00:00");
    takeaway_bill(&conn, item, Payment::upi(), "2026-12-21T12:00:00");

    let aggregator = db::open_session(&conn, SessionKind::Aggregator, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, aggregator, item, 1, NOW).unwrap();
    db::finalize_aggregator_sale(&conn, aggregator, 15_000, NOW).unwrap();

    let cancelled = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, cancelled, item, 1, NOW).unwrap();
    db::cancel_session(&conn, cancelled, Some("guest left"), NOW).unwrap();

    let report = db::dashboard_report(&conn, "2026-12-22", "2026-12-22").unwrap();
    assert_eq!(report.sales.bill_count, 2);
    assert_eq!(report.sales.discount_paise, 1_000);
    assert_eq!(report.sales.grand_total_paise, dine_bill.totals.grand_total + split_preview.grand_total);
    assert!(report.sales.gst_paise > 0);
    assert_eq!(report.sales.cgst_paise + report.sales.sgst_paise, report.sales.gst_paise);
    assert_eq!(report.aggregator.bill_count, 1);
    assert_eq!(report.aggregator.grand_total_paise, 15_000);
    assert_eq!(report.cancelled_orders, 1);
    assert_eq!(report.bills.len(), 2);
    assert_eq!(report.days.len(), 1);
    assert_eq!(report.days[0].date, "2026-12-22");

    let dine_type = report.order_types.iter().find(|row| row.kind == SessionKind::DineIn).unwrap();
    let takeaway = report.order_types.iter().find(|row| row.kind == SessionKind::Takeaway).unwrap();
    assert_eq!(dine_type.bill_count, 1);
    assert_eq!(takeaway.bill_count, 1);

    let cash = report.payments.iter().find(|row| row.method == "cash").unwrap();
    let upi = report.payments.iter().find(|row| row.method == "upi").unwrap();
    assert_eq!(cash.bill_count, 2);
    assert_eq!(upi.bill_count, 1);
    assert_eq!(cash.amount_paise + upi.amount_paise, report.sales.grand_total_paise);
    assert!(report.payments.iter().all(|row| row.method != "aggregator"));

    let split_row = report.bills.iter().find(|row| row.payment_label.contains("UPI")).unwrap();
    assert_eq!(split_row.payment_label, "Cash + UPI");
    assert_eq!(split_row.kind, SessionKind::Takeaway);
}

#[test]
fn composition_report_hides_gst_figures() {
    let conn = shop();
    let mut settings = db::load_gst_settings(&conn).unwrap();
    settings.gst_registration_type = GstRegistration::Composition;
    settings.gst_price_mode = None;
    db::save_gst_settings(&conn, &settings, NOW).unwrap();
    let item = menu_item(&conn);
    let bill = takeaway_bill(&conn, item, Payment::upi(), NOW);
    assert_eq!(bill.totals.gst, 0);

    let report = db::dashboard_report(&conn, "2026-12-22", "2026-12-22").unwrap();
    assert!(!report.show_gst);
    assert!(!report.show_cgst_sgst);
    assert_eq!(report.sales.bill_count, 1);
    assert_eq!(report.sales.gst_paise, 0);
    assert_eq!(report.sales.grand_total_paise, bill.totals.grand_total);
}

#[test]
fn excel_and_pdf_registers_are_written() {
    let conn = shop();
    let item = menu_item(&conn);
    takeaway_bill(&conn, item, Payment::card(), NOW);
    let report = db::dashboard_report(&conn, "2026-12-22", "2026-12-22").unwrap();

    let dir = std::env::temp_dir().join(format!("restaurant-pos-register-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let excel = dir.join("register.xlsx");
    let pdf = dir.join("register.pdf");
    register::write_excel(&excel, &report).unwrap();
    register::write_pdf(&pdf, &report).unwrap();

    let excel_bytes = fs::read(&excel).unwrap();
    let pdf_bytes = fs::read(&pdf).unwrap();
    assert!(excel_bytes.starts_with(b"PK"));
    assert!(pdf_bytes.starts_with(b"%PDF"));
    assert!(excel_bytes.len() > 100);
    assert!(pdf_bytes.len() > 100);

    let relative = std::path::Path::new("register.xlsx");
    assert!(register::write_excel(relative, &report).is_err());
    let _ = fs::remove_dir_all(&dir);
}

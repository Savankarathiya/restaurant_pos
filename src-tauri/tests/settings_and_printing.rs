mod common;

use restaurant_pos_lib::db::{
    self, BillNumberReset, BillNumbering, Customer, DbError, GstSettings, KotLine,
    OperationSettings, Payment, ProfileInput, SessionKind, COMPOSITION_DECLARATION,
};
use restaurant_pos_lib::gst::{Discount, GstPriceMode, GstRegistration, TaxMode};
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

fn set_gst(conn: &Connection, change: impl FnOnce(&mut GstSettings)) {
    let mut settings = db::load_gst_settings(conn).unwrap();
    change(&mut settings);
    db::save_gst_settings(conn, &settings, NOW).unwrap();
}

fn set_operations(conn: &Connection, change: impl FnOnce(&mut OperationSettings)) {
    let mut settings = db::load_operation_settings(conn).unwrap();
    change(&mut settings);
    db::save_operation_settings(conn, &settings, NOW).unwrap();
}

/// Opens a takeaway session holding one line.
fn takeaway_with(conn: &Connection, item: &str, price_paise: i64, when: &str) -> i64 {
    let session = db::open_session(conn, SessionKind::Takeaway, None, when).unwrap();
    db::add_order_line(conn, session, item, 1, price_paise, when).unwrap();
    session
}

fn bill_one(conn: &Connection, price_paise: i64, when: &str) -> db::Bill {
    let session = takeaway_with(conn, "Masala Dosa", price_paise, when);
    db::finalize_bill(conn, session, Discount::None, 0, Payment::card(), when).unwrap()
}

fn is_invalid<T: std::fmt::Debug>(result: db::Result<T>) -> bool {
    matches!(result, Err(DbError::Invalid(_)))
}

// ------------------------------------------------------- Registration types

#[test]
fn regular_registration_issues_tax_invoice_with_gst() {
    let conn = shop();
    let bill = bill_one(&conn, 12_000, LATER);
    assert_eq!(bill.gst_registration_type, GstRegistration::Regular);
    assert_eq!(bill.totals.tax_mode, TaxMode::TaxExclusive);
    assert_eq!(bill.totals.gst, 600);
    assert_eq!(bill.totals.grand_total, 12_600);

    let doc = db::print_bill(&conn, bill.id, LATER).unwrap();
    assert_eq!(doc.title, "TAX INVOICE");
    assert_eq!(doc.declaration, None);
    assert_eq!(doc.place_of_supply.as_deref(), Some("27 - Maharashtra"));
    assert_eq!(doc.shop.gstin.as_deref(), Some(common::GSTIN));
}

#[test]
fn composition_registration_issues_bill_of_supply_without_gst() {
    let conn = shop();
    set_gst(&conn, |s| s.gst_registration_type = GstRegistration::Composition);
    let bill = bill_one(&conn, 12_000, LATER);
    assert_eq!(bill.gst_registration_type, GstRegistration::Composition);
    assert_eq!(bill.totals.tax_mode, TaxMode::NoGst);
    assert_eq!(bill.totals.gst, 0);
    assert_eq!(bill.totals.cgst, None);
    assert_eq!(bill.totals.grand_total, 12_000);

    let doc = db::print_bill(&conn, bill.id, LATER).unwrap();
    assert_eq!(doc.title, "BILL OF SUPPLY");
    assert_eq!(doc.declaration.as_deref(), Some(COMPOSITION_DECLARATION));
}

#[test]
fn unregistered_shop_bills_without_gst_mode_or_gstin() {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    let minimal = ProfileInput {
        legal_name: "Chai Point".into(),
        ..Default::default()
    };
    db::save_profile(&conn, &minimal, NOW).unwrap();

    // Regular registration needs address, state and GSTIN.
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();
    let session = takeaway_with(&conn, "Chai", 2_000, NOW);
    let err = db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), NOW);
    assert!(matches!(&err, Err(DbError::Invalid(m)) if m.contains("GSTIN")), "{err:?}");

    db::save_gst_settings(
        &conn,
        &GstSettings {
            gst_registration_type: GstRegistration::Unregistered,
            gst_price_mode: None,
            gst_rate_bps: 0,
            gst_split_cgst_sgst: false,
            round_off_enabled: false,
        },
        NOW,
    )
    .unwrap();
    let bill = db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), NOW).unwrap();
    assert_eq!(bill.totals.tax_mode, TaxMode::NoGst);
    assert_eq!(bill.totals.grand_total, 2_000);
    let doc = db::print_bill(&conn, bill.id, NOW).unwrap();
    assert_eq!(doc.title, "BILL");
    assert_eq!(doc.place_of_supply, None);
}

#[test]
fn billing_needs_a_business_profile() {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();
    let session = takeaway_with(&conn, "Dosa", 12_000, NOW);
    let err = db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), NOW);
    assert!(matches!(&err, Err(DbError::Invalid(m)) if m.contains("business profile")), "{err:?}");
    // Aggregator sales don't need one.
    let agg = db::open_session(&conn, SessionKind::Aggregator, None, NOW).unwrap();
    db::finalize_aggregator_sale(&conn, agg, 30_000, NOW).unwrap();
}

// -------------------------------------------------------------- Round-off

#[test]
fn round_off_is_applied_and_stored_on_the_bill() {
    let conn = shop();
    set_gst(&conn, |s| s.round_off_enabled = true);

    // 9_990 + 5% (499.5 -> 500) = 10_490 -> 10_500.
    let session = takeaway_with(&conn, "Thali", 9_990, NOW);
    let preview = db::preview_bill(&conn, session, Discount::None, 0).unwrap();
    assert_eq!(preview.round_off, 10);
    assert_eq!(preview.grand_total, 10_500);
    let bill =
        db::finalize_bill(&conn, session, Discount::None, 0, Payment::cash(10_500), NOW).unwrap();
    assert_eq!(bill.totals, preview);
    assert_eq!(bill.change_paise, Some(0));
    let stored: i64 = conn
        .query_row("SELECT round_off_paise FROM bills WHERE id = ?1", [bill.id], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, 10);

    // 9_950 + 498 = 10_448 -> 10_400.
    let bill = bill_one(&conn, 9_950, LATER);
    assert_eq!(bill.totals.round_off, -48);
    assert_eq!(bill.totals.grand_total, 10_400);
    assert_eq!(db::get_bill(&conn, bill.id).unwrap(), bill);
}

// ---------------------------------------------------------- Bill numbering

#[test]
fn bill_number_formats_and_rollover() {
    let conn = shop();
    let numbering = |prefix: &str, reset, digits| BillNumbering {
        prefix: prefix.into(),
        reset,
        digits,
    };

    db::save_bill_numbering(&conn, &numbering("INV/", BillNumberReset::CalendarYear, 4), NOW)
        .unwrap();
    assert_eq!(bill_one(&conn, 1_000, "2026-12-31T23:00:00").bill_number, "INV/2026/0001");
    assert_eq!(bill_one(&conn, 1_000, "2026-12-31T23:30:00").bill_number, "INV/2026/0002");
    assert_eq!(bill_one(&conn, 1_000, "2027-01-01T00:10:00").bill_number, "INV/2027/0001");

    db::save_bill_numbering(&conn, &numbering("A", BillNumberReset::Never, 6), NOW).unwrap();
    assert_eq!(bill_one(&conn, 1_000, "2027-01-02T10:00:00").bill_number, "A000001");
    assert_eq!(bill_one(&conn, 1_000, "2028-06-02T10:00:00").bill_number, "A000002");

    // Default financial-year format keeps counting independently.
    db::save_bill_numbering(&conn, &numbering("", BillNumberReset::FinancialYear, 6), NOW)
        .unwrap();
    assert_eq!(bill_one(&conn, 1_000, "2028-06-03T10:00:00").bill_number, "2028-29/000001");

    // No prefix, never resetting: other formats' numbers aren't counted.
    db::save_bill_numbering(&conn, &numbering("", BillNumberReset::Never, 3), NOW).unwrap();
    assert_eq!(bill_one(&conn, 1_000, "2028-06-04T10:00:00").bill_number, "001");
}

#[test]
fn bill_number_format_is_validated() {
    let conn = shop();
    let save = |prefix: &str, reset, digits| {
        db::save_bill_numbering(
            &conn,
            &BillNumbering {
                prefix: prefix.into(),
                reset,
                digits,
            },
            NOW,
        )
    };
    assert!(is_invalid(save("RESTAURA", BillNumberReset::FinancialYear, 6)), "22 chars > 16");
    assert!(is_invalid(save("IN V", BillNumberReset::Never, 6)));
    assert!(is_invalid(save("A", BillNumberReset::Never, 0)));
    assert!(is_invalid(save("ABCDEFGHI", BillNumberReset::Never, 4)));
    save("ABCDEFGH", BillNumberReset::Never, 8).unwrap();
    assert_eq!(db::load_bill_numbering(&conn).unwrap().prefix, "ABCDEFGH");
}

// --------------------------------------------------------- Payment methods

#[test]
fn disabled_and_system_payment_methods_are_refused() {
    let conn = shop();
    db::update_payment_method(&conn, "upi", "UPI", false, false).unwrap();
    let enabled: Vec<String> = db::list_payment_methods(&conn, true)
        .unwrap()
        .into_iter()
        .map(|m| m.code)
        .collect();
    assert_eq!(enabled, vec!["cash", "card"]);

    let session = takeaway_with(&conn, "Dosa", 12_000, NOW);
    for payment in [Payment::upi(), Payment::other("aggregator"), Payment::other("bitcoin")] {
        let err = db::finalize_bill(&conn, session, Discount::None, 0, payment.clone(), NOW);
        assert!(is_invalid(err), "{payment:?}");
    }
    assert!(is_invalid(db::update_payment_method(&conn, "aggregator", "Agg", false, true)));

    db::update_payment_method(&conn, "card", "Card", false, false).unwrap();
    let err = db::update_payment_method(&conn, "cash", "Cash", true, false);
    assert!(is_invalid(err), "the last enabled method stays enabled");
}

#[test]
fn custom_payment_methods_can_be_added_and_used() {
    let conn = shop();
    let wallet = db::add_payment_method(&conn, "Wallet", false).unwrap();
    assert_eq!(wallet, "wallet");
    let tab = db::add_payment_method(&conn, "Credit (tab)", true).unwrap();
    assert_eq!(tab, "credit_tab");
    assert!(db::add_payment_method(&conn, "wallet", false).is_err(), "labels are unique");

    let bill = {
        let session = takeaway_with(&conn, "Dosa", 12_000, NOW);
        db::finalize_bill(&conn, session, Discount::None, 0, Payment::other(&wallet), NOW).unwrap()
    };
    assert_eq!(bill.payment_method, "wallet");
    assert_eq!(bill.payment_label, "Wallet");

    let session = takeaway_with(&conn, "Dosa", 12_000, NOW);
    let err = db::finalize_bill(&conn, session, Discount::None, 0, Payment::other(&tab), NOW);
    assert!(is_invalid(err), "this method asks for the amount received");
    let tendered = Payment {
        method: tab,
        cash_tendered_paise: Some(13_000),
    };
    let bill = db::finalize_bill(&conn, session, Discount::None, 0, tendered, NOW).unwrap();
    assert_eq!(bill.change_paise, Some(400));

    // Renaming a method keeps its code; old bills show the new label.
    db::update_payment_method(&conn, "wallet", "Paytm Wallet", false, true).unwrap();
    assert_eq!(db::list_bills(&conn, 10).unwrap()[1].bill.payment_label, "Paytm Wallet");
}

// ------------------------------------------------- Settings and old bills

#[test]
fn settings_changes_do_not_alter_finalized_bills() {
    let conn = shop();
    let bill = bill_one(&conn, 12_000, NOW);
    db::print_bill(&conn, bill.id, NOW).unwrap();

    set_gst(&conn, |s| {
        s.gst_registration_type = GstRegistration::Composition;
        s.round_off_enabled = true;
    });
    db::save_bill_numbering(
        &conn,
        &BillNumbering {
            prefix: "X".into(),
            reset: BillNumberReset::Never,
            digits: 3,
        },
        LATER,
    )
    .unwrap();
    db::update_payment_method(&conn, "card", "Card", false, false).unwrap();

    assert_eq!(db::get_bill(&conn, bill.id).unwrap(), bill);
    let doc = db::print_bill(&conn, bill.id, LATER).unwrap();
    assert_eq!(doc.title, "TAX INVOICE", "title follows the bill's own registration");
    assert_eq!(doc.bill.totals.gst, 600);
}

#[test]
fn profile_versions_keep_old_bills_printing_their_original_details() {
    let conn = shop();
    let first = db::current_profile(&conn).unwrap().unwrap();
    let old_bill = bill_one(&conn, 12_000, NOW);
    assert_eq!(old_bill.profile_id, Some(first.id));

    let same = common::save_profile(&conn, LATER);
    assert_eq!(same.id, first.id, "saving unchanged details adds no version");

    let mut moved = common::profile_input();
    moved.address = "88 FC Road, Pune 411004".into();
    let second = db::save_profile(&conn, &moved, LATER).unwrap();
    assert_ne!(second.id, first.id);
    let new_bill = bill_one(&conn, 12_000, LATER);
    assert_eq!(new_bill.profile_id, Some(second.id));

    assert_eq!(db::print_bill(&conn, old_bill.id, LATER).unwrap().shop.address, first.address);
    assert_eq!(db::print_bill(&conn, new_bill.id, LATER).unwrap().shop.address, moved.address);

    assert!(conn
        .execute("UPDATE shop_profiles SET address = 'x' WHERE id = ?1", [first.id])
        .is_err());
    assert!(conn.execute("DELETE FROM shop_profiles WHERE id = ?1", [first.id]).is_err());
}

#[test]
fn profile_is_validated() {
    let conn = shop();
    let with = |change: fn(&mut ProfileInput)| {
        let mut input = common::profile_input();
        change(&mut input);
        db::save_profile(&conn, &input, LATER)
    };
    assert!(is_invalid(with(|p| p.legal_name = "  ".into())));
    assert!(is_invalid(with(|p| p.gstin = Some("27AAPFU0939F1ZX".into()))), "bad checksum");
    assert!(is_invalid(with(|p| p.state_code = Some("29".into()))), "state mismatch");
    assert!(is_invalid(with(|p| p.sac_code = "99A".into())));
    assert!(is_invalid(with(|p| p.fssai_number = "123".into())));

    let saved = with(|p| {
        p.gstin = Some(" 27aapfu0939f1zv ".into());
        p.state_code = None;
    })
    .unwrap();
    assert_eq!(saved.gstin.as_deref(), Some(common::GSTIN));
    assert_eq!(saved.state_code.as_deref(), Some("27"), "state taken from the GSTIN");
    assert_eq!(saved.state_name.as_deref(), Some("Maharashtra"));
    assert_eq!(saved.sac_code, "996331");
}

// --------------------------------------------------------- Invoice content

#[test]
fn invoice_contains_lines_totals_customer_and_follows_print_settings() {
    let conn = shop();
    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_order_line(&conn, session, "Masala Dosa", 2, 12_000, NOW).unwrap();
    db::add_order_line(&conn, session, "Filter Coffee", 1, 4_000, NOW).unwrap();
    let customer = Customer {
        name: Some("  Asha Rao ".into()),
        phone: Some("+91 98200 12345".into()),
        gstin: Some("29aagcb7383j1z4".into()),
        address: None,
    };
    let bill = db::finalize_bill_with_customer(
        &conn,
        session,
        Discount::Fixed(1_000),
        0,
        Payment::cash(30_000),
        &customer,
        NOW,
    )
    .unwrap();
    let stored = bill.customer.clone().unwrap();
    assert_eq!(stored.name.as_deref(), Some("Asha Rao"));
    assert_eq!(stored.gstin.as_deref(), Some("29AAGCB7383J1Z4"));

    let doc = db::print_bill(&conn, bill.id, NOW).unwrap();
    assert_eq!(doc.lines.len(), 2);
    assert_eq!(doc.lines[0].item_name, "Masala Dosa");
    assert_eq!(doc.lines[0].line_total_paise, 24_000);
    // 28_000 - 1_000 = 27_000; GST 1_350.
    assert_eq!(doc.bill.totals.taxable, 27_000);
    assert_eq!(doc.bill.totals.cgst, Some(675));
    assert_eq!(doc.bill.totals.grand_total, 28_350);
    assert_eq!(doc.bill.payment_label, "Cash");
    assert_eq!(doc.bill.change_paise, Some(1_650));
    assert_eq!(doc.customer, Some(stored));
    assert_eq!(doc.sac_code.as_deref(), Some("996331"));
    assert_eq!(doc.footer_text.as_deref(), Some("Thank you, visit again"));
    assert_eq!(doc.shop.display_name(), "Udupi Corner");
    assert_eq!(doc.settings.paper_width_mm, 80);

    let mut print = db::load_print_settings(&conn).unwrap();
    print.show_customer = false;
    print.show_sac = false;
    print.show_footer = false;
    print.paper_width_mm = 58;
    db::save_print_settings(&conn, &print, LATER).unwrap();
    let doc = db::print_bill(&conn, bill.id, LATER).unwrap();
    assert_eq!(doc.customer, None);
    assert_eq!(doc.sac_code, None);
    assert_eq!(doc.footer_text, None);
    assert_eq!(doc.settings.paper_width_mm, 58);
}

#[test]
fn customer_details_are_validated() {
    let conn = shop();
    let session = takeaway_with(&conn, "Dosa", 12_000, NOW);
    let attempt = |customer: Customer| {
        db::finalize_bill_with_customer(
            &conn,
            session,
            Discount::None,
            0,
            Payment::card(),
            &customer,
            NOW,
        )
    };
    assert!(is_invalid(attempt(Customer {
        gstin: Some("27AAPFU0939F1ZX".into()),
        ..Default::default()
    })));
    assert!(is_invalid(attempt(Customer {
        phone: Some("call me".into()),
        ..Default::default()
    })));
    let bill = attempt(Customer {
        name: Some("   ".into()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(bill.customer, None, "blank details are not stored");
}

#[test]
fn print_settings_are_validated() {
    let conn = shop();
    let mut print = db::load_print_settings(&conn).unwrap();
    print.paper_width_mm = 30;
    assert!(is_invalid(db::save_print_settings(&conn, &print, NOW)));
    print.paper_width_mm = 58;
    print.margin_mm = 15;
    assert!(is_invalid(db::save_print_settings(&conn, &print, NOW)));
    print.margin_mm = 3;
    print.bill_copies = 6;
    assert!(is_invalid(db::save_print_settings(&conn, &print, NOW)));
    print.bill_copies = 2;
    print.paper_width_mm = 72;
    db::save_print_settings(&conn, &print, NOW).unwrap();
    assert_eq!(db::load_print_settings(&conn).unwrap(), print);
}

#[test]
fn silent_printing_needs_a_bill_printer_and_can_share_it_with_the_kitchen() {
    let conn = shop();
    let mut print = db::load_print_settings(&conn).unwrap();
    assert!(!print.silent_print);
    assert!(print.bill_printer.is_empty());
    assert!(print.kot_printer.is_empty());

    print.silent_print = true;
    assert!(is_invalid(db::save_print_settings(&conn, &print, NOW)));

    print.bill_printer = "  Counter  ".into();
    print.kot_printer = "".into();
    db::save_print_settings(&conn, &print, NOW).unwrap();
    let saved = db::load_print_settings(&conn).unwrap();
    assert!(saved.silent_print);
    assert_eq!(saved.bill_printer, "Counter");
    assert_eq!(saved.kot_printer, "");

    print.kot_printer = "Kitchen".into();
    db::save_print_settings(&conn, &print, LATER).unwrap();
    assert_eq!(db::load_print_settings(&conn).unwrap().kot_printer, "Kitchen");
}

#[test]
fn a_bill_print_is_counted_only_when_it_is_recorded() {
    let conn = shop();
    let bill = bill_one(&conn, 12_000, NOW);
    let preview = db::preview_invoice(&conn, bill.id).unwrap();
    assert_eq!(preview.print_number, 1);
    assert!(!preview.duplicate);
    assert_eq!(db::get_bill_detail(&conn, bill.id).unwrap().print_count, 0);

    assert_eq!(db::record_bill_print(&conn, bill.id, NOW).unwrap(), 1);
    let reprint = db::preview_invoice(&conn, bill.id).unwrap();
    assert_eq!(reprint.print_number, 2);
    assert!(reprint.duplicate);
    assert_eq!(db::get_bill_detail(&conn, bill.id).unwrap().print_count, 1);
}

#[test]
fn reprints_are_marked_duplicate_and_counted() {
    let conn = shop();
    let bill = bill_one(&conn, 12_000, NOW);
    let first = db::print_bill(&conn, bill.id, NOW).unwrap();
    assert!(!first.duplicate);
    assert_eq!(first.print_number, 1);
    let second = db::print_bill(&conn, bill.id, LATER).unwrap();
    assert!(second.duplicate);
    assert_eq!(second.print_number, 2);
    assert_eq!(db::get_bill_detail(&conn, bill.id).unwrap().print_count, 2);
    assert!(db::preview_invoice(&conn, bill.id).unwrap().duplicate);
    assert_eq!(db::get_bill_detail(&conn, bill.id).unwrap().print_count, 2);

    let mut print = db::load_print_settings(&conn).unwrap();
    print.mark_duplicate = false;
    db::save_print_settings(&conn, &print, LATER).unwrap();
    let third = db::print_bill(&conn, bill.id, LATER).unwrap();
    assert!(!third.duplicate);
    assert_eq!(third.print_number, 3);
}

#[test]
fn aggregator_bills_print_as_order_slips() {
    let conn = shop();
    let session = db::open_session(&conn, SessionKind::Aggregator, None, NOW).unwrap();
    let bill = db::finalize_aggregator_sale(&conn, session, 30_000, NOW).unwrap();
    let doc = db::print_bill(&conn, bill.id, NOW).unwrap();
    assert_eq!(doc.title, "AGGREGATOR ORDER");
    assert_eq!(doc.declaration.as_deref(), Some(db::AGGREGATOR_DECLARATION));
    assert_eq!(doc.sac_code, None);
    assert_eq!(doc.place_of_supply, None);
}

// ---------------------------------------------------------------------- KOT

fn kot_line(item: &str, delta: i64) -> KotLine {
    KotLine {
        item_name: item.into(),
        quantity_delta: delta,
    }
}

#[test]
fn kots_send_only_changes_since_the_last_one() {
    let conn = shop();
    let south = db::add_menu_category(&conn, "South Indian").unwrap();
    let dosa = db::add_menu_item(&conn, south, "Masala Dosa", 12_000).unwrap();
    let coffee = db::add_menu_item(&conn, south, "Filter Coffee", 4_000).unwrap();
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();
    let session = db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();

    db::add_menu_item_to_session(&conn, session, dosa, 2, NOW).unwrap();
    let coffee_line = db::add_menu_item_to_session(&conn, session, coffee, 1, NOW).unwrap();
    let kot1 = db::create_kot(&conn, session, NOW).unwrap();
    assert_eq!(kot1.kot_number, 1);
    assert_eq!(kot1.table_name.as_deref(), Some("T1"));
    assert_eq!(kot1.lines, vec![kot_line("Masala Dosa", 2), kot_line("Filter Coffee", 1)]);

    let err = db::create_kot(&conn, session, NOW);
    assert!(matches!(&err, Err(DbError::Invalid(m)) if m.contains("nothing new")), "{err:?}");

    db::add_menu_item_to_session(&conn, session, dosa, 1, LATER).unwrap();
    db::remove_order_line(&conn, coffee_line).unwrap();
    assert_eq!(
        db::pending_kot_lines(&conn, session).unwrap(),
        vec![kot_line("Masala Dosa", 1), kot_line("Filter Coffee", -1)]
    );
    let kot2 = db::create_kot(&conn, session, LATER).unwrap();
    assert_eq!(kot2.kot_number, 2);
    assert!(db::pending_kot_lines(&conn, session).unwrap().is_empty());

    assert_eq!(db::get_kot(&conn, kot1.id).unwrap(), kot1, "reprints show the stored KOT");
    assert_eq!(db::list_kots(&conn, session).unwrap(), vec![kot1.clone(), kot2]);
    assert!(conn.execute("DELETE FROM kots WHERE id = ?1", [kot1.id]).is_err());

    let doc = db::kot_document(&conn, kot1.id).unwrap();
    assert_eq!(doc.shop_name.as_deref(), Some("Udupi Corner"));

    db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), LATER).unwrap();
    assert!(is_invalid(db::create_kot(&conn, session, LATER)), "billed session");
}

#[test]
fn kot_can_be_turned_off() {
    let conn = shop();
    let session = takeaway_with(&conn, "Dosa", 12_000, NOW);
    set_operations(&conn, |o| o.kot_enabled = false);
    let err = db::create_kot(&conn, session, NOW);
    assert!(matches!(&err, Err(DbError::Invalid(m)) if m.contains("turned off")), "{err:?}");
}

// ------------------------------------------------------------ Order options

#[test]
fn order_types_can_be_turned_off() {
    let conn = shop();
    let t1 = db::add_dining_table(&conn, "T1", 4).unwrap();

    set_operations(&conn, |o| o.takeaway_enabled = false);
    assert!(is_invalid(db::open_session(&conn, SessionKind::Takeaway, None, NOW)));
    db::open_session(&conn, SessionKind::DineIn, Some(t1), NOW).unwrap();

    set_operations(&conn, |o| {
        o.takeaway_enabled = true;
        o.dine_in_enabled = false;
    });
    let t2 = db::add_dining_table(&conn, "T2", 4).unwrap();
    assert!(is_invalid(db::open_session(&conn, SessionKind::DineIn, Some(t2), NOW)));
    db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::open_session(&conn, SessionKind::Aggregator, None, NOW).unwrap();
}

#[test]
fn cancel_reason_can_be_made_optional() {
    let conn = shop();
    let session = takeaway_with(&conn, "Dosa", 12_000, NOW);
    assert!(is_invalid(db::cancel_session(&conn, session, None, NOW)));

    set_operations(&conn, |o| o.cancel_reason_required = false);
    db::cancel_session(&conn, session, None, LATER).unwrap();
    let view = db::get_session(&conn, session).unwrap();
    assert_eq!(view.cancel_reason, None);
}

// ---------------------------------------------------------------- Migration

#[test]
fn migrating_v2_to_v3_keeps_existing_bills_unchanged() {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate_to(&mut conn, 2, NOW).unwrap();
    conn.execute_batch(
        "UPDATE shop_settings SET gst_price_mode = 'tax_exclusive', gst_rate_bps = 500;
         INSERT INTO order_sessions (id, kind, opened_at) VALUES (1, 'takeaway', '2026-12-22T12:00:00');
         INSERT INTO order_lines (session_id, item_name, quantity, unit_price_paise, line_total_paise, created_at)
             VALUES (1, 'Thali', 1, 20000, 20000, '2026-12-22T12:05:00');
         INSERT INTO bills (id, bill_number, session_id, finalized_at, tax_mode, gst_rate_bps,
                            items_subtotal_paise, discount_paise, discount_clamped, adjustments_paise,
                            amount_paise, taxable_paise, gst_paise, cgst_paise, sgst_paise,
                            grand_total_paise, payment_method, cash_tendered_paise, change_paise)
             VALUES (1, '2026-27/000001', 1, '2026-12-22T13:00:00', 'tax_exclusive', 500,
                     20000, 0, 0, 0, 20000, 20000, 1000, 500, 500, 21000, 'cash', 50000, 29000);
         UPDATE order_sessions SET status = 'billed', closed_at = '2026-12-22T13:00:00' WHERE id = 1;",
    )
    .unwrap();
    let columns = "id, bill_number, session_id, finalized_at, tax_mode, gst_rate_bps,
        items_subtotal_paise, discount_paise, discount_clamped, adjustments_paise, amount_paise,
        taxable_paise, gst_paise, cgst_paise, sgst_paise, grand_total_paise, payment_method,
        cash_tendered_paise, change_paise";
    let rows = |conn: &Connection| -> Vec<String> {
        conn.prepare(&format!("SELECT {columns} FROM bills ORDER BY id"))
            .unwrap()
            .query_map([], |row| {
                Ok((0..19)
                    .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
                    .collect::<Vec<_>>()
                    .join("|"))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let before = rows(&conn);

    db::migrate(&mut conn, LATER).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap(), db::SCHEMA_VERSION);
    assert_eq!(rows(&conn), before);
    let bill = db::get_bill(&conn, 1).unwrap();
    assert_eq!(bill.gst_registration_type, GstRegistration::Regular);
    assert_eq!(bill.cash_tendered_paise, Some(50_000));
    assert_eq!(bill.change_paise, Some(29_000));
    assert_eq!(bill.payments.len(), 1);
    assert_eq!(bill.payments[0].method, "cash");
    assert_eq!(bill.payments[0].amount_paise, 21_000);
    assert!(conn
        .execute("UPDATE bills SET round_off_paise = 1 WHERE id = 1", [])
        .is_err());

    // Settings keep their v2 values and new ones get defaults.
    let settings = db::load_all_settings(&conn).unwrap();
    assert_eq!(settings.gst.gst_price_mode, Some(GstPriceMode::TaxExclusive));
    assert!(!settings.gst.round_off_enabled);
    assert_eq!(settings.numbering.reset, BillNumberReset::FinancialYear);
    assert_eq!(settings.print.paper_width_mm, 80);
    assert!(!settings.print.silent_print);
    assert!(settings.print.bill_printer.is_empty());
    assert!(settings.operations.kot_enabled);

    // Old bills without a profile print with the first profile saved.
    let profile = common::save_profile(&conn, LATER);
    assert_eq!(db::print_bill(&conn, 1, LATER).unwrap().shop.id, profile.id);

    // Numbering continues after the migrated bill.
    let session = takeaway_with(&conn, "Lassi", 6_000, LATER);
    let new_bill =
        db::finalize_bill(&conn, session, Discount::None, 0, Payment::card(), LATER).unwrap();
    assert_eq!(new_bill.bill_number, "2026-27/000002");
}

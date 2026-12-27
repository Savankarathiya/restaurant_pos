mod common;

use base64::Engine;
use restaurant_pos_lib::backup::{self, BackupKind, BackupService, MemorySecretStore};
use restaurant_pos_lib::db::{self, Payment, Role, SessionKind, UpiQrMode};
use restaurant_pos_lib::escpos;
use restaurant_pos_lib::feed;
use restaurant_pos_lib::gst::{Discount, GstPriceMode};
use restaurant_pos_lib::intake;
use restaurant_pos_lib::license::{self, License, LicenseStatus, Module, VendorKeys};
use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

const NOW: &str = "2026-12-22T19:30:00";

fn shop() -> Connection {
    let mut conn = db::open_in_memory().unwrap();
    db::migrate(&mut conn, NOW).unwrap();
    db::update_gst_settings(&conn, GstPriceMode::TaxExclusive, 500, true, NOW).unwrap();
    common::save_profile(&conn, NOW);
    conn
}

fn set_print(conn: &Connection, change: impl FnOnce(&mut db::PrintSettings)) {
    let mut s = db::load_print_settings(conn).unwrap();
    change(&mut s);
    db::save_print_settings(conn, &s, NOW).unwrap();
}

fn bill(conn: &Connection, payment: Payment) -> db::Bill {
    let session = db::open_session(conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_order_line(conn, session, "Masala Dosa", 2, 12_000, NOW).unwrap();
    db::finalize_bill(conn, session, Discount::None, 0, payment, NOW).unwrap()
}

fn count(haystack: &[u8], needle: &[u8]) -> usize {
    haystack.windows(needle.len()).filter(|w| *w == needle).count()
}

fn logo() -> String {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 16, 8);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0, 0, 0, 255].repeat(16 * 8)).unwrap();
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rpos-ed-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn thermal_printing_needs_a_printer_and_receipt_paper() {
    let conn = shop();
    let mut s = db::load_print_settings(&conn).unwrap();
    assert!(!s.escpos && s.auto_cut);
    s.escpos = true;
    assert!(db::save_print_settings(&conn, &s, NOW).is_err());
    s.bill_printer = "Receipt".into();
    s.paper_width_mm = 210;
    assert!(db::save_print_settings(&conn, &s, NOW).is_err());
    s.paper_width_mm = 80;
    db::save_print_settings(&conn, &s, NOW).unwrap();
    assert_eq!(db::load_print_settings(&conn).unwrap(), s);
}

#[test]
fn escpos_bill_cuts_after_every_copy() {
    let conn = shop();
    set_print(&conn, |s| s.bill_copies = 2);
    let b = bill(&conn, Payment::cash(30_000));
    let doc = db::preview_invoice(&conn, b.id).unwrap();
    let bytes = escpos::invoice(&doc);
    assert_eq!(count(&bytes, &escpos::CUT), 2);
    assert!(bytes.ends_with(&escpos::CUT));
    let text = String::from_utf8_lossy(&bytes);
    for part in ["Udupi Corner", "TAX INVOICE", "Masala Dosa", "CGST @ 2.5%", "Rs.252.00", "Change"] {
        assert!(text.contains(part), "missing {part}");
    }
    set_print(&conn, |s| s.auto_cut = false);
    let bytes = escpos::invoice(&db::preview_invoice(&conn, b.id).unwrap());
    assert_eq!(count(&bytes, &escpos::CUT), 0);
}

#[test]
fn bill_can_be_printed_before_payment() {
    let conn = shop();
    set_print(&conn, |s| {
        s.bill_copies = 2;
        s.upi_id = "udupi@okbank".into();
    });
    let table = db::add_dining_table(&conn, "T1", 4).unwrap();
    let session = db::open_session(&conn, SessionKind::DineIn, Some(table), NOW).unwrap();
    let nobody = db::Customer::default();
    assert!(db::prebill_document(&conn, session, Discount::None, 0, &nobody, NOW).is_err());
    db::add_order_line(&conn, session, "Masala Dosa", 2, 12_000, NOW).unwrap();

    let customer = db::Customer { name: Some(" Asha ".into()), ..Default::default() };
    let discount = Discount::PercentBps(1_000);
    let doc = db::prebill_document(&conn, session, discount, 500, &customer, NOW).unwrap();
    let expected = db::preview_bill(&conn, session, discount, 500).unwrap();
    assert!(doc.prebill);
    assert_eq!(doc.bill.totals, expected);
    assert_eq!(doc.table_name.as_deref(), Some("T1"));
    assert_eq!(doc.upi_qr.as_ref().unwrap().amount_paise, expected.grand_total);
    assert!(db::get_prebill(&conn, session).unwrap().is_none());

    let bytes = escpos::invoice(&doc);
    assert_eq!(count(&bytes, &escpos::CUT), 1);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("Payment pending") && text.contains("Masala Dosa"));
    assert!(!text.contains("Bill no.") && !text.contains("Paid by"));

    let saved = db::record_prebill(&conn, session, discount, 500, &customer, NOW).unwrap();
    assert_eq!(saved.discount, discount);
    assert_eq!(saved.adjustments_paise, 500);
    assert_eq!(saved.grand_total_paise, expected.grand_total);
    assert_eq!(saved.customer.as_ref().unwrap().name.as_deref(), Some("Asha"));
    assert_eq!(db::get_session(&conn, session).unwrap().prebill, Some(saved));
    assert!(db::list_dining_tables(&conn).unwrap()[0].bill_printed);
    assert!(db::list_open_sessions(&conn).unwrap()[0].bill_printed);
    let bills: i64 = conn.query_row("SELECT COUNT(*) FROM bills", [], |r| r.get(0)).unwrap();
    assert_eq!(bills, 0);

    let again = db::record_prebill(&conn, session, Discount::None, 0, &nobody, NOW).unwrap();
    assert!(again.customer.is_none());
    assert_eq!(again.grand_total_paise, 25_200);

    set_print(&conn, |s| s.upi_qr_mode = UpiQrMode::Off);
    assert!(db::prebill_document(&conn, session, Discount::None, 0, &nobody, NOW).unwrap().upi_qr.is_none());

    let b = db::finalize_bill(&conn, session, Discount::None, 0, Payment::cash(30_000), NOW).unwrap();
    assert!(!db::preview_invoice(&conn, b.id).unwrap().prebill);
    assert!(db::prebill_document(&conn, session, Discount::None, 0, &nobody, NOW).is_err());
    assert!(!db::list_dining_tables(&conn).unwrap()[0].bill_printed);
}

#[test]
fn logo_and_upi_qr_are_printed() {
    let conn = shop();
    assert!(db::save_logo(&conn, "bm90IGEgcG5n", NOW).is_err());
    db::save_logo(&conn, &format!("data:image/png;base64,{}", logo()), NOW).unwrap();
    let mut s = db::load_print_settings(&conn).unwrap();
    s.upi_id = "not-an-id".into();
    assert!(db::save_print_settings(&conn, &s, NOW).is_err());
    set_print(&conn, |s| s.upi_id = "udupi@okbank".into());

    let card = db::preview_invoice(&conn, bill(&conn, Payment::card()).id).unwrap();
    assert_eq!(card.logo.as_deref(), Some(logo().as_str()));
    assert!(card.upi_qr.is_none());

    let upi_bill = bill(&conn, Payment::upi());
    let doc = db::preview_invoice(&conn, upi_bill.id).unwrap();
    let qr = doc.upi_qr.clone().unwrap();
    assert_eq!(qr.amount_paise, 25_200);
    assert!(qr.payload.starts_with("upi://pay?pa=udupi@okbank&pn=Udupi%20Corner&am=252.00&cu=INR"));
    assert_eq!(qr.modules.len(), qr.size * qr.size);
    assert!(count(&escpos::invoice(&doc), &[0x1d, b'v', b'0']) >= 2);

    set_print(&conn, |s| {
        s.upi_qr_mode = UpiQrMode::Always;
        s.show_logo = false;
    });
    let card = db::preview_invoice(&conn, card.bill.id).unwrap();
    assert!(card.logo.is_none());
    assert_eq!(card.upi_qr.unwrap().amount_paise, 25_200);
}

#[test]
fn kots_are_routed_to_kitchen_stations() {
    let conn = shop();
    set_print(&conn, |s| {
        s.bill_printer = "Counter".into();
        s.kot_printer = "Kitchen".into();
    });
    let food = db::add_menu_category(&conn, "Food").unwrap();
    let drinks = db::add_menu_category(&conn, "Drinks").unwrap();
    let dosa = db::add_menu_item(&conn, food, "Dosa", 10_000).unwrap();
    let juice = db::add_menu_item(&conn, drinks, "Juice", 5_000).unwrap();
    let bar = db::add_kitchen_station(&conn, "Bar", "BarPrinter").unwrap();
    assert!(db::add_kitchen_station(&conn, "bar", "").is_err());
    db::set_category_station(&conn, drinks, Some(bar)).unwrap();

    let session = db::open_session(&conn, SessionKind::Takeaway, None, NOW).unwrap();
    db::add_menu_item_to_session(&conn, session, dosa, 1, NOW).unwrap();
    let juice_line = db::add_menu_item_to_session(&conn, session, juice, 2, NOW).unwrap();
    let kot = db::create_kot(&conn, session, NOW).unwrap();
    let doc = db::kot_document(&conn, kot.id).unwrap();
    assert_eq!(doc.routes.len(), 2);
    assert_eq!(doc.routes[0].printer, "Kitchen");
    assert_eq!(doc.routes[0].lines[0].item_name, "Dosa");
    assert_eq!(doc.routes[1].station_name.as_deref(), Some("Bar"));
    assert_eq!(doc.routes[1].printer, "BarPrinter");
    let bytes = escpos::kot(&doc, &doc.routes[1], false);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("BAR") && text.contains("2 x Juice") && !text.contains("Dosa"));

    // A cancelled item still goes to its station.
    db::remove_order_line(&conn, juice_line).unwrap();
    let kot = db::create_kot(&conn, session, NOW).unwrap();
    let doc = db::kot_document(&conn, kot.id).unwrap();
    assert_eq!(doc.routes.len(), 1);
    assert_eq!(doc.routes[0].printer, "BarPrinter");

    db::update_kitchen_station(&conn, bar, "Bar", "BarPrinter", false).unwrap();
    let doc = db::kot_document(&conn, kot.id).unwrap();
    assert_eq!(doc.routes[0].printer, "Kitchen");
}

#[test]
fn staff_sign_in_starts_with_an_owner() {
    let conn = shop();
    assert!(!db::staff_login_enabled(&conn).unwrap());
    assert!(db::add_staff(&conn, "Ravi", Role::Cashier, "1234", NOW).is_err());
    assert!(db::add_staff(&conn, "Asha", Role::Owner, "12", NOW).is_err());
    let owner = db::add_staff(&conn, "Asha", Role::Owner, "4321", NOW).unwrap();
    assert!(db::staff_login_enabled(&conn).unwrap());
    let cashier = db::add_staff(&conn, "Ravi", Role::Cashier, "1111", NOW).unwrap();

    assert_eq!(db::verify_staff_pin(&conn, cashier.id, "1111").unwrap(), cashier);
    assert!(db::verify_staff_pin(&conn, cashier.id, "2222").is_err());
    let stored: String = conn.query_row("SELECT pin_hash FROM staff WHERE id = ?1", [cashier.id], |r| r.get(0)).unwrap();
    assert_ne!(stored, "1111");

    assert!(db::update_staff(&conn, owner.id, "Asha", Role::Manager, true).is_err());
    assert!(db::update_staff(&conn, owner.id, "Asha", Role::Owner, false).is_err());

    let b = bill(&conn, Payment::card());
    db::record_bill_staff(&conn, b.id, &cashier).unwrap();
    assert_eq!(db::get_bill_detail(&conn, b.id).unwrap().staff_name.as_deref(), Some("Ravi"));
    assert!(conn.execute("DELETE FROM bill_staff", []).is_err());

    db::update_staff(&conn, cashier.id, "Ravi", Role::Cashier, false).unwrap();
    assert!(db::verify_staff_pin(&conn, cashier.id, "1111").is_err());
    db::set_staff_login_enabled(&conn, false, NOW).unwrap();
    assert!(!db::staff_login_enabled(&conn).unwrap());
}

fn feed_json() -> serde_json::Value {
    serde_json::json!({ "orders": [
        { "external_order_id": "SW-1", "lines": [
            { "external_id": "d1", "item_name": "Dosa", "quantity": 2, "unit_price_paise": 12000 } ] },
        { "external_order_id": "SW-2", "food_value_paise": 5000, "lines": [
            { "item_name": "Coffee", "quantity": 1, "unit_price_paise": 4000 } ] },
        { "external_order_id": "SW-3", "lines": [] }
    ] })
}

#[test]
fn feed_orders_are_imported_once() {
    let conn = shop();
    let first = db::import_feed_orders(&conn, "swiggy", feed::parse_feed(feed_json()).unwrap(), NOW).unwrap();
    assert_eq!((first.added, first.skipped, first.errors.len()), (2, 0, 1));
    let again = db::import_feed_orders(&conn, "swiggy", feed::parse_feed(feed_json()["orders"].clone()).unwrap(), NOW).unwrap();
    assert_eq!((again.added, again.skipped), (0, 2));
    assert!(feed::parse_feed(serde_json::json!({ "data": 1 })).is_err());

    let order = db::list_aggregator_orders(&conn, false).unwrap().into_iter().find(|o| o.external_order_id == "SW-1").unwrap();
    let slip = db::aggregator_slip(&conn, order.id).unwrap();
    let text = String::from_utf8_lossy(&escpos::aggregator_slip(&slip)).to_string();
    assert!(text.contains("SWIGGY ORDER") && text.contains("SW-1") && text.contains("Rs.240.00"));
    let kot = db::accept_aggregator_order(&conn, order.id, NOW).unwrap().unwrap();
    assert_eq!(db::kot_document(&conn, kot).unwrap().aggregator.as_deref(), Some("Swiggy SW-1"));
}

#[test]
fn feeds_are_fetched_with_the_api_key() {
    assert!(feed::check_feed_url("http://example.com/orders").is_err());
    assert!(feed::check_feed_url("http://127.0.0.1@example.com/").is_err());
    assert!(feed::check_feed_url("https://partner.example.com/orders").is_ok());

    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = server.server_addr().to_ip().unwrap().port();
    let worker = std::thread::spawn(move || {
        let request = server.recv().unwrap();
        let auth = request
            .headers()
            .iter()
            .find(|h| h.field.equiv("Authorization"))
            .map(|h| h.value.to_string());
        request.respond(tiny_http::Response::from_string(feed_json().to_string())).unwrap();
        auth
    });
    let orders = feed::fetch_feed(&format!("http://127.0.0.1:{port}/orders"), Some("secret")).unwrap();
    assert_eq!(orders.len(), 3);
    assert_eq!(worker.join().unwrap().as_deref(), Some("Bearer secret"));
}

#[test]
fn tablet_page_lists_every_enabled_channel() {
    let conn = shop();
    db::add_aggregator_channel(&conn, "Food <Fast>").unwrap();
    db::set_aggregator_channel_enabled(&conn, "zomato", false).unwrap();
    let page = intake::tablet_page(&db::list_aggregator_channels(&conn, false).unwrap());
    assert!(page.contains("Food &lt;Fast&gt;"));
    assert!(!page.contains("value=\"zomato\""));
}

fn day(text: &str) -> chrono::NaiveDate {
    license::parse_date(text).unwrap()
}

fn subscription(computers: &[&str], expires_on: &str) -> License {
    License {
        restaurant_id: "R-0001".into(),
        restaurant: "Udupi Corner".into(),
        computers: computers.iter().map(|c| c.to_string()).collect(),
        modules: vec![Module::Floor, Module::Printing, Module::Dashboard, Module::Staff],
        issued_at: NOW.into(),
        starts_on: "2026-12-22".into(),
        expires_on: expires_on.into(),
    }
}

fn vendor(secret: &[u8; 32]) -> VendorKeys {
    let public = ed25519_dalek::SigningKey::from_bytes(secret).verifying_key().to_bytes();
    VendorKeys { license_public_key: license::key_to_hex(&public), backup_public_key: String::new() }
}

#[test]
fn new_installs_get_a_seven_day_trial() {
    use license::{Activation, Phase};
    let keys = vendor(&[7u8; 32]);
    let pc = license::computer_id_from("pc-1");
    let start = day("2026-12-22");
    let activation = Activation::new(start);
    let at = |d: &str| LicenseStatus::evaluate(&keys, None, &activation, &pc, day(d));

    let open = LicenseStatus::evaluate(&VendorKeys::default(), None, &activation, &pc, start);
    assert!(!open.enforced && open.has(Module::Dashboard));

    let trial = at("2026-12-22");
    assert_eq!(trial.phase, Phase::Trial);
    assert_eq!(trial.modules, license::TRIAL_MODULES.to_vec());
    assert_eq!(trial.ends_on.as_deref(), Some("2026-12-28"));
    assert_eq!(at("2026-12-28").phase, Phase::Trial);
    let over = at("2026-12-29");
    assert!(over.locked() && over.modules.is_empty());

    let broken = VendorKeys { license_public_key: "oops".into(), backup_public_key: String::new() };
    assert!(LicenseStatus::evaluate(&broken, None, &activation, &pc, start).locked());
}

#[test]
fn subscriptions_warn_then_give_grace_then_lock() {
    use license::{Activation, Phase};
    let secret = [7u8; 32];
    let keys = vendor(&secret);
    let pc = license::computer_id_from("pc-1");
    let other = license::computer_id_from("pc-2");
    let end = license::subscription_end(day("2026-12-22"), 3).unwrap();
    assert_eq!(license::format_date(end), "2027-03-21");
    let issued = license::issue_license(&subscription(&[&pc, &other], "2027-03-21"), &secret).unwrap();

    let mut activation = Activation::new(day("2026-12-22"));
    license::accept_license(&keys, &issued, &mut activation, &pc, day("2026-12-22")).unwrap();
    let at = |d: &str| LicenseStatus::evaluate(&keys, Some(&issued), &activation, &pc, day(d));

    let active = at("2027-01-10");
    assert_eq!(active.phase, Phase::Active);
    assert!(active.has(Module::Dashboard) && !active.has(Module::Aggregators) && !active.warning);
    assert!(!at("2027-03-05").warning);
    assert!(at("2027-03-06").warning);
    assert_eq!(at("2027-03-21").phase, Phase::Active);

    let grace = at("2027-03-22");
    assert_eq!(grace.phase, Phase::Grace);
    assert_eq!(grace.modules, vec![Module::Floor, Module::Printing]);
    assert!(grace.staff_login_allowed());
    assert_eq!(at("2027-03-24").phase, Phase::Grace);
    assert!(at("2027-03-25").locked());

    // The same key works on the second approved computer only.
    let fresh = Activation::new(day("2026-12-22"));
    assert_eq!(LicenseStatus::evaluate(&keys, Some(&issued), &fresh, &other, day("2027-01-01")).phase, Phase::Active);
    let stranger = license::computer_id_from("pc-3");
    assert!(LicenseStatus::evaluate(&keys, Some(&issued), &fresh, &stranger, day("2027-01-01")).locked());

    // Removing the key does not bring the trial back.
    assert!(LicenseStatus::evaluate(&keys, None, &activation, &pc, day("2026-12-23")).locked());
}

#[test]
fn subscription_keys_resist_tampering_and_clock_changes() {
    use license::{Activation, Phase};
    let secret = [7u8; 32];
    let keys = vendor(&secret);
    let pc = license::computer_id_from("pc-1");
    assert_eq!(license::normalize_computer_id(&pc.to_lowercase().replace('-', "")), Some(pc.clone()));
    let mut activation = Activation::new(day("2026-12-22"));
    let base = subscription(&[&pc], "2027-01-21");

    let forged = license::issue_license(&base, &[8u8; 32]).unwrap();
    assert!(license::accept_license(&keys, &forged, &mut activation, &pc, day("2026-12-22")).is_err());
    let issued = license::issue_license(&base, &secret).unwrap();
    let mut tampered = issued.clone().into_bytes();
    tampered[10] = if tampered[10] == b'A' { b'B' } else { b'A' };
    assert!(license::verify_license(&String::from_utf8(tampered).unwrap(), &license::key_from_hex(&keys.license_public_key).unwrap()).is_err());
    license::accept_license(&keys, &issued, &mut activation, &pc, day("2026-12-22")).unwrap();

    let elsewhere = License { restaurant_id: "R-0002".into(), issued_at: "2026-12-23T10:00:00".into(), ..base.clone() };
    let elsewhere = license::issue_license(&elsewhere, &secret).unwrap();
    assert!(license::accept_license(&keys, &elsewhere, &mut activation, &pc, day("2026-12-23")).is_err());

    assert!(activation.observe(day("2027-02-01")));
    let status = LicenseStatus::evaluate(&keys, Some(&issued), &activation, &pc, day("2027-01-01"));
    assert!(status.locked() && status.clock_behind);
    assert!(license::accept_license(&keys, &issued, &mut activation, &pc, day("2027-01-01")).is_err());

    let renewal = License { issued_at: "2027-02-01T09:00:00".into(), starts_on: "2027-02-01".into(), expires_on: "2027-02-28".into(), ..base.clone() };
    let renewal = license::issue_license(&renewal, &secret).unwrap();
    license::accept_license(&keys, &renewal, &mut activation, &pc, day("2027-02-01")).unwrap();
    assert_eq!(LicenseStatus::evaluate(&keys, Some(&renewal), &activation, &pc, day("2027-02-01")).phase, Phase::Active);
    assert!(license::accept_license(&keys, &issued, &mut activation, &pc, day("2027-01-01")).is_err());

    let merged = Activation::new(day("2027-03-01")).merge(activation.clone());
    assert_eq!(merged, activation);
}

#[test]
fn vendor_recovery_is_opt_in_and_rescues_a_backup() {
    let dir = TempDir::new("vendor");
    let conn = shop();
    let station = db::add_kitchen_station(&conn, "Bar", "BarPrinter").unwrap();
    let drinks = db::add_menu_category(&conn, "Drinks").unwrap();
    db::set_category_station(&conn, drinks, Some(station)).unwrap();
    db::add_staff(&conn, "Asha", Role::Owner, "4321", NOW).unwrap();
    let channel = db::add_aggregator_channel(&conn, "Magicpin").unwrap();
    db::save_aggregator_connection(&conn, &channel, "https://example.com/feed", true, 60).unwrap();

    let secret = [9u8; 32];
    let public = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(secret)).to_bytes();
    let mut service = BackupService::open(&dir.0, Box::new(MemorySecretStore::default())).unwrap();
    service.set_vendor_key(Some(public));
    service.set_up("dosa-and-chai").unwrap();
    assert!(!service.status(NOW).vendor_recovery_enabled);

    let run = service.run(&conn, BackupKind::Settings, "manual", NOW).unwrap();
    let file = dir.0.join("backups").join(&run.file_name);
    let recovery = backup::generate_recovery_key();
    assert!(rpos_shared::backup::rescue_file(&fs::read(&file).unwrap(), &secret, &recovery).is_err());

    assert!(service.set_vendor_recovery("wrong-password", true).is_err());
    service.set_vendor_recovery("dosa-and-chai", true).unwrap();
    service.run(&conn, BackupKind::Settings, "manual", NOW).unwrap();
    let bytes = fs::read(&file).unwrap();
    assert!(rpos_shared::backup::rescue_file(&bytes, &[1u8; 32], &recovery).is_err());
    let rescued = dir.0.join("rescued.rpbak");
    fs::write(&rescued, rpos_shared::backup::rescue_file(&bytes, &secret, &recovery).unwrap()).unwrap();

    let other = TempDir::new("vendor-target");
    let mut target = db::open_in_memory().unwrap();
    db::migrate(&mut target, NOW).unwrap();
    let mut restore = BackupService::open(&other.0, Box::new(MemorySecretStore::default())).unwrap();
    restore.set_restore_wait(Duration::ZERO);
    let preview = restore.prepare_restore(&target, &rescued, &recovery).unwrap();
    restore.execute_restore(&mut target, &preview.token, &preview.confirm_text, false, NOW).unwrap();

    assert_eq!(db::list_menu_categories(&target).unwrap()[0].kitchen_station_id, Some(station));
    assert!(db::staff_login_enabled(&target).unwrap());
    let feed = db::list_aggregator_connections(&target).unwrap().into_iter().find(|c| c.channel == channel).unwrap();
    assert_eq!(feed.interval_seconds, 60);

    service.set_vendor_recovery("dosa-and-chai", false).unwrap();
    assert!(!service.status(NOW).vendor_recovery_enabled);
}

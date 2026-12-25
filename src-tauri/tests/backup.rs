mod common;

use restaurant_pos_lib::backup::{
    self, BackupError, BackupKind, BackupService, DestinationKind, MemorySecretStore, RunStatus,
};
use restaurant_pos_lib::db::{self, Payment, SessionKind, SessionStatus, TableStatus};
use restaurant_pos_lib::gst::{Discount, GstPriceMode};
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DAY1: &str = "2026-12-22T19:30:00";
const DAY1_LATE: &str = "2026-12-22T22:00:00";
const DAY2: &str = "2026-12-23T10:00:00";
const NEXT_MONTH: &str = "2027-01-02T10:00:00";
const PASSWORD: &str = "dosa-and-chai";

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("rpos-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Install {
    conn: Connection,
    service: BackupService,
    data_dir: PathBuf,
}

fn install(dir: &Path, now: &str) -> Install {
    let data_dir = dir.to_path_buf();
    fs::create_dir_all(&data_dir).unwrap();
    let mut conn = db::open(&data_dir.join("restaurant_pos.sqlite3")).unwrap();
    db::migrate(&mut conn, now).unwrap();
    let mut service = BackupService::open(&data_dir, Box::new(MemorySecretStore::default())).unwrap();
    service.set_restore_wait(Duration::ZERO);
    Install { conn, service, data_dir }
}

struct Shop {
    table: i64,
    dosa: i64,
    open_session: i64,
}

/// A configured shop with one paid bill and one open dine-in order.
fn stock(conn: &Connection) -> Shop {
    db::update_gst_settings(conn, GstPriceMode::TaxExclusive, 500, true, DAY1).unwrap();
    common::save_profile(conn, DAY1);
    let south = db::add_menu_category(conn, "South Indian").unwrap();
    let dosa = db::add_menu_item(conn, south, "Masala Dosa", 12_000).unwrap();
    let table = db::add_dining_table(conn, "T1", 4).unwrap();

    let takeaway = db::open_session(conn, SessionKind::Takeaway, None, DAY1).unwrap();
    db::add_menu_item_to_session(conn, takeaway, dosa, 1, DAY1).unwrap();
    db::finalize_bill(conn, takeaway, Discount::None, 0, Payment::upi(), DAY1).unwrap();

    let open_session = db::open_session(conn, SessionKind::DineIn, Some(table), DAY1).unwrap();
    db::add_menu_item_to_session(conn, open_session, dosa, 2, DAY1).unwrap();
    Shop { table, dosa, open_session }
}

fn bill_numbers(conn: &Connection) -> Vec<String> {
    let mut stmt = conn.prepare("SELECT bill_number FROM bills ORDER BY id").unwrap();
    stmt.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap()
}

/// Restores `file` into a scratch install and copies the result to `out`.
fn decrypt_to_db(file: &Path, secret: &str, out: &Path) -> Connection {
    let fresh = TempDir::new("probe");
    let mut target = install(fresh.path(), DAY1);
    let preview = target.service.prepare_restore(&target.conn, file, secret).unwrap();
    target
        .service
        .execute_restore(&mut target.conn, &preview.token, &preview.confirm_text, true, DAY2)
        .unwrap();
    target.conn.execute("VACUUM INTO ?1", [out.display().to_string()]).unwrap();
    Connection::open(out).unwrap()
}

#[test]
fn backups_need_setup_and_a_strong_password() {
    let dir = TempDir::new("setup");
    let mut shop = install(dir.path(), DAY1);
    let status = shop.service.status(DAY1);
    assert!(!status.set_up);
    assert_eq!(status.warning.as_deref(), Some("Backup not set up"));
    assert_eq!(status.destinations.len(), 1, "a default folder on this computer");
    assert!(matches!(
        shop.service.run(&shop.conn, BackupKind::Orders, "manual", DAY1),
        Err(BackupError::NotSetUp)
    ));

    assert!(shop.service.set_up("short").is_err());
    let recovery = shop.service.set_up(PASSWORD).unwrap();
    assert_eq!(recovery.len(), 39);
    assert!(shop.service.set_up(PASSWORD).is_err(), "setting up twice is refused");

    let saved = fs::read_to_string(shop.data_dir.join("backup.json")).unwrap();
    assert!(!saved.contains(PASSWORD) && !saved.contains(&recovery));
}

#[test]
fn backup_writes_settings_and_orders_files_to_every_location() {
    let dir = TempDir::new("write");
    let mut shop = install(&dir.path().join("app"), DAY1);
    stock(&shop.conn);
    let recovery = shop.service.set_up(PASSWORD).unwrap();
    let pendrive = dir.path().join("pendrive");
    fs::create_dir_all(&pendrive).unwrap();
    let dest = shop
        .service
        .add_destination(&pendrive.display().to_string(), "", Some(DestinationKind::Removable))
        .unwrap();
    assert_eq!(dest.label, "Pendrive");
    let onedrive = dir.path().join("OneDrive").join("POS");
    fs::create_dir_all(onedrive.parent().unwrap()).unwrap();
    let synced = shop.service.add_destination(&onedrive.display().to_string(), "", None).unwrap();
    assert_eq!(synced.kind, DestinationKind::Synced);
    assert!(shop.service.add_destination(&pendrive.display().to_string(), "", None).is_err());
    shop.service.update_destination(&dest.id, "Pendrive", DestinationKind::Synced, true).unwrap();
    assert_eq!(shop.service.config().destinations[1].label, "Cloud folder", "a default name follows the type");
    shop.service.update_destination(&dest.id, "Red USB", DestinationKind::Removable, true).unwrap();
    shop.service.update_destination(&dest.id, "Red USB", DestinationKind::Synced, true).unwrap();
    assert_eq!(shop.service.config().destinations[1].label, "Red USB", "a chosen name is kept");
    shop.service.update_destination(&dest.id, "Red USB", DestinationKind::Removable, true).unwrap();

    let orders = shop.service.run(&shop.conn, BackupKind::Orders, "manual", DAY1_LATE).unwrap();
    assert_eq!(orders.status, RunStatus::Ok, "{orders:?}");
    assert_eq!(orders.file_name, "RestaurentPOS-orders-2026-12.rpbak");
    assert_eq!(orders.bill_count, 1);
    assert_eq!(orders.destinations.len(), 3);
    let settings = shop.service.run(&shop.conn, BackupKind::Settings, "manual", DAY1_LATE).unwrap();
    assert_eq!(settings.file_name, "RestaurentPOS-settings.rpbak");

    for folder in [shop.data_dir.join("backups"), pendrive.clone(), onedrive.clone()] {
        assert!(folder.join("RestaurentPOS-orders-2026-12.rpbak").is_file());
        assert!(folder.join("RestaurentPOS-settings.rpbak").is_file());
    }

    let raw = fs::read(pendrive.join("RestaurentPOS-orders-2026-12.rpbak")).unwrap();
    assert!(!raw.windows(11).any(|w| w == b"Masala Dosa"), "contents are encrypted");

    let full = decrypt_to_db(&pendrive.join("RestaurentPOS-orders-2026-12.rpbak"), &recovery, &dir.path().join("o.sqlite3"));
    assert_eq!(count(&full, "bills"), 1);
    assert_eq!(count(&full, "order_sessions"), 2);

    let status = shop.service.status(DAY1_LATE);
    assert_eq!(status.warning, None, "{status:?}");
    assert_eq!(status.last_orders_ok.as_deref(), Some(DAY1_LATE));
}

#[test]
fn settings_file_holds_master_data_only() {
    let dir = TempDir::new("settings");
    let mut shop = install(&dir.path().join("app"), DAY1);
    stock(&shop.conn);
    db::add_payment_method(&shop.conn, "Wallet", false).unwrap();
    shop.service.set_up(PASSWORD).unwrap();
    shop.service.run(&shop.conn, BackupKind::Settings, "manual", DAY1_LATE).unwrap();

    let file = shop.data_dir.join("backups").join("RestaurentPOS-settings.rpbak");
    let fresh = TempDir::new("settings-restore");
    let mut target = install(fresh.path(), DAY2);
    let preview = target.service.prepare_restore(&target.conn, &file, PASSWORD).unwrap();
    assert_eq!(preview.kind, BackupKind::Settings);
    assert_eq!(preview.backup.bill_count, 0);
    assert_eq!(preview.backup.menu_items, 1);
    assert_eq!(preview.confirm_text, "RESTORE");
    target
        .service
        .execute_restore(&mut target.conn, &preview.token, "RESTORE", false, DAY2)
        .unwrap();

    let conn = &target.conn;
    assert_eq!(count(conn, "bills"), 0);
    assert_eq!(count(conn, "order_sessions"), 0);
    assert_eq!(count(conn, "order_lines"), 0);
    assert_eq!(db::list_menu_items(conn, true).unwrap()[0].name, "Masala Dosa");
    assert_eq!(db::current_profile(conn).unwrap().unwrap().gstin.as_deref(), Some(common::GSTIN));
    assert!(db::get_payment_method(conn, "wallet").is_ok());
    let tables = db::list_dining_tables(conn).unwrap();
    assert_eq!(tables[0].status, TableStatus::Free, "no orders, so no occupied tables");
    assert_eq!(db::schema_version(conn).unwrap(), db::SCHEMA_VERSION);
}

#[test]
fn rewrites_keep_the_previous_file_and_each_month_gets_its_own() {
    let dir = TempDir::new("rotate");
    let mut shop = install(dir.path(), DAY1);
    let s = stock(&shop.conn);
    shop.service.set_up(PASSWORD).unwrap();
    let folder = shop.data_dir.join("backups");

    shop.service.run(&shop.conn, BackupKind::Orders, "daily", DAY1_LATE).unwrap();
    assert!(!folder.join("RestaurentPOS-orders-2026-12.prev.rpbak").exists());
    db::finalize_bill(&shop.conn, s.open_session, Discount::None, 0, Payment::card(), DAY2).unwrap();
    shop.service.run(&shop.conn, BackupKind::Orders, "daily", DAY2).unwrap();
    assert!(folder.join("RestaurentPOS-orders-2026-12.prev.rpbak").is_file());

    let run = shop.service.run(&shop.conn, BackupKind::Orders, "daily", NEXT_MONTH).unwrap();
    assert_eq!(run.file_name, "RestaurentPOS-orders-2027-01.rpbak");
    assert_eq!(run.bill_count, 2, "each monthly file holds everything from the start");
    assert!(folder.join("RestaurentPOS-orders-2026-12.rpbak").is_file());

    let names: Vec<String> = fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
}

#[test]
fn missing_location_is_skipped_and_reported() {
    let dir = TempDir::new("missing");
    let mut shop = install(dir.path(), DAY1);
    stock(&shop.conn);
    shop.service.set_up(PASSWORD).unwrap();
    let gone = dir.path().join("unplugged-drive").join("Backups");
    shop.service
        .add_destination(&gone.display().to_string(), "Pendrive", Some(DestinationKind::Removable))
        .unwrap();

    let run = shop.service.run(&shop.conn, BackupKind::Orders, "manual", DAY1_LATE).unwrap();
    assert_eq!(run.status, RunStatus::Partial);
    let failed = run.destinations.iter().find(|d| !d.ok).unwrap();
    assert!(failed.message.contains("not available"), "{}", failed.message);
    assert!(!gone.exists(), "nothing is created on a missing drive");
    assert_eq!(shop.service.status(DAY1_LATE).warning.as_deref(), Some("Backup drive missing"));

    for d in shop.service.config().destinations.clone() {
        shop.service.update_destination(&d.id, &d.label, d.kind, false).unwrap();
    }
    assert!(shop.service.run(&shop.conn, BackupKind::Orders, "manual", DAY1_LATE).is_err());
    assert_eq!(shop.service.status(DAY1_LATE).warning.as_deref(), Some("No backup location"));
}

#[test]
fn reinstall_restores_orders_including_open_ones() {
    let dir = TempDir::new("reinstall");
    let mut shop = install(&dir.path().join("old"), DAY1);
    let s = stock(&shop.conn);
    let recovery = shop.service.set_up(PASSWORD).unwrap();
    shop.service.run(&shop.conn, BackupKind::Settings, "manual", DAY1_LATE).unwrap();
    shop.service.run(&shop.conn, BackupKind::Orders, "manual", DAY1_LATE).unwrap();
    let file = shop.data_dir.join("backups").join("RestaurentPOS-orders-2026-12.rpbak");
    let expected_bills = bill_numbers(&shop.conn);

    let mut fresh = install(&dir.path().join("new"), DAY2);
    assert!(backup::is_fresh_install(&fresh.conn).unwrap());
    assert!(matches!(
        fresh.service.prepare_restore(&fresh.conn, &file, "wrong password"),
        Err(BackupError::WrongSecret)
    ));
    let preview = fresh.service.prepare_restore(&fresh.conn, &file, &recovery).unwrap();
    assert_eq!(preview.backup.bill_count, 1);
    assert_eq!(preview.backup.open_orders, 1);
    assert_eq!(preview.backup.restaurant_name, "Udupi Corner");
    assert_eq!(preview.lost_bill_count, 0);
    assert_eq!(preview.confirm_text, expected_bills[0]);
    assert!(preview.settings_file.is_some(), "the settings file beside it is found");
    assert!(!preview.settings_applied, "it is not newer than the orders file");

    let outcome = fresh
        .service
        .execute_restore(&mut fresh.conn, &preview.token, &expected_bills[0], false, DAY2)
        .unwrap();
    assert!(Path::new(&outcome.safety_copy).is_file());

    let conn = &fresh.conn;
    assert_eq!(bill_numbers(conn), expected_bills);
    let open = db::get_session(conn, s.open_session).unwrap();
    assert_eq!(open.status, SessionStatus::Open);
    assert_eq!(open.lines.len(), 1);
    let table = db::list_dining_tables(conn).unwrap().into_iter().find(|t| t.id == s.table).unwrap();
    assert_eq!(table.status, TableStatus::Occupied);
    assert_eq!(table.open_session_id, Some(s.open_session));

    let bill = db::finalize_bill(conn, s.open_session, Discount::None, 0, Payment::cash(30_000), DAY2).unwrap();
    assert_ne!(bill.bill_number, expected_bills[0], "numbering carries on");

    assert!(fresh.service.status(DAY2).set_up, "the reinstalled app keeps the same backup password");
    fresh.service.run(&fresh.conn, BackupKind::Orders, "manual", DAY2).unwrap();
    let again = fresh.data_dir.join("backups").join("RestaurentPOS-orders-2026-12.rpbak");
    let check = decrypt_to_db(&again, PASSWORD, &dir.path().join("check.sqlite3"));
    assert_eq!(count(&check, "bills"), 2);
    let _ = s.dosa;
}

#[test]
fn newer_settings_file_is_layered_over_the_orders_file() {
    let dir = TempDir::new("overlay");
    let mut shop = install(&dir.path().join("old"), DAY1);
    let s = stock(&shop.conn);
    shop.service.set_up(PASSWORD).unwrap();
    shop.service.run(&shop.conn, BackupKind::Orders, "daily", DAY1_LATE).unwrap();

    let item = db::get_menu_item(&shop.conn, s.dosa).unwrap();
    db::update_menu_item(&shop.conn, s.dosa, item.category_id, "Masala Dosa", 13_500, true).unwrap();
    let drinks = db::add_menu_category(&shop.conn, "Drinks").unwrap();
    db::add_menu_item(&shop.conn, drinks, "Filter Coffee", 4_000).unwrap();
    db::add_dining_table(&shop.conn, "T2", 2).unwrap();
    shop.service.run(&shop.conn, BackupKind::Settings, "settings changed", DAY2).unwrap();

    let file = shop.data_dir.join("backups").join("RestaurentPOS-orders-2026-12.rpbak");
    let mut fresh = install(&dir.path().join("new"), DAY2);
    let preview = fresh.service.prepare_restore(&fresh.conn, &file, PASSWORD).unwrap();
    assert!(preview.settings_applied, "{preview:?}");
    let outcome = fresh
        .service
        .execute_restore(&mut fresh.conn, &preview.token, &preview.confirm_text, false, DAY2)
        .unwrap();
    assert!(outcome.settings_applied, "{outcome:?}");

    let conn = &fresh.conn;
    assert_eq!(db::get_menu_item(conn, s.dosa).unwrap().price_paise, 13_500);
    assert_eq!(db::list_menu_items(conn, true).unwrap().len(), 2);
    let tables = db::list_dining_tables(conn).unwrap();
    assert_eq!(tables.len(), 2);
    let t1 = tables.iter().find(|t| t.id == s.table).unwrap();
    assert_eq!(t1.status, TableStatus::Occupied, "the open order still holds T1");
    assert_eq!(count(conn, "bills"), 1);
}

#[test]
fn restore_needs_exact_confirmation_and_warns_about_lost_bills() {
    let dir = TempDir::new("strict");
    let mut shop = install(dir.path(), DAY1);
    let s = stock(&shop.conn);
    shop.service.set_up(PASSWORD).unwrap();
    shop.service.run(&shop.conn, BackupKind::Orders, "daily", DAY1_LATE).unwrap();
    let file = shop.data_dir.join("backups").join("RestaurentPOS-orders-2026-12.rpbak");
    let in_backup = bill_numbers(&shop.conn);

    let later = db::finalize_bill(&shop.conn, s.open_session, Discount::None, 0, Payment::card(), DAY2).unwrap();

    let preview = shop.service.prepare_restore(&shop.conn, &file, PASSWORD).unwrap();
    assert_eq!(preview.lost_bill_count, 1);
    assert_eq!(preview.lost_bills, vec![later.bill_number.clone()]);
    assert_eq!(preview.current.bill_count, 2);
    let token = preview.token.clone();

    let wrong = shop.service.execute_restore(&mut shop.conn, &token, "RESTORE", true, DAY2);
    assert!(wrong.is_err());
    let unticked = shop.service.execute_restore(&mut shop.conn, &token, &in_backup[0], false, DAY2);
    assert!(unticked.unwrap_err().to_string().contains("tick the box"));
    assert!(shop.service.execute_restore(&mut shop.conn, "other", &in_backup[0], true, DAY2).is_err());
    assert_eq!(bill_numbers(&shop.conn).len(), 2, "nothing changed yet");

    shop.service.set_restore_wait(Duration::from_secs(10));
    let preview = shop.service.prepare_restore(&shop.conn, &file, PASSWORD).unwrap();
    let early = shop
        .service
        .execute_restore(&mut shop.conn, &preview.token, &in_backup[0], true, DAY2);
    assert!(early.unwrap_err().to_string().contains("wait"));

    shop.service.set_restore_wait(Duration::ZERO);
    let preview = shop.service.prepare_restore(&shop.conn, &file, PASSWORD).unwrap();
    let outcome = shop
        .service
        .execute_restore(&mut shop.conn, &preview.token, &in_backup[0], true, DAY2)
        .unwrap();
    assert_eq!(bill_numbers(&shop.conn), in_backup);

    let safety = Connection::open(&outcome.safety_copy).unwrap();
    assert_eq!(count(&safety, "bills"), 2, "the bills that were replaced are kept aside");
}

#[test]
fn abandoned_restore_leaves_no_decrypted_copy_after_restart() {
    let dir = TempDir::new("abandon");
    let mut shop = install(dir.path(), DAY1);
    stock(&shop.conn);
    shop.service.set_up(PASSWORD).unwrap();
    shop.service.run(&shop.conn, BackupKind::Orders, "manual", DAY1_LATE).unwrap();
    let file = shop.data_dir.join("backups").join("RestaurentPOS-orders-2026-12.rpbak");
    shop.service.prepare_restore(&shop.conn, &file, PASSWORD).unwrap();
    assert!(shop.data_dir.join("restore-tmp").read_dir().unwrap().next().is_some());

    drop(shop.service);
    BackupService::open(&shop.data_dir, Box::new(MemorySecretStore::default())).unwrap();
    assert!(!shop.data_dir.join("restore-tmp").exists());
}

#[test]
fn refuses_files_that_are_not_pos_backups_or_too_new() {
    let dir = TempDir::new("refuse");
    let mut shop = install(dir.path(), DAY1);
    shop.service.set_up(PASSWORD).unwrap();

    let junk = dir.path().join("notes.rpbak");
    fs::write(&junk, b"hello").unwrap();
    assert!(matches!(
        shop.service.prepare_restore(&shop.conn, &junk, PASSWORD),
        Err(BackupError::NotABackup(_))
    ));

    let newer = dir.path().join("newer.sqlite3");
    {
        let conn = Connection::open(&newer).unwrap();
        conn.execute_batch("CREATE TABLE shop_settings (id INTEGER); CREATE TABLE bills (id INTEGER); PRAGMA user_version = 99;")
            .unwrap();
    }
    let err = backup::verify_database(&newer).unwrap_err();
    assert!(err.to_string().contains("newer version"), "{err}");

    let other = dir.path().join("other.sqlite3");
    Connection::open(&other).unwrap().execute_batch("CREATE TABLE notes (id INTEGER)").unwrap();
    assert!(matches!(backup::verify_database(&other), Err(BackupError::NotABackup(_))));
}

#[test]
fn backup_from_an_older_version_is_upgraded_on_restore() {
    let dir = TempDir::new("older");
    let data_dir = dir.path().join("old");
    fs::create_dir_all(&data_dir).unwrap();
    let mut conn = db::open(&data_dir.join("restaurant_pos.sqlite3")).unwrap();
    db::migrate_to(&mut conn, 2, DAY1).unwrap();
    conn.execute(
        "INSERT INTO dining_tables (name, seats) VALUES ('Old T1', 4)",
        [],
    )
    .unwrap();
    let mut service = BackupService::open(&data_dir, Box::new(MemorySecretStore::default())).unwrap();
    service.set_up(PASSWORD).unwrap();
    service.run(&conn, BackupKind::Orders, "manual", DAY1_LATE).unwrap();
    let file = data_dir.join("backups").join("RestaurentPOS-orders-2026-12.rpbak");
    assert_eq!(backup::read_header(&fs::read(&file).unwrap()).unwrap().schema_version, 2);

    let mut fresh = install(&dir.path().join("new"), DAY2);
    let preview = fresh.service.prepare_restore(&fresh.conn, &file, PASSWORD).unwrap();
    assert_eq!(preview.backup.schema_version, 2);
    fresh
        .service
        .execute_restore(&mut fresh.conn, &preview.token, "RESTORE", false, DAY2)
        .unwrap();
    assert_eq!(db::schema_version(&fresh.conn).unwrap(), db::SCHEMA_VERSION);
    assert_eq!(db::list_dining_tables(&fresh.conn).unwrap()[0].name, "Old T1");
    assert!(!db::list_payment_methods(&fresh.conn, true).unwrap().is_empty());
}

#[test]
fn automatic_backups_are_due_daily_and_shortly_after_settings_change() {
    let dir = TempDir::new("due");
    let mut shop = install(dir.path(), DAY1);
    assert!(shop.service.due(DAY1).is_empty(), "nothing runs before setup");
    shop.service.set_up(PASSWORD).unwrap();
    assert_eq!(shop.service.due(DAY1), vec![BackupKind::Orders]);
    shop.service.run(&shop.conn, BackupKind::Orders, "daily", DAY1).unwrap();
    assert!(shop.service.due(DAY1_LATE).is_empty(), "once a day");
    assert_eq!(shop.service.due(DAY2), vec![BackupKind::Orders]);

    shop.service.mark_settings_changed("2026-12-22T21:00:00");
    assert!(shop.service.due("2026-12-22T21:01:00").is_empty(), "waits for edits to settle");
    assert_eq!(shop.service.due("2026-12-22T21:02:00"), vec![BackupKind::Settings]);
    assert!(shop.service.status("2026-12-22T21:01:00").settings_pending);
    shop.service.run(&shop.conn, BackupKind::Settings, "settings changed", "2026-12-22T21:02:00").unwrap();
    assert!(shop.service.due("2026-12-22T21:30:00").is_empty());
    assert!(!shop.service.status("2026-12-22T21:30:00").settings_pending);

    assert!(!shop.service.status(DAY2).overdue);
    let status = shop.service.status("2026-12-24T19:30:00");
    assert!(status.overdue);
    assert_eq!(status.warning.as_deref(), Some("Backup overdue"));

    let mut options = shop.service.config().options.clone();
    options.automatic = false;
    shop.service.save_options(options).unwrap();
    assert!(shop.service.due(NEXT_MONTH).is_empty());
}

#[test]
fn password_can_be_changed_and_locked_computer_unlocked() {
    let dir = TempDir::new("password");
    let mut shop = install(dir.path(), DAY1);
    let recovery = shop.service.set_up(PASSWORD).unwrap();
    assert!(matches!(shop.service.change_password("nope", "new-password-1"), Err(BackupError::WrongSecret)));
    shop.service.change_password(&recovery, "new-password-1").unwrap();
    shop.service.run(&shop.conn, BackupKind::Orders, "manual", DAY1).unwrap();
    let file = shop.data_dir.join("backups").join("RestaurentPOS-orders-2026-12.rpbak");

    let mut fresh = install(&dir.path().join("new"), DAY2);
    assert!(fresh.service.prepare_restore(&fresh.conn, &file, PASSWORD).is_err());
    assert!(fresh.service.prepare_restore(&fresh.conn, &file, "new-password-1").is_ok());
    assert!(fresh.service.prepare_restore(&fresh.conn, &file, &recovery).is_ok());
    fresh.service.cancel_restore();

    // Same backup.json, but Windows no longer has the saved key.
    let mut relaunched = BackupService::open(&shop.data_dir, Box::new(MemorySecretStore::default())).unwrap();
    let status = relaunched.status(DAY2);
    assert!(status.set_up && !status.unlocked);
    assert_eq!(status.warning.as_deref(), Some("Backup locked"));
    assert!(matches!(
        relaunched.run(&shop.conn, BackupKind::Orders, "daily", DAY2),
        Err(BackupError::Locked)
    ));
    relaunched.unlock("new-password-1").unwrap();
    relaunched.run(&shop.conn, BackupKind::Orders, "daily", DAY2).unwrap();
}

pub mod access;
pub mod backup;
mod commands;
pub mod db;
pub mod escpos;
pub mod feed;
pub mod gst;
pub mod gstin;
pub mod intake;
pub mod license;
pub mod printer;
pub mod register;
pub mod time;

use backup::{BackupKind, BackupService, SystemSecretStore};
use gst::{BillTotals, Discount};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Manager, State, WindowEvent};

const DB_FILE_NAME: &str = "restaurant_pos.sqlite3";
const BACKUP_CHECK_EVERY: Duration = Duration::from_secs(30);
const FIRST_BACKUP_CHECK_AFTER: Duration = Duration::from_secs(5);

struct AppState {
    db: Mutex<Option<Connection>>,
    path: Option<PathBuf>,
    open_error: Option<String>,
    backup: Mutex<Option<BackupService>>,
    backup_error: Option<String>,
    intake: Mutex<Option<intake::IntakeServer>>,
    intake_error: Mutex<Option<String>>,
    session: Mutex<commands::Session>,
    licensing: Mutex<license::Licensing>,
    feed_lock: Mutex<()>,
}

type CmdResult<T> = Result<T, String>;

fn lock_db(state: &AppState) -> CmdResult<std::sync::MutexGuard<'_, Option<Connection>>> {
    state
        .db
        .lock()
        .map_err(|_| "database lock poisoned".to_string())
}

fn db_unavailable(state: &AppState) -> String {
    state
        .open_error
        .clone()
        .unwrap_or_else(|| "database is not open".into())
}

fn with_db<T>(state: &AppState, f: impl FnOnce(&Connection) -> db::Result<T>) -> CmdResult<T> {
    let guard = lock_db(state)?;
    let conn = guard.as_ref().ok_or_else(|| db_unavailable(state))?;
    f(conn).map_err(|err| err.to_string())
}

/// For changes to settings, profile, menu, tables or payment methods: the
/// settings backup follows shortly after.
fn with_master<T>(state: &AppState, f: impl FnOnce(&Connection) -> db::Result<T>) -> CmdResult<T> {
    let value = with_db(state, f)?;
    if let Ok(mut guard) = state.backup.lock() {
        if let Some(service) = guard.as_mut() {
            service.mark_settings_changed(&time::now_kolkata());
        }
    }
    Ok(value)
}

/// Locks the database before the backup service; every caller uses this order.
fn with_backup<T>(
    state: &AppState,
    f: impl FnOnce(&mut Connection, &mut BackupService) -> backup::Result<T>,
) -> CmdResult<T> {
    let mut db_guard = lock_db(state)?;
    let conn = db_guard.as_mut().ok_or_else(|| db_unavailable(state))?;
    let mut guard = state
        .backup
        .lock()
        .map_err(|_| "backup lock poisoned".to_string())?;
    let service = guard.as_mut().ok_or_else(|| {
        state
            .backup_error
            .clone()
            .unwrap_or_else(|| "backups are not available".into())
    })?;
    f(conn, service).map_err(|err| err.to_string())
}

fn open_database(dir: &Path) -> Result<(Connection, PathBuf), String> {
    let path = dir.join(DB_FILE_NAME);
    let mut conn = db::open(&path).map_err(|err| err.to_string())?;
    db::migrate(&mut conn, &time::now_kolkata()).map_err(|err| err.to_string())?;
    db::ensure_pairing_code(&conn).map_err(|err| err.to_string())?;
    Ok((conn, path))
}

fn data_dir(app: &tauri::App) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|err| format!("cannot locate app data directory: {err}"))?;
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    Ok(dir)
}

/// Runs whatever automatic backups are due. Errors are kept in the backup
/// history, which the header badge reports.
fn run_due_backups(state: &AppState) {
    let _ = with_backup(state, |conn, service| {
        let now = time::now_kolkata();
        for kind in service.due(&now) {
            let trigger = match kind {
                BackupKind::Orders => "daily",
                BackupKind::Settings => "settings changed",
            };
            let _ = service.run(conn, kind, trigger, &now);
        }
        Ok(())
    });
}

fn backup_on_close(state: &AppState) {
    let _ = with_backup(state, |conn, service| {
        let status = service.status(&time::now_kolkata());
        if !status.unlocked || !status.options.automatic || !status.options.on_close {
            return Ok(());
        }
        let now = time::now_kolkata();
        if status.settings_pending {
            let _ = service.run(conn, BackupKind::Settings, "closing", &now);
        }
        let _ = service.run(conn, BackupKind::Orders, "closing", &now);
        Ok(())
    });
}

fn start_backup_timer(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_BACKUP_CHECK_AFTER);
        loop {
            run_due_backups(&app.state::<AppState>());
            std::thread::sleep(BACKUP_CHECK_EVERY);
        }
    });
}

#[tauri::command]
fn db_status(state: State<'_, AppState>) -> db::DbStatus {
    let failed = |error: String| db::DbStatus {
        path: state.path.as_ref().map(|p| p.display().to_string()),
        schema_version: None,
        sqlite_version: None,
        gst_registration_type: None,
        gst_price_mode: None,
        gst_rate_bps: None,
        error: Some(error),
    };
    with_db(&state, |conn| db::status(conn, state.path.as_deref())).unwrap_or_else(failed)
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> CmdResult<db::AllSettings> {
    let mut settings = with_db(&state, db::load_all_settings)?;
    let license = commands::license_status(&state);
    if !license.has(license::Module::Floor) {
        settings.operations.dine_in_enabled = false;
        settings.operations.takeaway_enabled = true;
    }
    if !license.has(license::Module::Printing) {
        settings.operations.kot_enabled = false;
    }
    Ok(settings)
}

#[tauri::command]
fn save_gst_settings(state: State<'_, AppState>, settings: db::GstSettings) -> CmdResult<()> {
    with_master(&state, |conn| {
        db::save_gst_settings(conn, &settings, &time::now_kolkata())
    })
}

#[tauri::command]
fn save_bill_numbering(state: State<'_, AppState>, numbering: db::BillNumbering) -> CmdResult<()> {
    with_master(&state, |conn| {
        db::save_bill_numbering(conn, &numbering, &time::now_kolkata())
    })
}

#[tauri::command]
fn preview_bill_number(numbering: db::BillNumbering) -> CmdResult<String> {
    let stem = numbering.stem(&time::now_kolkata()).map_err(|e| e.to_string())?;
    Ok(numbering.format(&stem, 1))
}

#[tauri::command]
fn save_operation_settings(
    state: State<'_, AppState>,
    settings: db::OperationSettings,
) -> CmdResult<()> {
    let license = commands::license_status(&state);
    with_master(&state, |conn| {
        // Keep the saved choices for modules this license leaves out.
        let stored = db::load_operation_settings(conn)?;
        let mut settings = settings;
        if !license.has(license::Module::Floor) {
            settings.dine_in_enabled = stored.dine_in_enabled;
            settings.takeaway_enabled = stored.takeaway_enabled;
        }
        if !license.has(license::Module::Printing) {
            settings.kot_enabled = stored.kot_enabled;
        }
        db::save_operation_settings(conn, &settings, &time::now_kolkata())
    })
}

#[tauri::command]
fn save_print_settings(state: State<'_, AppState>, settings: db::PrintSettings) -> CmdResult<()> {
    with_master(&state, |conn| {
        db::save_print_settings(conn, &settings, &time::now_kolkata())
    })
}

#[tauri::command]
fn get_profile(state: State<'_, AppState>) -> CmdResult<Option<db::ShopProfile>> {
    with_db(&state, db::current_profile)
}

#[tauri::command]
fn save_profile(state: State<'_, AppState>, profile: db::ProfileInput) -> CmdResult<db::ShopProfile> {
    with_master(&state, |conn| db::save_profile(conn, &profile, &time::now_kolkata()))
}

#[tauri::command]
fn list_states() -> Vec<gstin::GstState> {
    gstin::STATES.to_vec()
}

#[tauri::command]
fn list_payment_methods(
    state: State<'_, AppState>,
    enabled_only: bool,
) -> CmdResult<Vec<db::PaymentMethodInfo>> {
    with_db(&state, |conn| db::list_payment_methods(conn, enabled_only))
}

#[tauri::command]
fn add_payment_method(
    state: State<'_, AppState>,
    label: String,
    asks_cash_tendered: bool,
) -> CmdResult<String> {
    with_master(&state, |conn| db::add_payment_method(conn, &label, asks_cash_tendered))
}

#[tauri::command]
fn update_payment_method(
    state: State<'_, AppState>,
    code: String,
    label: String,
    asks_cash_tendered: bool,
    enabled: bool,
) -> CmdResult<()> {
    with_master(&state, |conn| {
        db::update_payment_method(conn, &code, &label, asks_cash_tendered, enabled)
    })
}

#[tauri::command]
fn list_menu_categories(state: State<'_, AppState>) -> CmdResult<Vec<db::MenuCategory>> {
    with_db(&state, db::list_menu_categories)
}

#[tauri::command]
fn add_menu_category(state: State<'_, AppState>, name: String) -> CmdResult<i64> {
    with_master(&state, |conn| db::add_menu_category(conn, &name))
}

#[tauri::command]
fn rename_menu_category(state: State<'_, AppState>, category_id: i64, name: String) -> CmdResult<()> {
    with_master(&state, |conn| db::rename_menu_category(conn, category_id, &name))
}

#[tauri::command]
fn list_menu_items(state: State<'_, AppState>, active_only: bool) -> CmdResult<Vec<db::MenuItem>> {
    with_db(&state, |conn| db::list_menu_items(conn, active_only))
}

#[tauri::command]
fn add_menu_item(
    state: State<'_, AppState>,
    category_id: i64,
    name: String,
    price_paise: i64,
) -> CmdResult<i64> {
    with_master(&state, |conn| db::add_menu_item(conn, category_id, &name, price_paise))
}

#[tauri::command]
fn update_menu_item(
    state: State<'_, AppState>,
    item_id: i64,
    category_id: i64,
    name: String,
    price_paise: i64,
    active: bool,
) -> CmdResult<()> {
    with_master(&state, |conn| {
        db::update_menu_item(conn, item_id, category_id, &name, price_paise, active)
    })
}

#[tauri::command]
fn list_tables(state: State<'_, AppState>) -> CmdResult<Vec<db::DiningTable>> {
    with_db(&state, db::list_dining_tables)
}

#[tauri::command]
fn add_table(state: State<'_, AppState>, name: String, seats: i64) -> CmdResult<i64> {
    with_master(&state, |conn| db::add_dining_table(conn, &name, seats))
}

#[tauri::command]
fn update_table(state: State<'_, AppState>, table_id: i64, name: String, seats: i64) -> CmdResult<()> {
    with_master(&state, |conn| db::update_dining_table(conn, table_id, &name, seats))
}

#[tauri::command]
fn set_table_status(state: State<'_, AppState>, table_id: i64, status: String) -> CmdResult<()> {
    let status =
        db::TableStatus::parse(&status).ok_or_else(|| format!("unknown table status {status:?}"))?;
    let manager = commands::current_role(&state).is_some_and(|r| r >= db::Role::Manager);
    with_master(&state, |conn| {
        if !manager {
            let inactive = db::list_dining_tables(conn)?
                .iter()
                .any(|t| t.id == table_id && t.status == db::TableStatus::Inactive);
            if inactive || status == db::TableStatus::Inactive {
                return Err(db::DbError::Invalid("only a manager or owner can do this".into()));
            }
        }
        db::set_table_status(conn, table_id, status)
    })
}

#[tauri::command]
fn open_dine_in(state: State<'_, AppState>, table_id: i64) -> CmdResult<i64> {
    with_db(&state, |conn| {
        db::open_session(conn, db::SessionKind::DineIn, Some(table_id), &time::now_kolkata())
    })
}

#[tauri::command]
fn open_takeaway(state: State<'_, AppState>) -> CmdResult<i64> {
    with_db(&state, |conn| {
        db::open_session(conn, db::SessionKind::Takeaway, None, &time::now_kolkata())
    })
}

#[tauri::command]
fn list_open_sessions(state: State<'_, AppState>) -> CmdResult<Vec<db::SessionSummary>> {
    with_db(&state, db::list_open_sessions)
}

#[tauri::command]
fn get_session(state: State<'_, AppState>, session_id: i64) -> CmdResult<db::SessionView> {
    with_db(&state, |conn| db::get_session(conn, session_id))
}

#[tauri::command]
fn add_item_to_session(
    state: State<'_, AppState>,
    session_id: i64,
    menu_item_id: i64,
    quantity: i64,
) -> CmdResult<i64> {
    with_db(&state, |conn| {
        db::add_menu_item_to_session(conn, session_id, menu_item_id, quantity, &time::now_kolkata())
    })
}

#[tauri::command]
fn set_line_quantity(state: State<'_, AppState>, line_id: i64, quantity: i64) -> CmdResult<()> {
    with_db(&state, |conn| db::set_line_quantity(conn, line_id, quantity))
}

#[tauri::command]
fn remove_line(state: State<'_, AppState>, line_id: i64) -> CmdResult<()> {
    with_db(&state, |conn| db::remove_order_line(conn, line_id))
}

#[tauri::command]
fn preview_bill(
    state: State<'_, AppState>,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
) -> CmdResult<BillTotals> {
    with_db(&state, |conn| {
        db::preview_bill(conn, session_id, discount, adjustments_paise)
    })
}

#[tauri::command]
fn finalize_bill(
    state: State<'_, AppState>,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
    payments: Vec<db::PaymentPart>,
    customer: Option<db::Customer>,
) -> CmdResult<db::Bill> {
    let staff = commands::signed_in_staff(&state);
    with_db(&state, |conn| {
        let bill = db::finalize_bill_with_payments(
            conn,
            session_id,
            discount,
            adjustments_paise,
            &payments,
            &customer.unwrap_or_default(),
            &time::now_kolkata(),
        )?;
        if let Some(staff) = &staff {
            db::record_bill_staff(conn, bill.id, staff)?;
        }
        Ok(bill)
    })
}

#[tauri::command]
fn move_session(
    state: State<'_, AppState>,
    session_id: i64,
    table_id: i64,
) -> CmdResult<Option<db::KotDocument>> {
    with_db(&state, |conn| {
        let kot = db::move_session(conn, session_id, table_id, &time::now_kolkata())?;
        kot.map(|id| db::kot_document(conn, id)).transpose()
    })
}

#[tauri::command]
fn merge_sessions(
    state: State<'_, AppState>,
    from_session_id: i64,
    into_session_id: i64,
) -> CmdResult<(i64, Option<db::KotDocument>)> {
    with_db(&state, |conn| {
        let (session_id, kot) =
            db::merge_sessions(conn, from_session_id, into_session_id, &time::now_kolkata())?;
        let note = kot.map(|id| db::kot_document(conn, id)).transpose()?;
        Ok((session_id, note))
    })
}

#[tauri::command]
fn split_bill(
    state: State<'_, AppState>,
    session_id: i64,
    picks: Vec<db::LinePick>,
) -> CmdResult<i64> {
    with_db(&state, |conn| db::split_bill(conn, session_id, &picks, &time::now_kolkata()))
}

#[tauri::command]
fn move_order_lines(
    state: State<'_, AppState>,
    session_id: i64,
    table_id: i64,
    picks: Vec<db::LinePick>,
) -> CmdResult<(i64, Vec<db::KotDocument>)> {
    with_db(&state, |conn| {
        let (dest, notes) =
            db::move_order_lines(conn, session_id, table_id, &picks, &time::now_kolkata())?;
        let notes = notes
            .into_iter()
            .map(|id| db::kot_document(conn, id))
            .collect::<db::Result<Vec<_>>>()?;
        Ok((dest, notes))
    })
}

#[tauri::command]
fn pending_kot(state: State<'_, AppState>, session_id: i64) -> CmdResult<Vec<db::KotLine>> {
    with_db(&state, |conn| db::pending_kot_lines(conn, session_id))
}

#[tauri::command]
fn create_kot(state: State<'_, AppState>, session_id: i64) -> CmdResult<db::KotDocument> {
    with_db(&state, |conn| {
        let kot = db::create_kot(conn, session_id, &time::now_kolkata())?;
        db::kot_document(conn, kot.id)
    })
}

#[tauri::command]
fn list_kots(state: State<'_, AppState>, session_id: i64) -> CmdResult<Vec<db::Kot>> {
    with_db(&state, |conn| db::list_kots(conn, session_id))
}

#[tauri::command]
fn reprint_kot(state: State<'_, AppState>, kot_id: i64) -> CmdResult<db::KotDocument> {
    with_db(&state, |conn| db::kot_document(conn, kot_id))
}

#[tauri::command]
fn print_bill(state: State<'_, AppState>, bill_id: i64) -> CmdResult<db::InvoiceDocument> {
    with_db(&state, |conn| db::print_bill(conn, bill_id, &time::now_kolkata()))
}

#[tauri::command]
fn preview_bill_print(state: State<'_, AppState>, bill_id: i64) -> CmdResult<db::InvoiceDocument> {
    with_db(&state, |conn| db::preview_invoice(conn, bill_id))
}

#[tauri::command]
fn record_bill_print(state: State<'_, AppState>, bill_id: i64) -> CmdResult<i64> {
    with_db(&state, |conn| db::record_bill_print(conn, bill_id, &time::now_kolkata()))
}

#[tauri::command]
fn list_printers() -> CmdResult<Vec<printer::InstalledPrinter>> {
    printer::list_printers()
}

#[tauri::command]
async fn print_silent(
    window: tauri::WebviewWindow,
    printer: String,
    paper_width_mm: i64,
) -> CmdResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        printer::print_silent(&window, &printer, paper_width_mm)
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
fn cancel_session(
    state: State<'_, AppState>,
    session_id: i64,
    reason: Option<String>,
) -> CmdResult<()> {
    with_db(&state, |conn| {
        db::cancel_session(conn, session_id, reason.as_deref(), &time::now_kolkata())
    })
}

#[tauri::command]
fn list_bills(state: State<'_, AppState>, limit: i64) -> CmdResult<Vec<db::BillListEntry>> {
    with_db(&state, |conn| db::list_bills(conn, limit))
}

#[tauri::command]
fn dashboard_periods() -> CmdResult<db::DashboardPeriods> {
    db::dashboard_periods(&time::now_kolkata()).map_err(|err| err.to_string())
}

#[tauri::command]
fn dashboard_report(
    state: State<'_, AppState>,
    from: String,
    to: String,
) -> CmdResult<db::DashboardReport> {
    with_db(&state, |conn| db::dashboard_report(conn, &from, &to))
}

#[tauri::command]
fn export_dashboard_register(
    state: State<'_, AppState>,
    from: String,
    to: String,
    path: String,
    format: String,
) -> CmdResult<()> {
    with_db(&state, |conn| {
        let report = db::dashboard_report(conn, &from, &to)?;
        let path = Path::new(&path);
        match format.as_str() {
            "excel" => register::write_excel(path, &report),
            "pdf" => register::write_pdf(path, &report),
            _ => Err(db::DbError::Invalid(
                "export format must be excel or pdf".into(),
            )),
        }
    })
}

#[tauri::command]
fn get_bill_detail(state: State<'_, AppState>, bill_id: i64) -> CmdResult<db::BillDetail> {
    with_db(&state, |conn| db::get_bill_detail(conn, bill_id))
}

#[derive(serde::Serialize)]
struct AggregatorLinkStatus {
    settings: db::AggregatorLinkSettings,
    addresses: Vec<String>,
    listening: bool,
    error: Option<String>,
}

fn restart_intake(app: &AppHandle) {
    let state = app.state::<AppState>();
    if let Ok(mut guard) = state.intake.lock() {
        if let Some(server) = guard.take() {
            server.stop();
        }
    }
    let settings = match with_db(&state, db::load_aggregator_link) {
        Ok(settings) => settings,
        Err(error) => {
            if let Ok(mut slot) = state.intake_error.lock() {
                *slot = Some(error);
            }
            return;
        }
    };
    let licensed = commands::license_status(&state).has(license::Module::Aggregators);
    if !settings.enabled || !licensed {
        if let Ok(mut slot) = state.intake_error.lock() {
            *slot = None;
        }
        return;
    }
    let handle = app.clone();
    match intake::start(settings.port as u16, move |method, url, body| {
        handle_intake(&handle, method, url, body)
    }) {
        Ok(server) => {
            if let Ok(mut guard) = state.intake.lock() {
                *guard = Some(server);
            }
            if let Ok(mut slot) = state.intake_error.lock() {
                *slot = None;
            }
        }
        Err(error) => {
            if let Ok(mut slot) = state.intake_error.lock() {
                *slot = Some(error);
            }
        }
    }
}

fn handle_intake(app: &AppHandle, method: &str, url: &str, body: &str) -> intake::IntakeReply {
    let path = url.split('?').next().unwrap_or(url);
    let state = app.state::<AppState>();
    if !commands::license_status(&state).has(license::Module::Aggregators) {
        return intake::IntakeReply {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            body: "Aggregators are not included in this license".into(),
        };
    }
    if method == "GET" && (path == "/" || path == "/index.html") {
        let channels = with_db(&state, |conn| db::list_aggregator_channels(conn, true)).unwrap_or_default();
        return intake::IntakeReply {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: intake::tablet_page(&channels),
        };
    }
    if method == "POST" && path == "/api/feed" {
        let (status, body) = match commands::receive_tablet_feed(app, body) {
            Ok(message) => (200, message),
            Err(error) => (400, error),
        };
        return intake::IntakeReply { status, content_type: "text/plain; charset=utf-8", body };
    }
    if method == "POST" && path == "/api/orders" {
        return match receive_tablet_order(app, body) {
            Ok(order) => intake::IntakeReply {
                status: 200,
                content_type: "text/plain; charset=utf-8",
                body: format!(
                    "Order {} from {} sent to the POS.",
                    order.external_order_id, order.channel_label
                ),
            },
            Err(error) => intake::IntakeReply {
                status: 400,
                content_type: "text/plain; charset=utf-8",
                body: error,
            },
        };
    }
    intake::IntakeReply {
        status: 404,
        content_type: "text/plain; charset=utf-8",
        body: "Not found".into(),
    }
}

#[derive(serde::Deserialize)]
struct TabletOrder {
    pairing_code: String,
    channel: String,
    external_order_id: String,
    food_value: Option<String>,
    lines: Vec<TabletLine>,
}

#[derive(serde::Deserialize)]
struct TabletLine {
    item_name: String,
    quantity: i64,
    price: String,
}

fn receive_tablet_order(app: &AppHandle, body: &str) -> CmdResult<db::AggregatorOrder> {
    let tablet: TabletOrder =
        serde_json::from_str(body).map_err(|_| "the order could not be read".to_string())?;
    let state = app.state::<AppState>();
    with_db(&state, |conn| {
        let link = db::load_aggregator_link(conn)?;
        if tablet.pairing_code.trim() != link.pairing_code {
            return Err(db::DbError::Invalid("the pairing code is wrong".into()));
        }
        let mut lines = Vec::new();
        for line in tablet.lines {
            let price = parse_rupees(&line.price).map_err(db::DbError::Invalid)?;
            lines.push(db::AggregatorLineInput {
                external_id: None,
                item_name: line.item_name,
                quantity: line.quantity,
                unit_price_paise: price,
            });
        }
        let food_value_paise = match tablet.food_value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            Some(text) => Some(parse_rupees(text).map_err(db::DbError::Invalid)?),
            None => None,
        };
        db::receive_aggregator_order(
            conn,
            &db::AggregatorOrderInput {
                channel: tablet.channel,
                external_order_id: tablet.external_order_id,
                lines,
                food_value_paise,
            },
            &time::now_kolkata(),
        )
    })
}

fn parse_rupees(text: &str) -> Result<i64, String> {
    let text = text.trim();
    let (rupees, paise) = match text.split_once('.') {
        Some((rupees, frac)) if !frac.is_empty() && frac.len() <= 2 && frac.chars().all(|c| c.is_ascii_digit()) => {
            let padded = format!("{frac:0<2}");
            (rupees, padded.parse::<i64>().unwrap_or(-1))
        }
        Some(_) => return Err("enter the price in rupees, like 120 or 120.50".into()),
        None => (text, 0),
    };
    if rupees.is_empty() || !rupees.chars().all(|c| c.is_ascii_digit()) || paise < 0 {
        return Err("enter the price in rupees, like 120 or 120.50".into());
    }
    let rupees: i64 = rupees
        .parse()
        .map_err(|_| "enter the price in rupees, like 120 or 120.50".to_string())?;
    rupees
        .checked_mul(100)
        .and_then(|value| value.checked_add(paise))
        .ok_or_else(|| "that price is too large".into())
}

#[tauri::command]
fn list_aggregator_channels(
    state: State<'_, AppState>,
    enabled_only: bool,
) -> CmdResult<Vec<db::AggregatorChannel>> {
    with_db(&state, |conn| db::list_aggregator_channels(conn, enabled_only))
}

#[tauri::command]
fn set_aggregator_channel_enabled(
    state: State<'_, AppState>,
    code: String,
    enabled: bool,
) -> CmdResult<()> {
    with_master(&state, |conn| db::set_aggregator_channel_enabled(conn, &code, enabled))
}

#[tauri::command]
fn add_aggregator_channel(state: State<'_, AppState>, label: String) -> CmdResult<String> {
    with_master(&state, |conn| db::add_aggregator_channel(conn, &label))
}

#[tauri::command]
fn aggregator_link_status(state: State<'_, AppState>) -> CmdResult<AggregatorLinkStatus> {
    let settings = with_db(&state, db::load_aggregator_link)?;
    let listening = state
        .intake
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|server| server.port() == settings.port as u16))
        .unwrap_or(false);
    let error = state.intake_error.lock().ok().and_then(|slot| slot.clone());
    Ok(AggregatorLinkStatus {
        settings,
        addresses: intake::lan_addresses(),
        listening,
        error,
    })
}

#[tauri::command]
fn save_aggregator_link(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: db::AggregatorLinkSettings,
) -> CmdResult<()> {
    with_master(&state, |conn| db::save_aggregator_link(conn, &settings))?;
    restart_intake(&app);
    Ok(())
}

#[tauri::command]
fn new_aggregator_pairing_code(app: AppHandle, state: State<'_, AppState>) -> CmdResult<String> {
    let code = with_master(&state, |conn| {
        let mut settings = db::load_aggregator_link(conn)?;
        settings.pairing_code = db::new_pairing_code();
        db::save_aggregator_link(conn, &settings)?;
        Ok(settings.pairing_code)
    })?;
    restart_intake(&app);
    Ok(code)
}

#[tauri::command]
fn list_menu_mappings(state: State<'_, AppState>) -> CmdResult<Vec<db::MenuMapping>> {
    with_db(&state, db::list_menu_mappings)
}

#[tauri::command]
fn save_menu_mapping(
    state: State<'_, AppState>,
    channel: String,
    external_id: String,
    external_name: String,
    menu_item_id: i64,
) -> CmdResult<()> {
    with_master(&state, |conn| {
        db::save_menu_mapping(conn, &channel, &external_id, &external_name, menu_item_id)
    })
}

#[tauri::command]
fn delete_menu_mapping(state: State<'_, AppState>, mapping_id: i64) -> CmdResult<()> {
    with_master(&state, |conn| db::delete_menu_mapping(conn, mapping_id))
}

#[tauri::command]
fn receive_aggregator_order(
    state: State<'_, AppState>,
    order: db::AggregatorOrderInput,
) -> CmdResult<db::AggregatorOrder> {
    with_db(&state, |conn| db::receive_aggregator_order(conn, &order, &time::now_kolkata()))
}

#[tauri::command]
fn set_aggregator_food_value(
    state: State<'_, AppState>,
    order_id: i64,
    food_value_paise: i64,
) -> CmdResult<()> {
    with_db(&state, |conn| db::set_aggregator_food_value(conn, order_id, food_value_paise))
}

#[tauri::command]
fn accept_aggregator_order(
    state: State<'_, AppState>,
    order_id: i64,
) -> CmdResult<Option<db::KotDocument>> {
    let printing = commands::license_status(&state).has(license::Module::Printing);
    with_db(&state, |conn| {
        let kot_id = db::accept_aggregator_order(conn, order_id, &time::now_kolkata())?;
        kot_id.filter(|_| printing).map(|id| db::kot_document(conn, id)).transpose()
    })
}

#[tauri::command]
fn advance_aggregator_order(
    state: State<'_, AppState>,
    order_id: i64,
) -> CmdResult<db::AggregatorOrder> {
    with_db(&state, |conn| db::advance_aggregator_order(conn, order_id, &time::now_kolkata()))
}

#[tauri::command]
fn cancel_aggregator_order(
    state: State<'_, AppState>,
    order_id: i64,
    reason: Option<String>,
) -> CmdResult<()> {
    with_db(&state, |conn| {
        db::cancel_aggregator_order(conn, order_id, reason.as_deref(), &time::now_kolkata())
    })
}

#[tauri::command]
fn list_aggregator_orders(
    state: State<'_, AppState>,
    include_closed: bool,
) -> CmdResult<Vec<db::AggregatorOrder>> {
    with_db(&state, |conn| db::list_aggregator_orders(conn, include_closed))
}

#[tauri::command]
fn backup_status(state: State<'_, AppState>) -> CmdResult<backup::BackupStatus> {
    with_backup(&state, |_, service| Ok(service.status(&time::now_kolkata())))
}

/// Returns the recovery key; the app shows it once.
#[tauri::command]
fn backup_set_up(state: State<'_, AppState>, password: String) -> CmdResult<String> {
    with_backup(&state, |_, service| service.set_up(&password))
}

#[tauri::command]
fn backup_unlock(state: State<'_, AppState>, secret: String) -> CmdResult<()> {
    with_backup(&state, |_, service| service.unlock(&secret))
}

#[tauri::command]
fn backup_change_password(
    state: State<'_, AppState>,
    current: String,
    new_password: String,
) -> CmdResult<()> {
    with_backup(&state, |_, service| service.change_password(&current, &new_password))
}

#[tauri::command]
fn backup_new_recovery_key(state: State<'_, AppState>, current: String) -> CmdResult<String> {
    with_backup(&state, |_, service| service.new_recovery_key(&current))
}

#[tauri::command]
fn backup_add_destination(
    state: State<'_, AppState>,
    path: String,
    label: String,
    kind: Option<backup::DestinationKind>,
) -> CmdResult<backup::Destination> {
    with_backup(&state, |_, service| service.add_destination(&path, &label, kind))
}

#[tauri::command]
fn backup_update_destination(
    state: State<'_, AppState>,
    id: String,
    label: String,
    kind: backup::DestinationKind,
    enabled: bool,
) -> CmdResult<()> {
    with_backup(&state, |_, service| service.update_destination(&id, &label, kind, enabled))
}

#[tauri::command]
fn backup_remove_destination(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    with_backup(&state, |_, service| service.remove_destination(&id))
}

#[tauri::command]
fn backup_test_destination(state: State<'_, AppState>, id: String) -> CmdResult<String> {
    with_backup(&state, |_, service| service.test_destination(&id))
}

#[tauri::command]
fn backup_save_options(state: State<'_, AppState>, options: backup::BackupOptions) -> CmdResult<()> {
    with_backup(&state, |_, service| service.save_options(options))
}

/// Writes both files now.
#[tauri::command]
fn backup_now(state: State<'_, AppState>) -> CmdResult<Vec<backup::BackupRun>> {
    with_backup(&state, |conn, service| {
        let now = time::now_kolkata();
        let settings = service.run(conn, BackupKind::Settings, "manual", &now)?;
        let orders = service.run(conn, BackupKind::Orders, "manual", &now)?;
        Ok(vec![settings, orders])
    })
}

#[tauri::command]
fn is_fresh_install(state: State<'_, AppState>) -> CmdResult<bool> {
    with_backup(&state, |conn, _| backup::is_fresh_install(conn))
}

#[tauri::command]
fn restore_prepare(
    state: State<'_, AppState>,
    path: String,
    secret: String,
) -> CmdResult<backup::RestorePreview> {
    with_backup(&state, |conn, service| {
        service.prepare_restore(conn, Path::new(&path), &secret)
    })
}

#[tauri::command]
fn restore_cancel(state: State<'_, AppState>) -> CmdResult<()> {
    with_backup(&state, |_, service| {
        service.cancel_restore();
        Ok(())
    })
}

#[tauri::command]
fn restore_execute(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    confirm_text: String,
    accept_lost_bills: bool,
) -> CmdResult<backup::RestoreOutcome> {
    let outcome = with_backup(&state, |conn, service| {
        service.execute_restore(conn, &token, &confirm_text, accept_lost_bills, &time::now_kolkata())
    })?;
    // Staff accounts may have changed with the restored data.
    commands::sign_out(&state);
    restart_intake(&app);
    Ok(outcome)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let handler: Box<dyn Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync> =
        Box::new(tauri::generate_handler![
            db_status,
            get_settings,
            save_gst_settings,
            save_bill_numbering,
            preview_bill_number,
            save_operation_settings,
            save_print_settings,
            get_profile,
            save_profile,
            list_states,
            list_payment_methods,
            add_payment_method,
            update_payment_method,
            pending_kot,
            create_kot,
            list_kots,
            reprint_kot,
            print_bill,
            preview_bill_print,
            record_bill_print,
            list_printers,
            print_silent,
            list_menu_categories,
            add_menu_category,
            rename_menu_category,
            list_menu_items,
            add_menu_item,
            update_menu_item,
            list_tables,
            add_table,
            update_table,
            set_table_status,
            open_dine_in,
            open_takeaway,
            list_open_sessions,
            get_session,
            add_item_to_session,
            set_line_quantity,
            remove_line,
            preview_bill,
            finalize_bill,
            move_session,
            merge_sessions,
            split_bill,
            move_order_lines,
            cancel_session,
            list_bills,
            get_bill_detail,
            dashboard_periods,
            dashboard_report,
            export_dashboard_register,
            list_aggregator_channels,
            set_aggregator_channel_enabled,
            add_aggregator_channel,
            aggregator_link_status,
            save_aggregator_link,
            new_aggregator_pairing_code,
            list_menu_mappings,
            save_menu_mapping,
            delete_menu_mapping,
            receive_aggregator_order,
            set_aggregator_food_value,
            accept_aggregator_order,
            advance_aggregator_order,
            cancel_aggregator_order,
            list_aggregator_orders,
            backup_status,
            backup_set_up,
            backup_unlock,
            backup_change_password,
            backup_new_recovery_key,
            backup_add_destination,
            backup_update_destination,
            backup_remove_destination,
            backup_test_destination,
            backup_save_options,
            backup_now,
            is_fresh_install,
            restore_prepare,
            restore_cancel,
            restore_execute,
            commands::access_status,
            commands::staff_sign_in,
            commands::staff_sign_out,
            commands::staff_reset_owner_pin,
            commands::staff_change_own_pin,
            commands::list_staff,
            commands::add_staff,
            commands::update_staff,
            commands::set_staff_pin,
            commands::set_staff_login,
            commands::install_license,
            commands::backup_set_vendor_recovery,
            commands::get_logo,
            commands::save_logo,
            commands::list_kitchen_stations,
            commands::add_kitchen_station,
            commands::update_kitchen_station,
            commands::set_category_station,
            commands::aggregator_slip,
            commands::print_escpos,
            commands::preview_prebill,
            commands::record_prebill,
            commands::print_escpos_test,
            commands::list_aggregator_connections,
            commands::save_aggregator_connection,
            commands::check_aggregator_feed,
        ]);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = data_dir(app);
            let (db, path, open_error) = match dir.as_deref().map_err(Clone::clone).and_then(open_database) {
                Ok((conn, path)) => (Some(conn), Some(path), None),
                Err(error) => (None, None, Some(error)),
            };
            let (backup, backup_error) = match dir.as_deref().map_err(Clone::clone).and_then(|dir| {
                BackupService::open(dir, Box::new(SystemSecretStore)).map_err(|e| e.to_string())
            }) {
                Ok(service) => (Some(service), None),
                Err(error) => (None, Some(error)),
            };
            let licensing = license::Licensing::start(dir.as_deref().ok());
            app.manage(AppState {
                session: Mutex::new(commands::Session::default()),
                licensing: Mutex::new(licensing),
                feed_lock: Mutex::new(()),
                db: Mutex::new(db),
                path,
                open_error,
                backup: Mutex::new(backup),
                backup_error,
                intake: Mutex::new(None),
                intake_error: Mutex::new(None),
            });
            start_backup_timer(app.handle().clone());
            restart_intake(app.handle());
            commands::start_feed_timer(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                backup_on_close(&window.state::<AppState>());
            }
        })
        .invoke_handler(move |invoke| {
            let state = invoke.message.webview_ref().state::<AppState>();
            if let Err(error) = commands::authorize(&state, invoke.message.command()) {
                invoke.resolver.reject(error);
                return true;
            }
            handler(invoke)
        })
        .run(tauri::generate_context!())
        .expect("error while running Restaurent POS");
}

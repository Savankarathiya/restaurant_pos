pub mod db;
pub mod gst;
pub mod gstin;
pub mod time;

use gst::{BillTotals, Discount};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{Manager, State};

const DB_FILE_NAME: &str = "restaurant_pos.sqlite3";

struct AppState {
    db: Mutex<Option<Connection>>,
    path: Option<PathBuf>,
    open_error: Option<String>,
}

type CmdResult<T> = Result<T, String>;

fn with_db<T>(state: &AppState, f: impl FnOnce(&Connection) -> db::Result<T>) -> CmdResult<T> {
    let guard = state
        .db
        .lock()
        .map_err(|_| "database lock poisoned".to_string())?;
    let conn = guard.as_ref().ok_or_else(|| {
        state
            .open_error
            .clone()
            .unwrap_or_else(|| "database is not open".into())
    })?;
    f(conn).map_err(|err| err.to_string())
}

fn open_database(app: &tauri::App) -> Result<(Connection, PathBuf), String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|err| format!("cannot locate app data directory: {err}"))?;
    std::fs::create_dir_all(&dir)
        .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    let path = dir.join(DB_FILE_NAME);
    let mut conn = db::open(&path).map_err(|err| err.to_string())?;
    db::migrate(&mut conn, &time::now_kolkata()).map_err(|err| err.to_string())?;
    Ok((conn, path))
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
    with_db(&state, db::load_all_settings)
}

#[tauri::command]
fn save_gst_settings(state: State<'_, AppState>, settings: db::GstSettings) -> CmdResult<()> {
    with_db(&state, |conn| {
        db::save_gst_settings(conn, &settings, &time::now_kolkata())
    })
}

#[tauri::command]
fn save_bill_numbering(state: State<'_, AppState>, numbering: db::BillNumbering) -> CmdResult<()> {
    with_db(&state, |conn| {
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
    with_db(&state, |conn| {
        db::save_operation_settings(conn, &settings, &time::now_kolkata())
    })
}

#[tauri::command]
fn save_print_settings(state: State<'_, AppState>, settings: db::PrintSettings) -> CmdResult<()> {
    with_db(&state, |conn| {
        db::save_print_settings(conn, &settings, &time::now_kolkata())
    })
}

#[tauri::command]
fn get_profile(state: State<'_, AppState>) -> CmdResult<Option<db::ShopProfile>> {
    with_db(&state, db::current_profile)
}

#[tauri::command]
fn save_profile(state: State<'_, AppState>, profile: db::ProfileInput) -> CmdResult<db::ShopProfile> {
    with_db(&state, |conn| db::save_profile(conn, &profile, &time::now_kolkata()))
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
    with_db(&state, |conn| db::add_payment_method(conn, &label, asks_cash_tendered))
}

#[tauri::command]
fn update_payment_method(
    state: State<'_, AppState>,
    code: String,
    label: String,
    asks_cash_tendered: bool,
    enabled: bool,
) -> CmdResult<()> {
    with_db(&state, |conn| {
        db::update_payment_method(conn, &code, &label, asks_cash_tendered, enabled)
    })
}

#[tauri::command]
fn list_menu_categories(state: State<'_, AppState>) -> CmdResult<Vec<db::MenuCategory>> {
    with_db(&state, db::list_menu_categories)
}

#[tauri::command]
fn add_menu_category(state: State<'_, AppState>, name: String) -> CmdResult<i64> {
    with_db(&state, |conn| db::add_menu_category(conn, &name))
}

#[tauri::command]
fn rename_menu_category(state: State<'_, AppState>, category_id: i64, name: String) -> CmdResult<()> {
    with_db(&state, |conn| db::rename_menu_category(conn, category_id, &name))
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
    with_db(&state, |conn| db::add_menu_item(conn, category_id, &name, price_paise))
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
    with_db(&state, |conn| {
        db::update_menu_item(conn, item_id, category_id, &name, price_paise, active)
    })
}

#[tauri::command]
fn list_tables(state: State<'_, AppState>) -> CmdResult<Vec<db::DiningTable>> {
    with_db(&state, db::list_dining_tables)
}

#[tauri::command]
fn add_table(state: State<'_, AppState>, name: String, seats: i64) -> CmdResult<i64> {
    with_db(&state, |conn| db::add_dining_table(conn, &name, seats))
}

#[tauri::command]
fn update_table(state: State<'_, AppState>, table_id: i64, name: String, seats: i64) -> CmdResult<()> {
    with_db(&state, |conn| db::update_dining_table(conn, table_id, &name, seats))
}

#[tauri::command]
fn set_table_status(state: State<'_, AppState>, table_id: i64, status: String) -> CmdResult<()> {
    let status =
        db::TableStatus::parse(&status).ok_or_else(|| format!("unknown table status {status:?}"))?;
    with_db(&state, |conn| db::set_table_status(conn, table_id, status))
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
    payment_method: String,
    cash_tendered_paise: Option<i64>,
    customer: Option<db::Customer>,
) -> CmdResult<db::Bill> {
    let payment = db::Payment {
        method: payment_method,
        cash_tendered_paise,
    };
    with_db(&state, |conn| {
        db::finalize_bill_with_customer(
            conn,
            session_id,
            discount,
            adjustments_paise,
            payment,
            &customer.unwrap_or_default(),
            &time::now_kolkata(),
        )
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
fn get_bill_detail(state: State<'_, AppState>, bill_id: i64) -> CmdResult<db::BillDetail> {
    with_db(&state, |conn| db::get_bill_detail(conn, bill_id))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let state = match open_database(app) {
                Ok((conn, path)) => AppState {
                    db: Mutex::new(Some(conn)),
                    path: Some(path),
                    open_error: None,
                },
                Err(error) => AppState {
                    db: Mutex::new(None),
                    path: None,
                    open_error: Some(error),
                },
            };
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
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
            cancel_session,
            list_bills,
            get_bill_detail,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Restaurent POS");
}

//! Commands for staff sign-in, licensing, thermal printing, kitchen stations
//! and live aggregator feeds.

use crate::license::{LicenseStatus, Module};
use crate::{
    access, db, escpos, feed, printer, restart_intake, time, with_backup, with_db, with_master,
    AppState, CmdResult,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};

const MAX_PIN_TRIES: u32 = 5;
const PIN_LOCKOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Session {
    staff_id: Option<i64>,
    failures: HashMap<i64, (u32, Instant)>,
}

pub fn license_status(state: &AppState) -> LicenseStatus {
    state.licensing.lock().unwrap_or_else(|e| e.into_inner()).status()
}

fn login_required(state: &AppState) -> bool {
    license_status(state).staff_login_allowed()
        && with_db(state, db::staff_login_enabled).unwrap_or(false)
}

pub fn signed_in_staff(state: &AppState) -> Option<db::StaffMember> {
    if !login_required(state) {
        return None;
    }
    let id = state.session.lock().ok()?.staff_id?;
    with_db(state, |conn| db::get_staff(conn, id)).ok().filter(|s| s.active)
}

pub fn current_role(state: &AppState) -> Option<db::Role> {
    if !login_required(state) {
        return Some(db::Role::Owner);
    }
    signed_in_staff(state).map(|s| s.role)
}

pub fn authorize(state: &AppState, command: &str) -> CmdResult<()> {
    access::check(command, &license_status(state), current_role(state))
}

fn set_session(state: &AppState, staff_id: Option<i64>) {
    if let Ok(mut session) = state.session.lock() {
        session.staff_id = staff_id;
    }
}

pub fn sign_out(state: &AppState) {
    set_session(state, None);
}

#[derive(Serialize)]
pub struct AccessStatus {
    license: LicenseStatus,
    login_required: bool,
    staff: Option<db::StaffMember>,
    role: Option<db::Role>,
    accounts: Vec<db::StaffMember>,
}

#[tauri::command]
pub fn access_status(state: State<'_, AppState>) -> AccessStatus {
    let required = login_required(&state);
    let accounts = if required {
        with_db(&state, |conn| db::list_staff(conn, true)).unwrap_or_default()
    } else {
        Vec::new()
    };
    AccessStatus {
        license: license_status(&state),
        login_required: required,
        staff: signed_in_staff(&state),
        role: current_role(&state),
        accounts,
    }
}

/// Runs a secret check with a short lockout after repeated failures.
fn guarded<T>(state: &AppState, key: i64, check: impl FnOnce() -> CmdResult<T>) -> CmdResult<T> {
    {
        let session = state.session.lock().map_err(|_| "session lock poisoned".to_string())?;
        if let Some((count, at)) = session.failures.get(&key) {
            if *count >= MAX_PIN_TRIES && at.elapsed() < PIN_LOCKOUT {
                let left = PIN_LOCKOUT.saturating_sub(at.elapsed()).as_secs() + 1;
                return Err(format!("too many wrong tries; wait {left} seconds"));
            }
        }
    }
    let result = check();
    let mut session = state.session.lock().map_err(|_| "session lock poisoned".to_string())?;
    match &result {
        Ok(_) => {
            session.failures.remove(&key);
        }
        Err(_) => {
            let entry = session.failures.entry(key).or_insert((0, Instant::now()));
            if entry.0 >= MAX_PIN_TRIES {
                entry.0 = 0;
            }
            *entry = (entry.0 + 1, Instant::now());
        }
    }
    result
}

#[tauri::command]
pub fn staff_sign_in(state: State<'_, AppState>, staff_id: i64, pin: String) -> CmdResult<db::StaffMember> {
    if !login_required(&state) {
        return Err("staff sign-in is turned off".into());
    }
    let staff = guarded(&state, staff_id, || {
        with_db(&state, |conn| db::verify_staff_pin(conn, staff_id, &pin))
    })?;
    set_session(&state, Some(staff.id));
    Ok(staff)
}

#[tauri::command]
pub fn staff_sign_out(state: State<'_, AppState>) {
    sign_out(&state);
}

/// A forgotten owner PIN is replaced after proving the backup password or
/// recovery key.
#[tauri::command]
pub fn staff_reset_owner_pin(
    state: State<'_, AppState>,
    staff_id: i64,
    backup_secret: String,
    pin: String,
) -> CmdResult<()> {
    if !login_required(&state) {
        return Err("staff sign-in is turned off".into());
    }
    guarded(&state, -1, || with_backup(&state, |_, service| service.verify_secret(&backup_secret)))?;
    with_master(&state, |conn| {
        let staff = db::get_staff(conn, staff_id)?;
        if staff.role != db::Role::Owner || !staff.active {
            return Err(db::DbError::Invalid("choose an owner account".into()));
        }
        db::set_staff_pin(conn, staff_id, &pin)
    })?;
    if let Ok(mut session) = state.session.lock() {
        session.failures.remove(&staff_id);
    }
    Ok(())
}

#[tauri::command]
pub fn staff_change_own_pin(state: State<'_, AppState>, current: String, pin: String) -> CmdResult<()> {
    let staff = signed_in_staff(&state).ok_or_else(|| "sign in first".to_string())?;
    guarded(&state, staff.id, || {
        with_db(&state, |conn| db::verify_staff_pin(conn, staff.id, &current))
    })?;
    with_master(&state, |conn| db::set_staff_pin(conn, staff.id, &pin))
}

#[derive(Serialize)]
pub struct StaffList {
    enabled: bool,
    staff: Vec<db::StaffMember>,
}

#[tauri::command]
pub fn list_staff(state: State<'_, AppState>) -> CmdResult<StaffList> {
    with_db(&state, |conn| {
        Ok(StaffList { enabled: db::staff_login_enabled(conn)?, staff: db::list_staff(conn, false)? })
    })
}

#[tauri::command]
pub fn add_staff(
    state: State<'_, AppState>,
    name: String,
    role: db::Role,
    pin: String,
) -> CmdResult<db::StaffMember> {
    let was_on = with_db(&state, db::staff_login_enabled)?;
    let staff = with_master(&state, |conn| db::add_staff(conn, &name, role, &pin, &time::now_kolkata()))?;
    if !was_on && with_db(&state, db::staff_login_enabled)? {
        set_session(&state, Some(staff.id));
    }
    Ok(staff)
}

#[tauri::command]
pub fn update_staff(
    state: State<'_, AppState>,
    staff_id: i64,
    name: String,
    role: db::Role,
    active: bool,
) -> CmdResult<db::StaffMember> {
    with_master(&state, |conn| db::update_staff(conn, staff_id, &name, role, active))
}

#[tauri::command]
pub fn set_staff_pin(state: State<'_, AppState>, staff_id: i64, pin: String) -> CmdResult<()> {
    with_master(&state, |conn| db::set_staff_pin(conn, staff_id, &pin))
}

#[tauri::command]
pub fn set_staff_login(state: State<'_, AppState>, enabled: bool) -> CmdResult<()> {
    with_master(&state, |conn| db::set_staff_login_enabled(conn, enabled, &time::now_kolkata()))?;
    sign_out(&state);
    Ok(())
}

#[tauri::command]
pub fn install_license(app: AppHandle, state: State<'_, AppState>, key: String) -> CmdResult<LicenseStatus> {
    let status = state.licensing.lock().unwrap_or_else(|e| e.into_inner()).install(&key)?;
    restart_intake(&app);
    Ok(status)
}

#[tauri::command]
pub fn backup_set_vendor_recovery(
    state: State<'_, AppState>,
    current: String,
    enabled: bool,
) -> CmdResult<()> {
    with_backup(&state, |_, service| service.set_vendor_recovery(&current, enabled))
}

#[tauri::command]
pub fn get_logo(state: State<'_, AppState>) -> CmdResult<String> {
    with_db(&state, db::load_logo)
}

#[tauri::command]
pub fn save_logo(state: State<'_, AppState>, logo: String) -> CmdResult<()> {
    with_master(&state, |conn| db::save_logo(conn, &logo, &time::now_kolkata()))
}

#[tauri::command]
pub fn list_kitchen_stations(state: State<'_, AppState>) -> CmdResult<Vec<db::KitchenStation>> {
    with_db(&state, db::list_kitchen_stations)
}

#[tauri::command]
pub fn add_kitchen_station(state: State<'_, AppState>, name: String, printer: String) -> CmdResult<i64> {
    with_master(&state, |conn| db::add_kitchen_station(conn, &name, &printer))
}

#[tauri::command]
pub fn update_kitchen_station(
    state: State<'_, AppState>,
    station_id: i64,
    name: String,
    printer: String,
    active: bool,
) -> CmdResult<()> {
    with_master(&state, |conn| db::update_kitchen_station(conn, station_id, &name, &printer, active))
}

#[tauri::command]
pub fn set_category_station(
    state: State<'_, AppState>,
    category_id: i64,
    station_id: Option<i64>,
) -> CmdResult<()> {
    with_master(&state, |conn| db::set_category_station(conn, category_id, station_id))
}

fn require_printing(state: &AppState) -> CmdResult<()> {
    if license_status(state).has(Module::Printing) {
        Ok(())
    } else {
        Err("Printing is not included in this license".into())
    }
}

#[tauri::command]
pub fn aggregator_slip(state: State<'_, AppState>, order_id: i64) -> CmdResult<db::AggregatorSlip> {
    require_printing(&state)?;
    with_db(&state, |conn| db::aggregator_slip(conn, order_id))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrintJob {
    Bill { bill_id: i64 },
    Kot { kot_id: i64, reprint: bool },
    Aggregator { order_id: i64 },
    Prebill {
        session_id: i64,
        discount: crate::gst::Discount,
        adjustments_paise: i64,
        customer: Option<db::Customer>,
    },
}

#[tauri::command]
pub fn preview_prebill(
    state: State<'_, AppState>,
    session_id: i64,
    discount: crate::gst::Discount,
    adjustments_paise: i64,
    customer: Option<db::Customer>,
) -> CmdResult<db::InvoiceDocument> {
    with_db(&state, |conn| {
        db::prebill_document(
            conn,
            session_id,
            discount,
            adjustments_paise,
            &customer.unwrap_or_default(),
            &time::now_kolkata(),
        )
    })
}

#[tauri::command]
pub fn record_prebill(
    state: State<'_, AppState>,
    session_id: i64,
    discount: crate::gst::Discount,
    adjustments_paise: i64,
    customer: Option<db::Customer>,
) -> CmdResult<db::Prebill> {
    with_db(&state, |conn| {
        db::record_prebill(
            conn,
            session_id,
            discount,
            adjustments_paise,
            &customer.unwrap_or_default(),
            &time::now_kolkata(),
        )
    })
}

async fn send_raw(jobs: Vec<(String, String, Vec<u8>)>) -> CmdResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut errors = Vec::new();
        for (target, title, bytes) in jobs {
            if let Err(error) = printer::print_raw(&target, &title, &bytes) {
                errors.push(error);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    })
    .await
    .map_err(|err| err.to_string())?
}

/// Prints a document as ESC/POS. A bill is recorded as printed only after
/// the printer accepted it.
#[tauri::command]
pub async fn print_escpos(app: AppHandle, job: PrintJob) -> CmdResult<()> {
    let state = app.state::<AppState>();
    if matches!(job, PrintJob::Aggregator { .. }) && !license_status(&state).has(Module::Aggregators) {
        return Err("Aggregators are not included in this license".into());
    }
    let jobs = with_db(&state, |conn| {
        let settings = db::load_print_settings(conn)?;
        if !settings.escpos {
            return Err(db::DbError::Invalid("thermal printing is turned off in Settings".into()));
        }
        Ok(match &job {
            PrintJob::Bill { bill_id } => {
                let doc = db::preview_invoice(conn, *bill_id)?;
                vec![(settings.bill_printer.clone(), format!("Bill {}", doc.bill.bill_number), escpos::invoice(&doc))]
            }
            PrintJob::Kot { kot_id, reprint } => {
                let doc = db::kot_document(conn, *kot_id)?;
                doc.routes
                    .iter()
                    .map(|route| {
                        let title = format!("KOT {}", doc.kot.kot_number);
                        (route.printer.clone(), title, escpos::kot(&doc, route, *reprint))
                    })
                    .collect()
            }
            PrintJob::Aggregator { order_id } => {
                let slip = db::aggregator_slip(conn, *order_id)?;
                let title = format!("{} {}", slip.order.channel_label, slip.order.external_order_id);
                vec![(settings.bill_printer.clone(), title, escpos::aggregator_slip(&slip))]
            }
            PrintJob::Prebill { session_id, discount, adjustments_paise, customer } => {
                let doc = db::prebill_document(
                    conn,
                    *session_id,
                    *discount,
                    *adjustments_paise,
                    &customer.clone().unwrap_or_default(),
                    &time::now_kolkata(),
                )?;
                vec![(settings.bill_printer.clone(), format!("Bill for order {session_id}"), escpos::invoice(&doc))]
            }
        })
    })?;
    send_raw(jobs).await?;
    match job {
        PrintJob::Bill { bill_id } => {
            with_db(&state, |conn| db::record_bill_print(conn, bill_id, &time::now_kolkata()))?;
        }
        PrintJob::Prebill { session_id, discount, adjustments_paise, customer } => {
            with_db(&state, |conn| {
                db::record_prebill(
                    conn,
                    session_id,
                    discount,
                    adjustments_paise,
                    &customer.unwrap_or_default(),
                    &time::now_kolkata(),
                )
            })?;
        }
        _ => {}
    }
    Ok(())
}

/// Prints a sample with the settings currently on screen.
#[tauri::command]
pub async fn print_escpos_test(settings: db::PrintSettings, printer: String, title: String) -> CmdResult<()> {
    if !(40..=120).contains(&settings.paper_width_mm) {
        return Err("thermal printing needs receipt paper of 120 mm or narrower".into());
    }
    let bytes = escpos::test_ticket(&settings, &title);
    send_raw(vec![(printer, title, bytes)]).await
}

#[tauri::command]
pub fn list_aggregator_connections(state: State<'_, AppState>) -> CmdResult<Vec<db::AggregatorConnection>> {
    let mut list = with_db(&state, db::list_aggregator_connections)?;
    for connection in &mut list {
        connection.has_api_key = feed::load_api_key(&connection.channel).is_some();
    }
    Ok(list)
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?', '#']).next().unwrap_or("")
}

/// `api_key`: `None` keeps the saved key, an empty string removes it.
#[tauri::command]
pub fn save_aggregator_connection(
    state: State<'_, AppState>,
    channel: String,
    url: String,
    enabled: bool,
    interval_seconds: i64,
    api_key: Option<String>,
) -> CmdResult<()> {
    let before = with_db(&state, db::list_aggregator_connections)?
        .into_iter()
        .find(|c| c.channel == channel)
        .map(|c| c.url)
        .unwrap_or_default();
    with_master(&state, |conn| {
        db::save_aggregator_connection(conn, &channel, &url, enabled, interval_seconds)
    })?;
    match api_key {
        Some(key) => feed::save_api_key(&channel, &key)?,
        // Never send a saved key to a different server.
        None if !host_of(&before).eq_ignore_ascii_case(host_of(url.trim())) => {
            feed::save_api_key(&channel, "")?
        }
        None => {}
    }
    Ok(())
}

fn pull_feed(app: &AppHandle, channel: &str) -> CmdResult<db::FeedImport> {
    let state = app.state::<AppState>();
    let _guard = state.feed_lock.lock().map_err(|_| "feed lock poisoned".to_string())?;
    let connection = with_db(&state, db::list_aggregator_connections)?
        .into_iter()
        .find(|c| c.channel == channel)
        .ok_or_else(|| "this aggregator channel is turned off".to_string())?;
    if connection.url.is_empty() {
        return Err("save an order feed address first".into());
    }
    let key = feed::load_api_key(channel);
    let outcome = feed::fetch_feed(&connection.url, key.as_deref()).and_then(|orders| {
        with_db(&state, |conn| db::import_feed_orders(conn, channel, orders, &time::now_kolkata()))
    });
    let error = match &outcome {
        Ok(import) if import.errors.is_empty() => None,
        Ok(import) => Some(import.errors.join("; ")),
        Err(error) => Some(error.clone()),
    };
    let _ = with_db(&state, |conn| {
        db::record_aggregator_check(conn, channel, error.as_deref(), &time::now_kolkata())
    });
    if let Ok(import) = &outcome {
        if import.added > 0 {
            let _ = app.emit("aggregator-orders", import.added);
        }
    }
    outcome
}

#[tauri::command]
pub async fn check_aggregator_feed(app: AppHandle, channel: String) -> CmdResult<db::FeedImport> {
    tauri::async_runtime::spawn_blocking(move || pull_feed(&app, &channel))
        .await
        .map_err(|err| err.to_string())?
}

pub fn start_feed_timer(app: AppHandle) {
    std::thread::spawn(move || {
        let mut last: HashMap<String, Instant> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let state = app.state::<AppState>();
            if !license_status(&state).has(Module::Aggregators) {
                continue;
            }
            let Ok(list) = with_db(&state, db::list_aggregator_connections) else {
                continue;
            };
            for connection in list.into_iter().filter(|c| c.enabled && !c.url.is_empty()) {
                let every = Duration::from_secs(connection.interval_seconds.max(10) as u64);
                if last.get(&connection.channel).is_some_and(|at| at.elapsed() < every) {
                    continue;
                }
                last.insert(connection.channel.clone(), Instant::now());
                let _ = pull_feed(&app, &connection.channel);
            }
        }
    });
}

#[derive(Deserialize)]
struct TabletFeed {
    pairing_code: String,
    channel: String,
    feed: serde_json::Value,
}

pub fn receive_tablet_feed(app: &AppHandle, body: &str) -> CmdResult<String> {
    let tablet: TabletFeed =
        serde_json::from_str(body).map_err(|_| "the orders could not be read".to_string())?;
    let state = app.state::<AppState>();
    let link = with_db(&state, db::load_aggregator_link)?;
    if tablet.pairing_code.trim() != link.pairing_code {
        return Err("the pairing code is wrong".into());
    }
    let orders = feed::parse_feed(tablet.feed)?;
    let import = with_db(&state, |conn| {
        db::import_feed_orders(conn, &tablet.channel, orders, &time::now_kolkata())
    })?;
    if import.added > 0 {
        let _ = app.emit("aggregator-orders", import.added);
    }
    let mut message = format!("{} new order(s) sent to the POS.", import.added);
    if !import.errors.is_empty() {
        message.push(' ');
        message.push_str(&import.errors.join("; "));
    }
    Ok(message)
}

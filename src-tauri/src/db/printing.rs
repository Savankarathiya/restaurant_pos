use super::{
    first_profile, get_bill_detail, get_kot, get_profile, invalid, load_print_settings,
    require_timestamp, Bill, Customer, Kot, OrderLine, PrintSettings, Result, SessionKind,
    ShopProfile,
};
use crate::gst::{GstRegistration, TaxMode};
use crate::gstin;
use rusqlite::{params, Connection};
use serde::Serialize;

pub const COMPOSITION_DECLARATION: &str =
    "Composition taxable person, not eligible to collect tax on supplies";

/// Everything needed to print one bill, built from the bill's own snapshot
/// and the profile version it was issued under, never current settings
/// (apart from layout).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InvoiceDocument {
    pub title: String,
    pub declaration: Option<String>,
    pub duplicate: bool,
    /// How many times this bill has been printed, including this one.
    pub print_number: i64,
    pub shop: ShopProfile,
    pub place_of_supply: Option<String>,
    pub sac_code: Option<String>,
    pub bill: Bill,
    pub kind: SessionKind,
    pub table_name: Option<String>,
    pub lines: Vec<OrderLine>,
    pub customer: Option<Customer>,
    pub footer_text: Option<String>,
    pub settings: PrintSettings,
}

pub fn invoice_title(registration: GstRegistration) -> (&'static str, Option<&'static str>) {
    match registration {
        GstRegistration::Regular => ("TAX INVOICE", None),
        GstRegistration::Composition => ("BILL OF SUPPLY", Some(COMPOSITION_DECLARATION)),
        GstRegistration::Unregistered => ("BILL", None),
    }
}

fn build_invoice(conn: &Connection, bill_id: i64, earlier_prints: i64) -> Result<InvoiceDocument> {
    let detail = get_bill_detail(conn, bill_id)?;
    let bill = detail.bill;
    if bill.totals.tax_mode == TaxMode::AggregatorEco {
        return invalid("aggregator sales are invoiced by the aggregator, not printed here");
    }
    let shop = match bill.profile_id {
        Some(id) => get_profile(conn, id)?,
        None => first_profile(conn)?.ok_or_else(|| {
            super::DbError::Invalid("save the business profile in Settings first".into())
        })?,
    };
    let settings = load_print_settings(conn)?;
    let (title, declaration) = invoice_title(bill.gst_registration_type);
    let place_of_supply = shop.state_code.as_deref().map(|code| match gstin::state_by_code(code) {
        Some(state) => format!("{code} - {}", state.name),
        None => code.to_string(),
    });
    Ok(InvoiceDocument {
        title: title.to_string(),
        declaration: declaration.map(str::to_string),
        duplicate: settings.mark_duplicate && earlier_prints > 0,
        print_number: earlier_prints + 1,
        place_of_supply,
        sac_code: settings.show_sac.then(|| shop.sac_code.clone()),
        customer: if settings.show_customer { bill.customer.clone() } else { None },
        footer_text: (settings.show_footer && !shop.footer_text.is_empty())
            .then(|| shop.footer_text.clone()),
        shop,
        bill,
        kind: detail.kind,
        table_name: detail.table_name,
        lines: detail.lines,
        settings,
    })
}

fn print_count(conn: &Connection, bill_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bill_prints WHERE bill_id = ?1",
        params![bill_id],
        |row| row.get(0),
    )?)
}

/// The document the next print would produce, without recording a print.
pub fn preview_invoice(conn: &Connection, bill_id: i64) -> Result<InvoiceDocument> {
    let earlier = print_count(conn, bill_id)?;
    build_invoice(conn, bill_id, earlier)
}

/// Builds the invoice and records the print. The first print is the
/// original; later ones are marked DUPLICATE if that setting is on.
pub fn print_bill(conn: &Connection, bill_id: i64, now: &str) -> Result<InvoiceDocument> {
    let document = preview_invoice(conn, bill_id)?;
    record_bill_print(conn, bill_id, now)?;
    Ok(document)
}

/// Records a successful print. Call this only after the printer accepted the job,
/// so a cancelled or failed print is not counted and the next print is not
/// marked DUPLICATE.
pub fn record_bill_print(conn: &Connection, bill_id: i64, now: &str) -> Result<i64> {
    require_timestamp(now)?;
    // Rejects aggregator bills and missing profiles the same way a print does.
    preview_invoice(conn, bill_id)?;
    conn.execute(
        "INSERT INTO bill_prints (bill_id, printed_at) VALUES (?1, ?2)",
        params![bill_id, now],
    )?;
    print_count(conn, bill_id)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KotDocument {
    pub shop_name: Option<String>,
    pub kot: Kot,
    pub settings: PrintSettings,
}

pub fn kot_document(conn: &Connection, kot_id: i64) -> Result<KotDocument> {
    Ok(KotDocument {
        shop_name: super::current_profile(conn)?.map(|p| p.display_name().to_string()),
        kot: get_kot(conn, kot_id)?,
        settings: load_print_settings(conn)?,
    })
}

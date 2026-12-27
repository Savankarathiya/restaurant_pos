use super::{
    current_profile, first_profile, get_aggregator_order, get_bill_detail, get_kot, get_profile,
    load_logo, load_print_settings, require_timestamp, route_kot, AggregatorOrder, Bill, Customer,
    Kot, KotRoute, OrderLine, PrintSettings, Result, SessionKind, ShopProfile, UpiQrMode,
};
use crate::gst::{Discount, GstRegistration, TaxMode};
use crate::gstin;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

pub const COMPOSITION_DECLARATION: &str =
    "Composition taxable person, not eligible to collect tax on supplies";
pub const AGGREGATOR_DECLARATION: &str =
    "Order slip for an aggregator sale. GST is paid by the e-commerce operator.";

/// A UPI payment QR code for one bill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpiQr {
    pub upi_id: String,
    pub amount_paise: i64,
    pub payload: String,
    /// Square of modules, row by row; true is dark.
    pub size: usize,
    pub modules: Vec<bool>,
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'@') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn upi_qr(settings: &PrintSettings, shop: &ShopProfile, bill: &Bill) -> Option<UpiQr> {
    if settings.upi_id.is_empty() || bill.totals.tax_mode == TaxMode::AggregatorEco {
        return None;
    }
    let amount = match settings.upi_qr_mode {
        UpiQrMode::Off => return None,
        UpiQrMode::Always => bill.totals.grand_total,
        UpiQrMode::UpiOnly => bill
            .payments
            .iter()
            .filter(|p| p.method == "upi")
            .map(|p| p.amount_paise)
            .sum(),
    };
    qr_for(settings, shop, amount, &format!("Bill {}", bill.bill_number))
}

fn qr_for(settings: &PrintSettings, shop: &ShopProfile, amount: i64, note: &str) -> Option<UpiQr> {
    if settings.upi_id.is_empty() || amount <= 0 {
        return None;
    }
    let payload = format!(
        "upi://pay?pa={}&pn={}&am={}.{:02}&cu=INR&tn={}",
        percent_encode(&settings.upi_id),
        percent_encode(shop.display_name()),
        amount / 100,
        amount % 100,
        percent_encode(note),
    );
    let code = qrcode::QrCode::with_error_correction_level(payload.as_bytes(), qrcode::EcLevel::M).ok()?;
    Some(UpiQr {
        upi_id: settings.upi_id.clone(),
        amount_paise: amount,
        size: code.width(),
        modules: code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect(),
        payload,
    })
}

/// "Swiggy SW-123" for a session opened from an aggregator order.
fn aggregator_label(conn: &Connection, session_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT c.label || ' ' || o.external_order_id
             FROM aggregator_orders o JOIN aggregator_channels c ON c.code = o.channel
             WHERE o.session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()?)
}

fn logo_for(conn: &Connection, settings: &PrintSettings) -> Result<Option<String>> {
    if !settings.show_logo {
        return Ok(None);
    }
    let logo = load_logo(conn)?;
    Ok((!logo.is_empty()).then_some(logo))
}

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
    /// Base64 PNG.
    pub logo: Option<String>,
    pub upi_qr: Option<UpiQr>,
    pub aggregator: Option<String>,
    pub staff_name: Option<String>,
    /// Printed before payment: no bill number and no payment details.
    pub prebill: bool,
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
    let is_aggregator = bill.totals.tax_mode == TaxMode::AggregatorEco;
    let shop = match bill.profile_id {
        Some(id) => get_profile(conn, id)?,
        None => first_profile(conn)?.ok_or_else(|| {
            super::DbError::Invalid("save the business profile in Settings first".into())
        })?,
    };
    let settings = load_print_settings(conn)?;
    let (title, declaration) = if is_aggregator {
        ("AGGREGATOR ORDER", Some(AGGREGATOR_DECLARATION))
    } else {
        invoice_title(bill.gst_registration_type)
    };
    let place_of_supply = shop
        .state_code
        .as_deref()
        .filter(|_| !is_aggregator)
        .map(|code| match gstin::state_by_code(code) {
            Some(state) => format!("{code} - {}", state.name),
            None => code.to_string(),
        });
    Ok(InvoiceDocument {
        title: title.to_string(),
        declaration: declaration.map(str::to_string),
        duplicate: settings.mark_duplicate && earlier_prints > 0,
        print_number: earlier_prints + 1,
        place_of_supply,
        sac_code: (settings.show_sac && !is_aggregator).then(|| shop.sac_code.clone()),
        logo: logo_for(conn, &settings)?,
        upi_qr: upi_qr(&settings, &shop, &bill),
        aggregator: if is_aggregator { aggregator_label(conn, bill.session_id)? } else { None },
        staff_name: detail.staff_name,
        prebill: false,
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
    // Rejects missing profiles the same way a print does.
    preview_invoice(conn, bill_id)?;
    conn.execute(
        "INSERT INTO bill_prints (bill_id, printed_at) VALUES (?1, ?2)",
        params![bill_id, now],
    )?;
    print_count(conn, bill_id)
}

/// The bill last sent to the customer before payment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prebill {
    pub printed_at: String,
    pub discount: Discount,
    pub adjustments_paise: i64,
    pub grand_total_paise: i64,
    pub customer: Option<Customer>,
}

pub fn get_prebill(conn: &Connection, session_id: i64) -> Result<Option<Prebill>> {
    let row = conn
        .query_row(
            "SELECT printed_at, discount_kind, discount_value, adjustments_paise, grand_total_paise,
                    customer_name, customer_phone, customer_gstin, customer_address
             FROM prebills WHERE session_id = ?1",
            params![session_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    Customer {
                        name: row.get(5)?,
                        phone: row.get(6)?,
                        gstin: row.get(7)?,
                        address: row.get(8)?,
                    },
                ))
            },
        )
        .optional()?;
    let Some((printed_at, kind, value, adjustments_paise, grand_total_paise, customer)) = row else {
        return Ok(None);
    };
    let discount = match kind.as_str() {
        "none" => Discount::None,
        "fixed" => Discount::Fixed(value),
        "percent_bps" => Discount::PercentBps(value),
        other => return super::invalid(format!("unknown discount kind {other:?}")),
    };
    Ok(Some(Prebill {
        printed_at,
        discount,
        adjustments_paise,
        grand_total_paise,
        customer: (customer != Customer::default()).then_some(customer),
    }))
}

/// The bill to hand the customer before they pay. The order stays open and
/// no bill number is used.
pub fn prebill_document(
    conn: &Connection,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
    customer: &Customer,
    now: &str,
) -> Result<InvoiceDocument> {
    require_timestamp(now)?;
    let totals = super::preview_bill(conn, session_id, discount, adjustments_paise)?;
    let customer = customer.normalized()?;
    let session = super::get_session(conn, session_id)?;
    let shop = current_profile(conn)?
        .ok_or_else(|| super::DbError::Invalid("save the business profile in Settings first".into()))?;
    let registration = super::load_gst_settings(conn)?.gst_registration_type;
    let settings = load_print_settings(conn)?;
    let place_of_supply = shop.state_code.as_deref().map(|code| match gstin::state_by_code(code) {
        Some(state) => format!("{code} - {}", state.name),
        None => code.to_string(),
    });
    let note = match &session.table_name {
        Some(table) => format!("Table {table}"),
        None => format!("Order {session_id}"),
    };
    // Payment has not been chosen yet, so offer UPI for the whole amount.
    let upi_qr = match settings.upi_qr_mode {
        UpiQrMode::Off => None,
        _ => qr_for(&settings, &shop, totals.grand_total, &note),
    };
    Ok(InvoiceDocument {
        title: "BILL".into(),
        declaration: Some("Payment pending".into()),
        duplicate: false,
        print_number: 1,
        place_of_supply,
        sac_code: settings.show_sac.then(|| shop.sac_code.clone()),
        logo: logo_for(conn, &settings)?,
        upi_qr,
        aggregator: None,
        staff_name: None,
        prebill: true,
        customer: if settings.show_customer { customer.clone() } else { None },
        footer_text: (settings.show_footer && !shop.footer_text.is_empty())
            .then(|| shop.footer_text.clone()),
        bill: Bill {
            id: 0,
            bill_number: String::new(),
            session_id,
            finalized_at: now.to_string(),
            gst_registration_type: registration,
            payment_method: String::new(),
            payment_label: String::new(),
            cash_tendered_paise: None,
            change_paise: None,
            payments: Vec::new(),
            profile_id: Some(shop.id),
            customer,
            totals,
        },
        shop,
        kind: session.kind,
        table_name: session.table_name,
        lines: session.lines,
        settings,
    })
}

/// Remembers what was printed, so the same figures are used at payment.
pub fn record_prebill(
    conn: &Connection,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
    customer: &Customer,
    now: &str,
) -> Result<Prebill> {
    require_timestamp(now)?;
    let totals = super::preview_bill(conn, session_id, discount, adjustments_paise)?;
    let c = customer.normalized()?.unwrap_or_default();
    let (kind, value) = match discount {
        Discount::None => ("none", 0),
        Discount::Fixed(v) => ("fixed", v),
        Discount::PercentBps(v) => ("percent_bps", v),
    };
    conn.execute(
        "INSERT OR REPLACE INTO prebills
            (session_id, printed_at, discount_kind, discount_value, adjustments_paise,
             grand_total_paise, customer_name, customer_phone, customer_gstin, customer_address)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            session_id,
            now,
            kind,
            value,
            adjustments_paise,
            totals.grand_total,
            c.name,
            c.phone,
            c.gstin,
            c.address
        ],
    )?;
    get_prebill(conn, session_id)?
        .ok_or_else(|| super::DbError::Invalid("could not save the printed bill".into()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KotDocument {
    pub shop_name: Option<String>,
    pub kot: Kot,
    pub aggregator: Option<String>,
    /// One ticket per kitchen station that has lines on this KOT.
    pub routes: Vec<KotRoute>,
    pub settings: PrintSettings,
}

pub fn kot_document(conn: &Connection, kot_id: i64) -> Result<KotDocument> {
    let kot = get_kot(conn, kot_id)?;
    let settings = load_print_settings(conn)?;
    Ok(KotDocument {
        shop_name: current_profile(conn)?.map(|p| p.display_name().to_string()),
        aggregator: aggregator_label(conn, kot.session_id)?,
        routes: route_kot(conn, &kot, &settings)?,
        kot,
        settings,
    })
}

/// A packing slip for an aggregator order, available before it is delivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AggregatorSlip {
    pub shop: Option<ShopProfile>,
    pub logo: Option<String>,
    pub order: AggregatorOrder,
    pub settings: PrintSettings,
}

pub fn aggregator_slip(conn: &Connection, order_id: i64) -> Result<AggregatorSlip> {
    let settings = load_print_settings(conn)?;
    Ok(AggregatorSlip {
        shop: current_profile(conn)?,
        logo: logo_for(conn, &settings)?,
        order: get_aggregator_order(conn, order_id)?,
        settings,
    })
}

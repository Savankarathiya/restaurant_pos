use super::{
    current_profile, get_payment_method, invalid, list_order_lines, load_bill_numbering,
    load_gst_settings, load_operation_settings, release_table, require_open_session,
    require_timestamp, session_line_totals, DbError, OrderLine, Result, SessionKind,
    AGGREGATOR_PAYMENT, MAX_BILL_NUMBER_LEN,
};
use crate::gst::{self, BillTotals, Discount, GstRegistration, TaxMode};
use crate::gstin;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// One payment on a bill. A bill may have several when split payment is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentPart {
    pub method: String,
    pub amount_paise: i64,
    pub cash_tendered_paise: Option<i64>,
}

/// A stored payment, with the method's label as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BillPayment {
    pub method: String,
    pub label: String,
    pub amount_paise: i64,
    pub cash_tendered_paise: Option<i64>,
    pub change_paise: Option<i64>,
}

/// How a restaurant bill is paid with a single method for the full total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payment {
    pub method: String,
    pub cash_tendered_paise: Option<i64>,
}

impl Payment {
    pub fn cash(tendered_paise: i64) -> Self {
        Payment {
            method: "cash".into(),
            cash_tendered_paise: Some(tendered_paise),
        }
    }

    pub fn card() -> Self {
        Self::other("card")
    }

    pub fn upi() -> Self {
        Self::other("upi")
    }

    /// A method that doesn't ask for cash tendered.
    pub fn other(code: &str) -> Self {
        Payment {
            method: code.into(),
            cash_tendered_paise: None,
        }
    }
}

/// Optional customer details printed on the invoice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Customer {
    pub name: Option<String>,
    pub phone: Option<String>,
    pub gstin: Option<String>,
    pub address: Option<String>,
}

impl Customer {
    pub(crate) fn normalized(&self) -> Result<Option<Customer>> {
        let tidy = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let phone = tidy(&self.phone);
        if let Some(p) = &phone {
            let digits = p.chars().filter(char::is_ascii_digit).count();
            let allowed = p.chars().all(|c| c.is_ascii_digit() || " +-".contains(c));
            if !allowed || !(6..=15).contains(&digits) {
                return invalid("customer phone must be 6 to 15 digits");
            }
        }
        let gstin = match tidy(&self.gstin) {
            Some(raw) => Some(
                gstin::validate(&raw).map_err(|e| DbError::Invalid(format!("customer {e}")))?,
            ),
            None => None,
        };
        let customer = Customer {
            name: tidy(&self.name),
            phone,
            gstin,
            address: tidy(&self.address),
        };
        Ok((customer != Customer::default()).then_some(customer))
    }
}

/// A finalized bill as stored. Every figure is a snapshot taken at
/// finalization and never recomputed from current settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bill {
    pub id: i64,
    pub bill_number: String,
    pub session_id: i64,
    pub finalized_at: String,
    pub gst_registration_type: GstRegistration,
    /// First payment method. `payment_label` lists every method when split.
    pub payment_method: String,
    pub payment_label: String,
    pub cash_tendered_paise: Option<i64>,
    pub change_paise: Option<i64>,
    pub payments: Vec<BillPayment>,
    pub profile_id: Option<i64>,
    pub customer: Option<Customer>,
    pub totals: BillTotals,
}

fn next_bill_number(conn: &Connection, finalized_at: &str) -> Result<String> {
    let numbering = load_bill_numbering(conn)?;
    let stem = numbering.stem(finalized_at)?;
    let last: Option<i64> = conn.query_row(
        "SELECT MAX(CAST(substr(bill_number, length(?1) + 1) AS INTEGER))
         FROM bills
         WHERE substr(bill_number, 1, length(?1)) = ?1
           AND length(bill_number) > length(?1)
           AND substr(bill_number, length(?1) + 1) NOT GLOB '*[^0-9]*'",
        params![stem],
        |row| row.get(0),
    )?;
    let number = numbering.format(&stem, last.unwrap_or(0) + 1);
    if number.len() > MAX_BILL_NUMBER_LEN {
        return invalid(format!(
            "next bill number {number} is longer than {MAX_BILL_NUMBER_LEN} characters; \
             change the bill number format in Settings"
        ));
    }
    Ok(number)
}

struct NewBill<'a> {
    session_id: i64,
    totals: &'a BillTotals,
    registration: GstRegistration,
    payments: &'a [StoredPayment],
    profile_id: Option<i64>,
    customer: Option<Customer>,
}

struct StoredPayment {
    method: String,
    amount_paise: i64,
    cash_tendered_paise: Option<i64>,
    change_paise: Option<i64>,
}

fn insert_bill(conn: &Connection, new: NewBill<'_>, now: &str) -> Result<Bill> {
    let bill_number = next_bill_number(conn, now)?;
    let t = new.totals;
    let c = new.customer.clone().unwrap_or_default();
    let first = new
        .payments
        .first()
        .ok_or_else(|| DbError::Invalid("a bill needs a payment".into()))?;
    // A single payment keeps the cash figures on the bill itself, as before.
    let (bill_tendered, bill_change) = if new.payments.len() == 1 {
        (first.cash_tendered_paise, first.change_paise)
    } else {
        (None, None)
    };
    conn.execute(
        "INSERT INTO bills (
            bill_number, session_id, finalized_at, gst_registration_type, tax_mode, gst_rate_bps,
            items_subtotal_paise, discount_paise, discount_clamped, adjustments_paise, amount_paise,
            taxable_paise, gst_paise, cgst_paise, sgst_paise, round_off_paise, grand_total_paise,
            payment_method, cash_tendered_paise, change_paise, profile_id,
            customer_name, customer_phone, customer_gstin, customer_address
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                   ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
        params![
            bill_number,
            new.session_id,
            now,
            new.registration.as_str(),
            t.tax_mode.as_str(),
            t.gst_rate_bps,
            t.items_subtotal,
            t.discount,
            t.discount_clamped,
            t.adjustments,
            t.amount,
            t.taxable,
            t.gst,
            t.cgst,
            t.sgst,
            t.round_off,
            t.grand_total,
            first.method,
            bill_tendered,
            bill_change,
            new.profile_id,
            c.name,
            c.phone,
            c.gstin,
            c.address,
        ],
    )?;
    let id = conn.last_insert_rowid();
    for (index, payment) in new.payments.iter().enumerate() {
        conn.execute(
            "INSERT INTO bill_payments
                (bill_id, payment_method, amount_paise, cash_tendered_paise, change_paise, sort_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                payment.method,
                payment.amount_paise,
                payment.cash_tendered_paise,
                payment.change_paise,
                index as i64 + 1
            ],
        )?;
    }
    conn.execute(
        "UPDATE order_sessions SET status = 'billed', closed_at = ?2 WHERE id = ?1",
        params![new.session_id, now],
    )?;
    release_table(conn, new.session_id)?;
    get_bill(conn, id)
}

fn restaurant_totals(
    conn: &Connection,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
) -> Result<BillTotals> {
    if require_open_session(conn, session_id)? == SessionKind::Aggregator {
        return invalid("aggregator sessions are billed as aggregator sales");
    }
    let lines = session_line_totals(conn, session_id)?;
    if lines.is_empty() {
        return invalid("an empty session can't be billed; cancel it instead");
    }
    let settings = load_gst_settings(conn)?;
    Ok(gst::compute_bill(
        &lines,
        discount,
        adjustments_paise,
        &settings.config(),
    )?)
}

/// What the bill would be if finalized now with the current settings.
pub fn preview_bill(
    conn: &Connection,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
) -> Result<BillTotals> {
    restaurant_totals(conn, session_id, discount, adjustments_paise)
}

/// Finalizes a dine-in or takeaway session with no customer details.
pub fn finalize_bill(
    conn: &Connection,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
    payment: Payment,
    now: &str,
) -> Result<Bill> {
    finalize_bill_with_customer(
        conn,
        session_id,
        discount,
        adjustments_paise,
        payment,
        &Customer::default(),
        now,
    )
}

/// Finalizes a dine-in or takeaway session using the current settings and
/// business profile, and frees its table. Refuses if the GST price mode
/// (regular registration) or required profile fields are missing.
pub fn finalize_bill_with_customer(
    conn: &Connection,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
    payment: Payment,
    customer: &Customer,
    now: &str,
) -> Result<Bill> {
    finalize_bill_with_payments(
        conn,
        session_id,
        discount,
        adjustments_paise,
        &[PaymentPart {
            method: payment.method,
            amount_paise: 0,
            cash_tendered_paise: payment.cash_tendered_paise,
        }],
        customer,
        now,
    )
}

/// Finalizes with one or more payments. A single payment may leave
/// `amount_paise` at 0, which means the full grand total.
pub fn finalize_bill_with_payments(
    conn: &Connection,
    session_id: i64,
    discount: Discount,
    adjustments_paise: i64,
    payments: &[PaymentPart],
    customer: &Customer,
    now: &str,
) -> Result<Bill> {
    require_timestamp(now)?;
    let customer = customer.normalized()?;
    let tx = conn.unchecked_transaction()?;
    let totals = restaurant_totals(&tx, session_id, discount, adjustments_paise)?;
    let registration = load_gst_settings(&tx)?.gst_registration_type;

    let profile = current_profile(&tx)?;
    let missing = match &profile {
        Some(p) => p.missing_fields(registration),
        None => vec!["business profile"],
    };
    if !missing.is_empty() {
        return invalid(format!(
            "complete the business profile in Settings before billing (missing: {})",
            missing.join(", ")
        ));
    }

    let stored = check_payments(&tx, payments, totals.grand_total)?;
    let bill = insert_bill(
        &tx,
        NewBill {
            session_id,
            totals: &totals,
            registration,
            payments: &stored,
            profile_id: profile.map(|p| p.id),
            customer,
        },
        now,
    )?;
    tx.commit()?;
    Ok(bill)
}

fn check_payments(conn: &Connection, payments: &[PaymentPart], grand_total: i64) -> Result<Vec<StoredPayment>> {
    if payments.is_empty() {
        return invalid("choose a payment method");
    }
    if payments.len() > 1 && !load_operation_settings(conn)?.split_payment_enabled {
        return invalid("split payment is turned off in Settings");
    }
    let mut stored = Vec::new();
    let mut seen = Vec::new();
    for (index, part) in payments.iter().enumerate() {
        let method = get_payment_method(conn, &part.method)?;
        if method.system {
            return invalid(format!("{} payment is only for aggregator sales", method.label));
        }
        if !method.enabled {
            return invalid(format!("{} payments are turned off in Settings", method.label));
        }
        if seen.iter().any(|code| code == &method.code) {
            return invalid(format!("{} is already used on this bill", method.label));
        }
        seen.push(method.code.clone());
        let amount = if payments.len() == 1 && part.amount_paise == 0 {
            grand_total
        } else {
            part.amount_paise
        };
        if amount <= 0 {
            return invalid(format!("enter an amount for {}", method.label));
        }
        let change = match (method.asks_cash_tendered, part.cash_tendered_paise) {
            (true, None) => return invalid(format!("enter the amount received for {}", method.label)),
            (true, Some(tendered)) if tendered < amount => {
                return invalid(format!(
                    "amount received for {} ({tendered} paise) is less than {} paise",
                    method.label, amount
                ))
            }
            (true, Some(tendered)) => Some(tendered - amount),
            (false, Some(_)) => {
                return invalid(format!("{} doesn't take an amount received", method.label))
            }
            (false, None) => None,
        };
        let _ = index;
        stored.push(StoredPayment {
            method: method.code,
            amount_paise: amount,
            cash_tendered_paise: part.cash_tendered_paise,
            change_paise: change,
        });
    }
    let sum: i64 = stored.iter().map(|p| p.amount_paise).sum();
    if sum != grand_total {
        return invalid(format!(
            "payments add up to {sum} paise, but the grand total is {grand_total} paise"
        ));
    }
    Ok(stored)
}

/// Records an aggregator sale: no restaurant GST, grand total = food value.
pub fn finalize_aggregator_sale(
    conn: &Connection,
    session_id: i64,
    food_value_paise: i64,
    now: &str,
) -> Result<Bill> {
    require_timestamp(now)?;
    let tx = conn.unchecked_transaction()?;
    if require_open_session(&tx, session_id)? != SessionKind::Aggregator {
        return invalid("only aggregator sessions can be billed as aggregator sales");
    }
    let totals = gst::aggregator_sale_totals(food_value_paise)?;
    let registration = load_gst_settings(&tx)?.gst_registration_type;
    let profile_id = current_profile(&tx)?.map(|p| p.id);
    let bill = insert_bill(
        &tx,
        NewBill {
            session_id,
            totals: &totals,
            registration,
            payments: &[StoredPayment {
                method: AGGREGATOR_PAYMENT.into(),
                amount_paise: totals.grand_total,
                cash_tendered_paise: None,
                change_paise: None,
            }],
            profile_id,
            customer: None,
        },
        now,
    )?;
    tx.commit()?;
    Ok(bill)
}

const BILL_COLUMNS: &str = "b.id, b.bill_number, b.session_id, b.finalized_at, b.payment_method,
    p.label, b.cash_tendered_paise, b.change_paise, b.gst_registration_type, b.tax_mode,
    b.gst_rate_bps, b.items_subtotal_paise, b.discount_paise, b.discount_clamped,
    b.adjustments_paise, b.amount_paise, b.taxable_paise, b.gst_paise, b.cgst_paise,
    b.sgst_paise, b.round_off_paise, b.grand_total_paise, b.profile_id,
    b.customer_name, b.customer_phone, b.customer_gstin, b.customer_address";

const BILL_FROM: &str = "FROM bills b JOIN payment_methods p ON p.code = b.payment_method";

/// Number of columns in `BILL_COLUMNS`.
const BILL_COLUMN_COUNT: usize = 27;

fn bill_from_row(row: &rusqlite::Row<'_>) -> Result<Bill> {
    let registration: String = row.get(8)?;
    let tax_mode: String = row.get(9)?;
    let customer = Customer {
        name: row.get(23)?,
        phone: row.get(24)?,
        gstin: row.get(25)?,
        address: row.get(26)?,
    };
    Ok(Bill {
        id: row.get(0)?,
        bill_number: row.get(1)?,
        session_id: row.get(2)?,
        finalized_at: row.get(3)?,
        payment_method: row.get(4)?,
        payment_label: row.get(5)?,
        cash_tendered_paise: row.get(6)?,
        change_paise: row.get(7)?,
        gst_registration_type: GstRegistration::parse(&registration).ok_or_else(|| {
            DbError::Invalid(format!("unknown registration type {registration:?}"))
        })?,
        payments: Vec::new(),
        profile_id: row.get(22)?,
        customer: (customer != Customer::default()).then_some(customer),
        totals: BillTotals {
            tax_mode: TaxMode::parse(&tax_mode)
                .ok_or_else(|| DbError::Invalid(format!("unknown tax mode {tax_mode:?}")))?,
            gst_rate_bps: row.get(10)?,
            items_subtotal: row.get(11)?,
            discount: row.get(12)?,
            discount_clamped: row.get(13)?,
            adjustments: row.get(14)?,
            amount: row.get(15)?,
            taxable: row.get(16)?,
            gst: row.get(17)?,
            cgst: row.get(18)?,
            sgst: row.get(19)?,
            round_off: row.get(20)?,
            grand_total: row.get(21)?,
        },
    })
}

fn load_payments(conn: &Connection, bill_id: i64) -> Result<Vec<BillPayment>> {
    let mut stmt = conn.prepare(
        "SELECT bp.payment_method, p.label, bp.amount_paise, bp.cash_tendered_paise, bp.change_paise
         FROM bill_payments bp JOIN payment_methods p ON p.code = bp.payment_method
         WHERE bp.bill_id = ?1 ORDER BY bp.sort_order",
    )?;
    let rows = stmt.query_map(params![bill_id], |row| {
        Ok(BillPayment {
            method: row.get(0)?,
            label: row.get(1)?,
            amount_paise: row.get(2)?,
            cash_tendered_paise: row.get(3)?,
            change_paise: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn with_payments(conn: &Connection, mut bill: Bill) -> Result<Bill> {
    bill.payments = load_payments(conn, bill.id)?;
    if bill.payments.len() > 1 {
        bill.payment_label = bill
            .payments
            .iter()
            .map(|p| p.label.as_str())
            .collect::<Vec<_>>()
            .join(" + ");
    }
    Ok(bill)
}

pub fn get_bill(conn: &Connection, bill_id: i64) -> Result<Bill> {
    let sql = format!("SELECT {BILL_COLUMNS} {BILL_FROM} WHERE b.id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![bill_id])?;
    match rows.next()? {
        Some(row) => with_payments(conn, bill_from_row(row)?),
        None => invalid(format!("bill {bill_id} does not exist")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BillListEntry {
    pub bill: Bill,
    pub kind: SessionKind,
    pub table_name: Option<String>,
}

/// Most recent first.
pub fn list_bills(conn: &Connection, limit: i64) -> Result<Vec<BillListEntry>> {
    let sql = format!(
        "SELECT {BILL_COLUMNS}, s.kind, t.name
         {BILL_FROM}
         JOIN order_sessions s ON s.id = b.session_id
         LEFT JOIN dining_tables t ON t.id = s.table_id
         ORDER BY b.finalized_at DESC, b.id DESC
         LIMIT ?1"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![limit.max(0)])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let kind: String = row.get(BILL_COLUMN_COUNT)?;
        entries.push(BillListEntry {
            bill: with_payments(conn, bill_from_row(row)?)?,
            kind: SessionKind::parse(&kind)
                .ok_or_else(|| DbError::Invalid(format!("unknown session kind {kind:?}")))?,
            table_name: row.get(BILL_COLUMN_COUNT + 1)?,
        });
    }
    Ok(entries)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BillDetail {
    pub bill: Bill,
    pub kind: SessionKind,
    pub table_name: Option<String>,
    pub lines: Vec<OrderLine>,
    pub print_count: i64,
    pub staff_name: Option<String>,
}

pub fn get_bill_detail(conn: &Connection, bill_id: i64) -> Result<BillDetail> {
    let bill = get_bill(conn, bill_id)?;
    let (kind, table_name): (String, Option<String>) = conn
        .query_row(
            "SELECT s.kind, t.name FROM order_sessions s
             LEFT JOIN dining_tables t ON t.id = s.table_id WHERE s.id = ?1",
            params![bill.session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| DbError::Invalid(format!("session {} is missing", bill.session_id)))?;
    let lines = list_order_lines(conn, bill.session_id)?;
    let print_count = conn.query_row(
        "SELECT COUNT(*) FROM bill_prints WHERE bill_id = ?1",
        params![bill_id],
        |row| row.get(0),
    )?;
    Ok(BillDetail {
        bill,
        kind: SessionKind::parse(&kind)
            .ok_or_else(|| DbError::Invalid(format!("unknown session kind {kind:?}")))?,
        table_name,
        lines,
        print_count,
        staff_name: super::bill_staff_name(conn, bill_id)?,
    })
}

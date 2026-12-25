//! Sales and GST summaries. Finalized restaurant bills only; aggregator
//! sales are reported on their own and never added to the restaurant total.

use super::{current_profile, invalid, load_gst_settings, Result, SessionKind};
use crate::gst::GstRegistration;
use chrono::{Datelike, Days, NaiveDate};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::BTreeMap;

const DATE_FORMAT: &str = "%Y-%m-%d";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DateRange {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DashboardPeriods {
    pub today: DateRange,
    pub this_month: DateRange,
    pub this_financial_year: DateRange,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SalesTotals {
    pub bill_count: i64,
    pub items_subtotal_paise: i64,
    pub discount_paise: i64,
    pub taxable_paise: i64,
    pub gst_paise: i64,
    pub cgst_paise: i64,
    pub sgst_paise: i64,
    pub round_off_paise: i64,
    pub grand_total_paise: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AggregatorTotals {
    pub bill_count: i64,
    pub grand_total_paise: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PaymentTotal {
    pub method: String,
    pub label: String,
    pub bill_count: i64,
    pub amount_paise: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderTypeTotal {
    pub kind: SessionKind,
    pub bill_count: i64,
    pub grand_total_paise: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DayTotal {
    pub date: String,
    pub bill_count: i64,
    pub taxable_paise: i64,
    pub gst_paise: i64,
    pub grand_total_paise: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RegisterBill {
    pub bill_number: String,
    pub finalized_at: String,
    pub kind: SessionKind,
    pub taxable_paise: i64,
    pub gst_paise: i64,
    pub cgst_paise: Option<i64>,
    pub sgst_paise: Option<i64>,
    pub round_off_paise: i64,
    pub grand_total_paise: i64,
    pub payment_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DashboardReport {
    pub from: String,
    pub to: String,
    pub restaurant_name: String,
    pub gstin: Option<String>,
    pub gst_registration_type: GstRegistration,
    /// False for composition and unregistered shops: sales only, no GST figures.
    pub show_gst: bool,
    pub show_cgst_sgst: bool,
    pub sales: SalesTotals,
    pub aggregator: AggregatorTotals,
    pub cancelled_orders: i64,
    pub payments: Vec<PaymentTotal>,
    pub order_types: Vec<OrderTypeTotal>,
    pub days: Vec<DayTotal>,
    pub bills: Vec<RegisterBill>,
}

fn parse_date(value: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(value, DATE_FORMAT)
        .ok()
        .filter(|date| date.format(DATE_FORMAT).to_string() == value)
        .ok_or_else(|| super::DbError::Invalid(format!("date {value:?} is not YYYY-MM-DD")))
}

fn date_string(date: NaiveDate) -> String {
    date.format(DATE_FORMAT).to_string()
}

/// Inclusive civil dates, as stored timestamps.
fn bounds(from: &str, to: &str) -> Result<(String, String, String, String)> {
    let start = parse_date(from)?;
    let end = parse_date(to)?;
    if end < start {
        return invalid("the end date cannot be before the start date");
    }
    let after = end
        .checked_add_days(Days::new(1))
        .ok_or_else(|| super::DbError::Invalid("the end date is out of range".into()))?;
    Ok((
        from.to_string(),
        to.to_string(),
        format!("{}T00:00:00", date_string(start)),
        format!("{}T00:00:00", date_string(after)),
    ))
}

/// Today, this calendar month, and this financial year (1 April – 31 March),
/// using the Kolkata date in `now`.
pub fn dashboard_periods(now: &str) -> Result<DashboardPeriods> {
    super::require_timestamp(now)?;
    let today = parse_date(&now[..10])?;
    let month_start = today.with_day(1).expect("day 1 exists");
    let month_end = month_start
        .checked_add_months(chrono::Months::new(1))
        .and_then(|next| next.pred_opt())
        .ok_or_else(|| super::DbError::Invalid("month is out of range".into()))?;
    let fy_start_year = if today.month() >= 4 {
        today.year()
    } else {
        today.year() - 1
    };
    let fy_start = NaiveDate::from_ymd_opt(fy_start_year, 4, 1).expect("1 April exists");
    let fy_end = NaiveDate::from_ymd_opt(fy_start_year + 1, 3, 31).expect("31 March exists");
    let today = date_string(today);
    Ok(DashboardPeriods {
        today: DateRange {
            from: today.clone(),
            to: today,
        },
        this_month: DateRange {
            from: date_string(month_start),
            to: date_string(month_end),
        },
        this_financial_year: DateRange {
            from: date_string(fy_start),
            to: date_string(fy_end),
        },
    })
}

pub fn dashboard_report(conn: &Connection, from: &str, to: &str) -> Result<DashboardReport> {
    let (from, to, start, end) = bounds(from, to)?;
    let settings = load_gst_settings(conn)?;
    let show_gst = settings.gst_registration_type.charges_gst();
    let profile = current_profile(conn)?;
    let restaurant_name = profile
        .as_ref()
        .map(|p| p.display_name().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Restaurant".into());
    let gstin = profile.and_then(|p| p.gstin);

    let sales = conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(items_subtotal_paise), 0),
                COALESCE(SUM(discount_paise), 0),
                COALESCE(SUM(taxable_paise), 0),
                COALESCE(SUM(gst_paise), 0),
                COALESCE(SUM(cgst_paise), 0),
                COALESCE(SUM(sgst_paise), 0),
                COALESCE(SUM(round_off_paise), 0),
                COALESCE(SUM(grand_total_paise), 0)
         FROM bills
         WHERE tax_mode <> 'aggregator_eco'
           AND finalized_at >= ?1 AND finalized_at < ?2",
        params![start, end],
        |row| {
            Ok(SalesTotals {
                bill_count: row.get(0)?,
                items_subtotal_paise: row.get(1)?,
                discount_paise: row.get(2)?,
                taxable_paise: row.get(3)?,
                gst_paise: row.get(4)?,
                cgst_paise: row.get(5)?,
                sgst_paise: row.get(6)?,
                round_off_paise: row.get(7)?,
                grand_total_paise: row.get(8)?,
            })
        },
    )?;

    let aggregator = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(grand_total_paise), 0)
         FROM bills
         WHERE tax_mode = 'aggregator_eco'
           AND finalized_at >= ?1 AND finalized_at < ?2",
        params![start, end],
        |row| {
            Ok(AggregatorTotals {
                bill_count: row.get(0)?,
                grand_total_paise: row.get(1)?,
            })
        },
    )?;

    let cancelled_orders = conn.query_row(
        "SELECT COUNT(*) FROM order_sessions
         WHERE status = 'cancelled' AND closed_at >= ?1 AND closed_at < ?2",
        params![start, end],
        |row| row.get(0),
    )?;

    let mut payments = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT p.payment_method, m.label, COUNT(*), COALESCE(SUM(p.amount_paise), 0)
             FROM bill_payments p
             JOIN bills b ON b.id = p.bill_id
             JOIN payment_methods m ON m.code = p.payment_method
             WHERE b.tax_mode <> 'aggregator_eco'
               AND b.finalized_at >= ?1 AND b.finalized_at < ?2
             GROUP BY p.payment_method, m.label, m.sort_order
             ORDER BY m.sort_order, m.label",
        )?;
        let mut rows = stmt.query(params![start, end])?;
        while let Some(row) = rows.next()? {
            payments.push(PaymentTotal {
                method: row.get(0)?,
                label: row.get(1)?,
                bill_count: row.get(2)?,
                amount_paise: row.get(3)?,
            });
        }
    }

    let mut type_counts: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT s.kind, COUNT(*), COALESCE(SUM(b.grand_total_paise), 0)
             FROM bills b
             JOIN order_sessions s ON s.id = b.session_id
             WHERE b.tax_mode <> 'aggregator_eco'
               AND b.finalized_at >= ?1 AND b.finalized_at < ?2
             GROUP BY s.kind",
        )?;
        let mut rows = stmt.query(params![start, end])?;
        while let Some(row) = rows.next()? {
            type_counts.insert(row.get(0)?, (row.get(1)?, row.get(2)?));
        }
    }
    let order_types = [SessionKind::DineIn, SessionKind::Takeaway]
        .into_iter()
        .map(|kind| {
            let (bill_count, grand_total_paise) = type_counts.get(kind.as_str()).copied().unwrap_or((0, 0));
            OrderTypeTotal {
                kind,
                bill_count,
                grand_total_paise,
            }
        })
        .collect();

    let mut days = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT substr(finalized_at, 1, 10), COUNT(*),
                    COALESCE(SUM(taxable_paise), 0),
                    COALESCE(SUM(gst_paise), 0),
                    COALESCE(SUM(grand_total_paise), 0)
             FROM bills
             WHERE tax_mode <> 'aggregator_eco'
               AND finalized_at >= ?1 AND finalized_at < ?2
             GROUP BY 1
             ORDER BY 1",
        )?;
        let mut rows = stmt.query(params![start, end])?;
        while let Some(row) = rows.next()? {
            days.push(DayTotal {
                date: row.get(0)?,
                bill_count: row.get(1)?,
                taxable_paise: row.get(2)?,
                gst_paise: row.get(3)?,
                grand_total_paise: row.get(4)?,
            });
        }
    }

    let mut payment_labels: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT p.bill_id, m.label
             FROM bill_payments p
             JOIN bills b ON b.id = p.bill_id
             JOIN payment_methods m ON m.code = p.payment_method
             WHERE b.tax_mode <> 'aggregator_eco'
               AND b.finalized_at >= ?1 AND b.finalized_at < ?2
             ORDER BY p.bill_id, p.sort_order",
        )?;
        let mut rows = stmt.query(params![start, end])?;
        while let Some(row) = rows.next()? {
            payment_labels
                .entry(row.get(0)?)
                .or_default()
                .push(row.get(1)?);
        }
    }

    let mut bills = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT b.id, b.bill_number, b.finalized_at, s.kind,
                    b.taxable_paise, b.gst_paise, b.cgst_paise, b.sgst_paise,
                    b.round_off_paise, b.grand_total_paise
             FROM bills b
             JOIN order_sessions s ON s.id = b.session_id
             WHERE b.tax_mode <> 'aggregator_eco'
               AND b.finalized_at >= ?1 AND b.finalized_at < ?2
             ORDER BY b.finalized_at, b.id",
        )?;
        let mut rows = stmt.query(params![start, end])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let kind: String = row.get(3)?;
            bills.push(RegisterBill {
                bill_number: row.get(1)?,
                finalized_at: row.get(2)?,
                kind: SessionKind::parse(&kind)
                    .ok_or_else(|| super::DbError::Invalid(format!("unknown session kind {kind:?}")))?,
                taxable_paise: row.get(4)?,
                gst_paise: row.get(5)?,
                cgst_paise: row.get(6)?,
                sgst_paise: row.get(7)?,
                round_off_paise: row.get(8)?,
                grand_total_paise: row.get(9)?,
                payment_label: payment_labels.remove(&id).unwrap_or_default().join(" + "),
            });
        }
    }

    Ok(DashboardReport {
        from,
        to,
        restaurant_name,
        gstin,
        gst_registration_type: settings.gst_registration_type,
        show_gst,
        show_cgst_sgst: show_gst && settings.gst_split_cgst_sgst,
        sales,
        aggregator,
        cancelled_orders,
        payments,
        order_types,
        days,
        bills,
    })
}

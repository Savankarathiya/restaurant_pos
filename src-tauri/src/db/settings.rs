use super::{invalid, require_timestamp, DbError, Result};
use crate::gst::{GstConfig, GstError, GstPriceMode, GstRegistration};
use crate::time;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

fn touch(conn: &Connection, now: &str) -> Result<()> {
    conn.execute("UPDATE shop_settings SET updated_at = ?1 WHERE id = 1", params![now])?;
    Ok(())
}

// ---------------------------------------------------------------- GST & tax

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GstSettings {
    pub gst_registration_type: GstRegistration,
    pub gst_price_mode: Option<GstPriceMode>,
    pub gst_rate_bps: i64,
    pub gst_split_cgst_sgst: bool,
    pub round_off_enabled: bool,
}

impl GstSettings {
    pub fn config(&self) -> GstConfig {
        GstConfig {
            registration: self.gst_registration_type,
            mode: self.gst_price_mode,
            rate_bps: self.gst_rate_bps,
            split_cgst_sgst: self.gst_split_cgst_sgst,
            round_off: self.round_off_enabled,
        }
    }
}

pub fn load_gst_settings(conn: &Connection) -> Result<GstSettings> {
    let (registration, mode, rate, split, round_off): (String, Option<String>, i64, bool, bool) =
        conn.query_row(
            "SELECT gst_registration_type, gst_price_mode, gst_rate_bps, gst_split_cgst_sgst,
                    round_off_enabled
             FROM shop_settings WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )?;
    let gst_price_mode = match mode {
        None => None,
        Some(text) => Some(
            GstPriceMode::parse(&text)
                .ok_or_else(|| DbError::Invalid(format!("unknown GST price mode {text:?}")))?,
        ),
    };
    Ok(GstSettings {
        gst_registration_type: GstRegistration::parse(&registration).ok_or_else(|| {
            DbError::Invalid(format!("unknown GST registration type {registration:?}"))
        })?,
        gst_price_mode,
        gst_rate_bps: rate,
        gst_split_cgst_sgst: split,
        round_off_enabled: round_off,
    })
}

/// Only affects bills finalized afterwards; finalized bills keep their snapshot.
pub fn save_gst_settings(conn: &Connection, settings: &GstSettings, now: &str) -> Result<()> {
    require_timestamp(now)?;
    if settings.gst_rate_bps < 0 {
        return Err(GstError::NegativeRate(settings.gst_rate_bps).into());
    }
    if settings.gst_rate_bps > 10_000 {
        return invalid("GST rate cannot exceed 100%");
    }
    conn.execute(
        "UPDATE shop_settings
         SET gst_registration_type = ?1, gst_price_mode = ?2, gst_rate_bps = ?3,
             gst_split_cgst_sgst = ?4, round_off_enabled = ?5
         WHERE id = 1",
        params![
            settings.gst_registration_type.as_str(),
            settings.gst_price_mode.map(GstPriceMode::as_str),
            settings.gst_rate_bps,
            settings.gst_split_cgst_sgst,
            settings.round_off_enabled,
        ],
    )?;
    touch(conn, now)
}

/// Sets the price mode, rate and split, keeping registration type and round-off.
pub fn update_gst_settings(
    conn: &Connection,
    mode: GstPriceMode,
    rate_bps: i64,
    split_cgst_sgst: bool,
    now: &str,
) -> Result<()> {
    let current = load_gst_settings(conn)?;
    save_gst_settings(
        conn,
        &GstSettings {
            gst_price_mode: Some(mode),
            gst_rate_bps: rate_bps,
            gst_split_cgst_sgst: split_cgst_sgst,
            ..current
        },
        now,
    )
}

// ------------------------------------------------------------ Bill numbering

pub const MAX_BILL_NUMBER_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillNumberReset {
    FinancialYear,
    CalendarYear,
    Never,
}

impl BillNumberReset {
    fn as_str(self) -> &'static str {
        match self {
            BillNumberReset::FinancialYear => "financial_year",
            BillNumberReset::CalendarYear => "calendar_year",
            BillNumberReset::Never => "never",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "financial_year" => Some(BillNumberReset::FinancialYear),
            "calendar_year" => Some(BillNumberReset::CalendarYear),
            "never" => Some(BillNumberReset::Never),
            _ => None,
        }
    }

    /// Length of the period part including its trailing `/`.
    fn period_len(self) -> usize {
        match self {
            BillNumberReset::FinancialYear => "2026-27/".len(),
            BillNumberReset::CalendarYear => "2026/".len(),
            BillNumberReset::Never => 0,
        }
    }
}

/// Bill numbers look like `{prefix}{period}/{serial}`, e.g. `2026-27/000001`,
/// `INV/2026/0042` or (never resetting) `A000123`. Serials restart at 1 in
/// each period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillNumbering {
    pub prefix: String,
    pub reset: BillNumberReset,
    pub digits: i64,
}

impl BillNumbering {
    /// Everything before the serial for a bill finalized at `timestamp`.
    pub fn stem(&self, timestamp: &str) -> Result<String> {
        let period = match self.reset {
            BillNumberReset::FinancialYear => {
                let fy = time::financial_year_label(timestamp).ok_or_else(|| {
                    DbError::Invalid(format!("cannot derive a financial year from {timestamp:?}"))
                })?;
                format!("{fy}/")
            }
            BillNumberReset::CalendarYear => {
                if !time::is_valid_timestamp(timestamp) {
                    return invalid(format!("invalid timestamp {timestamp:?}"));
                }
                format!("{}/", &timestamp[..4])
            }
            BillNumberReset::Never => String::new(),
        };
        Ok(format!("{}{period}", self.prefix))
    }

    pub fn format(&self, stem: &str, serial: i64) -> String {
        format!("{stem}{serial:0width$}", width = self.digits as usize)
    }

    fn validate(&self) -> Result<()> {
        if self.prefix.len() > 8 {
            return invalid("bill number prefix can be at most 8 characters");
        }
        if !self
            .prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '/' || c == '-')
        {
            return invalid("bill number prefix may only use letters, digits, / and -");
        }
        if !(1..=10).contains(&self.digits) {
            return invalid("serial digits must be between 1 and 10");
        }
        let longest = self.prefix.len() + self.reset.period_len() + self.digits as usize;
        if longest > MAX_BILL_NUMBER_LEN {
            return invalid(format!(
                "bill numbers would be {longest} characters; GST invoices allow at most {MAX_BILL_NUMBER_LEN}"
            ));
        }
        Ok(())
    }
}

pub fn load_bill_numbering(conn: &Connection) -> Result<BillNumbering> {
    let (prefix, reset, digits): (String, String, i64) = conn.query_row(
        "SELECT bill_number_prefix, bill_number_reset, bill_number_digits
         FROM shop_settings WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(BillNumbering {
        prefix,
        reset: BillNumberReset::parse(&reset)
            .ok_or_else(|| DbError::Invalid(format!("unknown bill number reset {reset:?}")))?,
        digits,
    })
}

pub fn save_bill_numbering(conn: &Connection, numbering: &BillNumbering, now: &str) -> Result<()> {
    require_timestamp(now)?;
    let numbering = BillNumbering {
        prefix: numbering.prefix.trim().to_string(),
        ..numbering.clone()
    };
    numbering.validate()?;
    conn.execute(
        "UPDATE shop_settings
         SET bill_number_prefix = ?1, bill_number_reset = ?2, bill_number_digits = ?3
         WHERE id = 1",
        params![numbering.prefix, numbering.reset.as_str(), numbering.digits],
    )?;
    touch(conn, now)
}

// ---------------------------------------------------------------- Operations

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationSettings {
    pub dine_in_enabled: bool,
    pub takeaway_enabled: bool,
    pub cancel_reason_required: bool,
    pub kot_enabled: bool,
    pub split_payment_enabled: bool,
}

pub fn load_operation_settings(conn: &Connection) -> Result<OperationSettings> {
    Ok(conn.query_row(
        "SELECT dine_in_enabled, takeaway_enabled, cancel_reason_required, kot_enabled,
                split_payment_enabled
         FROM shop_settings WHERE id = 1",
        [],
        |row| {
            Ok(OperationSettings {
                dine_in_enabled: row.get(0)?,
                takeaway_enabled: row.get(1)?,
                cancel_reason_required: row.get(2)?,
                kot_enabled: row.get(3)?,
                split_payment_enabled: row.get(4)?,
            })
        },
    )?)
}

pub fn save_operation_settings(
    conn: &Connection,
    settings: &OperationSettings,
    now: &str,
) -> Result<()> {
    require_timestamp(now)?;
    conn.execute(
        "UPDATE shop_settings
         SET dine_in_enabled = ?1, takeaway_enabled = ?2, cancel_reason_required = ?3, kot_enabled = ?4,
             split_payment_enabled = ?5
         WHERE id = 1",
        params![
            settings.dine_in_enabled,
            settings.takeaway_enabled,
            settings.cancel_reason_required,
            settings.kot_enabled,
            settings.split_payment_enabled,
        ],
    )?;
    touch(conn, now)
}

// ------------------------------------------------------------------ Printing

pub const PAPER_PRESETS_MM: &[i64] = &[58, 80, 210];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrintSettings {
    pub paper_width_mm: i64,
    pub font_size_pt: i64,
    pub margin_mm: i64,
    pub show_customer: bool,
    pub show_sac: bool,
    pub show_footer: bool,
    pub mark_duplicate: bool,
    pub bill_copies: i64,
    pub kot_copies: i64,
    pub silent_print: bool,
    pub bill_printer: String,
    pub kot_printer: String,
    /// Send ESC/POS commands straight to the chosen thermal printer.
    #[serde(default)]
    pub escpos: bool,
    #[serde(default = "yes")]
    pub auto_cut: bool,
    #[serde(default = "yes")]
    pub show_logo: bool,
    #[serde(default)]
    pub upi_id: String,
    #[serde(default)]
    pub upi_qr_mode: UpiQrMode,
    #[serde(default)]
    pub aggregator_print_on_accept: bool,
}

fn yes() -> bool {
    true
}

/// When a UPI payment QR code is printed on a bill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpiQrMode {
    Off,
    /// Only on bills paid by UPI, for the UPI amount.
    #[default]
    UpiOnly,
    /// On every bill, for the grand total.
    Always,
}

impl UpiQrMode {
    fn as_str(self) -> &'static str {
        match self {
            UpiQrMode::Off => "off",
            UpiQrMode::UpiOnly => "upi_only",
            UpiQrMode::Always => "always",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(UpiQrMode::Off),
            "upi_only" => Some(UpiQrMode::UpiOnly),
            "always" => Some(UpiQrMode::Always),
            _ => None,
        }
    }
}

fn clean_upi_id(value: &str) -> Result<String> {
    let id = value.trim();
    if id.is_empty() {
        return Ok(String::new());
    }
    let valid = match id.split_once('@') {
        Some((user, handle)) => {
            (2..=256).contains(&user.len())
                && user
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                && (2..=64).contains(&handle.len())
                && handle.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
        }
        None => false,
    };
    if !valid {
        return invalid("enter the UPI ID like name@bank");
    }
    Ok(id.to_string())
}

pub(crate) fn clean_printer(value: &str) -> Result<String> {
    let name = value.trim();
    if name.len() > 220 {
        return invalid("printer name is too long");
    }
    if name.chars().any(|c| c.is_control()) {
        return invalid("printer name cannot contain control characters");
    }
    Ok(name.to_string())
}

pub fn load_print_settings(conn: &Connection) -> Result<PrintSettings> {
    let mut settings = conn.query_row(
        "SELECT paper_width_mm, print_font_size_pt, print_margin_mm, print_show_customer,
                print_show_sac, print_show_footer, print_mark_duplicate, bill_copies, kot_copies,
                silent_print, bill_printer, kot_printer, escpos_print, auto_cut, print_show_logo,
                upi_id, aggregator_print_on_accept
         FROM shop_settings WHERE id = 1",
        [],
        |row| {
            Ok(PrintSettings {
                paper_width_mm: row.get(0)?,
                font_size_pt: row.get(1)?,
                margin_mm: row.get(2)?,
                show_customer: row.get(3)?,
                show_sac: row.get(4)?,
                show_footer: row.get(5)?,
                mark_duplicate: row.get(6)?,
                bill_copies: row.get(7)?,
                kot_copies: row.get(8)?,
                silent_print: row.get(9)?,
                bill_printer: row.get(10)?,
                kot_printer: row.get(11)?,
                escpos: row.get(12)?,
                auto_cut: row.get(13)?,
                show_logo: row.get(14)?,
                upi_id: row.get(15)?,
                upi_qr_mode: UpiQrMode::default(),
                aggregator_print_on_accept: row.get(16)?,
            })
        },
    )?;
    let mode: String =
        conn.query_row("SELECT upi_qr_mode FROM shop_settings WHERE id = 1", [], |row| row.get(0))?;
    settings.upi_qr_mode = UpiQrMode::parse(&mode)
        .ok_or_else(|| DbError::Invalid(format!("unknown UPI QR mode {mode:?}")))?;
    Ok(settings)
}

pub fn save_print_settings(conn: &Connection, settings: &PrintSettings, now: &str) -> Result<()> {
    require_timestamp(now)?;
    let s = settings;
    if !(40..=300).contains(&s.paper_width_mm) {
        return invalid("paper width must be between 40 and 300 mm");
    }
    if !(6..=20).contains(&s.font_size_pt) {
        return invalid("font size must be between 6 and 20 pt");
    }
    if !(0..=25).contains(&s.margin_mm) {
        return invalid("margin must be between 0 and 25 mm");
    }
    if s.paper_width_mm - 2 * s.margin_mm < 30 {
        return invalid("margins leave less than 30 mm to print on");
    }
    if !(1..=5).contains(&s.bill_copies) || !(1..=5).contains(&s.kot_copies) {
        return invalid("copies must be between 1 and 5");
    }
    let bill_printer = clean_printer(&s.bill_printer)?;
    let kot_printer = clean_printer(&s.kot_printer)?;
    let upi_id = clean_upi_id(&s.upi_id)?;
    if s.silent_print && bill_printer.is_empty() {
        return invalid("choose a bill printer before turning on silent printing");
    }
    if s.escpos && bill_printer.is_empty() {
        return invalid("choose a bill printer before turning on thermal printing");
    }
    if s.escpos && s.paper_width_mm > 120 {
        return invalid("thermal printing needs receipt paper of 120 mm or narrower");
    }
    conn.execute(
        "UPDATE shop_settings
         SET paper_width_mm = ?1, print_font_size_pt = ?2, print_margin_mm = ?3,
             print_show_customer = ?4, print_show_sac = ?5, print_show_footer = ?6,
             print_mark_duplicate = ?7, bill_copies = ?8, kot_copies = ?9,
             silent_print = ?10, bill_printer = ?11, kot_printer = ?12,
             escpos_print = ?13, auto_cut = ?14, print_show_logo = ?15, upi_id = ?16,
             upi_qr_mode = ?17, aggregator_print_on_accept = ?18
         WHERE id = 1",
        params![
            s.paper_width_mm,
            s.font_size_pt,
            s.margin_mm,
            s.show_customer,
            s.show_sac,
            s.show_footer,
            s.mark_duplicate,
            s.bill_copies,
            s.kot_copies,
            s.silent_print,
            bill_printer,
            kot_printer,
            s.escpos,
            s.auto_cut,
            s.show_logo,
            upi_id,
            s.upi_qr_mode.as_str(),
            s.aggregator_print_on_accept,
        ],
    )?;
    touch(conn, now)
}

const MAX_LOGO_BYTES: usize = 512 * 1024;

/// The bill logo as base64 PNG, or an empty string.
pub fn load_logo(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("SELECT logo_png FROM shop_settings WHERE id = 1", [], |row| row.get(0))?)
}

/// Saves a base64 PNG logo. An empty string removes it.
pub fn save_logo(conn: &Connection, logo: &str, now: &str) -> Result<()> {
    require_timestamp(now)?;
    let logo = logo.trim();
    let logo = logo.strip_prefix("data:image/png;base64,").unwrap_or(logo);
    if !logo.is_empty() {
        if logo.len() > MAX_LOGO_BYTES * 4 / 3 + 4 {
            return invalid("the logo is too large; use an image under 512 KB");
        }
        let image = crate::escpos::decode_logo(logo).map_err(DbError::Invalid)?;
        if image.width > 1024 || image.height > 1024 {
            return invalid("the logo can be at most 1024 by 1024 pixels");
        }
    }
    conn.execute("UPDATE shop_settings SET logo_png = ?1 WHERE id = 1", params![logo])?;
    touch(conn, now)
}

// ----------------------------------------------------------------- All at once

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AllSettings {
    pub gst: GstSettings,
    pub numbering: BillNumbering,
    pub operations: OperationSettings,
    pub print: PrintSettings,
}

pub fn load_all_settings(conn: &Connection) -> Result<AllSettings> {
    Ok(AllSettings {
        gst: load_gst_settings(conn)?,
        numbering: load_bill_numbering(conn)?,
        operations: load_operation_settings(conn)?,
        print: load_print_settings(conn)?,
    })
}

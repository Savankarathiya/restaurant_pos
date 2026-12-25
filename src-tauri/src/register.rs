//! Sales and GST register for the CA, as Excel or PDF. This is a register of
//! finalized bills, not a filed GSTR return.

use crate::db::{DashboardReport, DbError, RegisterBill, Result, SessionKind};
use printpdf::*;
use rust_xlsxwriter::{Format, Workbook};
use std::path::Path;

const NOTE: &str = "Sales and GST register for the CA. This is not a filed GSTR return.";

fn fail(err: impl std::fmt::Display) -> DbError {
    DbError::Invalid(format!("could not write the file: {err}"))
}

fn require_path(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(DbError::Invalid("choose a full file path".into()));
    }
    match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() || parent.is_dir() => Ok(()),
        _ => Err(DbError::Invalid("the folder for that file does not exist".into())),
    }
}

fn rupees(paise: i64) -> f64 {
    paise as f64 / 100.0
}

fn rupees_text(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let abs = paise.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

fn display_date(iso: &str) -> String {
    if iso.len() >= 10 {
        format!("{}-{}-{}", &iso[8..10], &iso[5..7], &iso[0..4])
    } else {
        iso.to_string()
    }
}

fn display_time(timestamp: &str) -> String {
    if timestamp.len() >= 16 {
        format!("{} {}", display_date(timestamp), &timestamp[11..16])
    } else {
        timestamp.to_string()
    }
}

fn kind_label(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::DineIn => "Dine-in",
        SessionKind::Takeaway => "Takeaway",
        SessionKind::Aggregator => "Aggregator",
    }
}

fn registration_label(report: &DashboardReport) -> &'static str {
    match report.gst_registration_type {
        crate::gst::GstRegistration::Regular => "Regular",
        crate::gst::GstRegistration::Composition => "Composition",
        crate::gst::GstRegistration::Unregistered => "Not registered",
    }
}

pub fn write_excel(path: &Path, report: &DashboardReport) -> Result<()> {
    require_path(path)?;
    let mut workbook = Workbook::new();
    let money = Format::new().set_num_format("#,##0.00");
    let bold = Format::new().set_bold();
    let header = Format::new().set_bold();

    {
        let sheet = workbook.add_worksheet();
        sheet.set_name("Summary").map_err(fail)?;
        sheet.write_string(0, 0, &report.restaurant_name).map_err(fail)?;
        sheet
            .write_string(1, 0, format!("GSTIN: {}", report.gstin.as_deref().unwrap_or("-")))
            .map_err(fail)?;
        sheet
            .write_string(
                2,
                0,
                format!(
                    "Period: {} to {}",
                    display_date(&report.from),
                    display_date(&report.to)
                ),
            )
            .map_err(fail)?;
        sheet
            .write_string(3, 0, format!("Registration: {}", registration_label(report)))
            .map_err(fail)?;
        sheet.write_string(4, 0, NOTE).map_err(fail)?;

        let mut row = 6u32;
        sheet.write_string_with_format(row, 0, "Sales", &bold).map_err(fail)?;
        row += 1;
        let sales_rows: Vec<(&str, Option<i64>, i64)> = {
            let mut rows = vec![
                ("Bills", Some(report.sales.bill_count), 0),
                ("Items value", None, report.sales.items_subtotal_paise),
                ("Discounts", None, report.sales.discount_paise),
                ("Taxable value", None, report.sales.taxable_paise),
            ];
            if report.show_gst {
                if report.show_cgst_sgst {
                    rows.push(("CGST", None, report.sales.cgst_paise));
                    rows.push(("SGST", None, report.sales.sgst_paise));
                }
                rows.push(("GST", None, report.sales.gst_paise));
            }
            rows.push(("Round-off", None, report.sales.round_off_paise));
            rows.push(("Grand total", None, report.sales.grand_total_paise));
            rows
        };
        for (label, count, paise) in sales_rows {
            sheet.write_string(row, 0, label).map_err(fail)?;
            if let Some(count) = count {
                sheet.write_number(row, 1, count as f64).map_err(fail)?;
            } else {
                sheet
                    .write_number_with_format(row, 1, rupees(paise), &money)
                    .map_err(fail)?;
            }
            row += 1;
        }

        row += 1;
        sheet
            .write_string_with_format(row, 0, "Aggregator sales (not included above)", &bold)
            .map_err(fail)?;
        row += 1;
        sheet.write_string(row, 0, "Bills").map_err(fail)?;
        sheet
            .write_number(row, 1, report.aggregator.bill_count as f64)
            .map_err(fail)?;
        row += 1;
        sheet.write_string(row, 0, "Grand total").map_err(fail)?;
        sheet
            .write_number_with_format(row, 1, rupees(report.aggregator.grand_total_paise), &money)
            .map_err(fail)?;
        row += 2;
        sheet.write_string(row, 0, "Cancelled orders").map_err(fail)?;
        sheet
            .write_number(row, 1, report.cancelled_orders as f64)
            .map_err(fail)?;
        sheet.set_column_width(0, 42).map_err(fail)?;
        sheet.set_column_width(1, 16).map_err(fail)?;
    }

    {
        let sheet = workbook.add_worksheet();
        sheet.set_name("Bills").map_err(fail)?;
        let mut col = 0u16;
        let mut headers = vec!["Bill no.", "Date", "Order type", "Taxable"];
        if report.show_gst {
            if report.show_cgst_sgst {
                headers.push("CGST");
                headers.push("SGST");
            }
            headers.push("GST");
        }
        headers.extend(["Round-off", "Grand total", "Payment methods"]);
        for title in &headers {
            sheet
                .write_string_with_format(0, col, *title, &header)
                .map_err(fail)?;
            col += 1;
        }
        for (index, bill) in report.bills.iter().enumerate() {
            write_bill_row(sheet, (index + 1) as u32, bill, report, &money)?;
        }
        sheet.set_column_width(0, 16).map_err(fail)?;
        sheet.set_column_width(1, 18).map_err(fail)?;
        sheet
            .set_column_width(headers.len() as u16 - 1, 22)
            .map_err(fail)?;
    }

    {
        let sheet = workbook.add_worksheet();
        sheet.set_name("Payments").map_err(fail)?;
        sheet
            .write_string_with_format(0, 0, "Payment method", &header)
            .map_err(fail)?;
        sheet
            .write_string_with_format(0, 1, "Bills", &header)
            .map_err(fail)?;
        sheet
            .write_string_with_format(0, 2, "Amount", &header)
            .map_err(fail)?;
        for (index, payment) in report.payments.iter().enumerate() {
            let row = (index + 1) as u32;
            sheet.write_string(row, 0, &payment.label).map_err(fail)?;
            sheet
                .write_number(row, 1, payment.bill_count as f64)
                .map_err(fail)?;
            sheet
                .write_number_with_format(row, 2, rupees(payment.amount_paise), &money)
                .map_err(fail)?;
        }
        sheet.set_column_width(0, 20).map_err(fail)?;
    }

    {
        let sheet = workbook.add_worksheet();
        sheet.set_name("Days").map_err(fail)?;
        let headers = if report.show_gst {
            vec!["Date", "Bills", "Taxable", "GST", "Grand total"]
        } else {
            vec!["Date", "Bills", "Taxable", "Grand total"]
        };
        for (col, title) in headers.iter().enumerate() {
            sheet
                .write_string_with_format(0, col as u16, *title, &header)
                .map_err(fail)?;
        }
        for (index, day) in report.days.iter().enumerate() {
            let row = (index + 1) as u32;
            sheet
                .write_string(row, 0, display_date(&day.date))
                .map_err(fail)?;
            sheet
                .write_number(row, 1, day.bill_count as f64)
                .map_err(fail)?;
            sheet
                .write_number_with_format(row, 2, rupees(day.taxable_paise), &money)
                .map_err(fail)?;
            if report.show_gst {
                sheet
                    .write_number_with_format(row, 3, rupees(day.gst_paise), &money)
                    .map_err(fail)?;
                sheet
                    .write_number_with_format(row, 4, rupees(day.grand_total_paise), &money)
                    .map_err(fail)?;
            } else {
                sheet
                    .write_number_with_format(row, 3, rupees(day.grand_total_paise), &money)
                    .map_err(fail)?;
            }
        }
    }

    {
        let sheet = workbook.add_worksheet();
        sheet.set_name("Order types").map_err(fail)?;
        sheet
            .write_string_with_format(0, 0, "Order type", &header)
            .map_err(fail)?;
        sheet
            .write_string_with_format(0, 1, "Bills", &header)
            .map_err(fail)?;
        sheet
            .write_string_with_format(0, 2, "Grand total", &header)
            .map_err(fail)?;
        for (index, kind) in report.order_types.iter().enumerate() {
            let row = (index + 1) as u32;
            sheet
                .write_string(row, 0, kind_label(kind.kind))
                .map_err(fail)?;
            sheet
                .write_number(row, 1, kind.bill_count as f64)
                .map_err(fail)?;
            sheet
                .write_number_with_format(row, 2, rupees(kind.grand_total_paise), &money)
                .map_err(fail)?;
        }
    }

    workbook.save(path).map_err(fail)?;
    Ok(())
}

fn write_bill_row(
    sheet: &mut rust_xlsxwriter::Worksheet,
    row: u32,
    bill: &RegisterBill,
    report: &DashboardReport,
    money: &Format,
) -> Result<()> {
    let mut col = 0u16;
    sheet.write_string(row, col, &bill.bill_number).map_err(fail)?;
    col += 1;
    sheet
        .write_string(row, col, display_time(&bill.finalized_at))
        .map_err(fail)?;
    col += 1;
    sheet
        .write_string(row, col, kind_label(bill.kind))
        .map_err(fail)?;
    col += 1;
    sheet
        .write_number_with_format(row, col, rupees(bill.taxable_paise), money)
        .map_err(fail)?;
    col += 1;
    if report.show_gst {
        if report.show_cgst_sgst {
            sheet
                .write_number_with_format(row, col, rupees(bill.cgst_paise.unwrap_or(0)), money)
                .map_err(fail)?;
            col += 1;
            sheet
                .write_number_with_format(row, col, rupees(bill.sgst_paise.unwrap_or(0)), money)
                .map_err(fail)?;
            col += 1;
        }
        sheet
            .write_number_with_format(row, col, rupees(bill.gst_paise), money)
            .map_err(fail)?;
        col += 1;
    }
    sheet
        .write_number_with_format(row, col, rupees(bill.round_off_paise), money)
        .map_err(fail)?;
    col += 1;
    sheet
        .write_number_with_format(row, col, rupees(bill.grand_total_paise), money)
        .map_err(fail)?;
    col += 1;
    sheet
        .write_string(row, col, &bill.payment_label)
        .map_err(fail)?;
    Ok(())
}

pub fn write_pdf(path: &Path, report: &DashboardReport) -> Result<()> {
    require_path(path)?;
    let mut doc = PdfDocument::new("Sales and GST register");
    let font = load_font(&mut doc);
    let mut writer = PdfWriter::new(font);
    writer.heading(&report.restaurant_name);
    writer.line(&format!(
        "GSTIN: {}",
        report.gstin.as_deref().unwrap_or("-")
    ));
    writer.line(&format!(
        "Period: {} to {}",
        display_date(&report.from),
        display_date(&report.to)
    ));
    writer.line(&format!("Registration: {}", registration_label(report)));
    writer.line(NOTE);
    writer.blank();

    writer.heading("Summary");
    writer.pair("Bills", &report.sales.bill_count.to_string());
    writer.pair("Items value", &rupees_text(report.sales.items_subtotal_paise));
    writer.pair("Discounts", &rupees_text(report.sales.discount_paise));
    writer.pair("Taxable value", &rupees_text(report.sales.taxable_paise));
    if report.show_gst {
        if report.show_cgst_sgst {
            writer.pair("CGST", &rupees_text(report.sales.cgst_paise));
            writer.pair("SGST", &rupees_text(report.sales.sgst_paise));
        }
        writer.pair("GST", &rupees_text(report.sales.gst_paise));
    }
    writer.pair("Round-off", &rupees_text(report.sales.round_off_paise));
    writer.pair("Grand total", &rupees_text(report.sales.grand_total_paise));
    writer.blank();
    writer.heading("Aggregator sales (not included above)");
    writer.pair("Bills", &report.aggregator.bill_count.to_string());
    writer.pair(
        "Grand total",
        &rupees_text(report.aggregator.grand_total_paise),
    );
    writer.blank();
    writer.pair("Cancelled orders", &report.cancelled_orders.to_string());
    writer.blank();

    writer.heading("Payment methods");
    if report.payments.is_empty() {
        writer.line("None");
    } else {
        for payment in &report.payments {
            writer.line(&format!(
                "{}    {} bills    {}",
                payment.label,
                payment.bill_count,
                rupees_text(payment.amount_paise)
            ));
        }
    }
    writer.blank();

    writer.heading("Order types");
    for kind in &report.order_types {
        writer.line(&format!(
            "{}    {} bills    {}",
            kind_label(kind.kind),
            kind.bill_count,
            rupees_text(kind.grand_total_paise)
        ));
    }
    writer.blank();

    writer.heading("Day by day");
    if report.days.is_empty() {
        writer.line("No bills in this period.");
    } else {
        for day in &report.days {
            let gst = if report.show_gst {
                format!("    GST {}", rupees_text(day.gst_paise))
            } else {
                String::new()
            };
            writer.line(&format!(
                "{}    {} bills    taxable {}{}    total {}",
                display_date(&day.date),
                day.bill_count,
                rupees_text(day.taxable_paise),
                gst,
                rupees_text(day.grand_total_paise)
            ));
        }
    }
    writer.blank();

    writer.heading("Bill register");
    writer.line(&bill_header(report));
    if report.bills.is_empty() {
        writer.line("No bills in this period.");
    } else {
        for bill in &report.bills {
            writer.line(&bill_line(bill, report));
        }
    }

    let pages = writer.finish();
    let bytes = doc.with_pages(pages).save(&PdfSaveOptions::default(), &mut Vec::new());
    std::fs::write(path, bytes).map_err(fail)?;
    Ok(())
}

fn bill_header(report: &DashboardReport) -> String {
    let mut parts = vec![
        pad("Bill no.", 14),
        pad("Date", 17),
        pad("Type", 10),
        pad_left("Taxable", 10),
    ];
    if report.show_gst {
        if report.show_cgst_sgst {
            parts.push(pad_left("CGST", 9));
            parts.push(pad_left("SGST", 9));
        }
        parts.push(pad_left("GST", 9));
    }
    parts.push(pad_left("Round", 8));
    parts.push(pad_left("Total", 10));
    parts.push(" Payment".into());
    parts.join(" ")
}

fn bill_line(bill: &RegisterBill, report: &DashboardReport) -> String {
    let mut parts = vec![
        pad(&bill.bill_number, 14),
        pad(&display_time(&bill.finalized_at), 17),
        pad(kind_label(bill.kind), 10),
        pad_left(&rupees_text(bill.taxable_paise), 10),
    ];
    if report.show_gst {
        if report.show_cgst_sgst {
            parts.push(pad_left(&rupees_text(bill.cgst_paise.unwrap_or(0)), 9));
            parts.push(pad_left(&rupees_text(bill.sgst_paise.unwrap_or(0)), 9));
        }
        parts.push(pad_left(&rupees_text(bill.gst_paise), 9));
    }
    parts.push(pad_left(&rupees_text(bill.round_off_paise), 8));
    parts.push(pad_left(&rupees_text(bill.grand_total_paise), 10));
    parts.push(format!(" {}", bill.payment_label));
    parts.join(" ")
}

fn pad(text: &str, width: usize) -> String {
    let mut out: String = text.chars().take(width).collect();
    while out.chars().count() < width {
        out.push(' ');
    }
    out
}

fn pad_left(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.chars().skip(len - width).collect()
    } else {
        format!("{}{text}", " ".repeat(width - len))
    }
}

fn load_font(doc: &mut PdfDocument) -> PdfFontHandle {
    for path in [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\Nirmala.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            if let Some(parsed) = ParsedFont::from_bytes(&bytes, 0, &mut Vec::new()) {
                return PdfFontHandle::External(doc.add_font(&parsed));
            }
        }
    }
    PdfFontHandle::Builtin(BuiltinFont::Helvetica)
}

struct PdfWriter {
    font: PdfFontHandle,
    pages: Vec<PdfPage>,
    ops: Vec<Op>,
    y_mm: f32,
}

impl PdfWriter {
    const WIDTH: f32 = 297.0;
    const HEIGHT: f32 = 210.0;
    const LEFT: f32 = 12.0;
    const TOP: f32 = 12.0;
    const BOTTOM: f32 = 12.0;

    fn new(font: PdfFontHandle) -> Self {
        let mut writer = Self {
            font,
            pages: Vec::new(),
            ops: Vec::new(),
            y_mm: Self::TOP,
        };
        writer.start_page();
        writer
    }

    fn start_page(&mut self) {
        self.ops = vec![
            Op::StartTextSection,
            Op::SetFillColor {
                col: Color::Rgb(Rgb {
                    r: 0.1,
                    g: 0.12,
                    b: 0.14,
                    icc_profile: None,
                }),
            },
        ];
        self.y_mm = Self::TOP;
    }

    fn finish_page(&mut self) {
        if self.ops.is_empty() {
            return;
        }
        self.ops.push(Op::EndTextSection);
        let ops = std::mem::take(&mut self.ops);
        self.pages
            .push(PdfPage::new(Mm(Self::WIDTH), Mm(Self::HEIGHT), ops));
    }

    fn ensure(&mut self, height_mm: f32) {
        if self.y_mm + height_mm > Self::HEIGHT - Self::BOTTOM {
            self.finish_page();
            self.start_page();
        }
    }

    fn write_at(&mut self, text: &str, size: f32, bold_gap: f32) {
        self.ensure(bold_gap);
        let y = Self::HEIGHT - self.y_mm;
        self.ops.push(Op::SetFont {
            font: self.font.clone(),
            size: Pt(size),
        });
        self.ops.push(Op::SetTextCursor {
            pos: Point::new(Mm(Self::LEFT), Mm(y)),
        });
        self.ops.push(Op::ShowText {
            items: vec![TextItem::Text(text.to_string())],
        });
        self.y_mm += bold_gap;
    }

    fn heading(&mut self, text: &str) {
        self.write_at(text, 12.0, 6.5);
    }

    fn line(&mut self, text: &str) {
        self.write_at(text, 8.0, 4.4);
    }

    fn pair(&mut self, label: &str, value: &str) {
        self.line(&format!("{label}: {value}"));
    }

    fn blank(&mut self) {
        self.y_mm += 2.5;
    }

    fn finish(mut self) -> Vec<PdfPage> {
        self.finish_page();
        self.pages
    }
}

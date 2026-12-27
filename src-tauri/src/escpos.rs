//! ESC/POS receipts for thermal printers.

use crate::db::{
    AggregatorSlip, InvoiceDocument, KotDocument, KotRoute, PrintSettings, SessionKind,
    ShopProfile, UpiQr,
};
use crate::gst::TaxMode;
use base64::Engine;
use std::io::Cursor;

const ESC: u8 = 0x1b;
const GS: u8 = 0x1d;
/// Feed to the cutter and make a partial cut.
pub const CUT: [u8; 4] = [GS, b'V', 66, 0];

/// A grayscale image, 0 black and 255 white.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

pub fn decode_logo(logo: &str) -> Result<GrayImage, String> {
    let bad = || "the logo must be a PNG image".to_string();
    let bytes = base64::engine::general_purpose::STANDARD.decode(logo).map_err(|_| bad())?;
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder.read_header_info().map_err(|_| bad())?;
    if header.width > 1024 || header.height > 1024 {
        return Err("the logo can be at most 1024 by 1024 pixels".into());
    }
    let mut reader = decoder.read_info().map_err(|_| bad())?;
    let mut buffer = vec![0; reader.output_buffer_size().ok_or_else(bad)?];
    let info = reader.next_frame(&mut buffer).map_err(|_| bad())?;
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err(bad()),
    };
    let (width, height) = (info.width as usize, info.height as usize);
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        let row = &buffer[y * info.line_size..];
        for px in row[..width * channels].chunks_exact(channels) {
            let (gray, alpha) = match channels {
                1 => (px[0] as u32, 255),
                2 => (px[0] as u32, px[1] as u32),
                _ => (
                    (px[0] as u32 * 299 + px[1] as u32 * 587 + px[2] as u32 * 114) / 1000,
                    if channels == 4 { px[3] as u32 } else { 255 },
                ),
            };
            pixels.push(((gray * alpha + 255 * (255 - alpha)) / 255) as u8);
        }
    }
    Ok(GrayImage { width, height, pixels })
}

/// Printable width in dots for a receipt roll.
pub fn paper_dots(paper_width_mm: i64) -> usize {
    match paper_width_mm {
        ..=60 if paper_width_mm >= 56 => 384,
        76..=82 => 576,
        w => (((w - 8).max(24) * 8) as usize / 8) * 8,
    }
}

fn ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            ' '..='~' => out.push(c),
            '\n' => out.push('\n'),
            '\t' => out.push(' '),
            '₹' => out.push_str("Rs."),
            '–' | '—' => out.push('-'),
            '‘' | '’' => out.push('\''),
            '“' | '”' => out.push('"'),
            c if c.is_control() => {}
            _ => out.push('?'),
        }
    }
    out
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for paragraph in ascii(text).split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let mut word = word;
            while word.len() > width {
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                lines.push(word[..width].to_string());
                word = &word[width..];
            }
            if line.is_empty() {
                line.push_str(word);
            } else if line.len() + 1 + word.len() <= width {
                line.push(' ');
                line.push_str(word);
            } else {
                lines.push(std::mem::replace(&mut line, word.to_string()));
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}

fn money(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let abs = paise.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

fn rupees(paise: i64) -> String {
    format!("Rs.{}", money(paise))
}

/// `half_bps` is basis points times two, so half of an odd rate stays exact.
fn percent(half_bps: i64) -> String {
    let whole = half_bps / 200;
    let frac = (half_bps % 200) * 5;
    if frac == 0 {
        format!("{whole}%")
    } else {
        let digits = format!("{frac:03}");
        format!("{whole}.{}%", digits.trim_end_matches('0'))
    }
}

fn time(timestamp: &str) -> String {
    match (timestamp.get(0..4), timestamp.get(5..7), timestamp.get(8..10), timestamp.get(11..16)) {
        (Some(y), Some(m), Some(d), Some(t)) => format!("{d}-{m}-{y} {t}"),
        _ => timestamp.to_string(),
    }
}

fn session_label(kind: SessionKind, table: Option<&str>, id: i64, aggregator: Option<&str>) -> String {
    if let Some(label) = aggregator {
        return label.to_string();
    }
    match kind {
        SessionKind::DineIn => format!("Table {}", table.unwrap_or("")),
        SessionKind::Takeaway => format!("Takeaway #{id}"),
        SessionKind::Aggregator => format!("Aggregator #{id}"),
    }
}

struct Ticket {
    out: Vec<u8>,
    dots: usize,
    cols: usize,
    scale: usize,
}

impl Ticket {
    fn new(settings: &PrintSettings) -> Self {
        let dots = paper_dots(settings.paper_width_mm);
        let small = settings.font_size_pt <= 7;
        let mut out = vec![ESC, b'@'];
        out.extend([ESC, b'M', u8::from(small)]);
        Ticket { out, dots, cols: dots / if small { 9 } else { 12 }, scale: 1 }
    }

    fn width(&self) -> usize {
        self.cols / self.scale
    }

    fn align(&mut self, mode: u8) {
        self.out.extend([ESC, b'a', mode]);
    }

    fn bold(&mut self, on: bool) {
        self.out.extend([ESC, b'E', u8::from(on)]);
    }

    fn size(&mut self, wide: bool, tall: bool) {
        self.scale = if wide { 2 } else { 1 };
        self.out.extend([GS, b'!', (u8::from(wide) << 4) | u8::from(tall)]);
    }

    fn raw_line(&mut self, line: &str) {
        self.out.extend(line.as_bytes());
        self.out.push(b'\n');
    }

    fn text(&mut self, text: &str) {
        for line in wrap(text, self.width()) {
            self.raw_line(&line);
        }
    }

    fn center(&mut self, text: &str) {
        self.align(1);
        self.text(text);
        self.align(0);
    }

    fn heading(&mut self, text: &str) {
        self.bold(true);
        self.size(true, true);
        self.center(text);
        self.size(false, false);
        self.bold(false);
    }

    fn strong(&mut self, text: &str) {
        self.bold(true);
        self.center(text);
        self.bold(false);
    }

    fn rule(&mut self) {
        let line = "-".repeat(self.width());
        self.raw_line(&line);
    }

    fn pair(&mut self, left: &str, right: &str) {
        let width = self.width();
        let right = ascii(right);
        let left_lines = wrap(left, width);
        let Some((last, rest)) = left_lines.split_last() else {
            self.raw_line(&format!("{right:>width$}"));
            return;
        };
        for line in rest {
            self.raw_line(line);
        }
        if last.len() + 1 + right.len() <= width {
            let gap = width - last.len() - right.len();
            self.raw_line(&format!("{last}{}{right}", " ".repeat(gap)));
        } else {
            self.raw_line(last);
            for line in wrap(&right, width) {
                self.raw_line(&format!("{line:>width$}"));
            }
        }
    }

    /// Sends a one-bit raster, centered by padding it to the paper width.
    fn raster(&mut self, width: usize, height: usize, dark: impl Fn(usize, usize) -> bool) {
        let width = width.min(self.dots);
        let bytes_per_row = self.dots / 8;
        let offset = (self.dots - width) / 2;
        // Some printers reject very tall images, so send it in bands.
        let mut top = 0;
        while top < height {
            let band = (height - top).min(128);
            self.out.extend([
                GS,
                b'v',
                b'0',
                0,
                (bytes_per_row & 0xff) as u8,
                (bytes_per_row >> 8) as u8,
                (band & 0xff) as u8,
                (band >> 8) as u8,
            ]);
            for y in top..top + band {
                let start = self.out.len();
                self.out.resize(start + bytes_per_row, 0);
                for x in 0..width {
                    if dark(x, y) {
                        let at = offset + x;
                        self.out[start + at / 8] |= 0x80 >> (at % 8);
                    }
                }
            }
            top += band;
        }
    }

    fn logo(&mut self, logo: Option<&str>) {
        let Some(image) = logo.and_then(|l| decode_logo(l).ok()) else {
            return;
        };
        if image.width == 0 || image.height == 0 {
            return;
        }
        let max_w = self.dots * 3 / 4;
        let max_h = 200;
        let (mut w, mut h) = (image.width, image.height);
        if w > max_w {
            h = (h * max_w / w).max(1);
            w = max_w;
        }
        if h > max_h {
            w = (w * max_h / h).max(1);
            h = max_h;
        }
        // Floyd-Steinberg dithering keeps shaded logos readable.
        let mut values: Vec<i32> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                image.pixels[(y * image.height / h) * image.width + x * image.width / w] as i32
            })
            .collect();
        let mut dark = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let old = values[i];
                let new = if old < 128 { 0 } else { 255 };
                dark[i] = new == 0;
                let err = old - new;
                if x + 1 < w {
                    values[i + 1] += err * 7 / 16;
                }
                if y + 1 < h {
                    if x > 0 {
                        values[i + w - 1] += err * 3 / 16;
                    }
                    values[i + w] += err * 5 / 16;
                    if x + 1 < w {
                        values[i + w + 1] += err / 16;
                    }
                }
            }
        }
        self.raster(w, h, |x, y| dark[y * w + x]);
        self.out.push(b'\n');
    }

    fn qr(&mut self, qr: &UpiQr) {
        let module = ((self.dots * 3 / 4) / qr.size.max(1)).clamp(1, 8);
        let side = qr.size * module;
        self.out.push(b'\n');
        self.raster(side, side, |x, y| qr.modules[(y / module) * qr.size + x / module]);
        self.out.push(b'\n');
    }

    fn shop(&mut self, shop: &ShopProfile, logo: Option<&str>) {
        self.logo(logo);
        if !shop.header_text.is_empty() {
            self.center(&shop.header_text);
        }
        self.heading(shop.display_name());
        if !shop.trade_name.is_empty() && shop.trade_name != shop.legal_name {
            self.center(&shop.legal_name);
        }
        if !shop.address.is_empty() {
            self.center(&shop.address);
        }
        if !shop.phone.is_empty() {
            self.center(&format!("Ph: {}", shop.phone));
        }
        if let Some(gstin) = &shop.gstin {
            self.center(&format!("GSTIN: {gstin}"));
        }
        if !shop.fssai_number.is_empty() {
            self.center(&format!("FSSAI: {}", shop.fssai_number));
        }
    }

    fn item(&mut self, name: &str, quantity: i64, rate: i64, amount: i64) {
        self.text(name);
        self.pair(&format!("  {quantity} x {}", money(rate)), &money(amount));
    }

    fn finish(mut self, settings: &PrintSettings, copies: i64) -> Vec<u8> {
        if settings.auto_cut {
            self.out.extend(CUT);
        } else {
            self.out.extend([ESC, b'd', 4]);
        }
        self.out.repeat(copies.clamp(1, 5) as usize)
    }
}

pub fn invoice(doc: &InvoiceDocument) -> Vec<u8> {
    let bill = &doc.bill;
    let t = &bill.totals;
    let mut p = Ticket::new(&doc.settings);
    p.shop(&doc.shop, doc.logo.as_deref());
    p.rule();
    p.bold(true);
    p.size(false, true);
    p.center(&doc.title);
    p.size(false, false);
    p.bold(false);
    if doc.duplicate {
        p.strong("DUPLICATE");
    }
    if let Some(declaration) = &doc.declaration {
        p.center(declaration);
    }
    if !doc.prebill {
        p.pair("Bill no.", &bill.bill_number);
    }
    p.pair("Date", &time(&bill.finalized_at));
    p.pair(
        "Order",
        &session_label(doc.kind, doc.table_name.as_deref(), bill.session_id, doc.aggregator.as_deref()),
    );
    if let Some(place) = &doc.place_of_supply {
        p.pair("Place of supply", place);
    }
    if let Some(sac) = &doc.sac_code {
        p.pair("SAC", sac);
    }
    if let Some(staff) = &doc.staff_name {
        p.pair("Cashier", staff);
    }
    if let Some(c) = &doc.customer {
        p.bold(true);
        p.text("Customer");
        p.bold(false);
        if let Some(name) = &c.name {
            p.text(name);
        }
        if let Some(phone) = &c.phone {
            p.text(&format!("Ph: {phone}"));
        }
        if let Some(gstin) = &c.gstin {
            p.text(&format!("GSTIN: {gstin}"));
        }
        if let Some(address) = &c.address {
            p.text(address);
        }
    }
    p.rule();
    p.bold(true);
    p.pair("Item", "Amt (Rs.)");
    p.bold(false);
    for line in &doc.lines {
        p.item(&line.item_name, line.quantity, line.unit_price_paise, line.line_total_paise);
    }
    p.rule();
    p.pair("Subtotal", &money(t.items_subtotal));
    if t.discount != 0 {
        p.pair("Discount", &money(-t.discount));
    }
    if t.adjustments != 0 {
        p.pair("Adjustments", &money(t.adjustments));
    }
    if matches!(t.tax_mode, TaxMode::TaxExclusive | TaxMode::TaxInclusive) {
        p.pair("Taxable value", &money(t.taxable));
        match (t.cgst, t.sgst) {
            (Some(cgst), Some(sgst)) => {
                let half = percent(t.gst_rate_bps);
                p.pair(&format!("CGST @ {half}"), &money(cgst));
                p.pair(&format!("SGST @ {half}"), &money(sgst));
            }
            _ => p.pair(&format!("GST @ {}", percent(t.gst_rate_bps * 2)), &money(t.gst)),
        }
    }
    if t.round_off != 0 {
        p.pair("Round off", &money(t.round_off));
    }
    p.bold(true);
    p.size(false, true);
    p.pair("TOTAL", &rupees(t.grand_total));
    p.size(false, false);
    p.bold(false);
    if t.tax_mode == TaxMode::TaxInclusive {
        p.text("Prices are inclusive of GST.");
    }
    if !doc.prebill && bill.payments.len() > 1 {
        for part in &bill.payments {
            p.pair(&part.label, &money(part.amount_paise));
            if let Some(cash) = part.cash_tendered_paise {
                p.pair(&format!("{} received", part.label), &money(cash));
            }
            if let Some(change) = part.change_paise.filter(|c| *c != 0) {
                p.pair("Change", &money(change));
            }
        }
    } else if !doc.prebill {
        p.pair("Paid by", &bill.payment_label);
        if let Some(cash) = bill.cash_tendered_paise {
            p.pair("Received", &money(cash));
        }
        if let Some(change) = bill.change_paise {
            p.pair("Change", &money(change));
        }
    }
    if let Some(qr) = &doc.upi_qr {
        p.rule();
        p.strong(&format!("Scan to pay {} by UPI", rupees(qr.amount_paise)));
        p.qr(qr);
        p.center(&qr.upi_id);
    }
    if let Some(footer) = &doc.footer_text {
        p.rule();
        p.center(footer);
    }
    let copies = if doc.print_number == 1 && !doc.prebill { doc.settings.bill_copies } else { 1 };
    p.finish(&doc.settings, copies)
}

pub fn kot(doc: &KotDocument, route: &KotRoute, reprint: bool) -> Vec<u8> {
    let kot = &doc.kot;
    let mut p = Ticket::new(&doc.settings);
    if let Some(name) = &doc.shop_name {
        p.center(name);
    }
    p.heading(&format!("KOT #{}", kot.kot_number));
    if let Some(station) = &route.station_name {
        p.strong(&station.to_uppercase());
    }
    if reprint {
        p.strong("REPRINT");
    }
    p.pair(
        "Order",
        &session_label(kot.kind, kot.table_name.as_deref(), kot.session_id, doc.aggregator.as_deref()),
    );
    p.pair("Time", &time(&kot.printed_at));
    if let Some(note) = &kot.note {
        p.strong(note);
    }
    p.rule();
    p.bold(true);
    p.size(false, true);
    for line in &route.lines {
        let cancel = if line.quantity_delta < 0 { " (CANCEL)" } else { "" };
        p.text(&format!("{} x {}{cancel}", line.quantity_delta, line.item_name));
    }
    p.size(false, false);
    p.bold(false);
    let copies = if reprint { 1 } else { doc.settings.kot_copies };
    p.finish(&doc.settings, copies)
}

pub fn aggregator_slip(slip: &AggregatorSlip) -> Vec<u8> {
    let order = &slip.order;
    let mut p = Ticket::new(&slip.settings);
    if let Some(shop) = &slip.shop {
        p.logo(slip.logo.as_deref());
        p.heading(shop.display_name());
        if !shop.address.is_empty() {
            p.center(&shop.address);
        }
        if !shop.phone.is_empty() {
            p.center(&format!("Ph: {}", shop.phone));
        }
        if !shop.fssai_number.is_empty() {
            p.center(&format!("FSSAI: {}", shop.fssai_number));
        }
        p.rule();
    }
    p.strong(&format!("{} ORDER", order.channel_label.to_uppercase()));
    p.pair("Order no.", &order.external_order_id);
    p.pair("Received", &time(&order.received_at));
    p.rule();
    for line in &order.lines {
        p.item(&line.item_name, line.quantity, line.unit_price_paise, line.line_total_paise);
    }
    p.rule();
    p.bold(true);
    p.pair("Food value", &rupees(order.food_value_paise));
    p.bold(false);
    p.center(crate::db::AGGREGATOR_DECLARATION);
    p.finish(&slip.settings, slip.settings.bill_copies)
}

pub fn test_ticket(settings: &PrintSettings, title: &str) -> Vec<u8> {
    let mut p = Ticket::new(settings);
    p.heading(title);
    p.center("Restaurent POS");
    p.rule();
    p.center("If you can read this, the printer is ready.");
    p.finish(settings, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_cannot_carry_printer_commands() {
        assert_eq!(ascii("Tea\u{1b}@\u{1d}V"), "Tea@V");
        assert_eq!(ascii("₹10"), "Rs.10");
    }

    #[test]
    fn percentages_keep_half_rates() {
        assert_eq!(percent(500), "2.5%");
        assert_eq!(percent(1000), "5%");
        assert_eq!(percent(1), "0.005%");
    }

    #[test]
    fn long_words_wrap() {
        assert_eq!(wrap("abcdefgh ij", 4), vec!["abcd", "efgh", "ij"]);
    }
}

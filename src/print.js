import { api } from "./api.js";
import { formatPaise, formatPercent } from "./money.js";
import { el, formatTime, sessionLabel } from "./ui.js";

const A4_WIDTH_MM = 210;

function applyPageSettings(settings) {
  const width = settings.paper_width_mm;
  const size = width >= A4_WIDTH_MM ? "A4" : `${width}mm 297mm`;
  document.getElementById("print-page").textContent = `
    @page { size: ${size}; margin: 0; }
    #print-root {
      --paper-width: ${width}mm;
      --paper-margin: ${settings.margin_mm}mm;
      --print-font: ${settings.font_size_pt}pt;
    }`;
}

function printerFor(settings, kind) {
  if (kind === "kot" && settings.kot_printer) return settings.kot_printer;
  return settings.bill_printer;
}

function nextFrame() {
  return new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
}

/** Sends the documents to the printer, one page break between copies. */
async function sendToPrinter(settings, copies, kind) {
  const root = document.getElementById("print-root");
  applyPageSettings(settings);
  root.replaceChildren(...copies);
  document.body.classList.add("printing");
  try {
    await nextFrame();
    if (settings.silent_print) {
      await api.printSilent(printerFor(settings, kind), settings.paper_width_mm);
    } else {
      window.print();
    }
  } finally {
    document.body.classList.remove("printing");
    root.replaceChildren();
  }
}

const row = (label, value, cls) =>
  el("tr", { class: cls ?? null }, el("td", {}, label), el("td", { class: "num" }, value));

function totalsRows(totals) {
  const rows = [row("Subtotal", formatPaise(totals.items_subtotal))];
  if (totals.discount) rows.push(row("Discount", `-${formatPaise(totals.discount)}`));
  if (totals.adjustments) rows.push(row("Adjustments", formatPaise(totals.adjustments)));
  if (totals.tax_mode === "tax_exclusive" || totals.tax_mode === "tax_inclusive") {
    rows.push(row("Taxable value", formatPaise(totals.taxable)));
    if (totals.cgst !== null) {
      const half = formatPercent(totals.gst_rate_bps / 2);
      rows.push(row(`CGST @ ${half}`, formatPaise(totals.cgst)));
      rows.push(row(`SGST @ ${half}`, formatPaise(totals.sgst)));
    } else {
      rows.push(row(`GST @ ${formatPercent(totals.gst_rate_bps)}`, formatPaise(totals.gst)));
    }
  }
  if (totals.round_off) rows.push(row("Round off", formatPaise(totals.round_off)));
  rows.push(row("TOTAL", formatPaise(totals.grand_total), "grand"));
  return rows;
}

function invoiceCopy(doc) {
  const { shop, bill, customer } = doc;
  const legalLine = shop.trade_name && shop.trade_name !== shop.legal_name ? shop.legal_name : null;
  return el(
    "article",
    { class: "print-doc" },
    shop.header_text ? el("p", { class: "center small" }, shop.header_text) : null,
    el("h1", { class: "center" }, shop.trade_name || shop.legal_name),
    legalLine ? el("p", { class: "center small" }, legalLine) : null,
    shop.address ? el("p", { class: "center small pre" }, shop.address) : null,
    shop.phone ? el("p", { class: "center small" }, `Ph: ${shop.phone}`) : null,
    shop.gstin ? el("p", { class: "center small" }, `GSTIN: ${shop.gstin}`) : null,
    shop.fssai_number ? el("p", { class: "center small" }, `FSSAI: ${shop.fssai_number}`) : null,
    el("hr"),
    el("h2", { class: "center" }, doc.title),
    doc.duplicate ? el("p", { class: "center strong" }, "DUPLICATE") : null,
    doc.declaration ? el("p", { class: "center small" }, doc.declaration) : null,
    el(
      "table",
      { class: "meta" },
      row("Bill no.", bill.bill_number),
      row("Date", formatTime(bill.finalized_at)),
      row("Order", sessionLabel(doc.kind, doc.table_name, bill.session_id)),
      doc.place_of_supply ? row("Place of supply", doc.place_of_supply) : null,
      doc.sac_code ? row("SAC", doc.sac_code) : null,
    ),
    customer
      ? el(
          "div",
          { class: "customer small" },
          el("strong", {}, "Customer"),
          customer.name ? el("div", {}, customer.name) : null,
          customer.phone ? el("div", {}, `Ph: ${customer.phone}`) : null,
          customer.gstin ? el("div", {}, `GSTIN: ${customer.gstin}`) : null,
          customer.address ? el("div", { class: "pre" }, customer.address) : null,
        )
      : null,
    el("hr"),
    el(
      "table",
      { class: "items" },
      el(
        "thead",
        {},
        el(
          "tr",
          {},
          el("th", {}, "Item"),
          el("th", { class: "num" }, "Qty"),
          el("th", { class: "num" }, "Rate"),
          el("th", { class: "num" }, "Amt"),
        ),
      ),
      el(
        "tbody",
        {},
        doc.lines.map((line) =>
          el(
            "tr",
            {},
            el("td", {}, line.item_name),
            el("td", { class: "num" }, line.quantity),
            el("td", { class: "num" }, formatPaise(line.unit_price_paise)),
            el("td", { class: "num" }, formatPaise(line.line_total_paise)),
          ),
        ),
      ),
    ),
    el("hr"),
    el("table", { class: "totals" }, totalsRows(bill.totals)),
    bill.totals.tax_mode === "tax_inclusive"
      ? el("p", { class: "small" }, "Prices are inclusive of GST.")
      : null,
    el(
      "table",
      { class: "meta" },
      ...(bill.payments?.length > 1
        ? bill.payments.flatMap((p) => [
            row(p.label, formatPaise(p.amount_paise)),
            p.cash_tendered_paise !== null ? row(`${p.label} received`, formatPaise(p.cash_tendered_paise)) : null,
            p.change_paise ? row("Change", formatPaise(p.change_paise)) : null,
          ])
        : [
            row("Paid by", bill.payment_label),
            bill.cash_tendered_paise !== null ? row("Received", formatPaise(bill.cash_tendered_paise)) : null,
            bill.change_paise !== null ? row("Change", formatPaise(bill.change_paise)) : null,
          ]),
    ),
    doc.footer_text ? el("p", { class: "center small pre footer" }, doc.footer_text) : null,
  );
}

/** Prints an invoice. A first print uses the configured copies; reprints print one. */
export function printInvoice(doc) {
  const copies = doc.print_number === 1 ? doc.settings.bill_copies : 1;
  return sendToPrinter(
    doc.settings,
    Array.from({ length: copies }, () => invoiceCopy(doc)),
    "bill",
  );
}

/**
 * Shows the bill, prints it, and records the print only after the printer
 * accepts the job.
 */
export async function printSavedBill(billId) {
  const doc = await api.previewBillPrint(billId);
  await printInvoice(doc);
  await api.recordBillPrint(billId);
  return doc;
}

function kotCopy(doc, reprint) {
  const { kot } = doc;
  return el(
    "article",
    { class: "print-doc kot" },
    doc.shop_name ? el("p", { class: "center small" }, doc.shop_name) : null,
    el("h2", { class: "center" }, `KOT #${kot.kot_number}`),
    reprint ? el("p", { class: "center strong" }, "REPRINT") : null,
    el(
      "table",
      { class: "meta" },
      row("Order", sessionLabel(kot.kind, kot.table_name, kot.session_id)),
      row("Time", formatTime(kot.printed_at)),
    ),
    kot.note ? el("p", { class: "center strong" }, kot.note) : null,
    el("hr"),
    kot.lines.length
      ? el(
      "table",
      { class: "items kot-lines" },
      kot.lines.map((line) =>
        el(
          "tr",
          { class: line.quantity_delta < 0 ? "cancelled" : null },
          el("td", { class: "num qty" }, String(line.quantity_delta)),
          el("td", {}, line.quantity_delta < 0 ? `${line.item_name} (CANCEL)` : line.item_name),
        ),
      ),
    )
      : null,
  );
}

export function printKot(doc, { reprint = false } = {}) {
  const copies = reprint ? 1 : doc.settings.kot_copies;
  return sendToPrinter(
    doc.settings,
    Array.from({ length: copies }, () => kotCopy(doc, reprint)),
    "kot",
  );
}

/** Prints a short sample so the chosen printer can be checked from Settings. */
export function printTestTicket(settings, kind) {
  const title = kind === "kot" ? "KOT printer test" : "Bill printer test";
  const ticket = el(
    "article",
    { class: "print-doc" },
    el("h2", { class: "center" }, title),
    el("p", { class: "center" }, "Restaurent POS"),
    el("p", { class: "center small" }, "If you can read this, the printer is ready."),
  );
  return sendToPrinter(settings, [ticket], kind);
}

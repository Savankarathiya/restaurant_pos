import { access } from "../access.js";
import { api } from "../api.js";
import { formatPaise } from "../money.js";
import { printSavedBill } from "../print.js";
import { attempt, el, formatTime, sessionLabel, toast } from "../ui.js";
import { totalsTable } from "./session.js";

const MODE_LABELS = {
  tax_exclusive: "GST exclusive",
  tax_inclusive: "GST inclusive",
  no_gst: "No GST",
  aggregator_eco: "Aggregator",
};
const REGISTRATION_LABELS = {
  regular: "Regular",
  composition: "Composition",
  unregistered: "Not registered",
};

export async function renderBills(app) {
  const bills = await attempt(() => api.listBills(200));
  if (!bills) return;

  app.panel.replaceChildren(
    el("div", { class: "view-header" }, el("h2", {}, "Bills")),
    bills.length === 0
      ? el("p", { class: "muted" }, "No bills yet.")
      : el(
          "table",
          { class: "list" },
          el(
            "thead",
            {},
            el(
              "tr",
              {},
              el("th", {}, "Bill no."),
              el("th", {}, "Time"),
              el("th", {}, "Order"),
              el("th", {}, "Mode"),
              el("th", {}, "Payment"),
              el("th", { class: "num" }, "Total"),
            ),
          ),
          el(
            "tbody",
            {},
            bills.map(({ bill, kind, table_name }) =>
              el(
                "tr",
                { class: "clickable", onclick: () => app.openBill(bill.id) },
                el("td", {}, bill.bill_number),
                el("td", {}, formatTime(bill.finalized_at)),
                el("td", {}, sessionLabel(kind, table_name, bill.session_id)),
                el("td", {}, MODE_LABELS[bill.totals.tax_mode]),
                el("td", {}, bill.payment_label),
                el("td", { class: "num" }, formatPaise(bill.totals.grand_total)),
              ),
            ),
          ),
        ),
  );
}

export async function renderBillDetail(app, billId) {
  const detail = await attempt(() => api.getBillDetail(billId));
  if (!detail) return;
  const { bill, kind, table_name, lines, print_count } = detail;
  const printable = access.has("printing");
  const customer = bill.customer;

  const fact = (label, value) =>
    value === null || value === undefined ? [] : [el("dt", {}, label), el("dd", {}, value)];

  app.panel.replaceChildren(
    el(
      "div",
      { class: "view-header" },
      el("button", { class: "ghost", onclick: () => app.show(app.current) }, "← Back"),
      el("h2", {}, `Bill ${bill.bill_number}`),
      el("span", { class: "muted" }, formatTime(bill.finalized_at)),
      printable
        ? el(
            "button",
            {
              class: "primary",
              onclick: async () => {
                const doc = await attempt(() => printSavedBill(bill.id));
                if (!doc) return;
                if (doc.duplicate) toast(`Printed as duplicate (print ${doc.print_number})`);
                renderBillDetail(app, billId);
              },
            },
            print_count === 0 ? "Print" : "Reprint",
          )
        : null,
    ),
    el(
      "div",
      { class: "bill-detail" },
      el(
        "dl",
        { class: "facts" },
        el("dt", {}, "Order"),
        el("dd", {}, sessionLabel(kind, table_name, bill.session_id)),
        el("dt", {}, "Registration"),
        el("dd", {}, REGISTRATION_LABELS[bill.gst_registration_type]),
        el("dt", {}, "Mode"),
        el("dd", {}, MODE_LABELS[bill.totals.tax_mode]),
        el("dt", {}, "Payment"),
        el(
          "dd",
          {},
          bill.payments?.length > 1
            ? bill.payments
                .map((p) => `${p.label} ${formatPaise(p.amount_paise)}`)
                .join(", ")
            : bill.payment_label,
        ),
        fact("Cashier", detail.staff_name),
        fact("Customer", customer?.name),
        fact("Customer phone", customer?.phone),
        fact("Customer GSTIN", customer?.gstin),
        fact("Customer address", customer?.address),
        printable ? fact("Printed", print_count === 0 ? "Not yet" : `${print_count} time${print_count > 1 ? "s" : ""}`) : [],
        ...(bill.payments ?? []).flatMap((p) => [
          p.cash_tendered_paise !== null ? el("dt", {}, `${p.label} received`) : null,
          p.cash_tendered_paise !== null ? el("dd", {}, formatPaise(p.cash_tendered_paise)) : null,
          p.change_paise !== null ? el("dt", {}, "Change") : null,
          p.change_paise !== null ? el("dd", {}, formatPaise(p.change_paise)) : null,
        ]),
      ),
      lines.length
        ? el(
            "table",
            { class: "lines" },
            el(
              "thead",
              {},
              el(
                "tr",
                {},
                el("th", {}, "Item"),
                el("th", { class: "num" }, "Qty"),
                el("th", { class: "num" }, "Price"),
                el("th", { class: "num" }, "Total"),
              ),
            ),
            el(
              "tbody",
              {},
              lines.map((line) =>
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
          )
        : null,
      totalsTable(bill.totals),
    ),
  );
}

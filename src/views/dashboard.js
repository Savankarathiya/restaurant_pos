import { save } from "@tauri-apps/plugin-dialog";
import { api } from "../api.js";
import { formatPaise } from "../money.js";
import { attempt, el, toast } from "../ui.js";

const KIND_LABELS = {
  dine_in: "Dine-in",
  takeaway: "Takeaway",
};

const PRESETS = [
  { id: "today", label: "Today", key: "today" },
  { id: "month", label: "This month", key: "this_month" },
  { id: "year", label: "This financial year", key: "this_financial_year" },
  { id: "custom", label: "Custom", key: null },
];

function displayDate(iso) {
  if (!iso || iso.length < 10) return iso ?? "";
  return `${iso.slice(8, 10)}-${iso.slice(5, 7)}-${iso.slice(0, 4)}`;
}

function moneyCell(paise) {
  return el("td", { class: "num" }, formatPaise(paise));
}

function summaryCard(label, value) {
  return el(
    "div",
    { class: "summary-card" },
    el("div", { class: "muted" }, label),
    el("div", { class: "value" }, value),
  );
}

function table(headers, rows) {
  return el(
    "table",
    { class: "list" },
    el(
      "thead",
      {},
      el(
        "tr",
        {},
        headers.map((header) =>
          el("th", { class: header.num ? "num" : null }, header.label ?? header),
        ),
      ),
    ),
    el("tbody", {}, rows),
  );
}

export async function renderDashboard(app) {
  const periods = await attempt(() => api.dashboardPeriods());
  if (!periods) return;

  if (!app.dashboard) {
    app.dashboard = { preset: "today", from: periods.today.from, to: periods.today.to };
  }

  const state = app.dashboard;
  if (state.preset !== "custom") {
    const range = periods[PRESETS.find((p) => p.id === state.preset).key];
    state.from = range.from;
    state.to = range.to;
  }

  const fromInput = el("input", { type: "date", value: state.from });
  const toInput = el("input", { type: "date", value: state.to });

  const reload = () => renderDashboard(app);

  const presetButtons = PRESETS.map((preset) =>
    el(
      "button",
      {
        class: state.preset === preset.id ? "primary" : null,
        onclick: () => {
          state.preset = preset.id;
          if (preset.key) {
            state.from = periods[preset.key].from;
            state.to = periods[preset.key].to;
          }
          reload();
        },
      },
      preset.label,
    ),
  );

  const customRow =
    state.preset === "custom"
      ? el(
          "div",
          { class: "inline-form" },
          el("label", {}, "From"),
          fromInput,
          el("label", {}, "To"),
          toInput,
          el(
            "button",
            {
              class: "primary",
              onclick: () => {
                state.from = fromInput.value;
                state.to = toInput.value;
                reload();
              },
            },
            "Show",
          ),
        )
      : null;

  const report = await attempt(() => api.dashboardReport(state.from, state.to));
  if (!report) {
    app.panel.replaceChildren(
      ...[
        el("div", { class: "view-header" }, el("h2", {}, "Dashboard")),
        el("div", { class: "period-bar" }, presetButtons),
        customRow,
      ].filter(Boolean),
    );
    return;
  }

  const exportRegister = async (format, extension, filterName) => {
    const path = await save({
      title: format === "excel" ? "Save Excel register" : "Save PDF register",
      defaultPath: `sales-gst-register-${report.from}-to-${report.to}.${extension}`,
      filters: [{ name: filterName, extensions: [extension] }],
    });
    if (!path) return;
    const saved = await attempt(() =>
      api.exportDashboardRegister(report.from, report.to, path, format),
    );
    if (saved !== undefined) toast("Register saved");
  };

  const sales = report.sales;
  const cards = [
    summaryCard("Bills", String(sales.bill_count)),
    summaryCard("Items value", formatPaise(sales.items_subtotal_paise)),
    summaryCard("Discounts", formatPaise(sales.discount_paise)),
    summaryCard("Taxable value", formatPaise(sales.taxable_paise)),
  ];
  if (report.show_gst) {
    if (report.show_cgst_sgst) {
      cards.push(summaryCard("CGST", formatPaise(sales.cgst_paise)));
      cards.push(summaryCard("SGST", formatPaise(sales.sgst_paise)));
    }
    cards.push(summaryCard("GST", formatPaise(sales.gst_paise)));
  }
  cards.push(summaryCard("Round-off", formatPaise(sales.round_off_paise)));
  cards.push(summaryCard("Grand total", formatPaise(sales.grand_total_paise)));

  const dayHeaders = report.show_gst
    ? [
        { label: "Date" },
        { label: "Bills", num: true },
        { label: "Taxable", num: true },
        { label: "GST", num: true },
        { label: "Grand total", num: true },
      ]
    : [
        { label: "Date" },
        { label: "Bills", num: true },
        { label: "Taxable", num: true },
        { label: "Grand total", num: true },
      ];

  app.panel.replaceChildren(
    ...[
    el(
      "div",
      { class: "view-header" },
      el("h2", {}, "Dashboard"),
      el(
        "div",
        { class: "header-actions" },
        el(
          "button",
          { onclick: () => exportRegister("excel", "xlsx", "Excel workbook") },
          "Export Excel",
        ),
        el(
          "button",
          { class: "primary", onclick: () => exportRegister("pdf", "pdf", "PDF") },
          "Export PDF",
        ),
      ),
    ),
    el("div", { class: "period-bar" }, presetButtons),
    customRow,
    el(
      "p",
      { class: "muted" },
      `${report.restaurant_name}${report.gstin ? ` · GSTIN ${report.gstin}` : ""} · ${displayDate(report.from)} to ${displayDate(report.to)}`,
    ),
    el("p", { class: "muted" }, "Finalized bills only. Aggregator sales are listed separately and are not included in the sales total."),
    el("div", { class: "summary-grid" }, cards),
    el("h3", {}, "Payment methods"),
    report.payments.length === 0
      ? el("p", { class: "muted" }, "No payments in this period.")
      : table(
          [
            { label: "Method" },
            { label: "Bills", num: true },
            { label: "Amount", num: true },
          ],
          report.payments.map((payment) =>
            el(
              "tr",
              {},
              el("td", {}, payment.label),
              el("td", { class: "num" }, String(payment.bill_count)),
              moneyCell(payment.amount_paise),
            ),
          ),
        ),
    el("p", { class: "muted" }, "A bill paid with more than one method is counted under each method."),
    el("h3", {}, "Order types"),
    table(
      [
        { label: "Type" },
        { label: "Bills", num: true },
        { label: "Grand total", num: true },
      ],
      report.order_types.map((row) =>
        el(
          "tr",
          {},
          el("td", {}, KIND_LABELS[row.kind] ?? row.kind),
          el("td", { class: "num" }, String(row.bill_count)),
          moneyCell(row.grand_total_paise),
        ),
      ),
    ),
    el("h3", {}, "Day by day"),
    report.days.length === 0
      ? el("p", { class: "muted" }, "No bills in this period.")
      : table(
          dayHeaders,
          report.days.map((day) =>
            el(
              "tr",
              {},
              el("td", {}, displayDate(day.date)),
              el("td", { class: "num" }, String(day.bill_count)),
              moneyCell(day.taxable_paise),
              report.show_gst ? moneyCell(day.gst_paise) : null,
              moneyCell(day.grand_total_paise),
            ),
          ),
        ),
    el("h3", {}, "Aggregator sales"),
    el(
      "p",
      {},
      `${report.aggregator.bill_count} bill${report.aggregator.bill_count === 1 ? "" : "s"}, ${formatPaise(report.aggregator.grand_total_paise)}. Not included in the sales total, and not part of restaurant GST.`,
    ),
    el("h3", {}, "Cancelled orders"),
    el("p", {}, String(report.cancelled_orders)),
    el(
      "p",
      { class: "muted" },
      "Excel and PDF export a sales and GST register the CA can use. It is not a filed GSTR return.",
    ),
    ].filter(Boolean),
  );
}

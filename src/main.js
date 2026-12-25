import { api } from "./api.js";
import { formatPercent } from "./money.js";
import { el, formatTime } from "./ui.js";
import { renderWelcome } from "./views/backup.js";
import { renderBillDetail, renderBills } from "./views/bills.js";
import { renderDashboard } from "./views/dashboard.js";
import { renderFloor } from "./views/floor.js";
import { renderMenu } from "./views/menu.js";
import { renderOrders } from "./views/orders.js";
import { renderSession } from "./views/session.js";
import { renderSettings } from "./views/settings.js";

function renderStub(app, label) {
  app.panel.replaceChildren(
    el("div", { class: "view-header" }, el("h2", {}, label)),
    el("p", { class: "muted" }, "Not built yet."),
  );
}

const HEADER_REFRESH_MS = 60_000;

const TABS = [
  { id: "floor", label: "Floor", render: renderFloor },
  { id: "orders", label: "Orders", render: renderOrders },
  { id: "menu", label: "Menu", render: renderMenu },
  { id: "bills", label: "Bills", render: renderBills },
  { id: "dashboard", label: "Dashboard", render: renderDashboard },
  { id: "aggregators", label: "Aggregators", render: (app) => renderStub(app, "Aggregators") },
  { id: "settings", label: "Settings", render: renderSettings },
];

const app = {
  panel: document.getElementById("panel"),
  current: "floor",
  settings: null,

  visibleTabs() {
    const ops = app.settings?.operations;
    return TABS.filter((tab) => !(tab.id === "floor" && ops && !ops.dine_in_enabled));
  },

  show(tabId) {
    const tabs = app.visibleTabs();
    const tab = tabs.find((t) => t.id === tabId) ?? tabs[0];
    app.current = tab.id;
    drawTabs();
    tab.render(app);
  },

  openSession(sessionId) {
    renderSession(app, sessionId);
  },

  openBill(billId) {
    renderBillDetail(app, billId);
  },

  async refreshHeader() {
    const badge = document.getElementById("status-badge");
    let status;
    try {
      status = await api.dbStatus();
    } catch (err) {
      badge.replaceChildren(el("span", { class: "bad" }, `Database unavailable: ${err}`));
      return;
    }
    if (status.error) {
      badge.replaceChildren(el("span", { class: "bad" }, `Database error: ${status.error}`));
      return;
    }
    try {
      app.settings = await api.getSettings();
    } catch {
      app.settings = null;
    }
    let gst;
    if (status.gst_registration_type === "composition") gst = el("span", {}, "Composition (no GST)");
    else if (status.gst_registration_type === "unregistered") gst = el("span", {}, "No GST");
    else if (status.gst_price_mode)
      gst = el(
        "span",
        {},
        `GST ${status.gst_price_mode === "tax_inclusive" ? "inclusive" : "exclusive"} ${formatPercent(status.gst_rate_bps)}`,
      );
    else
      gst = el(
        "button",
        { class: "badge-warn", onclick: () => app.show("settings") },
        "GST mode not chosen",
      );
    badge.replaceChildren(
      el("span", { class: "good" }, "● DB"),
      el("span", {}, `schema v${status.schema_version}`),
      el("span", {}, `SQLite ${status.sqlite_version}`),
      gst,
      await backupBadge(),
    );
    drawTabs();
  },
};

async function backupBadge() {
  let status;
  try {
    status = await api.backupStatus();
  } catch (err) {
    return el("span", { class: "bad", title: String(err) }, "Backup unavailable");
  }
  if (!status.warning) {
    return el("span", { title: `Last backup ${formatTime(status.last_orders_ok)}` }, "Backup ✓");
  }
  const openBackup = () => {
    app.scrollToBackup = true;
    app.show("settings");
  };
  return el("button", { class: "badge-warn", onclick: openBackup }, status.warning);
}

function drawTabs() {
  document.getElementById("tabs").replaceChildren(
    ...app.visibleTabs().map((tab) =>
      el(
        "button",
        {
          type: "button",
          role: "tab",
          "aria-selected": String(tab.id === app.current),
          onclick: () => app.show(tab.id),
        },
        tab.label,
      ),
    ),
  );
}

async function start() {
  await app.refreshHeader();
  const fresh = await api.isFreshInstall().catch(() => false);
  if (fresh) {
    drawTabs();
    renderWelcome(app);
  } else {
    app.show("floor");
  }
  setInterval(() => app.refreshHeader(), HEADER_REFRESH_MS);
}

start();

import { listen } from "@tauri-apps/api/event";
import { access, ROLE_LABELS } from "./access.js";
import { api } from "./api.js";
import { formatPercent } from "./money.js";
import { el, fill, formatTime, toast } from "./ui.js";
import { renderWelcome } from "./views/backup.js";
import { renderBillDetail, renderBills } from "./views/bills.js";
import { renderDashboard } from "./views/dashboard.js";
import { renderAggregators } from "./views/aggregators.js";
import { renderFloor } from "./views/floor.js";
import { renderMenu } from "./views/menu.js";
import { renderOrders } from "./views/orders.js";
import { renderSession } from "./views/session.js";
import { renderSettings } from "./views/settings.js";
import { renderOwnPin, renderSignIn } from "./views/staff.js";
import { renderActivation, subscriptionBanner } from "./views/subscription.js";

const HEADER_REFRESH_MS = 60_000;

const TABS = [
  { id: "floor", label: "Floor", render: renderFloor, module: "floor" },
  { id: "orders", label: "Orders", render: renderOrders },
  { id: "menu", label: "Menu", render: renderMenu, role: "manager" },
  { id: "bills", label: "Bills", render: renderBills },
  { id: "dashboard", label: "Dashboard", render: renderDashboard, module: "dashboard", role: "manager" },
  { id: "aggregators", label: "Aggregators", render: renderAggregators, module: "aggregators" },
  { id: "settings", label: "Settings", render: renderSettings, role: "manager" },
];

const app = {
  panel: document.getElementById("panel"),
  current: "floor",
  settings: null,

  visibleTabs() {
    const ops = app.settings?.operations;
    if (!access.status?.role || access.phase === "locked") return [];
    return TABS.filter(
      (tab) =>
        !(tab.id === "floor" && ops && !ops.dine_in_enabled) &&
        !(access.phase === "grace" && tab.role) &&
        (!tab.module || access.has(tab.module)) &&
        (!tab.role || access.can(tab.role)),
    );
  },

  /** Reloads who is signed in and opens the app or the sign-in screen. */
  async enter(tabId = "floor") {
    await app.refreshHeader();
    if (access.phase === "locked") {
      renderActivation(app);
      return;
    }
    if (access.locked()) {
      renderSignIn(app);
      return;
    }
    app.show(tabId);
  },

  show(tabId) {
    const tabs = app.visibleTabs();
    if (!tabs.length) return;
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
      await access.load();
    } catch (err) {
      badge.replaceChildren(el("span", { class: "bad" }, `Cannot open the app: ${err}`));
      return;
    }
    fill(document.getElementById("subscription-banner"), access.locked() ? null : subscriptionBanner(app));
    if (access.locked() || access.phase === "locked") {
      app.settings = null;
      badge.replaceChildren();
      drawTabs();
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
    fill(
      badge,
      el("span", { class: "good" }, "● DB"),
      el("span", {}, `schema v${status.schema_version}`),
      el("span", {}, `SQLite ${status.sqlite_version}`),
      gst,
      access.phase === "grace" ? null : await backupBadge(),
      staffBadge(),
    );
    drawTabs();
  },
};

function staffBadge() {
  const staff = access.status?.staff;
  if (!staff) return null;
  return el(
    "span",
    { class: "staff-badge" },
    el(
      "button",
      { class: "link", type: "button", title: "Change my PIN", onclick: () => renderOwnPin(app) },
      `${staff.name} (${ROLE_LABELS[staff.role]})`,
    ),
    el(
      "button",
      {
        class: "small",
        type: "button",
        onclick: async () => {
          await api.staffSignOut();
          await app.enter();
        },
      },
      "Sign out",
    ),
  );
}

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
  if (access.phase === "locked") {
    renderActivation(app);
  } else if (access.locked()) {
    renderSignIn(app);
  } else if (access.phase !== "grace" && (await api.isFreshInstall().catch(() => false))) {
    drawTabs();
    renderWelcome(app);
  } else {
    app.show("floor");
  }
  setInterval(async () => {
    const wasLocked = access.locked();
    const phase = access.phase;
    await app.refreshHeader();
    if (access.phase !== phase) {
      if (access.phase === "locked") renderActivation(app);
      else if (access.locked()) renderSignIn(app);
      else app.show(app.current);
    } else if (!wasLocked && access.locked()) renderSignIn(app);
  }, HEADER_REFRESH_MS);
  listen("aggregator-orders", (event) => {
    if (!access.status?.role || !access.has("aggregators")) return;
    toast(`${event.payload} new aggregator order${event.payload === 1 ? "" : "s"}`);
    app.onAggregatorOrders?.();
  }).catch(() => {});
}

start();

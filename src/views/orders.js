import { api } from "../api.js";
import { formatPaise } from "../money.js";
import { attempt, el, formatTime, sessionLabel } from "../ui.js";

/** The "New takeaway" button, or null when takeaway is turned off in Settings. */
export function newTakeawayButton(app) {
  if (app.settings && !app.settings.operations.takeaway_enabled) return null;
  return el(
    "button",
    {
      class: "primary",
      onclick: async () => {
        const sessionId = await attempt(() => api.openTakeaway());
        if (sessionId) app.openSession(sessionId);
      },
    },
    "New takeaway",
  );
}

export async function renderOrders(app) {
  const sessions = await attempt(() => api.listOpenSessions());
  if (!sessions) return;

  app.panel.replaceChildren(
    el("div", { class: "view-header" }, el("h2", {}, "Open orders"), newTakeawayButton(app)),
    sessions.length === 0
      ? el("p", { class: "muted" }, "No open orders.")
      : el(
          "table",
          { class: "list" },
          el(
            "thead",
            {},
            el(
              "tr",
              {},
              el("th", {}, "Order"),
              el("th", {}, "Opened"),
              el("th", { class: "num" }, "Items"),
              el("th", { class: "num" }, "Subtotal"),
            ),
          ),
          el(
            "tbody",
            {},
            sessions.map((s) =>
              el(
                "tr",
                { class: "clickable", onclick: () => app.openSession(s.id) },
                el(
                  "td",
                  {},
                  s.split_from_session_id
                    ? `${sessionLabel(s.kind, s.table_name, s.id)} · split bill`
                    : sessionLabel(s.kind, s.table_name, s.id),
                  s.bill_printed ? el("span", { class: "badge-warn bill-printed" }, "Bill printed") : null,
                ),
                el("td", {}, formatTime(s.opened_at)),
                el("td", { class: "num" }, s.line_count),
                el("td", { class: "num" }, formatPaise(s.items_subtotal_paise)),
              ),
            ),
          ),
        ),
  );
}

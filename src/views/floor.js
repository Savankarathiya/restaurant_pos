import { access } from "../access.js";
import { api } from "../api.js";
import { formatPaise } from "../money.js";
import { attempt, el, fill, formatTime, toast } from "../ui.js";
import { newTakeawayButton } from "./orders.js";

const STATUS_LABELS = {
  free: "Free",
  occupied: "Occupied",
  reserved: "Reserved",
  inactive: "Inactive",
};

export async function renderFloor(app) {
  const tables = await attempt(() => api.listTables());
  if (!tables) return;
  let editingId = null;
  const manager = access.manages();

  const grid = el("div", { class: "table-grid" });

  async function openTable(table) {
    if (table.status === "inactive") return;
    if (table.open_session_id) return app.openSession(table.open_session_id);
    const sessionId = await attempt(() => api.openDineIn(table.id));
    if (sessionId) app.openSession(sessionId);
  }

  async function setStatus(table, status) {
    const done = await attempt(() => api.setTableStatus(table.id, status));
    if (done !== undefined) renderFloor(app);
  }

  function editForm(table) {
    const name = el("input", { type: "text", value: table.name, "aria-label": "Table name" });
    const seats = el("input", {
      type: "number",
      min: "1",
      value: String(table.seats),
      "aria-label": "Seats",
    });
    return el(
      "form",
      {
        class: "table-edit",
        onsubmit: async (e) => {
          e.preventDefault();
          const done = await attempt(() =>
            api.updateTable(table.id, name.value, Number(seats.value)),
          );
          if (done !== undefined) renderFloor(app);
        },
        onclick: (e) => e.stopPropagation(),
      },
      name,
      seats,
      el("button", { class: "small primary", type: "submit" }, "Save"),
      el(
        "button",
        {
          class: "small ghost",
          type: "button",
          onclick: () => {
            editingId = null;
            draw();
          },
        },
        "Cancel",
      ),
    );
  }

  function card(table) {
    const actions = [];
    if (!table.open_session_id) {
      if (table.status === "free") {
        actions.push(["Reserve", () => setStatus(table, "reserved")]);
        if (manager) actions.push(["Deactivate", () => setStatus(table, "inactive")]);
      } else if (table.status === "reserved") {
        actions.push(["Unreserve", () => setStatus(table, "free")]);
      } else if (table.status === "inactive" && manager) {
        actions.push(["Activate", () => setStatus(table, "free")]);
      }
    }
    if (manager) actions.push([
      "Edit",
      () => {
        editingId = table.id;
        draw();
      },
    ]);

    return el(
      "div",
      {
        class: `table-card status-${table.status}`,
        role: "button",
        tabindex: "0",
        onclick: () => openTable(table),
        onkeydown: (e) => e.key === "Enter" && openTable(table),
      },
      el(
        "div",
        { class: "table-card-head" },
        el("strong", {}, table.name),
        el("span", { class: "seats" }, `${table.seats} seats`),
      ),
      el("span", { class: "status-pill" }, STATUS_LABELS[table.status]),
      table.bill_printed ? el("span", { class: "badge-warn bill-printed" }, "Bill printed") : null,
      table.open_session_id
        ? el(
            "div",
            { class: "table-card-body" },
            el("span", {}, `${table.line_count} item${table.line_count === 1 ? "" : "s"}`),
            el("strong", {}, formatPaise(table.items_subtotal_paise)),
            el("span", { class: "muted" }, `since ${formatTime(table.opened_at).slice(-5)}`),
          )
        : null,
      editingId === table.id
        ? editForm(table)
        : el(
            "div",
            { class: "table-actions" },
            actions.map(([label, handler]) =>
              el(
                "button",
                {
                  class: "small ghost",
                  onclick: (e) => {
                    e.stopPropagation();
                    handler();
                  },
                },
                label,
              ),
            ),
          ),
    );
  }

  function draw() {
    grid.replaceChildren(
      ...(tables.length
        ? tables.map(card)
        : [
            el(
              "p",
              { class: "muted" },
              manager
                ? "No tables yet. Add your first table above."
                : access.phase === "grace"
                  ? "No tables yet. Renew the subscription to add tables."
                  : "No tables yet. Ask a manager to add tables.",
            ),
          ]),
    );
  }

  const nameInput = el("input", { type: "text", placeholder: "Table name, e.g. T1" });
  const seatsInput = el("input", { type: "number", min: "1", value: "4", "aria-label": "Seats" });

  fill(
    app.panel,
    el("div", { class: "view-header" }, el("h2", {}, "Floor"), newTakeawayButton(app)),
    manager && el(
      "form",
      {
        class: "inline-form",
        onsubmit: async (e) => {
          e.preventDefault();
          const id = await attempt(() => api.addTable(nameInput.value, Number(seatsInput.value)));
          if (id) {
            toast(`Table ${nameInput.value.trim()} added`);
            renderFloor(app);
          }
        },
      },
      nameInput,
      seatsInput,
      el("span", { class: "muted" }, "seats"),
      el("button", { type: "submit" }, "Add table"),
    ),
    grid,
  );
  draw();
}

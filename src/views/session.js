import { access } from "../access.js";
import { api } from "../api.js";
import { formatPaise, formatPercent, paiseToInput, parsePercent, parseRupees } from "../money.js";
import { printKot, printPrebill, printSavedBill } from "../print.js";
import { attempt, el, fill, formatTime, sessionLabel, toast } from "../ui.js";

export async function renderSession(app, sessionId) {
  const state = {
    session: null,
    menu: [],
    methods: [],
    kots: [],
    pendingKot: [],
    search: "",
    discountKind: "none",
    discountText: "",
    adjustmentsText: "",
    payment: null,
    tenderedText: "",
    split: false,
    extraPayments: [],
    customerOpen: false,
    customer: { name: "", phone: "", gstin: "", address: "" },
    cancelling: false,
    cancelReason: "",
    busy: false,
    pickMode: null,
    picks: {},
  };
  const ops = app.settings?.operations ?? {
    kot_enabled: true,
    cancel_reason_required: true,
    split_payment_enabled: true,
  };

  await attempt(async () => {
    [state.session, state.menu, state.methods] = await Promise.all([
      api.getSession(sessionId),
      api.listMenuItems(true),
      api.listPaymentMethods(true),
    ]);
  });
  if (!state.session) return app.show(app.current);
  state.payment = state.methods[0]?.code ?? null;

  if (state.session.kind === "aggregator") {
    toast("Open this aggregator order on the Aggregators tab.");
    return app.show("aggregators");
  }
  if (state.session.status !== "open") {
    if (state.session.bill_id) return app.openBill(state.session.bill_id);
    toast("This order is already closed.");
    return app.show(app.current);
  }

  // Reuse the figures that were printed for the customer.
  const printed = state.session.prebill;
  if (printed) {
    state.discountKind = printed.discount.kind;
    if (printed.discount.kind === "fixed") state.discountText = paiseToInput(printed.discount.value);
    if (printed.discount.kind === "percent_bps")
      state.discountText = formatPercent(printed.discount.value).replace("%", "");
    if (printed.adjustments_paise) state.adjustmentsText = paiseToInput(printed.adjustments_paise);
    for (const key of Object.keys(state.customer)) state.customer[key] = printed.customer?.[key] ?? "";
  }

  const splitBill = Boolean(state.session.split_from_session_id);
  const title = splitBill
    ? `${sessionLabel(state.session.kind, state.session.table_name, state.session.id)} · split bill`
    : sessionLabel(state.session.kind, state.session.table_name, state.session.id);
  const menuColumn = el("section", { class: "menu-picker" });
  const orderColumn = el("section", { class: "order" });

  app.panel.replaceChildren(
    el(
      "div",
      { class: "view-header" },
      el("button", { class: "ghost", onclick: () => app.show(app.current) }, "← Back"),
      el("h2", {}, title),
      el("span", { class: "muted" }, `Opened ${formatTime(state.session.opened_at)}`),
      state.session.kind === "dine_in" && !splitBill && access.has("floor") ? tableActions() : null,
    ),
    el("div", { class: "session-grid" }, menuColumn, orderColumn),
  );

  function tableActions() {
    const box = el("div", { class: "table-actions-inline" });
    const pick = (label, choices, onPick) => {
      if (!choices.length) return toast(`No table available to ${label.toLowerCase()}`, "error");
      const select = el(
        "select",
        {},
        el("option", { value: "" }, label),
        choices.map((t) => el("option", { value: String(t.id) }, t.name)),
      );
      select.addEventListener("change", () => {
        if (select.value) onPick(Number(select.value));
      });
      box.append(select);
      select.focus();
    };
    box.append(
      el(
        "button",
        {
          type: "button",
          onclick: async () => {
            const tables = await attempt(() => api.listTables());
            if (!tables) return;
            pick(
              "Move to…",
              tables.filter((t) => t.status === "free"),
              async (tableId) => {
                const note = await attempt(() => api.moveSession(sessionId, tableId));
                if (note === undefined) return;
                if (note) await attempt(() => printKot(note));
                toast("Order moved");
                renderSession(app, sessionId);
              },
            );
          },
        },
        "Move to table…",
      ),
      el(
        "button",
        {
          type: "button",
          onclick: async () => {
            const tables = await attempt(() => api.listTables());
            if (!tables) return;
            pick(
              "Merge with…",
              tables.filter((t) => t.open_session_id && t.id !== state.session.table_id),
              async (tableId) => {
                const target = tables.find((t) => t.id === tableId);
                const result = await attempt(() => api.mergeSessions(sessionId, target.open_session_id));
                if (!result) return;
                const [into, note] = result;
                if (note) await attempt(() => printKot(note));
                toast(`Merged into ${target.name}`);
                app.openSession(into);
              },
            );
          },
        },
        "Merge with…",
      ),
      el(
        "button",
        {
          type: "button",
          onclick: () => {
            state.pickMode = "move";
            state.picks = {};
            renderOrder();
          },
        },
        "Move items…",
      ),
    );
    return box;
  }

  async function reload() {
    const session = await attempt(() => api.getSession(sessionId));
    if (session) state.session = session;
    await renderOrder();
  }

  async function loadKots() {
    if (!ops.kot_enabled) return;
    const loaded = await attempt(() =>
      Promise.all([api.listKots(sessionId), api.pendingKot(sessionId)]),
    );
    if (loaded) [state.kots, state.pendingKot] = loaded;
  }

  async function addItem(itemId) {
    if (state.busy || splitBill) return;
    state.busy = true;
    await attempt(() => api.addItemToSession(sessionId, itemId, 1));
    state.busy = false;
    await reload();
  }

  function renderMenu() {
    if (splitBill) {
      menuColumn.replaceChildren(
        el(
          "p",
          { class: "muted" },
          "Items on a split bill cannot be changed here. Return them to the table to edit the order.",
        ),
      );
      return;
    }
    const search = el("input", {
      type: "search",
      placeholder: "Search menu…",
      value: state.search,
      oninput: (e) => {
        state.search = e.target.value;
        renderMenuList();
      },
    });
    const list = el("div", { class: "menu-groups" });

    function renderMenuList() {
      const q = state.search.trim().toLowerCase();
      const filtered = state.menu.filter((item) => !q || item.name.toLowerCase().includes(q));
      const byCategory = new Map();
      for (const item of filtered) {
        if (!byCategory.has(item.category_name)) byCategory.set(item.category_name, []);
        byCategory.get(item.category_name).push(item);
      }
      if (state.menu.length === 0) {
        list.replaceChildren(
          el("p", { class: "muted" }, "No active menu items. Add some in the Menu tab."),
        );
        return;
      }
      if (filtered.length === 0) {
        list.replaceChildren(el("p", { class: "muted" }, "No items match."));
        return;
      }
      list.replaceChildren(
        ...[...byCategory].map(([category, categoryItems]) =>
          el(
            "div",
            { class: "menu-group" },
            el("h3", {}, category),
            el(
              "div",
              { class: "menu-buttons" },
              categoryItems.map((item) =>
                el(
                  "button",
                  { class: "menu-button", onclick: () => addItem(item.id) },
                  el("span", {}, item.name),
                  el("span", { class: "price" }, formatPaise(item.price_paise)),
                ),
              ),
            ),
          ),
        ),
      );
    }

    renderMenuList();
    menuColumn.replaceChildren(search, list);
  }

  function discountValue() {
    if (state.discountKind === "none") return { discount: { kind: "none" }, error: null };
    if (state.discountKind === "fixed") {
      const paise = parseRupees(state.discountText);
      return paise === null
        ? { discount: null, error: "Enter the discount in rupees, e.g. 50 or 49.50" }
        : { discount: { kind: "fixed", value: paise }, error: null };
    }
    const bps = parsePercent(state.discountText);
    return bps === null
      ? { discount: null, error: "Enter the discount percent, e.g. 10 or 12.5" }
      : { discount: { kind: "percent_bps", value: bps }, error: null };
  }

  function adjustmentsValue() {
    if (state.adjustmentsText.trim() === "") return { paise: 0, error: null };
    const paise = parseRupees(state.adjustmentsText, { allowNegative: true });
    return paise === null
      ? { paise: null, error: "Adjustments must be an amount in rupees (negative allowed)" }
      : { paise, error: null };
  }

  async function renderOrder() {
    const session = state.session;
    const lines = session.lines;
    await loadKots();

    const linesTable =
      lines.length === 0
        ? el("p", { class: "muted" }, "No items yet. Pick from the menu.")
        : el(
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
                el("th", {}),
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
                  el(
                    "td",
                    { class: "num qty" },
                    splitBill
                      ? el("span", {}, line.quantity)
                      : [
                          el(
                            "button",
                            {
                              class: "small",
                              title: "One less",
                              onclick: async () => {
                                if (line.quantity <= 1) await attempt(() => api.removeLine(line.id));
                                else await attempt(() => api.setLineQuantity(line.id, line.quantity - 1));
                                await reload();
                              },
                            },
                            "−",
                          ),
                          el("span", {}, line.quantity),
                          el(
                            "button",
                            {
                              class: "small",
                              title: "One more",
                              onclick: async () => {
                                await attempt(() => api.setLineQuantity(line.id, line.quantity + 1));
                                await reload();
                              },
                            },
                            "+",
                          ),
                        ],
                  ),
                  el("td", { class: "num" }, formatPaise(line.unit_price_paise)),
                  el("td", { class: "num" }, formatPaise(line.line_total_paise)),
                  splitBill
                    ? null
                    : el(
                        "td",
                        {},
                        el(
                          "button",
                          {
                            class: "small danger-text",
                            title: "Remove",
                            onclick: async () => {
                              await attempt(() => api.removeLine(line.id));
                              await reload();
                            },
                          },
                          "✕",
                        ),
                      ),
                ),
              ),
            ),
          );

    fill(
      orderColumn,
      el("h3", {}, "Order"),
      linesTable,
      el(
        "div",
        { class: "subtotal" },
        el("span", {}, "Items subtotal"),
        el("strong", {}, formatPaise(session.items_subtotal_paise)),
      ),
      ops.kot_enabled && !splitBill ? kotBox() : null,
      !splitBill && lines.length > 0
        ? el(
            "button",
            {
              type: "button",
              onclick: () => {
                state.pickMode = "split";
                state.picks = {};
                renderOrder();
              },
            },
            "Split bill…",
          )
        : null,
      state.pickMode ? pickBox() : null,
      lines.length > 0 && !state.pickMode ? await billingBox() : null,
      splitBill
        ? el(
            "button",
            {
              class: "ghost",
              onclick: async () => {
                const done = await attempt(() => api.cancelSession(sessionId, null));
                if (done !== undefined) {
                  toast("Items returned to the table");
                  app.openSession(state.session.split_from_session_id);
                }
              },
            },
            "Return items to the table",
          )
        : cancelBox(),
    );
  }

  function chosenPicks() {
    return state.session.lines
      .map((line) => ({ line_id: line.id, quantity: Number(state.picks[line.id] || 0) }))
      .filter((pick) => pick.quantity > 0);
  }

  function pickBox() {
    const moving = state.pickMode === "move";
    return el(
      "div",
      { class: "cancel-box" },
      el("strong", {}, moving ? "Move items to another table" : "Bill some items separately"),
      el(
        "p",
        { class: "muted" },
        moving
          ? "Choose how many of each item to move. A free table gets a new order."
          : "Choose the items for this bill. At least one item stays on the table.",
      ),
      state.session.lines.map((line) =>
        el(
          "label",
          { class: "inline-form" },
          el("span", {}, `${line.item_name} (${line.quantity})`),
          el("input", {
            type: "number",
            min: "0",
            max: String(line.quantity),
            value: String(state.picks[line.id] || 0),
            oninput: (e) => {
              state.picks[line.id] = e.target.value;
            },
          }),
        ),
      ),
      el(
        "div",
        { class: "inline-form" },
        el(
          "button",
          {
            class: "primary",
            onclick: async () => {
              const picks = chosenPicks();
              if (picks.length === 0) {
                toast("Choose at least one item", "error");
                return;
              }
              if (moving) {
                const tables = await attempt(() => api.listTables());
                if (!tables) return;
                const choices = tables.filter(
                  (table) =>
                    table.id !== state.session.table_id &&
                    (table.status === "free" || table.status === "occupied"),
                );
                if (choices.length === 0) {
                  toast("No table available to move items to", "error");
                  return;
                }
                orderColumn.querySelector("select[data-move-items]")?.remove();
                const select = el(
                  "select",
                  { "data-move-items": "1" },
                  el("option", { value: "" }, "Move to…"),
                  choices.map((table) => el("option", { value: String(table.id) }, table.name)),
                );
                select.addEventListener("change", async () => {
                  if (!select.value) return;
                  const result = await attempt(() =>
                    api.moveOrderLines(sessionId, Number(select.value), picks),
                  );
                  if (!result) return;
                  const [dest, notes] = result;
                  for (const note of notes) await attempt(() => printKot(note));
                  toast("Items moved");
                  const source = await attempt(() => api.getSession(sessionId));
                  if (source?.status === "open") renderSession(app, sessionId);
                  else app.openSession(dest);
                });
                orderColumn.append(select);
                select.scrollIntoView({ block: "nearest" });
                select.focus();
              } else {
                const child = await attempt(() => api.splitBill(sessionId, picks));
                if (child) app.openSession(child);
              }
            },
          },
          moving ? "Choose table" : "Bill these items",
        ),
        el(
          "button",
          {
            class: "ghost",
            onclick: () => {
              state.pickMode = null;
              state.picks = {};
              renderOrder();
            },
          },
          "Cancel",
        ),
      ),
    );
  }

  function kotBox() {
    const pending = state.pendingKot;
    const summary = pending
      .map((l) => `${l.quantity_delta > 0 ? "+" : ""}${l.quantity_delta} ${l.item_name}`)
      .join(", ");
    return el(
      "div",
      { class: "kot-box" },
      el(
        "div",
        { class: "kot-actions" },
        el(
          "button",
          {
            disabled: pending.length === 0 || state.busy,
            onclick: async () => {
              state.busy = true;
              const doc = await attempt(() => api.createKot(sessionId));
              state.busy = false;
              if (doc) {
                toast(`KOT #${doc.kot.kot_number} sent`);
                await attempt(() => printKot(doc));
              }
              await renderOrder();
            },
          },
          pending.length ? `Send KOT (${pending.length} change${pending.length > 1 ? "s" : ""})` : "KOT up to date",
        ),
        pending.length ? el("small", { class: "muted" }, summary) : null,
      ),
      state.kots.length
        ? el(
            "div",
            { class: "kot-history" },
            el("small", { class: "muted" }, "Sent: "),
            state.kots.map((kot) =>
              el(
                "button",
                {
                  class: "small",
                  title: `Reprint KOT #${kot.kot_number} (${formatTime(kot.printed_at)})`,
                  onclick: async () => {
                    const doc = await attempt(() => api.reprintKot(kot.id));
                    if (doc) await attempt(() => printKot(doc, { reprint: true }));
                  },
                },
                `#${kot.kot_number}`,
              ),
            ),
          )
        : null,
    );
  }

  function customerBox() {
    if (!state.customerOpen) {
      const filled = Object.values(state.customer).some((v) => v.trim());
      return el(
        "button",
        {
          class: "link",
          onclick: () => {
            state.customerOpen = true;
            renderOrder();
          },
        },
        filled ? `Customer: ${state.customer.name || state.customer.phone || state.customer.gstin}` : "+ Add customer details (optional)",
      );
    }
    const input = (key, placeholder, attrs = {}) =>
      el("input", {
        type: "text",
        placeholder,
        value: state.customer[key],
        oninput: (e) => (state.customer[key] = e.target.value),
        ...attrs,
      });
    return el(
      "fieldset",
      { class: "customer-box" },
      el("legend", {}, "Customer (optional)"),
      input("name", "Name"),
      input("phone", "Phone", { inputmode: "tel" }),
      input("gstin", "GSTIN (for business customers)", { maxlength: 15 }),
      input("address", "Address"),
      el(
        "button",
        {
          class: "link",
          onclick: () => {
            state.customerOpen = false;
            renderOrder();
          },
        },
        "Done",
      ),
    );
  }

  function customerValue() {
    const c = state.customer;
    const value = (v) => (v.trim() ? v.trim() : null);
    const result = {
      name: value(c.name),
      phone: value(c.phone),
      gstin: value(c.gstin),
      address: value(c.address),
    };
    return Object.values(result).some((v) => v !== null) ? result : null;
  }

  async function billingBox() {
    const box = el("div", { class: "billing" });
    const { discount, error: discountError } = discountValue();
    const { paise: adjustments, error: adjustmentsError } = adjustmentsValue();
    const inputError = discountError || adjustmentsError;

    let totals = null;
    let previewError = null;
    if (!inputError) {
      try {
        totals = await api.previewBill(sessionId, discount, adjustments);
      } catch (err) {
        previewError = String(err);
      }
    }

    const discountInput = el("input", {
      type: "text",
      inputmode: "decimal",
      placeholder: state.discountKind === "percent_bps" ? "%" : "₹",
      value: state.discountText,
      disabled: state.discountKind === "none",
      onchange: (e) => {
        state.discountText = e.target.value;
        renderOrder();
      },
    });

    const splitOn = Boolean(ops.split_payment_enabled);
    const paymentRows = splitOn && state.split ? state.extraPayments : null;
    let payments = null;
    let paymentError = null;
    if (!state.methods.length) paymentError = "Turn on a payment method in Settings";
    else if (paymentRows) {
      payments = [];
      let sum = 0;
      for (const row of paymentRows) {
        const method = state.methods.find((m) => m.code === row.method);
        const amount = parseRupees(row.amountText);
        if (!method) paymentError = "Choose a payment method";
        else if (amount === null || amount <= 0) paymentError = `Enter the amount for ${method.label}`;
        else {
          sum += amount;
          const tendered = method.asks_cash_tendered ? parseRupees(row.tenderedText) : null;
          if (method.asks_cash_tendered && tendered === null) paymentError = `Enter the amount received for ${method.label}`;
          else if (method.asks_cash_tendered && tendered < amount)
            paymentError = `${method.label} received is short by ${formatPaise(amount - tendered)}`;
          else
            payments.push({
              method: method.code,
              amount_paise: amount,
              cash_tendered_paise: method.asks_cash_tendered ? tendered : null,
            });
        }
      }
      if (!paymentError && totals && sum !== totals.grand_total)
        paymentError = `Payments must add up to ${formatPaise(totals.grand_total)}`;
    } else {
      const method = state.methods.find((m) => m.code === state.payment) ?? null;
      const tendered = method?.asks_cash_tendered ? parseRupees(state.tenderedText) : null;
      const change = totals && tendered !== null ? tendered - totals.grand_total : null;
      if (!method) paymentError = "Turn on a payment method in Settings";
      else if (totals && method.asks_cash_tendered) {
        if (tendered === null) paymentError = "Enter the amount received";
        else if (change < 0) paymentError = `Amount received is short by ${formatPaise(-change)}`;
      }
      if (!paymentError && method && totals)
        payments = [{ method: method.code, amount_paise: totals.grand_total, cash_tendered_paise: tendered }];
    }

    state.readyPayments = paymentError ? null : payments;
    const canFinalize = totals && !inputError && !paymentError && !state.busy && payments;

    fill(
      box,
      el("h3", {}, "Bill"),
      el(
        "div",
        { class: "form-row" },
        el("label", {}, "Discount"),
        el(
          "select",
          {
            onchange: (e) => {
              state.discountKind = e.target.value;
              if (state.discountKind === "none") state.discountText = "";
              renderOrder();
            },
          },
          ["none", "fixed", "percent_bps"].map((kind) =>
            el(
              "option",
              { value: kind, selected: state.discountKind === kind },
              { none: "None", fixed: "Amount (₹)", percent_bps: "Percent (%)" }[kind],
            ),
          ),
        ),
        discountInput,
      ),
      el(
        "div",
        { class: "form-row" },
        el("label", {}, "Adjustments (₹)"),
        el("input", {
          type: "text",
          inputmode: "decimal",
          placeholder: "0",
          value: state.adjustmentsText,
          onchange: (e) => {
            state.adjustmentsText = e.target.value;
            renderOrder();
          },
        }),
      ),
      inputError ? el("p", { class: "error" }, inputError) : null,
      previewError ? previewErrorBlock(previewError) : null,
      totals ? totalsTable(totals) : null,
      totals ? customerBox() : null,
      totals && access.has("printing") ? prebillBox(discount, adjustments, totals) : null,
      totals && !paymentRows
        ? el(
            "div",
            { class: "form-row payment" },
            el("label", {}, "Payment"),
            state.methods.map((m) =>
              el(
                "label",
                { class: "radio" },
                el("input", {
                  type: "radio",
                  name: "payment",
                  value: m.code,
                  checked: state.payment === m.code,
                  onchange: () => {
                    state.payment = m.code;
                    renderOrder();
                  },
                }),
                m.label,
              ),
            ),
          )
        : null,
      totals && !paymentRows && state.methods.find((m) => m.code === state.payment)?.asks_cash_tendered
        ? el(
            "div",
            { class: "form-row" },
            el("label", {}, "Amount received (₹)"),
            el("input", {
              type: "text",
              inputmode: "decimal",
              value: state.tenderedText,
              onchange: (e) => {
                state.tenderedText = e.target.value;
                renderOrder();
              },
            }),
            (() => {
              const tendered = parseRupees(state.tenderedText);
              const change = tendered !== null ? tendered - totals.grand_total : null;
              return change !== null && change >= 0
                ? el("span", { class: "change" }, `Change ${formatPaise(change)}`)
                : null;
            })(),
          )
        : null,
      totals && paymentRows ? splitPaymentBox(totals) : null,
      totals && splitOn && !paymentRows
        ? el(
            "button",
            {
              class: "link",
              type: "button",
              onclick: () => {
                state.split = true;
                state.extraPayments = [
                  { method: state.payment, amountText: "", tenderedText: state.tenderedText },
                  { method: state.methods.find((m) => m.code !== state.payment)?.code ?? state.payment, amountText: "", tenderedText: "" },
                ];
                renderOrder();
              },
            },
            "Split payment",
          )
        : null,
      paymentError && (state.tenderedText || paymentRows || !state.methods.length)
        ? el("p", { class: "error" }, paymentError)
        : null,
      el(
        "div",
        { class: "finalize-actions" },
        access.has("printing")
          ? [
              el(
                "button",
                {
                  class: "primary wide",
                  disabled: !canFinalize,
                  onclick: () => finalize(discount, adjustments, true),
                },
                totals ? `Finalize & print · ${formatPaise(totals.grand_total)}` : "Finalize & print",
              ),
              el(
                "button",
                {
                  disabled: !canFinalize,
                  onclick: () => finalize(discount, adjustments, false),
                },
                "Finalize only",
              ),
            ]
          : el(
              "button",
              {
                class: "primary wide",
                disabled: !canFinalize,
                onclick: () => finalize(discount, adjustments, false),
              },
              totals ? `Finalize · ${formatPaise(totals.grand_total)}` : "Finalize",
            ),
      ),
    );
    return box;
  }

  function prebillBox(discount, adjustments, totals) {
    const prebill = state.session.prebill;
    const changed = prebill && prebill.grand_total_paise !== totals.grand_total;
    const label = prebill
      ? "Print bill again"
      : state.session.kind === "dine_in"
        ? "Print bill for table"
        : "Print bill";
    return el(
      "div",
      { class: "prebill" },
      el(
        "button",
        {
          type: "button",
          disabled: state.busy,
          onclick: async () => {
            if (state.busy) return;
            state.busy = true;
            const doc = await attempt(() => printPrebill(sessionId, discount, adjustments, customerValue()));
            state.busy = false;
            if (doc) toast("Bill printed. Finalize the order when the customer pays.");
            await reload();
          },
        },
        label,
      ),
      changed
        ? el(
            "small",
            { class: "warn" },
            `The printed bill was ${formatPaise(prebill.grand_total_paise)}. Print it again to show the new total.`,
          )
        : el(
            "small",
            { class: "muted" },
            prebill
              ? `Printed ${formatTime(prebill.printed_at)} · waiting for payment`
              : "Print now and take payment later.",
          ),
    );
  }

  function previewErrorBlock(message) {
    const block = el("div", { class: "error" }, message);
    if (/GST price mode|Settings/i.test(message) && access.manages()) {
      block.append(
        " ",
        el("button", { class: "link", onclick: () => app.show("settings") }, "Open Settings"),
      );
    }
    return block;
  }

  function splitPaymentBox(totals) {
    return el(
      "div",
      { class: "split-pay" },
      state.extraPayments.map((row, index) => {
        const method = state.methods.find((m) => m.code === row.method);
        return el(
          "div",
          { class: "split-row" },
          el(
            "select",
            {
              onchange: (e) => {
                row.method = e.target.value;
                renderOrder();
              },
            },
            state.methods.map((m) => el("option", { value: m.code, selected: m.code === row.method }, m.label)),
          ),
          el("input", {
            type: "text",
            inputmode: "decimal",
            placeholder: "Amount ₹",
            value: row.amountText,
            onchange: (e) => {
              row.amountText = e.target.value;
              renderOrder();
            },
          }),
          method?.asks_cash_tendered
            ? el("input", {
                type: "text",
                inputmode: "decimal",
                placeholder: "Received ₹",
                value: row.tenderedText,
                onchange: (e) => {
                  row.tenderedText = e.target.value;
                  renderOrder();
                },
              })
            : null,
          el(
            "button",
            {
              class: "small",
              type: "button",
              disabled: state.extraPayments.length < 3,
              onclick: () => {
                state.extraPayments.splice(index, 1);
                if (state.extraPayments.length < 2) state.split = false;
                renderOrder();
              },
            },
            "Remove",
          ),
        );
      }),
      el(
        "button",
        {
          class: "small",
          type: "button",
          disabled: state.extraPayments.length >= state.methods.length,
          onclick: () => {
            const used = new Set(state.extraPayments.map((r) => r.method));
            const next = state.methods.find((m) => !used.has(m.code));
            if (!next) return;
            state.extraPayments.push({ method: next.code, amountText: "", tenderedText: "" });
            renderOrder();
          },
        },
        "Add method",
      ),
      el(
        "button",
        {
          class: "link",
          type: "button",
          onclick: () => {
            state.split = false;
            renderOrder();
          },
        },
        "Use one method",
      ),
      el("small", { class: "muted" }, `Total ${formatPaise(totals.grand_total)}`),
    );
  }

  async function finalize(discount, adjustments, print) {
    state.busy = true;
    const bill = await attempt(() =>
      api.finalizeBill(sessionId, discount, adjustments, state.readyPayments, customerValue()),
    );
    state.busy = false;
    if (!bill) return reload();
    toast(`Bill ${bill.bill_number} saved`);
    if (print) {
      await attempt(() => printSavedBill(bill.id));
    }
    app.openBill(bill.id);
  }

  function cancelBox() {
    const hasLines = state.session.lines.length > 0 && ops.cancel_reason_required;
    if (!state.cancelling) {
      return el(
        "button",
        {
          class: "ghost danger-text",
          onclick: () => {
            state.cancelling = true;
            renderOrder();
          },
        },
        splitBill ? "Return items" : "Cancel order",
      );
    }
    const reasonInput = el("input", {
      type: "text",
      placeholder: hasLines ? "Reason (required)" : "Reason (optional)",
      value: state.cancelReason,
      oninput: (e) => (state.cancelReason = e.target.value),
    });
    return el(
      "div",
      { class: "cancel-box" },
      el("strong", {}, "Cancel this order?"),
      reasonInput,
      el(
        "button",
        {
          class: "danger",
          onclick: async () => {
            const reason = state.cancelReason.trim();
            if (hasLines && !reason) {
              toast("Enter a reason to cancel an order with items", "error");
              return;
            }
            const done = await attempt(() => api.cancelSession(sessionId, reason || null));
            if (done !== undefined) {
              toast("Order cancelled");
              app.show(app.current);
            }
          },
        },
        "Confirm cancel",
      ),
      el(
        "button",
        {
          class: "ghost",
          onclick: () => {
            state.cancelling = false;
            renderOrder();
          },
        },
        "Keep order",
      ),
    );
  }

  renderMenu();
  await renderOrder();
}

export function totalsTable(totals) {
  const rows = [["Items subtotal", formatPaise(totals.items_subtotal)]];
  if (totals.discount)
    rows.push([
      totals.discount_clamped ? "Discount (capped at subtotal)" : "Discount",
      `−${formatPaise(totals.discount)}`,
    ]);
  if (totals.adjustments) rows.push(["Adjustments", formatPaise(totals.adjustments)]);
  if (totals.tax_mode === "aggregator_eco") {
    rows.push(["GST", "Paid by aggregator"]);
  } else if (totals.tax_mode === "no_gst") {
    rows.push(["GST", "Not charged"]);
  } else {
    rows.push(["Taxable value", formatPaise(totals.taxable)]);
    const rate = formatPercent(totals.gst_rate_bps);
    if (totals.cgst !== null) {
      const half = formatPercent(totals.gst_rate_bps / 2);
      rows.push([`CGST ${half}`, formatPaise(totals.cgst)]);
      rows.push([`SGST ${half}`, formatPaise(totals.sgst)]);
    } else {
      rows.push([`GST ${rate}`, formatPaise(totals.gst)]);
    }
    if (totals.tax_mode === "tax_inclusive") rows.push(["", "GST included in prices"]);
  }
  if (totals.round_off) rows.push(["Round off", formatPaise(totals.round_off)]);
  return el(
    "table",
    { class: "totals" },
    el(
      "tbody",
      {},
      rows.map(([label, value]) =>
        el("tr", {}, el("td", {}, label), el("td", { class: "num" }, value)),
      ),
      el(
        "tr",
        { class: "grand" },
        el("td", {}, "Grand total"),
        el("td", { class: "num" }, formatPaise(totals.grand_total)),
      ),
    ),
  );
}

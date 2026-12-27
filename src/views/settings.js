import { access } from "../access.js";
import { api } from "../api.js";
import { checkbox, field, form, saveButton, section, textInput, toggle } from "../forms.js";
import { formatPercent, parsePercent } from "../money.js";
import { attempt, el, fill, toast } from "../ui.js";
import { printTestTicket } from "../print.js";
import { backupSection } from "./backup.js";
import { staffSection } from "./staff.js";
import { subscriptionSection } from "./subscription.js";

const PAPER_PRESETS = [
  { value: "58", label: "58 mm thermal" },
  { value: "80", label: "80 mm thermal" },
  { value: "210", label: "A4 (210 mm)" },
  { value: "custom", label: "Custom width" },
];

export async function renderSettings(app) {
  const owner = access.can("owner");
  const printing = access.has("printing");
  const loaded = await attempt(() =>
    Promise.all([
      api.getSettings(),
      api.getProfile(),
      api.listStates(),
      api.listPaymentMethods(false),
      api.dbStatus(),
      printing ? api.listPrinters() : [],
      printing ? api.getLogo() : "",
      printing ? api.listKitchenStations() : [],
      owner && access.has("staff") ? api.listStaff() : null,
    ]),
  );
  if (!loaded) return;
  const [settings, profile, states, methods, status, printers, logo, stations, staff] = loaded;

  const reload = async (message) => {
    toast(message);
    await app.refreshHeader();
    await renderSettings(app);
  };

  app.panel.replaceChildren(
    el("div", { class: "view-header" }, el("h2", {}, "Settings")),
    el(
      "p",
      { class: "muted" },
      "Changes apply to bills finalized from now on. Finalized bills keep the values they were issued with.",
    ),
    el(
      "div",
      { class: "settings-grid" },
      owner ? profileSection(profile, states, settings.gst.gst_registration_type, reload) : null,
      owner ? gstSection(settings.gst, reload) : null,
      owner ? numberingSection(settings.numbering, reload) : null,
      owner ? paymentsSection(methods, reload) : null,
      operationsSection(settings.operations, reload),
      printing ? printSection(settings.print, printers, reload) : null,
      printing ? logoSection(logo, reload) : null,
      printing ? stationsSection(stations, printers, settings.print, reload) : null,
      staff ? staffSection(app, staff, reload) : null,
      owner ? subscriptionSection(app) : null,
      backupSection(app),
      databaseStatus(status),
    ),
  );
}

// ------------------------------------------------------------ Business profile

function profileSection(profile, states, registration, reload) {
  const p = profile ?? {};
  const legal = textInput(p.legal_name, { placeholder: "As on GST registration" });
  const trade = textInput(p.trade_name, { placeholder: "Name printed on bills (optional)" });
  const address = el("textarea", { rows: 3 }, p.address ?? "");
  const state = el(
    "select",
    {},
    el("option", { value: "" }, "— Select state —"),
    states.map((s) =>
      el("option", { value: s.code, selected: s.code === p.state_code }, `${s.code} · ${s.name}`),
    ),
  );
  const phone = textInput(p.phone, { inputmode: "tel" });
  const gstin = textInput(p.gstin, { placeholder: "15 characters", maxlength: 15 });
  const fssai = textInput(p.fssai_number, { inputmode: "numeric", maxlength: 14 });
  const sac = textInput(p.sac_code ?? "996331", { inputmode: "numeric", maxlength: 8 });
  const header = textInput(p.header_text, { placeholder: "Printed above the name (optional)" });
  const footer = el("textarea", { rows: 2, placeholder: "e.g. Thank you, visit again" }, p.footer_text ?? "");

  const needsGstin = registration !== "unregistered";
  const missing = [];
  if (!p.legal_name) missing.push("legal name");
  if (needsGstin && !p.address) missing.push("address");
  if (needsGstin && !p.state_code) missing.push("state");
  if (needsGstin && !p.gstin) missing.push("GSTIN");

  return section(
    "Business profile",
    missing.length
      ? el("p", { class: "warn" }, `Needed before billing: ${missing.join(", ")}.`)
      : null,
    form(
      async () => {
        const saved = await attempt(() =>
          api.saveProfile({
            legal_name: legal.value,
            trade_name: trade.value,
            address: address.value,
            state_code: state.value || null,
            phone: phone.value,
            gstin: gstin.value || null,
            fssai_number: fssai.value,
            sac_code: sac.value,
            header_text: header.value,
            footer_text: footer.value,
          }),
        );
        if (saved) await reload("Business profile saved");
      },
      field("Legal name", legal),
      field("Trade name", trade),
      field("Address", address),
      field("State", state),
      field("Phone", phone),
      field("GSTIN", gstin, needsGstin ? null : "Not needed for unregistered shops"),
      field("FSSAI licence", fssai, "14 digits, optional"),
      field("SAC code", sac, "996331 = restaurant services"),
      field("Bill header", header),
      field("Bill footer", footer),
      el(
        "p",
        { class: "muted" },
        "Saving keeps the earlier version for bills already issued, so reprints show the details they were issued with.",
      ),
      saveButton("Save profile"),
    ),
  );
}

// ------------------------------------------------------------------ GST & tax

function gstSection(gst, reload) {
  const radio = (name, value, checked, label, hint) =>
    el(
      "label",
      { class: "choice" },
      el("input", { type: "radio", name, value, checked }),
      el("span", {}, el("strong", {}, label), hint ? el("small", { class: "muted" }, hint) : null),
    );
  const rate = textInput(String(gst.gst_rate_bps / 100), { inputmode: "decimal" });
  const split = checkbox(gst.gst_split_cgst_sgst);
  const roundOff = checkbox(gst.round_off_enabled);
  const regularOnly = el("div", {});

  const node = form(
    async () => {
      const registration = node.querySelector("input[name=gst-registration]:checked").value;
      const mode = node.querySelector("input[name=gst-mode]:checked")?.value ?? null;
      const regular = registration === "regular";
      if (regular && !mode) return toast("Choose whether menu prices include GST", "error");
      const bps = regular ? parsePercent(rate.value) : gst.gst_rate_bps;
      if (bps === null) return toast("Enter the GST rate as a percent, e.g. 5", "error");
      const done = await attempt(() =>
        api.saveGstSettings({
          gst_registration_type: registration,
          gst_price_mode: mode,
          gst_rate_bps: bps,
          gst_split_cgst_sgst: split.checked,
          round_off_enabled: roundOff.checked,
        }),
      );
      if (done !== undefined) await reload("GST settings saved");
    },
    el(
      "fieldset",
      {
        onchange: () => {
          const regular = node.querySelector("input[name=gst-registration]:checked").value === "regular";
          regularOnly.hidden = !regular;
        },
      },
      el("legend", {}, "GST registration"),
      radio("gst-registration", "regular", gst.gst_registration_type === "regular", "Regular", "Charges GST; issues tax invoices"),
      radio("gst-registration", "composition", gst.gst_registration_type === "composition", "Composition", "No GST on bills; issues bills of supply"),
      radio("gst-registration", "unregistered", gst.gst_registration_type === "unregistered", "Not registered", "No GST; plain bills"),
    ),
    regularOnly,
    toggle(roundOff, "Round the grand total to the nearest rupee"),
    saveButton("Save GST settings"),
  );

  fill(
    regularOnly,
    gst.gst_registration_type === "regular" && !gst.gst_price_mode
      ? el("p", { class: "warn" }, "Choose a price mode. Bills can't be finalized until you do.")
      : null,
    el(
      "fieldset",
      {},
      el("legend", {}, "Menu prices are"),
      radio("gst-mode", "tax_exclusive", gst.gst_price_mode === "tax_exclusive", "Tax exclusive", "GST is added on top of menu prices"),
      radio("gst-mode", "tax_inclusive", gst.gst_price_mode === "tax_inclusive", "Tax inclusive", "Menu prices already include GST"),
    ),
    field("GST rate (%)", rate),
    toggle(split, "Split GST into CGST and SGST (intra-state)"),
  );
  regularOnly.hidden = gst.gst_registration_type !== "regular";

  return section("GST & tax", node);
}

// ------------------------------------------------------------ Bill numbering

function numberingSection(numbering, reload) {
  const prefix = textInput(numbering.prefix, { maxlength: 8, placeholder: "e.g. INV/ (optional)" });
  const reset = el(
    "select",
    {},
    [
      ["financial_year", "Every financial year (1 April)"],
      ["calendar_year", "Every calendar year (1 January)"],
      ["never", "Never"],
    ].map(([value, label]) => el("option", { value, selected: numbering.reset === value }, label)),
  );
  const digits = el("input", { type: "number", min: 1, max: 10, value: numbering.digits });
  const example = el("strong", {});

  const current = () => ({
    prefix: prefix.value.trim(),
    reset: reset.value,
    digits: Number(digits.value),
  });
  const updateExample = async () => {
    try {
      const sample = await api.previewBillNumber(current());
      example.textContent = sample;
      example.className = sample.length > 16 ? "bad" : "";
      if (sample.length > 16) example.textContent += " (too long: max 16)";
    } catch (err) {
      example.textContent = String(err);
    }
  };
  for (const input of [prefix, reset, digits]) input.addEventListener("input", updateExample);
  updateExample();

  return section(
    "Bill numbering",
    form(
      async () => {
        const done = await attempt(() => api.saveBillNumbering(current()));
        if (done !== undefined) await reload("Bill numbering saved");
      },
      field("Prefix", prefix, "Letters, digits, / and -"),
      field("Restart numbering", reset),
      field("Serial digits", digits),
      el("p", {}, "First bill would be: ", example),
      saveButton("Save numbering"),
    ),
  );
}

// ------------------------------------------------------------ Payment methods

function paymentsSection(methods, reload) {
  const rows = methods.map((m) => {
    const label = textInput(m.label);
    const asks = checkbox(m.asks_cash_tendered);
    const enabled = checkbox(m.enabled);
    return el(
      "tr",
      {},
      el("td", {}, label),
      el("td", { class: "center" }, asks),
      el("td", { class: "center" }, enabled),
      el(
        "td",
        {},
        el(
          "button",
          {
            class: "small",
            type: "button",
            onclick: async () => {
              const done = await attempt(() =>
                api.updatePaymentMethod(m.code, label.value, asks.checked, enabled.checked),
              );
              if (done !== undefined) await reload(`${label.value.trim()} saved`);
            },
          },
          "Save",
        ),
      ),
    );
  });

  const newLabel = textInput("", { placeholder: "e.g. Wallet, Credit" });
  const newAsks = checkbox(false);

  return section(
    "Payment methods",
    el(
      "table",
      { class: "list compact" },
      el(
        "thead",
        {},
        el("tr", {}, el("th", {}, "Name"), el("th", {}, "Ask amount received"), el("th", {}, "On"), el("th", {})),
      ),
      el("tbody", {}, rows),
    ),
    form(
      async () => {
        const code = await attempt(() => api.addPaymentMethod(newLabel.value, newAsks.checked));
        if (code) await reload("Payment method added");
      },
      el("div", { class: "form-row inline" }, newLabel, toggle(newAsks, "Ask amount received"), saveButton("Add")),
    ),
    el("p", { class: "muted" }, "Methods used on bills can't be deleted; turn them off instead."),
  );
}

// -------------------------------------------------------------- Order options

function operationsSection(ops, reload) {
  const dineIn = checkbox(ops.dine_in_enabled);
  const takeaway = checkbox(ops.takeaway_enabled);
  const reason = checkbox(ops.cancel_reason_required);
  const kot = checkbox(ops.kot_enabled);
  const split = checkbox(ops.split_payment_enabled);
  return section(
    "Order options",
    form(
      async () => {
        if (!dineIn.checked && !takeaway.checked)
          return toast("Keep at least one of dine-in or takeaway on", "error");
        const done = await attempt(() =>
          api.saveOperationSettings({
            dine_in_enabled: dineIn.checked,
            takeaway_enabled: takeaway.checked,
            cancel_reason_required: reason.checked,
            kot_enabled: kot.checked,
            split_payment_enabled: split.checked,
          }),
        );
        if (done !== undefined) await reload("Order options saved");
      },
      access.has("floor") ? toggle(dineIn, "Dine-in (tables)") : null,
      access.has("floor") ? toggle(takeaway, "Takeaway") : null,
      toggle(reason, "Require a reason to cancel an order with items"),
      access.has("printing") ? toggle(kot, "Kitchen order tickets (KOT)") : null,
      toggle(split, "Allow paying one bill with more than one method"),
      saveButton("Save order options"),
    ),
  );
}

// ------------------------------------------------------------------- Printing

function printerSelect(printers, selected, emptyLabel) {
  const names = printers.map((printer) => printer.name);
  const options = [
    el("option", { value: "", selected: selected === "" }, emptyLabel),
    ...printers.map((printer) =>
      el(
        "option",
        { value: printer.name, selected: printer.name === selected },
        printer.is_default ? `${printer.name} (Windows default)` : printer.name,
      ),
    ),
  ];
  if (selected && !names.includes(selected)) {
    options.push(el("option", { value: selected, selected: true }, `${selected} (not found)`));
  }
  return el("select", {}, options);
}

function currentPrintSettings(print, fields) {
  return {
    paper_width_mm: Number(fields.width.value),
    font_size_pt: Number(fields.font.value),
    margin_mm: Number(fields.margin.value),
    show_customer: fields.showCustomer.checked,
    show_sac: fields.showSac.checked,
    show_footer: fields.showFooter.checked,
    mark_duplicate: fields.duplicate.checked,
    bill_copies: Number(fields.billCopies.value),
    kot_copies: Number(fields.kotCopies.value),
    silent_print: fields.silent.checked,
    bill_printer: fields.billPrinter.value,
    kot_printer: fields.kotPrinter.value,
    escpos: fields.escpos.checked,
    auto_cut: fields.autoCut.checked,
    show_logo: fields.showLogo.checked,
    upi_id: fields.upiId.value.trim(),
    upi_qr_mode: fields.upiMode.value,
    aggregator_print_on_accept: fields.aggregatorPrint.checked,
  };
}

function printSection(print, printers, reload) {
  const presetValue = PAPER_PRESETS.some((p) => p.value === String(print.paper_width_mm))
    ? String(print.paper_width_mm)
    : "custom";
  const width = el("input", { type: "number", min: 40, max: 300, value: print.paper_width_mm });
  const widthRow = field("Paper width (mm)", width);
  const preset = el(
    "select",
    {
      onchange: (e) => {
        widthRow.hidden = e.target.value !== "custom";
        if (e.target.value !== "custom") width.value = e.target.value;
      },
    },
    PAPER_PRESETS.map((p) => el("option", { value: p.value, selected: p.value === presetValue }, p.label)),
  );
  widthRow.hidden = presetValue !== "custom";

  const number = (value, min, max) => el("input", { type: "number", min, max, value });
  const font = number(print.font_size_pt, 6, 20);
  const margin = number(print.margin_mm, 0, 25);
  const billCopies = number(print.bill_copies, 1, 5);
  const kotCopies = number(print.kot_copies, 1, 5);
  const showCustomer = checkbox(print.show_customer);
  const showSac = checkbox(print.show_sac);
  const showFooter = checkbox(print.show_footer);
  const duplicate = checkbox(print.mark_duplicate);
  const silent = checkbox(print.silent_print);
  const billPrinter = printerSelect(printers, print.bill_printer, "Choose a printer");
  const kotPrinter = printerSelect(printers, print.kot_printer, "Same as bill printer");
  const escpos = checkbox(print.escpos);
  const autoCut = checkbox(print.auto_cut);
  const showLogo = checkbox(print.show_logo);
  const upiId = textInput(print.upi_id, { placeholder: "name@bank" });
  const upiMode = el(
    "select",
    {},
    [
      ["upi_only", "On bills paid by UPI"],
      ["always", "On every bill, for the full total"],
      ["off", "Never"],
    ].map(([value, label]) => el("option", { value, selected: print.upi_qr_mode === value }, label)),
  );
  const aggregatorPrint = checkbox(print.aggregator_print_on_accept);
  const cutRow = toggle(autoCut, "Cut the paper after each bill or KOT");
  const silentRow = toggle(silent, "Print without the Windows dialog");
  const syncMode = () => {
    cutRow.hidden = !escpos.checked;
    silentRow.hidden = escpos.checked;
  };
  escpos.addEventListener("change", syncMode);
  syncMode();
  const fields = {
    escpos,
    autoCut,
    showLogo,
    upiId,
    upiMode,
    aggregatorPrint,
    width,
    font,
    margin,
    billCopies,
    kotCopies,
    showCustomer,
    showSac,
    showFooter,
    duplicate,
    silent,
    billPrinter,
    kotPrinter,
  };

  const testPrint = async (kind) => {
    const settings = currentPrintSettings(print, fields);
    if (!settings.silent_print && !settings.escpos) {
      toast("Turn on silent or thermal printing first", "error");
      return;
    }
    const saved = await attempt(() => api.savePrintSettings(settings));
    if (saved === undefined) return;
    const printed = await attempt(async () => {
      await printTestTicket(settings, kind);
      return true;
    });
    if (printed) toast(kind === "kot" ? "Test KOT sent" : "Test bill sent");
  };

  return section(
    "Printing",
    el(
      "p",
      { class: "muted" },
      "Silent printing sends the bill or KOT straight to the printer chosen here, with no Windows print dialog. Leave silent printing off to keep choosing the printer in the dialog. Set the same paper size in the printer driver.",
    ),
    printers.length === 0
      ? el("p", { class: "muted" }, "No printers were found on this computer.")
      : null,
    form(
      async () => {
        const done = await attempt(() => api.savePrintSettings(currentPrintSettings(print, fields)));
        if (done !== undefined) await reload("Print settings saved");
      },
      field("Paper", preset),
      widthRow,
      field("Font size (pt)", font),
      field("Margin (mm)", margin),
      field("Bill copies", billCopies),
      field("KOT copies", kotCopies),
      toggle(showCustomer, "Print customer details when entered"),
      toggle(showSac, "Print SAC code"),
      toggle(showFooter, "Print footer text"),
      toggle(duplicate, "Mark reprints as DUPLICATE"),
      toggle(showLogo, "Print the logo"),
      access.has("aggregators") ? toggle(aggregatorPrint, "Print an order slip when an aggregator order is accepted") : null,
      field("UPI ID", upiId, "Leave empty to print no UPI QR code"),
      field("UPI QR code", upiMode),
      toggle(escpos, "Direct thermal printing (ESC/POS)"),
      cutRow,
      silentRow,
      field("Bill printer", billPrinter),
      field("KOT printer", kotPrinter, "Leave this as the bill printer when the kitchen uses the same printer."),
      el(
        "div",
        { class: "inline-form" },
        el("button", { type: "button", onclick: () => testPrint("bill") }, "Test bill printer"),
        el("button", { type: "button", onclick: () => testPrint("kot") }, "Test KOT printer"),
      ),
      saveButton("Save print settings"),
    ),
  );
}

async function toPng(file) {
  const bitmap = await createImageBitmap(file).catch(() => {
    throw new Error("That file could not be read as an image");
  });
  const scale = Math.min(1, 384 / bitmap.width, 256 / bitmap.height);
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(bitmap.width * scale));
  canvas.height = Math.max(1, Math.round(bitmap.height * scale));
  const ctx = canvas.getContext("2d");
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  return canvas.toDataURL("image/png");
}

function logoSection(logo, reload) {
  const picker = el("input", {
    type: "file",
    accept: "image/png,image/jpeg,image/webp,image/bmp",
    "aria-label": "Choose logo",
    onchange: async () => {
      const file = picker.files[0];
      if (!file) return;
      const done = await attempt(async () => api.saveLogo(await toPng(file)));
      if (done !== undefined) await reload("Logo saved");
    },
  });
  return section(
    "Bill logo",
    el("p", { class: "muted" }, "Printed at the top of bills. A simple black and white logo prints best."),
    logo ? el("img", { class: "logo-preview", src: `data:image/png;base64,${logo}`, alt: "Bill logo" }) : null,
    picker,
    logo
      ? el(
          "button",
          {
            type: "button",
            onclick: async () => {
              const done = await attempt(() => api.saveLogo(""));
              if (done !== undefined) await reload("Logo removed");
            },
          },
          "Remove logo",
        )
      : null,
  );
}

function stationsSection(stations, printers, print, reload) {
  const direct = print.silent_print || print.escpos;
  const rows = stations.map((station) => {
    const name = textInput(station.name, { "aria-label": "Station name" });
    const printer = printerSelect(printers, station.printer, "Default KOT printer");
    const active = checkbox(station.active);
    return el(
      "div",
      { class: "staff-row" },
      el("div", { class: "inline-form" }, name, printer, toggle(active, "On")),
      el(
        "div",
        { class: "inline-form" },
        el(
          "button",
          {
            class: "small",
            type: "button",
            onclick: async () => {
              const done = await attempt(() =>
                api.updateKitchenStation(station.id, name.value, printer.value, active.checked),
              );
              if (done !== undefined) await reload(`${name.value.trim()} saved`);
            },
          },
          "Save",
        ),
        direct
          ? el(
              "button",
              {
                class: "small",
                type: "button",
                onclick: async () => {
                  const target = printer.value || print.kot_printer || print.bill_printer;
                  const sent = await attempt(async () => {
                    await printTestTicket(print, "kot", target, `${station.name} printer test`);
                    return true;
                  });
                  if (sent) toast(`Test sent to ${station.name}`);
                },
              },
              "Test",
            )
          : null,
      ),
    );
  });
  const name = textInput("", { placeholder: "e.g. Bar" });
  const printer = printerSelect(printers, "", "Default KOT printer");
  return section(
    "Kitchen stations",
    el(
      "p",
      { class: "muted" },
      "Send some menu categories to their own KOT printer, such as a bar printer. Choose the station for each category on the Menu tab.",
    ),
    direct
      ? null
      : el("p", { class: "warn" }, "Turn on silent or thermal printing so each station prints on its own printer."),
    rows,
    form(
      async () => {
        const id = await attempt(() => api.addKitchenStation(name.value, printer.value));
        if (id) await reload("Kitchen station added");
      },
      field("New station", name),
      field("Printer", printer),
      saveButton("Add station"),
    ),
  );
}

// ------------------------------------------------------------ Database status

function databaseStatus(status) {
  const rows = status.error
    ? [
        ["State", status.error, "bad"],
        ["File", status.path ?? "—"],
      ]
    : [
        ["State", "Connected", "good"],
        ["File", status.path],
        ["Schema version", String(status.schema_version)],
        ["SQLite", status.sqlite_version],
        ["GST mode", status.gst_price_mode ? status.gst_price_mode.replace("_", " ") : "Not chosen"],
        ["GST rate", formatPercent(status.gst_rate_bps)],
      ];
  return el(
    "section",
    { class: "status" },
    el("h3", {}, "Database status"),
    el(
      "dl",
      {},
      rows.flatMap(([label, value, cls]) => [
        el("dt", {}, label),
        el("dd", { class: cls ?? null }, value),
      ]),
    ),
  );
}

import { open } from "@tauri-apps/plugin-dialog";
import { access } from "../access.js";
import { api } from "../api.js";
import { checkbox, field, form, saveButton, section, textInput, toggle } from "../forms.js";
import { attempt, el, fill, formatTime, toast } from "../ui.js";

const KIND_LABELS = {
  this_computer: "This computer",
  removable: "Pendrive / USB drive",
  synced: "Cloud-synced folder (OneDrive, Google Drive)",
};

const TRIGGER_LABELS = {
  manual: "Manual",
  daily: "Daily",
  closing: "On close",
  "settings changed": "Settings changed",
};

function passwordInput(placeholder = "") {
  return el("input", { type: "password", placeholder, autocomplete: "new-password" });
}

function when(timestamp) {
  return timestamp ? formatTime(timestamp) : "Never";
}

function kindSelect(selected) {
  return el(
    "select",
    {},
    Object.entries(KIND_LABELS).map(([value, label]) =>
      el("option", { value, selected: value === selected }, label),
    ),
  );
}

/** A dialog that stays until one of its buttons calls `close`. */
function modal(title, build) {
  const box = el("div", { class: "modal", role: "dialog", "aria-modal": "true" });
  const overlay = el("div", { class: "modal-overlay" }, box);
  const close = () => overlay.remove();
  fill(box, el("h3", {}, title), build(close));
  document.body.append(overlay);
  return close;
}

export function showRecoveryKey(key) {
  return new Promise((resolve) => {
    modal("Your backup recovery key", (close) => {
      const saved = checkbox(false);
      const done = el("button", { class: "primary", type: "button", disabled: true }, "Done");
      saved.addEventListener("change", () => (done.disabled = !saved.checked));
      done.addEventListener("click", () => {
        close();
        resolve();
      });
      return el(
        "div",
        {},
        el(
          "p",
          {},
          "If the backup password is forgotten, this key is the only other way to open your backups. It is shown only now.",
        ),
        el("p", { class: "recovery-key" }, key),
        el(
          "p",
          { class: "muted" },
          "Write it down or print it, and keep it somewhere safe away from this computer.",
        ),
        el(
          "div",
          { class: "modal-actions" },
          el(
            "button",
            {
              type: "button",
              onclick: async () => {
                await navigator.clipboard.writeText(key);
                toast("Recovery key copied");
              },
            },
            "Copy",
          ),
          toggle(saved, "I have saved the recovery key"),
          done,
        ),
      );
    });
  });
}

// --------------------------------------------------------- Settings section

export function backupSection(app) {
  const node = section("Backup & restore", el("p", { class: "muted" }, "Loading…"));
  node.classList.add("wide");
  const draw = async (message) => {
    if (message) toast(message);
    const status = await attempt(() => api.backupStatus());
    if (!status) return fill(node, el("h3", {}, "Backup & restore"), el("p", { class: "bad" }, "Backups are unavailable."));
    fill(node, el("h3", {}, "Backup & restore"), ...backupBody(app, status, draw));
    if (app.scrollToBackup) {
      app.scrollToBackup = false;
      node.scrollIntoView({ block: "start" });
    }
    app.refreshHeader();
  };
  draw();
  return node;
}

function backupBody(app, status, redraw) {
  if (!access.can("owner")) {
    return [
      status.set_up && status.unlocked ? summary(status, redraw) : el("p", { class: "warn" }, status.warning ?? "Backups are paused."),
      el("p", { class: "muted" }, "Only an owner can restore a backup or change backup settings."),
      historyBlock(status.recent),
    ];
  }
  if (!status.set_up) return [setupForm(redraw), restoreButton(app)];
  return [
    status.unlocked ? null : unlockForm(redraw),
    summary(status, redraw),
    destinationsBlock(status, redraw),
    optionsForm(status.options, redraw),
    passwordBlock(redraw),
    vendorBlock(status, redraw),
    historyBlock(status.recent),
    restoreButton(app),
  ];
}

function restoreButton(app) {
  return el(
    "div",
    { class: "backup-block" },
    el("h4", {}, "Restore"),
    el(
      "p",
      { class: "muted" },
      "Replaces everything in this app (settings, menu, tables, bills and open orders) with a backup. A copy of the current data is kept first.",
    ),
    el("button", { type: "button", onclick: () => renderRestore(app) }, "Restore from backup…"),
  );
}

function setupForm(redraw) {
  const password = passwordInput("At least 8 characters");
  const confirm = passwordInput();
  return el(
    "div",
    { class: "backup-block" },
    el("p", { class: "warn" }, "Backups are not set up. Choose a backup password to start."),
    el(
      "p",
      { class: "muted" },
      "Backups are encrypted with this password. You will need it (or the recovery key shown next) to restore, for example after reinstalling Windows.",
    ),
    form(
      async () => {
        if (password.value !== confirm.value) return toast("The passwords do not match", "error");
        const key = await attempt(() => api.backupSetUp(password.value));
        if (!key) return;
        await showRecoveryKey(key);
        await attempt(() => api.backupNow());
        await redraw("Backups are set up and the first backup is saved");
      },
      field("Backup password", password),
      field("Confirm password", confirm),
      saveButton("Set up backups"),
    ),
  );
}

function unlockForm(redraw) {
  const secret = passwordInput("Backup password or recovery key");
  return el(
    "div",
    { class: "backup-block" },
    el(
      "p",
      { class: "warn" },
      "Automatic backups are paused: this computer no longer has the saved backup key. Enter the backup password to resume.",
    ),
    form(
      async () => {
        const done = await attempt(() => api.backupUnlock(secret.value));
        if (done !== undefined) await redraw("Backups resumed");
      },
      el("div", { class: "form-row inline" }, secret, saveButton("Unlock")),
    ),
  );
}

function summary(status, redraw) {
  const last = status.last_run;
  return el(
    "div",
    { class: "backup-block" },
    status.warning ? el("p", { class: "warn" }, status.warning) : el("p", { class: "good" }, "Backups are up to date."),
    el(
      "dl",
      { class: "facts" },
      el("dt", {}, "Orders backup"),
      el("dd", {}, when(status.last_orders_ok)),
      el("dt", {}, "Settings & menu backup"),
      el("dd", {}, when(status.last_settings_ok), status.settings_pending ? el("span", { class: "muted" }, " (changes waiting)") : null),
      last && last.status !== "ok"
        ? [el("dt", {}, "Last attempt"), el("dd", { class: last.status === "failed" ? "bad" : "warn" }, `${formatTime(last.at)}: ${last.message}`)]
        : null,
    ),
    el(
      "button",
      {
        class: "primary",
        type: "button",
        onclick: async (e) => {
          e.target.disabled = true;
          e.target.textContent = "Backing up…";
          const runs = await attempt(() => api.backupNow());
          if (runs) {
            const failed = runs.flatMap((r) => r.destinations).filter((d) => !d.ok);
            if (failed.length) toast(`Not saved to: ${failed.map((d) => `${d.label} (${d.message})`).join("; ")}`, "error");
            await redraw(failed.length ? null : "Backup saved");
          } else {
            await redraw();
          }
        },
      },
      "Back up now",
    ),
  );
}

function destinationsBlock(status, redraw) {
  const rows = status.destinations.map((d) => {
    const label = textInput(d.label);
    const kind = kindSelect(d.kind);
    const enabled = checkbox(d.enabled);
    const button = (text, action) => el("button", { class: "small", type: "button", onclick: action }, text);
    return el(
      "tr",
      {},
      el("td", {}, label),
      el("td", {}, el("div", { class: "path" }, d.path), d.available ? null : el("small", { class: "bad" }, "Not available now")),
      el("td", {}, kind),
      el("td", { class: "center" }, enabled),
      el(
        "td",
        { class: "actions" },
        button("Save", async () => {
          const done = await attempt(() => api.backupUpdateDestination(d.id, label.value, kind.value, enabled.checked));
          if (done !== undefined) await redraw("Location saved");
        }),
        button("Test", async () => {
          const message = await attempt(() => api.backupTestDestination(d.id));
          if (message) toast(message);
        }),
        button("Remove", async () => {
          if (!confirm(`Stop backing up to ${d.path}? Files already there are not deleted.`)) return;
          const done = await attempt(() => api.backupRemoveDestination(d.id));
          if (done !== undefined) await redraw("Location removed");
        }),
      ),
    );
  });

  return el(
    "div",
    { class: "backup-block" },
    el("h4", {}, "Backup locations"),
    el(
      "p",
      { class: "muted" },
      "Every backup is saved to all locations that are on. Add a pendrive and a OneDrive or Google Drive folder so a copy survives if this computer fails.",
    ),
    el(
      "table",
      { class: "list compact" },
      el("thead", {}, el("tr", {}, el("th", {}, "Name"), el("th", {}, "Folder"), el("th", {}, "Type"), el("th", {}, "On"), el("th", {}))),
      el("tbody", {}, rows),
    ),
    el(
      "button",
      {
        type: "button",
        onclick: async () => {
          const path = await open({ directory: true, title: "Choose a backup folder" });
          if (!path) return;
          const dest = await attempt(() => api.backupAddDestination(path, "", null));
          if (dest) await redraw(`Added ${dest.label}`);
        },
      },
      "Add folder…",
    ),
  );
}

function optionsForm(options, redraw) {
  const automatic = checkbox(options.automatic);
  const onClose = checkbox(options.on_close);
  const daily = checkbox(options.daily);
  const delay = el("input", { type: "number", min: 1, max: 60, value: options.settings_delay_minutes });
  const overdue = el("input", { type: "number", min: 1, max: 30, value: options.overdue_after_days });
  return el(
    "div",
    { class: "backup-block" },
    el("h4", {}, "Automatic backups"),
    form(
      async () => {
        const done = await attempt(() =>
          api.backupSaveOptions({
            automatic: automatic.checked,
            on_close: onClose.checked,
            daily: daily.checked,
            settings_delay_minutes: Number(delay.value),
            overdue_after_days: Number(overdue.value),
          }),
        );
        if (done !== undefined) await redraw("Backup options saved");
      },
      toggle(automatic, "Back up automatically"),
      toggle(daily, "Back up orders once a day"),
      toggle(onClose, "Back up when the app is closed"),
      field("Back up settings & menu after a change (minutes)", delay),
      field("Warn when the last backup is older than (days)", overdue),
      saveButton("Save backup options"),
    ),
  );
}

function passwordBlock(redraw) {
  const current = passwordInput("Current password or recovery key");
  const next = passwordInput("New password");
  const again = passwordInput("Confirm new password");
  return el(
    "details",
    { class: "backup-block" },
    el("summary", {}, "Backup password and recovery key"),
    form(
      async () => {
        if (next.value !== again.value) return toast("The new passwords do not match", "error");
        const done = await attempt(() => api.backupChangePassword(current.value, next.value));
        if (done !== undefined) await redraw("Backup password changed. Older backup files still open with the old password.");
      },
      field("Current", current),
      field("New password", next),
      field("Confirm", again),
      saveButton("Change password"),
    ),
    el(
      "button",
      {
        type: "button",
        onclick: async () => {
          if (!current.value) return toast("Enter the current password first", "error");
          const key = await attempt(() => api.backupNewRecoveryKey(current.value));
          if (!key) return;
          await showRecoveryKey(key);
          await redraw("New recovery key saved. Older backup files still open with the old key.");
        },
      },
      "Make a new recovery key",
    ),
  );
}

function vendorBlock(status, redraw) {
  const on = status.vendor_recovery_enabled;
  if (!status.vendor_recovery_available && !on) return null;
  const secret = passwordInput("Backup password or recovery key");
  return el(
    "div",
    { class: "backup-block" },
    el("h4", {}, "Supplier recovery"),
    el(
      "p",
      { class: "muted" },
      "When this is on, the company that supplied Restaurent POS can open your backups if you lose both the backup password and the recovery key. This also means the supplier could read those backups. Changes apply to backups saved from now on.",
    ),
    el("p", { class: on ? "warn" : "" }, on ? "Supplier recovery is on." : "Supplier recovery is off."),
    form(
      async () => {
        const done = await attempt(() => api.backupSetVendorRecovery(secret.value, !on));
        if (done !== undefined) await redraw(on ? "Supplier recovery turned off" : "Supplier recovery turned on");
      },
      el("div", { class: "form-row inline" }, secret, saveButton(on ? "Turn off" : "Turn on")),
    ),
  );
}

function historyBlock(runs) {
  if (!runs.length) return null;
  return el(
    "details",
    { class: "backup-block" },
    el("summary", {}, "Recent backups"),
    el(
      "table",
      { class: "list compact" },
      el("thead", {}, el("tr", {}, el("th", {}, "Time"), el("th", {}, "What"), el("th", {}, "Why"), el("th", {}, "Result"))),
      el(
        "tbody",
        {},
        runs.map((r) =>
          el(
            "tr",
            {},
            el("td", {}, formatTime(r.at)),
            el("td", {}, r.kind === "orders" ? "Orders" : "Settings & menu"),
            el("td", {}, TRIGGER_LABELS[r.trigger] ?? r.trigger),
            el(
              "td",
              { class: r.status === "ok" ? "good" : r.status === "partial" ? "warn" : "bad", title: r.destinations.map((d) => `${d.label}: ${d.message}`).join("\n") },
              r.message,
            ),
          ),
        ),
      ),
    ),
  );
}

// ------------------------------------------------------------------ Restore

export function renderRestore(app, { fresh = false } = {}) {
  let path = null;
  const fileLabel = el("span", { class: "muted" }, "No file chosen");
  const secret = passwordInput("Backup password or recovery key");
  const result = el("div", {});

  const back = () => {
    attempt(() => api.restoreCancel());
    if (fresh) renderWelcome(app);
    else app.show("settings");
  };

  app.panel.replaceChildren(
    el(
      "div",
      { class: "view-header" },
      el("h2", {}, "Restore from backup"),
      el("button", { type: "button", onclick: back }, fresh ? "Back" : "Cancel"),
    ),
    el(
      "section",
      { class: "settings-form restore" },
      el(
        "p",
        {},
        "Choose the latest ",
        el("strong", {}, "RestaurentPOS-orders-YYYY-MM.rpbak"),
        " file. The settings & menu file in the same folder is used automatically when it is newer.",
      ),
      form(
        async () => {
          if (!path) return toast("Choose a backup file", "error");
          const preview = await attempt(() => api.restorePrepare(path, secret.value));
          if (preview) showPreview(app, result, preview, back);
        },
        el(
          "div",
          { class: "form-row" },
          el("label", {}, "Backup file"),
          el(
            "button",
            {
              type: "button",
              onclick: async () => {
                const chosen = await open({
                  title: "Choose a Restaurent POS backup",
                  filters: [{ name: "Restaurent POS backup", extensions: ["rpbak"] }],
                });
                if (!chosen) return;
                path = chosen;
                fileLabel.textContent = chosen;
                fill(result);
              },
            },
            "Choose file…",
          ),
          fileLabel,
        ),
        field("Password", secret),
        saveButton("Check backup"),
      ),
    ),
    result,
  );
}

function showPreview(app, container, p, back) {
  const row = (label, backup, current) => el("tr", {}, el("th", {}, label), el("td", {}, backup ?? "—"), el("td", {}, current ?? "—"));
  const b = p.backup;
  const c = p.current;
  const typed = textInput("", { placeholder: p.confirm_text, autocomplete: "off" });
  const accept = checkbox(false);
  const go = el("button", { class: "danger", type: "button", disabled: true }, `Restore (wait ${p.wait_seconds}s)`);
  let remaining = p.wait_seconds;

  const update = () => {
    const ready = remaining <= 0 && typed.value.trim() === p.confirm_text && (p.lost_bill_count === 0 || accept.checked);
    go.disabled = !ready;
    go.textContent = remaining > 0 ? `Restore (wait ${remaining}s)` : "Restore now";
  };
  const timer = setInterval(() => {
    if (!go.isConnected) return clearInterval(timer);
    remaining -= 1;
    update();
    if (remaining <= 0) clearInterval(timer);
  }, 1000);
  typed.addEventListener("input", update);
  accept.addEventListener("change", update);

  go.addEventListener("click", async () => {
    go.disabled = true;
    go.textContent = "Restoring…";
    const outcome = await attempt(() => api.restoreExecute(p.token, typed.value, accept.checked));
    if (!outcome) return update();
    modal("Restore complete", (close) =>
      el(
        "div",
        {},
        el("p", { class: "good" }, "Your data has been restored."),
        outcome.settings_applied ? el("p", {}, "The newer settings & menu file was applied as well.") : null,
        outcome.notes.map((n) => el("p", { class: "warn" }, n)),
        el("p", { class: "muted" }, "The data from before the restore was kept at:"),
        el("p", { class: "path" }, outcome.safety_copy),
        el(
          "div",
          { class: "modal-actions" },
          el(
            "button",
            {
              class: "primary",
              type: "button",
              onclick: () => {
                close();
                location.reload();
              },
            },
            "Continue",
          ),
        ),
      ),
    );
  });

  fill(
    container,
    el(
      "section",
      { class: "settings-form restore" },
      el("h3", {}, "What will change"),
      el(
        "table",
        { class: "list compact compare" },
        el("thead", {}, el("tr", {}, el("th", {}), el("th", {}, "Backup"), el("th", {}, "This computer now"))),
        el(
          "tbody",
          {},
          row("Backup taken", formatTime(p.created_at), null),
          row("Restaurant", b.restaurant_name || null, c.restaurant_name || null),
          row("Bills", String(b.bill_count), String(c.bill_count)),
          row("First bill", b.first_bill_at && formatTime(b.first_bill_at), c.first_bill_at && formatTime(c.first_bill_at)),
          row("Last bill", b.last_bill_number && `${b.last_bill_number} (${formatTime(b.last_bill_at)})`, c.last_bill_number && `${c.last_bill_number} (${formatTime(c.last_bill_at)})`),
          row("Open orders", String(b.open_orders), String(c.open_orders)),
          row("Menu items", String(b.menu_items), String(c.menu_items)),
          row("Tables", String(b.tables), String(c.tables)),
        ),
      ),
      p.settings_file
        ? el(
            "p",
            { class: "muted" },
            p.settings_applied
              ? `Newer settings & menu from ${formatTime(p.settings_created_at)} will be applied on top.`
              : `The settings & menu file (${formatTime(p.settings_created_at)}) is older, so the settings inside this backup are used.`,
          )
        : null,
      p.notes.map((n) => el("p", { class: "warn" }, n)),
      p.lost_bill_count
        ? el(
            "div",
            { class: "lost-bills" },
            el(
              "p",
              { class: "bad" },
              `${p.lost_bill_count} bill(s) on this computer are not in the backup and will be removed: ${p.lost_bills.join(", ")}${p.lost_bill_count > p.lost_bills.length ? ", …" : ""}`,
            ),
            toggle(accept, "I understand these bills will be lost (a copy of the current data is kept)"),
          )
        : null,
      c.open_orders ? el("p", { class: "warn" }, `Open orders on this computer now (${c.open_orders}) will be replaced by the backup's open orders.`) : null,
      field(
        p.confirm_text === "RESTORE" ? "Type RESTORE to confirm" : "Type the backup's last bill number to confirm",
        typed,
        p.confirm_text === "RESTORE" ? null : `Last bill in the backup: ${p.confirm_text}`,
      ),
      el("div", { class: "modal-actions" }, el("button", { type: "button", onclick: back }, "Cancel"), go),
    ),
  );
  typed.focus();
}

// ----------------------------------------------------------- First start

export function renderWelcome(app) {
  app.panel.replaceChildren(
    el(
      "section",
      { class: "welcome" },
      el("h2", {}, "Welcome to Restaurent POS"),
      el("p", {}, "Is this a new restaurant, or are you moving or reinstalling an existing one?"),
      el(
        "div",
        { class: "welcome-choices" },
        el(
          "button",
          { class: "primary", type: "button", onclick: () => app.show("settings") },
          el("strong", {}, "Start fresh"),
          el("small", {}, "Set up the business profile, menu and tables"),
        ),
        el(
          "button",
          { type: "button", onclick: () => renderRestore(app, { fresh: true }) },
          el("strong", {}, "Restore from backup"),
          el("small", {}, "Bring back settings, menu, bills and open orders"),
        ),
      ),
    ),
  );
}

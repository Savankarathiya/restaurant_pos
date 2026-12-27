import { access, ROLE_LABELS } from "../access.js";
import { api } from "../api.js";
import { checkbox, field, form, saveButton, section, textInput, toggle } from "../forms.js";
import { attempt, el, fill, toast } from "../ui.js";

const pinInput = (placeholder = "4 to 8 digits") =>
  el("input", { type: "password", inputmode: "numeric", maxlength: 8, autocomplete: "off", placeholder });

function roleSelect(selected) {
  return el(
    "select",
    { "aria-label": "Role" },
    Object.entries(ROLE_LABELS).map(([value, label]) =>
      el("option", { value, selected: value === selected }, label),
    ),
  );
}

export function renderSignIn(app) {
  const accounts = access.status.accounts;
  const who = el(
    "select",
    {},
    accounts.map((a) => el("option", { value: String(a.id) }, `${a.name} · ${ROLE_LABELS[a.role]}`)),
  );
  const pin = pinInput();
  const box = el("div", { class: "sign-in" });

  const showSignIn = () => {
    fill(
      box,
      section(
        "Sign in",
        form(
          async () => {
            const staff = await attempt(() => api.staffSignIn(Number(who.value), pin.value));
            pin.value = "";
            if (!staff) return pin.focus();
            await app.enter();
          },
          field("Staff", who),
          field("PIN", pin),
          saveButton("Sign in"),
        ),
        el("button", { class: "link", type: "button", onclick: showReset }, "Forgot the owner PIN?"),
      ),
    );
    pin.focus();
  };

  const showReset = () => {
    const owners = accounts.filter((a) => a.role === "owner");
    const owner = el("select", {}, owners.map((a) => el("option", { value: String(a.id) }, a.name)));
    const secret = el("input", { type: "password", autocomplete: "off" });
    const next = pinInput();
    fill(
      box,
      section(
        "Reset owner PIN",
        el("p", { class: "muted" }, "Use the backup password or recovery key. Other staff PINs are reset by an owner in Settings."),
        form(
          async () => {
            const done = await attempt(() =>
              api.staffResetOwnerPin(Number(owner.value), secret.value, next.value),
            );
            if (done === undefined) return;
            toast("Owner PIN changed");
            who.value = owner.value;
            showSignIn();
          },
          field("Owner", owner),
          field("Backup password or recovery key", secret),
          field("New PIN", next),
          saveButton("Reset PIN"),
        ),
        el("button", { class: "link", type: "button", onclick: showSignIn }, "Back to sign in"),
      ),
    );
  };

  app.panel.replaceChildren(box);
  showSignIn();
}

export function renderOwnPin(app) {
  const current = pinInput();
  const next = pinInput();
  app.panel.replaceChildren(
    el(
      "div",
      { class: "view-header" },
      el("button", { class: "ghost", onclick: () => app.show(app.current) }, "← Back"),
      el("h2", {}, access.status.staff.name),
    ),
    el(
      "div",
      { class: "sign-in" },
      section(
        "Change my PIN",
        form(
          async () => {
            const done = await attempt(() => api.staffChangeOwnPin(current.value, next.value));
            if (done === undefined) return;
            toast("PIN changed");
            app.show(app.current);
          },
          field("Current PIN", current),
          field("New PIN", next),
          saveButton("Change PIN"),
        ),
      ),
    ),
  );
  current.focus();
}

export function staffSection(app, list, reload) {
  const hasOwner = list.staff.some((s) => s.role === "owner" && s.active);
  const name = textInput("", { placeholder: "Name" });
  const role = roleSelect(hasOwner ? "cashier" : "owner");
  if (!hasOwner) role.disabled = true;
  const pin = pinInput();

  const rows = list.staff.map((s) => {
    const editName = textInput(s.name, { "aria-label": "Staff name" });
    const editRole = roleSelect(s.role);
    const active = checkbox(s.active);
    const newPin = pinInput("New PIN");
    newPin.setAttribute("aria-label", `New PIN for ${s.name}`);
    return el(
      "div",
      { class: "staff-row" },
      el("div", { class: "inline-form" }, editName, editRole, toggle(active, "Active")),
      el(
        "div",
        { class: "inline-form" },
        el(
          "button",
          {
            class: "small",
            type: "button",
            onclick: async () => {
              const saved = await attempt(() =>
                api.updateStaff(s.id, editName.value, editRole.value, active.checked),
              );
              if (!saved) return;
              await access.load();
              if (!access.can("owner")) return app.enter();
              await reload(`${saved.name} saved`);
            },
          },
          "Save",
        ),
        newPin,
        el(
          "button",
          {
            class: "small",
            type: "button",
            onclick: async () => {
              const done = await attempt(() => api.setStaffPin(s.id, newPin.value));
              if (done === undefined) return;
              newPin.value = "";
              toast(`PIN changed for ${s.name}`);
            },
          },
          "Set PIN",
        ),
      ),
    );
  });

  return section(
    "Staff",
    el(
      "p",
      { class: "muted" },
      "Owners can do everything, including backups and restore. Managers run the menu, tables, dashboard, printing and aggregator setup. Cashiers take orders and bills.",
    ),
    hasOwner
      ? el(
          "div",
          { class: "inline-form" },
          el("span", {}, list.enabled ? "Staff sign-in is on." : "Staff sign-in is off."),
          el(
            "button",
            {
              type: "button",
              onclick: async () => {
                const done = await attempt(() => api.setStaffLogin(!list.enabled));
                if (done === undefined) return;
                await app.enter("settings");
              },
            },
            list.enabled ? "Turn off sign-in" : "Turn on sign-in",
          ),
        )
      : el("p", { class: "muted" }, "Add the owner account to turn on staff sign-in."),
    rows,
    form(
      async () => {
        const staff = await attempt(() => api.addStaff(name.value, role.value, pin.value));
        if (!staff) return;
        await access.load();
        await reload(`${staff.name} added`);
      },
      field(hasOwner ? "New staff member" : "Owner name", name),
      field("Role", role),
      field("PIN", pin),
      saveButton(hasOwner ? "Add staff" : "Create owner and turn on sign-in"),
    ),
  );
}

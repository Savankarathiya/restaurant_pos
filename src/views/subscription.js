import { access, MODULE_LABELS } from "../access.js";
import { api } from "../api.js";
import { field, form, saveButton, section } from "../forms.js";
import { attempt, el, toast } from "../ui.js";

export function formatDate(date) {
  if (!date) return "";
  const [y, m, d] = date.split("-");
  return `${d}-${m}-${y}`;
}

function remaining(days) {
  if (days === 0) return "ends today";
  return `ends in ${days} day${days === 1 ? "" : "s"}`;
}

function canActivate() {
  return access.phase === "locked" || access.phase === "grace" || access.can("owner");
}

function summary(license) {
  const end = formatDate(license.ends_on);
  switch (license.phase) {
    case "trial":
      return `Free trial until ${end}.`;
    case "active":
      return `${license.license.restaurant} · active until ${end}.`;
    case "grace":
      return `${license.license.restaurant} · subscription ended on ${end}. Tables and billing work until ${formatDate(license.grace_ends_on)}.`;
    case "locked":
      return license.error;
    default:
      return "This build includes every module and does not need a subscription key.";
  }
}

function computerId(license) {
  return el(
    "div",
    { class: "computer-id" },
    el("span", { class: "muted" }, "Computer ID"),
    el("code", {}, license.computer_id),
    el(
      "button",
      {
        class: "small",
        type: "button",
        onclick: async () => {
          try {
            await navigator.clipboard.writeText(license.computer_id);
            toast("Computer ID copied");
          } catch {
            toast("Select the computer ID and copy it", "error");
          }
        },
      },
      "Copy",
    ),
  );
}

export function subscriptionSection(app, { title = "Subscription", after = "settings" } = {}) {
  const license = access.status.license;
  const key = el("textarea", { rows: 4, placeholder: "RPOS2.…", "aria-label": "Subscription key", spellcheck: "false" });
  const modules = Object.entries(MODULE_LABELS).map(([id, label]) => {
    const on = license.modules.includes(id);
    return el("li", { class: on ? "good" : "muted" }, `${on ? "✓" : "–"} ${label}`);
  });
  return section(
    title,
    el("p", { class: license.phase === "locked" || license.phase === "grace" ? "warn" : null }, summary(license)),
    license.clock_behind
      ? el("p", { class: "error" }, "This computer's date is behind. Correct the Windows date and time.")
      : null,
    license.phase === "locked"
      ? el("p", { class: "muted" }, "Your data is safe on this computer. Enter a new subscription key to continue.")
      : el("ul", { class: "module-list" }, modules),
    license.restaurant_id ? el("p", {}, `Restaurant ID: ${license.restaurant_id}`) : null,
    license.enforced ? computerId(license) : null,
    license.enforced
      ? canActivate()
        ? form(
            async () => {
              const saved = await attempt(() => api.installLicense(key.value));
              if (!saved) return;
              toast(`Subscription active until ${formatDate(saved.ends_on)}`);
              await app.enter(after);
            },
            field("Subscription key", key, "Send the computer ID to your supplier to get a key."),
            saveButton("Activate"),
          )
        : el("p", { class: "muted" }, "Ask the owner to enter a new subscription key.")
      : null,
  );
}

export function renderActivation(app) {
  app.panel.replaceChildren(
    el("div", { class: "sign-in activation" }, subscriptionSection(app, { title: "Activate Restaurent POS", after: "floor" })),
  );
}

export function renderSubscription(app) {
  app.panel.replaceChildren(
    el(
      "div",
      { class: "view-header" },
      el("button", { class: "ghost", onclick: () => app.show(app.current) }, "← Back"),
      el("h2", {}, "Subscription"),
    ),
    el("div", { class: "sign-in activation inline" }, subscriptionSection(app, { title: "Current plan", after: app.current })),
  );
}

export function subscriptionBanner(app) {
  const license = access.status?.license;
  if (!license?.enforced || license.phase === "locked") return null;
  const end = formatDate(license.ends_on);
  let text = null;
  let kind = "info";
  if (license.phase === "trial") {
    text = `Free trial ${remaining(license.days_left)} (${end}).`;
  } else if (license.phase === "grace") {
    kind = "danger";
    text = `Your subscription ended on ${end}. Only tables and billing work until ${formatDate(license.grace_ends_on)}, then the app locks.`;
  } else if (license.warning) {
    kind = "warn";
    text = `Your subscription ${remaining(license.days_left)} (${end}). Renew to keep using Restaurent POS.`;
  }
  if (license.clock_behind) {
    kind = "danger";
    text = `This computer's date is behind. Correct the Windows date and time.${text ? ` ${text}` : ""}`;
  }
  if (!text) return null;
  return el(
    "div",
    { class: `subscription-banner ${kind}`, role: "status" },
    el("span", {}, text),
    el("button", { class: "small", type: "button", onclick: () => renderSubscription(app) }, canActivate() ? "Enter key" : "Details"),
  );
}

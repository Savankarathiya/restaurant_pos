import { el } from "./ui.js";

export function section(title, ...children) {
  return el("section", { class: "settings-form" }, el("h3", {}, title), ...children);
}

export function field(label, input, hint) {
  return el(
    "div",
    { class: "form-row" },
    el("label", {}, label),
    input,
    hint ? el("small", { class: "muted" }, hint) : null,
  );
}

export function textInput(value, attrs = {}) {
  return el("input", { type: "text", value: value ?? "", ...attrs });
}

export function checkbox(checked) {
  return el("input", { type: "checkbox", checked });
}

export function toggle(input, label) {
  return el("label", { class: "toggle" }, input, label);
}

export function saveButton(label) {
  return el("button", { class: "primary", type: "submit" }, label);
}

export function form(onsubmit, ...children) {
  return el(
    "form",
    {
      onsubmit: (e) => {
        e.preventDefault();
        onsubmit();
      },
    },
    ...children,
  );
}

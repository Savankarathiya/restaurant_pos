/**
 * el("button", { class: "primary", onclick: fn }, "Save")
 * Attributes starting with "on" become listeners; false/null attributes are skipped.
 */
export function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === false || value === null || value === undefined) continue;
    if (key.startsWith("on")) {
      node.addEventListener(key.slice(2), value);
    } else if (key === "class") {
      node.className = value;
    } else if (key === "value") {
      node.value = value;
    } else if (key === "checked") {
      node.checked = Boolean(value);
    } else {
      node.setAttribute(key, value === true ? "" : value);
    }
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

/** Replaces a node's children, skipping null/undefined/false like `el` does. */
export function fill(node, ...children) {
  node.replaceChildren(
    ...children.flat().filter((child) => child !== null && child !== undefined && child !== false),
  );
}

let toastTimer;

export function toast(message, kind = "info") {
  const box = document.getElementById("toast");
  box.textContent = message;
  box.className = `toast show ${kind}`;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (box.className = "toast"), kind === "error" ? 6000 : 2500);
}

/** Runs an async action, showing any error as a toast. Returns undefined on error. */
export async function attempt(action) {
  try {
    return await action();
  } catch (err) {
    toast(String(err), "error");
    return undefined;
  }
}

export function formatTime(timestamp) {
  if (!timestamp) return "";
  const [date, time] = timestamp.split("T");
  const [y, m, d] = date.split("-");
  return `${d}-${m}-${y} ${time.slice(0, 5)}`;
}

export function sessionLabel(kind, tableName, id) {
  if (kind === "dine_in") return `Table ${tableName}`;
  if (kind === "takeaway") return `Takeaway #${id}`;
  return `Aggregator #${id}`;
}

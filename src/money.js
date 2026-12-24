// Money is integer paise end to end; never parse amounts through floats.

export function formatPaise(paise) {
  const sign = paise < 0 ? "-" : "";
  const abs = Math.abs(paise);
  const rupees = Math.floor(abs / 100).toLocaleString("en-IN");
  const rest = String(abs % 100).padStart(2, "0");
  return `${sign}₹${rupees}.${rest}`;
}

/** "120", "120.5", "120.50" -> paise. Returns null if not a valid amount. */
export function parseRupees(text, { allowNegative = false } = {}) {
  const match = /^\s*(-)?(\d{1,9})(?:\.(\d{1,2}))?\s*$/.exec(text);
  if (!match || (match[1] && !allowNegative)) return null;
  const paise = Number(match[2]) * 100 + Number((match[3] ?? "").padEnd(2, "0"));
  return match[1] ? -paise : paise;
}

/** "5", "12.5" -> basis points (500, 1250). Returns null if not valid. */
export function parsePercent(text) {
  const match = /^\s*(\d{1,3})(?:\.(\d{1,2}))?\s*$/.exec(text);
  if (!match) return null;
  return Number(match[1]) * 100 + Number((match[2] ?? "").padEnd(2, "0"));
}

export function formatPercent(bps) {
  return `${(bps / 100).toFixed(2).replace(/\.?0+$/, "")}%`;
}

export function paiseToInput(paise) {
  return (paise / 100).toFixed(2);
}

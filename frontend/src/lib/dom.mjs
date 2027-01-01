// Small DOM-safe helpers for cell rendering. esc() is HTML-escape; isNumCol
// classifies a column key as numeric for table alignment. Pure → testable.

/// HTML-escape arbitrary text for safe innerHTML insertion.
export function esc(s) {
  const el = document.createElement("span");
  el.textContent = s == null ? "" : String(s);
  return el.innerHTML;
}

/// Is `c` a cost/numeric column (cost lines, counts, comparison deltas)?
export function isNumCol(c, metric) {
  return (
    c === metric ||
    c.endsWith("_cost") ||
    c === "count" ||
    c.endsWith("_previous") ||
    c.endsWith("_delta") ||
    c.endsWith("_delta_pct")
  );
}

/// Metric columns are cost columns or the synthetic row count.
export function isMetricColumn(name) {
  return name.endsWith("_cost") || name === "count";
}

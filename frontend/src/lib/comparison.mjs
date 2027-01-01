// Calculate period-over-period display values.
//
// The trend compares current and previous scope totals. It does not use a
// subset of the grouped rows. Money remains a NUMERIC string until display.

import { comparisonWindow } from "./time.mjs";
import { absoluteDecimal, compareDecimals, roundDecimal } from "./decimal.mjs";

/// Build the trend badge from the scope comparison fields.
///
/// The badge follows the selected metric. Only lower monetary cost is
/// classified as a favorable change; quantities keep a neutral tone.
export function trendFor(scope, controls) {
  if (!controls?.compare || !scope) return null;
  const metric = controls.metric || "effective_cost";
  const pctRaw = scope?.[`${metric}_delta_pct`];

  if (pctRaw === null || pctRaw === undefined) {
    if (scope[`${metric}_previous`] != null) {
      return { label: "Rate unavailable", good: false, neutral: true };
    }
    return { label: "no prior data", good: true, neutral: true };
  }

  const direction = compareDecimals(pctRaw, "0");
  if (direction === 0) return { label: "0.0%", good: false, neutral: true };
  const good = direction < 0;
  const arrow = good ? "↓" : "↑";
  return { label: `${arrow} ${roundDecimal(absoluteDecimal(pctRaw), 1)}%`, good, neutral: !metric.includes("cost") };
}

function monthDiff(a, b) {
  const y1 = +a.slice(0, 4);
  const m1 = +a.slice(5, 7);
  const y2 = +b.slice(0, 4);
  const m2 = +b.slice(5, 7);
  return Math.max(1, (y2 - y1) * 12 + (m2 - m1));
}

function windowDays(controls) {
  if (!controls.start || !controls.end) return 0;
  return Math.max(1, Math.round((new Date(controls.end) - new Date(controls.start)) / 86400000));
}

/// Compare the selected window with its preceding window, independently of
/// chart granularity. Preserve calendar months when they align at the boundary;
/// custom ranges use their exact day span so the windows cannot overlap.
export function comparisonFor(controls) {
  if (!controls.compare) return null;
  const days = windowDays(controls);
  if (controls.start && controls.end) {
    const calendar = { period: "month", offset_periods: monthDiff(controls.start, controls.end) };
    if (comparisonWindow(controls.start, controls.end, calendar)?.end === controls.start) return calendar;
  }
  return { period: "day", offset_periods: days };
}

/// "start → end" string for the prior window, or "" when comparison is off.
export function previousRange(controls) {
  if (!controls.start || !controls.end || !controls.compare) return "";
  const previous = comparisonWindow(controls.start, controls.end, comparisonFor(controls));
  return previous ? `${previous.start} → ${previous.end}` : "";
}

/// Rank observed changes from the aggregate breakdown, using exact decimal amounts.
export function rankChanges(rows, metric, limit = 3) {
  const delta = `${metric}_delta`;
  const previous = `${metric}_previous`;
  const increases = [];
  const decreases = [];
  for (const row of rows) {
    if (row[metric] == null || row[previous] == null || row[delta] == null) continue;
    const direction = compareDecimals(row[delta], "0");
    if (direction > 0) increases.push(row);
    if (direction < 0) decreases.push(row);
  }
  increases.sort((a, b) => compareDecimals(b[delta], a[delta]));
  decreases.sort((a, b) => compareDecimals(a[delta], b[delta]));
  return { increases: increases.slice(0, limit), decreases: decreases.slice(0, limit) };
}

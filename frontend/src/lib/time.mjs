// Time-bucket generation + zero-fill helpers for the chart, extracted from
// app.js verbatim. Pure (no DOM, no Chart.js) → unit-testable.
//
// periodBuckets enumerates every period intersecting [start,end) so the
// chart can zero-fill gaps (a day with no spend still renders a 0 bar).

export const PERIOD_LABELS = {
  'month-to-date': 'Month to date',
  'previous-calendar-month': 'Previous calendar month',
  'last-month': 'Trailing month',
  'last-3-months': 'Last 3 months',
  'last-6-months': 'Last 6 months',
  'last-12-months': 'Last 12 months',
};

/// Add n days to a UTC date.
function addDays(d, n) {
  return new Date(d.getTime() + n * 86400000);
}

/// yyyy-mm-dd key for a UTC date.
function dateKey(d) {
  return d.toISOString().slice(0, 10);
}

function hourKey(d) {
  return `${d.toISOString().slice(0, 13)}:00:00Z`;
}

/// Format a period string / Date for axis labels.
export function fmtPeriod(p, granularity) {
  if (!p) return "";
  const d = new Date(String(p));
  if (isNaN(d)) return String(p);
  if (granularity === "monthly") {
    return d.toLocaleDateString("en-US", { timeZone: "UTC", month: "short", year: "numeric" });
  }
  if (granularity === "hourly") {
    return d.toLocaleString("en-US", {
      timeZone: "UTC", month: "short", day: "numeric", hour: "2-digit", hour12: false,
    });
  }
  return d.toLocaleDateString("en-US", { timeZone: "UTC", month: "short", day: "numeric" });
}

/// Stable UTC date key for a period value (or null on parse failure).
export function periodKey(p, granularity = "daily") {
  try {
    const date = new Date(String(p));
    return granularity === "hourly" ? hourKey(date) : dateKey(date);
  } catch {
    return null;
  }
}

/// Every period bucket intersecting [startStr,endStr), matching the API.
/// Returns [{ key, label }]; weekly buckets start on Monday.
export function periodBuckets(startStr, endStr, granularity) {
  const startUtc = parseDate(startStr);
  const endUtc = parseDate(endStr);
  if (!startUtc || !endUtc || startUtc >= endUtc) return [];
  const [sy, sm, sd] = startStr.split("-").map(Number);
  const out = [];
  const push = d => {
    const key = granularity === "hourly" ? hourKey(d) : dateKey(d);
    out.push({ key, label: fmtPeriod(key, granularity) });
  };

  if (granularity === "hourly") {
    let cur = new Date(Date.UTC(sy, sm - 1, sd));
    while (cur < endUtc) {
      push(cur);
      cur = new Date(cur.getTime() + 3600000);
    }
  } else if (granularity === "monthly") {
    let y = sy, m = sm - 1;
    while (new Date(Date.UTC(y, m, 1)) < endUtc) {
      push(new Date(Date.UTC(y, m, 1)));
      m++;
      if (m > 11) { m = 0; y++; }
    }
  } else if (granularity === "weekly") {
    let cur = new Date(Date.UTC(sy, sm - 1, sd));
    const dow = cur.getUTCDay();
    cur = addDays(cur, dow === 0 ? -6 : -(dow - 1)); // snap to Monday
    while (cur < endUtc) { push(cur); cur = addDays(cur, 7); }
  } else {
    // daily
    let cur = new Date(Date.UTC(sy, sm - 1, sd));
    while (cur < endUtc) { push(cur); cur = addDays(cur, 1); }
  }
  return out;
}

/// Build a period→row index for quick lookup when zero-filling.
export function buildIndex(rows, dim, granularity = "daily") {
  const idx = new Map();
  for (const r of rows) {
    const k = periodKey(r.period, granularity);
    if (!k) continue;
    if (!idx.has(k)) idx.set(k, new Map());
    idx.get(k).set(r[dim], r);
  }
  return idx;
}

/// yyyy-mm-dd from a Date.
export function toDateStr(d) {
  return dateKey(d);
}

/// Apply a relative date-range preset to {start,end} ISO date strings.
/// Returns { start, end } in yyyy-mm-dd form (UTC), or null for unknown presets.
export function presetRange(preset, now = new Date()) {
  const year = now.getUTCFullYear();
  const month = now.getUTCMonth();
  if (preset === "month-to-date") {
    const start = new Date(Date.UTC(year, month, 1));
    const end = new Date(Date.UTC(year, month, now.getUTCDate() + 1));
    return { start: toDateStr(start), end: toDateStr(end), preset };
  }
  if (preset === "previous-calendar-month") {
    const start = toDateStr(new Date(Date.UTC(year, month - 1, 1)));
    const end = toDateStr(new Date(Date.UTC(year, month, 1)));
    return { start, end, preset };
  }
  let months;
  switch (preset) {
    case "last-month": months = 1; break;
    case "last-3-months": months = 3; break;
    case "last-6-months": months = 6; break;
    case "last-12-months": months = 12; break;
    default: return null;
  }
  const end = toDateStr(now);
  return { start: shiftMonths(end, months), end, preset };
}

function parseDate(value) {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value || "");
  if (!match) return null;
  const date = new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3])));
  return dateKey(date) === value ? date : null;
}

const dateLabel = new Intl.DateTimeFormat('en-US', {
  month: 'short', day: 'numeric', year: 'numeric', timeZone: 'UTC',
});

// Reports show the days included, while query and editor boundaries stay [start, end).
export function displayRange({ start, end }) {
  const first = parseDate(start);
  const exclusiveEnd = parseDate(end);
  if (!first || !exclusiveEnd || first >= exclusiveEnd) return 'Invalid dates';
  return dateLabel.formatRange(first, addDays(exclusiveEnd, -1));
}

function shiftMonths(value, months) {
  const date = parseDate(value);
  if (!date) return null;
  const day = date.getUTCDate();
  const target = new Date(Date.UTC(date.getUTCFullYear(), date.getUTCMonth() - months, 1));
  const lastDay = new Date(Date.UTC(target.getUTCFullYear(), target.getUTCMonth() + 1, 0)).getUTCDate();
  target.setUTCDate(Math.min(day, lastDay));
  return dateKey(target);
}

function shiftDays(value, days) {
  const date = parseDate(value);
  return date ? dateKey(addDays(date, -days)) : null;
}

/// Shift a visible date range with the same calendar-period semantics sent to
/// the query API. Month/year shifts clamp at month-end, matching chrono.
export function comparisonWindow(start, end, comparison) {
  if (!comparison || !start || !end) return null;
  const offset = Math.max(1, Number(comparison.offset_periods) || 1);
  let shift;
  switch (comparison.period) {
    case "month": shift = (value) => shiftMonths(value, offset); break;
    case "quarter": shift = (value) => shiftMonths(value, offset * 3); break;
    case "year": shift = (value) => shiftMonths(value, offset * 12); break;
    case "week": shift = (value) => shiftDays(value, offset * 7); break;
    default: shift = (value) => shiftDays(value, offset); break;
  }
  const shiftedStart = shift(start);
  const shiftedEnd = shift(end);
  return shiftedStart && shiftedEnd ? { start: shiftedStart, end: shiftedEnd } : null;
}

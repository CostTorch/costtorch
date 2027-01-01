// Pure query-spec construction — no DOM access. The DOM-aware part
// (reading control values) stays in app.js; these are the reusable,
// testable transforms applied on top of plain inputs.

import { addDecimals, absoluteDecimal, negateDecimal, percentageDecimal } from "./decimal.mjs";
import { typedDimensionCondition } from "./dimension-values.mjs";

/// Build the per-row comparison-delta% (pct vs previous), matching the
/// backend sign and half-up rounding contract. Returns an exact string, or null
/// when either value is missing so the
/// caller can render an em-dash instead of a misleading 0.
/// pctVsPrev(110, 100) → 10 ; pctVsPrev(90, 100) → -10 ; pctVsPrev(null,…) → null
export function pctVsPrev(curr, prev) {
  if (curr === null || curr === undefined || prev === null || prev === undefined) return null;
  return percentageDecimal(addDecimals(curr, negateDecimal(prev)), absoluteDecimal(prev), 2);
}

/// Map a UI filter row to the FilterTree condition contribution.
/// Single value → eq/neq (scalar); multi value → in/not_in (array).
/// op is the UI op: "is" | "is_not".
export function toCondition(column, op, values) {
  const isNot = op === "is_not";
  const vals = (values || []).filter(v => v != null && v !== "");
  if (!column || vals.length === 0) return null;
  const typed = typedDimensionCondition(column, isNot, vals);
  if (typed) return typed;
  if (vals.length === 1) {
    return { type: "condition", column, op: isNot ? "neq" : "eq", value: vals[0] };
  }
  return { type: "condition", column, op: isNot ? "not_in" : "in", value: vals };
}

/// Wrap a list of condition contributions into a flat AND tree (or null).
/// Mirrors the existing flat-AND filter list (full AND/OR/NOT tree deferred).
export function toFilterTree(contributions) {
  const f = (contributions || []).filter(Boolean);
  return f.length > 0 ? { type: "and", filters: f } : null;
}

/// A selected result already satisfies every active filter. Replace all
/// inclusions for its grouping with one exact value and retain other filters.
export function narrowToGroup(filters, dim, value, nextId) {
  const retained = filters.filter((filter) => filter.dim !== dim || filter.op !== "is");
  return [...retained, { id: nextId(), dim, op: "is", values: [value] }];
}

/// Exclude a value without ever creating a contradictory `is X AND is not X`.
/// The value is removed from any include filter for the dimension (dropping that
/// filter when it becomes empty) and added to a single reusable exclude filter.
export function excludeFilterValue(filters, dim, value, nextId = () => undefined) {
  const current = filters || [];
  if (!dim || value === null || value === undefined || value === "") return current;

  const out = current.flatMap((f) => {
    if (f.dim !== dim || f.op !== "is" || !(f.values || []).includes(value)) return [f];
    const values = f.values.filter((v) => v !== value);
    return values.length ? [{ ...f, values }] : [];
  });

  const index = out.findIndex((f) => f.dim === dim && f.op === "is_not");
  if (index === -1) return [...out, { id: nextId(), dim, op: "is_not", values: [value] }];

  const values = out[index].values || [];
  if (values.includes(value)) return out;
  out[index] = { ...out[index], values: [...values, value] };
  return out;
}

/// Build a query spec from plain inputs (no DOM reads).
/// `controls` shape: { dimensions, metrics, time_range, limit, sort?, include_time_series? }
/// `comparison` shape: { period, offset_periods } | null
export function buildSpec(controls, filters, comparison) {
  const spec = {
    dimensions: controls.dimensions || [],
    metrics: controls.metrics || [],
    time_range: controls.time_range,
    include_time_series: controls.include_time_series ?? true,
    sort: controls.sort || [],
    limit: controls.limit ?? 50,
  };
  if (filters) spec.filters = filters;
  if (comparison) spec.comparison = comparison;
  return { spec };
}

/// Rank groups by totals for the entire selected period. Query the server
/// independently of the chart so time-series row limits cannot truncate totals
/// and comparisons are calculated from aggregate amounts, not bucket deltas.
export function buildBreakdownSpec(chartQuery) {
  return { spec: { ...chartQuery.spec, include_time_series: false } };
}

/// The scope (hero) spec: no dimensions, selected metric + count, same
/// time range + filters as the main query. Drives the filtered hero total.
///
/// A comparison adds previous, delta, and percentage values to the scope row.
export function buildScopeSpec(timeRange, filters, comparison, metric = "effective_cost") {
  const spec = {
    dimensions: [],
    metrics: [...new Set([metric, "count"])],
    time_range: timeRange,
    include_time_series: false,
    sort: [],
    limit: 1,
  };
  if (filters) spec.filters = filters;
  if (comparison) spec.comparison = comparison;
  return { spec };
}

/// Comparison spec object from a UI toggle, or null when off.
export function comparisonSpec(enabled, period) {
  if (!enabled) return null;
  return { period: period || "month", offset_periods: 1 };
}

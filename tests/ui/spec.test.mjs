import { test } from "node:test";
import { strict as A } from "node:assert";
import {
  pctVsPrev,
  toCondition,
  toFilterTree,
  narrowToGroup,
  excludeFilterValue,
  buildSpec,
  buildBreakdownSpec,
  buildScopeSpec,
  comparisonSpec,
} from "../../frontend/src/lib/spec.mjs";

// ── pctVsPrev ──────────────────────────────────────────────────────────

test("pctVsPrev: positive delta", () => {
  A.equal(pctVsPrev(110, 100), "10");
  A.equal(pctVsPrev(150, 100), "50");
});

test("pctVsPrev: negative delta", () => {
  A.equal(pctVsPrev(90, 100), "-10");
  A.equal(pctVsPrev(50, 100), "-50");
});

test("pctVsPrev: NULLIF on zero/missing denominator — returns null, never a divide-by-zero", () => {
  A.equal(pctVsPrev(100, 0), null);
  A.equal(pctVsPrev(100, null), null);
  A.equal(pctVsPrev(100, undefined), null);
});

test("pctVsPrev: missing numerator → null", () => {
  A.equal(pctVsPrev(null, 100), null);
  A.equal(pctVsPrev(undefined, 100), null);
});

// ── filter in/eq mapping ───────────────────────────────────────────────

test("toCondition: single value → eq / neq", () => {
  A.deepEqual(toCondition("provider", "is", ["AWS"]), {
    type: "condition", column: "provider", op: "eq", value: "AWS",
  });
  A.deepEqual(toCondition("provider", "is_not", ["AWS"]), {
    type: "condition", column: "provider", op: "neq", value: "AWS",
  });
});

test("toCondition: multi value → in / not_in array", () => {
  A.deepEqual(toCondition("provider", "is", ["AWS", "GCP"]), {
    type: "condition", column: "provider", op: "in", value: ["AWS", "GCP"],
  });
  A.deepEqual(toCondition("provider", "is_not", ["AWS", "GCP"]), {
    type: "condition", column: "provider", op: "not_in", value: ["AWS", "GCP"],
  });
});

test("toCondition: empty values / missing column → null (skip)", () => {
  A.equal(toCondition("provider", "is", []), null);
  A.equal(toCondition("provider", "is", [""]), null);
  A.equal(toCondition(null, "is", ["AWS"]), null);
  A.equal(toCondition("provider", "is", [null, ""]), null);
});

test("toFilterTree: wraps contributions in flat AND, drops nulls, null when empty", () => {
  A.deepEqual(toFilterTree([
    { type: "condition", column: "a", op: "eq", value: "1" },
    null,
    { type: "condition", column: "b", op: "in", value: ["x", "y"] },
  ]), { type: "and", filters: [
    { type: "condition", column: "a", op: "eq", value: "1" },
    { type: "condition", column: "b", op: "in", value: ["x", "y"] },
  ]});
  A.equal(toFilterTree([]), null);
  A.equal(toFilterTree([null, null]), null);
});

test("drilling into AWS narrows provider inclusions and retains other constraints", () => {
  const exclude = { id: 1, dim: "provider", op: "is_not", values: ["Azure"] };
  const account = { id: 2, dim: "account", op: "is", values: ["Production"] };
  const providers = { id: 3, dim: "provider", op: "is", values: ["AWS", "GCP"] };
  A.deepEqual(narrowToGroup([exclude, providers, account], "provider", "AWS", () => 4), [
    exclude, account, { id: 4, dim: "provider", op: "is", values: ["AWS"] },
  ]);
});

test("excludeFilterValue: creates, reuses, and deduplicates one exclude filter", () => {
  A.deepEqual(excludeFilterValue([], "provider", "AWS", () => 1), [
    { id: 1, dim: "provider", op: "is_not", values: ["AWS"] },
  ]);
  const existing = [{ id: 1, dim: "provider", op: "is_not", values: ["AWS"] }];
  A.deepEqual(excludeFilterValue(existing, "provider", "AWS", () => 2), existing);
  A.deepEqual(excludeFilterValue(existing, "provider", "GCP", () => 2), [
    { id: 1, dim: "provider", op: "is_not", values: ["AWS", "GCP"] },
  ]);
  A.deepEqual(excludeFilterValue(existing, "", "GCP"), existing);
});

test("excludeFilterValue: never leaves a contradictory include filter", () => {
  const only = [{ id: 1, dim: "provider", op: "is", values: ["AWS"] }];
  A.deepEqual(excludeFilterValue(only, "provider", "AWS", () => 2), [
    { id: 2, dim: "provider", op: "is_not", values: ["AWS"] },
  ]);
  const several = [{ id: 1, dim: "provider", op: "is", values: ["AWS", "GCP"] }];
  A.deepEqual(excludeFilterValue(several, "provider", "AWS", () => 2), [
    { id: 1, dim: "provider", op: "is", values: ["GCP"] },
    { id: 2, dim: "provider", op: "is_not", values: ["AWS"] },
  ]);
});

// ── spec builders ──────────────────────────────────────────────────────

test("buildSpec: shape + filters + comparison only when present", () => {
  const ctrl = {
    dimensions: ["provider"],
    metrics: ["effective_cost"],
    time_range: { start: "2025-01-01", end: "2025-02-01", granularity: "monthly" },
    limit: 25,
    sort: [{ column: "effective_cost", direction: "desc" }],
  };
  const filters = { type: "and", filters: [] };

  // no comparison
  A.deepEqual(buildSpec(ctrl, filters, null), { spec: {
    dimensions: ["provider"], metrics: ["effective_cost"],
    time_range: ctrl.time_range, include_time_series: true,
    sort: ctrl.sort, limit: 25, filters,
  }});

  // with comparison
  const cmp = { period: "month", offset_periods: 1 };
  const out = buildSpec(ctrl, filters, cmp);
  A.equal(out.spec.comparison, cmp);
});

test("buildScopeSpec: no dimensions, effective_cost + count, same filters, no time series", () => {
  const tr = { start: "s", end: "e", granularity: "monthly" };
  const filters = { type: "and", filters: [] };
  A.deepEqual(buildScopeSpec(tr, filters), { spec: {
    dimensions: [], metrics: ["effective_cost", "count"],
    time_range: tr, include_time_series: false, sort: [], limit: 1, filters,
  }});
  // filters omitted when null
  const out2 = buildScopeSpec(tr, null);
  A.equal("filters" in out2.spec, false);
});

test("breakdown aggregates the full selected window while preserving the chart query", () => {
  const filters = toFilterTree([toCondition("service", "is", ["Compute"])]);
  const comparison = { period: "month", offset_periods: 6 };
  for (const granularity of ["monthly", "weekly", "daily", "hourly"]) {
    const chart = buildSpec({
      dimensions: ["allocation:team"],
      metrics: ["billed_cost"],
      time_range: { start: "2026-04-01", end: "2026-10-01", granularity },
      sort: [{ column: "billed_cost", direction: "desc" }],
      limit: 10000,
    }, filters, comparison);
    const breakdown = buildBreakdownSpec(chart);
    A.deepEqual(breakdown, { spec: { ...chart.spec, include_time_series: false } });
    A.equal(chart.spec.include_time_series, true);
    A.notEqual(breakdown.spec, chart.spec);
    A.equal(breakdown.spec.filters, filters);
    A.equal(breakdown.spec.comparison, comparison);
  }
});

test("uncompared breakdown supports a total without a grouping", () => {
  const breakdown = buildBreakdownSpec(buildSpec({
    dimensions: [], metrics: ["effective_cost"],
    time_range: { start: "2026-05-12", end: "2026-07-19", granularity: "daily" },
  }, null, null));
  A.equal(breakdown.spec.include_time_series, false);
  A.deepEqual(breakdown.spec.dimensions, []);
  A.equal("comparison" in breakdown.spec, false);
  A.equal("filters" in breakdown.spec, false);
});

test("comparisonSpec: null when disabled, defaults period to month", () => {
  A.equal(comparisonSpec(false, "year"), null);
  A.deepEqual(comparisonSpec(true, "quarter"), { period: "quarter", offset_periods: 1 });
  A.deepEqual(comparisonSpec(true, undefined), { period: "month", offset_periods: 1 });
});

test('scope follows the selected metric so the overview agrees with the chart', () => {
  const out = buildScopeSpec({ start: '2026-01-01', end: '2026-02-01' }, null, null, 'billed_cost');
  A.deepEqual(out.spec.metrics, ['billed_cost', 'count']);
});

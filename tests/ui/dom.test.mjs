import { test } from "node:test";
import { strict as A } from "node:assert";

// dom.mjs imports nothing DOM-bound at module load except inside esc(), so we
// can import the pure classifiers directly. esc() touches `document`, so it is
// exercised by the browser / e2e layer rather than node unit tests.
import { isNumCol, isMetricColumn } from "../../frontend/src/lib/dom.mjs";

test("isNumCol: metric + cost + count + comparison deltas", () => {
  A.equal(isNumCol("effective_cost", "effective_cost"), true);
  A.equal(isNumCol("billed_cost", "effective_cost"), true);
  A.equal(isNumCol("count", "effective_cost"), true);
  A.equal(isNumCol("effective_cost_previous", "effective_cost"), true);
  A.equal(isNumCol("effective_cost_delta", "effective_cost"), true);
  A.equal(isNumCol("effective_cost_delta_pct", "effective_cost"), true);
});

test("isNumCol: dimension columns are not numeric", () => {
  A.equal(isNumCol("provider", "effective_cost"), false);
  A.equal(isNumCol("service_name", "effective_cost"), false);
  A.equal(isNumCol("period", "effective_cost"), false);
});

test("isMetricColumn: cost columns + count", () => {
  A.equal(isMetricColumn("effective_cost"), true);
  A.equal(isMetricColumn("billed_cost"), true);
  A.equal(isMetricColumn("list_cost"), true);
  A.equal(isMetricColumn("count"), true);
  A.equal(isMetricColumn("provider"), false);
  A.equal(isMetricColumn("service_name"), false);
});

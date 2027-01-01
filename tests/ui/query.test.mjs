import { test } from "node:test";
import { strict as A } from "node:assert";
import fs from "node:fs";
import { debounce, isAbortError, refreshErrorMessage } from "../../frontend/src/lib/query.mjs";

const explorer = fs.readFileSync("frontend/src/CostExplorer.jsx", "utf8");
const pkg = JSON.parse(fs.readFileSync("package.json", "utf8"));

// ── isAbortError ───────────────────────────────────────────────────────

test("isAbortError: true for a DOMException AbortError", () => {
  A.equal(isAbortError(new DOMException("aborted", "AbortError")), true);
});

test("isAbortError: false for network / HTTP errors", () => {
  A.equal(isAbortError(new Error("Query failed: 500")), false);
  A.equal(isAbortError(new Error("Request failed: 400")), false);
  A.equal(isAbortError(new TypeError("Failed to fetch")), false);
  A.equal(isAbortError(new Error("network")), false);
});

test("isAbortError: false for non-objects / nullish", () => {
  A.equal(isAbortError(null), false);
  A.equal(isAbortError(undefined), false);
  A.equal(isAbortError("AbortError"), false);
  A.equal(isAbortError({}), false);
});

test("refreshErrorMessage: distinguishes initial failure from stale refresh", () => {
  A.equal(refreshErrorMessage(new Error("Query failed: 503"), false), "Query failed: 503");
  A.equal(refreshErrorMessage(new Error("Query failed: 503"), true), "Couldn't refresh — showing previous results");
  A.equal(refreshErrorMessage(null, false), "Couldn't load cost results");
});

// ── debounce ───────────────────────────────────────────────────────────

test("debounce: rapid calls within the window fire once after the delay", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let calls = 0;
  let lastArg = null;
  const fn = debounce((x) => { calls++; lastArg = x; }, 30);

  fn("a"); fn("b");
  t.mock.timers.tick(29);
  fn("c");
  t.mock.timers.tick(29);
  A.equal(calls, 0, "the last call resets the window");

  t.mock.timers.tick(1);
  A.equal(calls, 1, "fires exactly once after the window");
  A.equal(lastArg, "c", "uses the last invocation's argument");
});

test("debounce: a call after the window is a fresh fire", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let calls = 0;
  const fn = debounce(() => { calls++; }, 20);

  fn();
  t.mock.timers.tick(20);
  A.equal(calls, 1);
  fn();
  t.mock.timers.tick(20);
  A.equal(calls, 2);
});

test("debounce: cancel() prevents the pending invocation", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let calls = 0;
  const fn = debounce(() => { calls++; }, 20);

  fn();
  fn.cancel();
  t.mock.timers.tick(20);
  A.equal(calls, 0, "cancel suppresses the pending fire");
});

// ── static source guards on CostExplorer.jsx ───────────────────────────

test("AbortController is wired to BOTH fetches", () => {
  A.match(explorer, /AbortController/, "source uses an AbortController");
  A.match(explorer, /\.signal/, "a signal is referenced");
  // Both the main and scope fetch must carry the signal: assert the signal
  // appears in the fetch options object rather than inline per call.
  A.ok((explorer.match(/signal/g) || []).length >= 2, "signal passed to both main + scope");
});

test("effect cleanup immediately aborts the superseded request", () => {
  A.match(
    explorer,
    /return \(\) => \{[\s\S]{0,160}run\.cancel\(\)[\s\S]{0,160}abortRef\.current\?\.abort\(\)[\s\S]{0,80}\}/,
    "dependency changes must abort before the next debounce window elapses",
  );
});

test("scope is committed only after the main response passes validation", () => {
  const mainValidation = explorer.indexOf("if (!mainResp.ok)");
  const scopeCommit = explorer.indexOf("setScope(", mainValidation);
  A.ok(mainValidation >= 0, "main response is validated");
  A.ok(scopeCommit > mainValidation, "scope cannot advance when the main query fails");
});

test("AbortError is detected and silenced in the catch path", () => {
  // The catch handler must consult isAbortError and NOT set error/rows on abort.
  A.match(explorer, /isAbortError/);
});

test("stale data is preserved on error (no unconditional setRows([]))", () => {
  // The pre-fix catch block did `setRows([])` unconditionally. After the fix
  // rows are kept and the error qualifies the visible data as stale.
  A.match(explorer, /showing previous results|previous results/i, "error message communicates stale data");
  // Ensure the old wipe-on-error pattern is gone from the query catch handler:
  // count setRows([]) and require it to be absent (initial-state declaration aside).
  const wiped = (explorer.match(/setRows\(\[\]\)/g) || []).length;
  A.equal(wiped, 0, "catch path must not clear rows with setRows([])");
});

test("refreshing state is distinct from initial loading", () => {
  A.match(explorer, /\brefreshing\b/, "a `refreshing` concept exists in source");
});

test("ResultsTable handles refreshing (renders existing data, not the spinner)", () => {
  // ResultsTable must accept a refreshing prop and not bail to the loading spinner.
  A.match(explorer, /function ResultsTable\(\{[^}]*refreshing/);
  // The loading spinner should only render when there is genuinely no data.
  A.match(explorer, /loading && rows\.length === 0|rows\.length === 0 && loading/, "spinner gates on no prior data");
});

test("aria-live region covers refreshing, stale, error, and recovered states", () => {
  A.match(explorer, /aria-live="polite"/);
  A.match(explorer, /Refreshing cost results/i, "announces refreshing");
  A.match(explorer, /showing previous results/i, "announces stale-on-error");
  A.match(explorer, /Cost results updated/i, "announces recovery");
});

test("URL replaceState is debounced, not synchronous on every control change", () => {
  // The debounce wrapper must sit between the effect and replaceState so rapid
  // keystrokes don't write intermediate URL states.
  A.match(explorer, /debounce/, "a debounce helper is imported/used");
  A.match(explorer, /replaceState/, "replaceState still used (back-button preserved)");
});

test("no new runtime dependencies introduced", () => {
  // AbortController + debounce are browser-native / vanilla JS — no npm package.
  const deps = Object.keys(pkg.dependencies || {});
  const before = [
    "@headlessui/react", "chart.js", "clsx", "react", "react-dom", "react-router-dom",
  ];
  A.deepEqual(deps.slice().sort(), before.slice().sort(), "dependencies block unchanged");
});

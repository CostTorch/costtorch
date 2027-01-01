// Independent UX acceptance checks against realistic, deterministic HTTP fixtures.
// Run after `npm run ui:build`: node tests/browser/ux.mjs
// Keep a visual-review server open: node tests/browser/ux.mjs --serve
// Screenshots are optional: UX_SCREENSHOTS=/absolute/path node tests/browser/ux.mjs
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import {
  existsSync,
  readFileSync,
  mkdtempSync,
  mkdirSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, extname, resolve } from "node:path";
import { EventEmitter, once } from "node:events";
import { cleanupBrowser } from "./lifecycle.mjs";
import { BrowserCommandError, setBrowserViewport, waitForBrowserCondition } from "./readiness.mjs";
import { readyBrowserControl } from "./control-readiness.mjs";

const serveOnly = process.argv.includes("--serve");
const initialSchema = Promise.withResolvers();
if (serveOnly) initialSchema.resolve();
const key = "disposable-ux-browser-writer-key-".repeat(2);
let stagedProposal;
let validationCount = 0;
let sharedCharts = [];
let proposalDataRevision = 1;
let validationPolls = 0;
const state = {
  mode: serveOnly ? "demo" : "private",
  failQueries: false,
  failBreakdown: false,
  failDistinct: false,
  empty: false,
  failProposalSave: 0,
  interruptedValidation: false,
  exports: [],
  queries: [],
};
const dimensions = [
  {
    name: "provider",
    label: "Provider",
    type: "builtin",
    expression: "provider_name",
    revision: 1,
  },
  {
    name: "service",
    label: "Service",
    type: "builtin",
    expression: "service_name",
    revision: 1,
  },
  {
    name: "region",
    label: "Region",
    type: "builtin",
    expression: "region_name",
    revision: 1,
  },
  {
    name: "business_unit",
    label: "Business unit",
    type: "custom",
    fallback: "Unassigned",
    revision: 1,
    rules: [
      {
        conditions: [
          { column: "provider_name", op: "eq", value: "Amazon Web Services" },
        ],
        value: "Product engineering",
      },
    ],
  },
  {
    name: "extracted_team",
    label: "Extracted team",
    type: "custom",
    fallback: "Unassigned",
    revision: 3,
    rules: [
      {
        conditions: [],
        extract: { column: "resource_name", pattern: "team-(.*)" },
      },
    ],
  },
];
const providerRows = [
  {
    provider: "Amazon Web Services",
    service: "Elastic Compute Cloud",
    region: "Europe (Frankfurt)",
    business_unit: "Product engineering",
    cents: 1425067n,
  },
  {
    provider: "Microsoft Azure",
    service: "Azure Database for PostgreSQL",
    region: "West Europe",
    business_unit: "Shared infrastructure",
    cents: 893402n,
  },
  {
    provider: "Google Cloud",
    service: "BigQuery",
    region: "Europe West",
    business_unit: "Data platform",
    cents: 612345n,
  },
];
const baseSpec = {
  dimensions: ["provider"],
  metrics: ["effective_cost"],
  time_range: {
    start: "2026-04-01",
    end: "2026-10-01",
    granularity: "monthly",
  },
  comparison: { period: "month", offset_periods: 6 },
  include_time_series: true,
  sort: [{ column: "effective_cost", direction: "desc" }],
  limit: 10000,
};
const explorePath =
  "/explore?q=" + encodeURIComponent(JSON.stringify(baseSpec));
const legacySpec = { ...baseSpec, comparison: undefined };
const legacyExplorePath =
  "/explore?q=" + encodeURIComponent(JSON.stringify(legacySpec));
const browserNow = "2026-10-11T12:34:56Z";
const monthToDateRange = { start: "2026-10-01", end: "2026-10-12", granularity: "monthly" };
const monthToDateComparison = { period: "day", offset_periods: 11 };
const money = (cents) =>
  `${cents / 100n}.${(cents % 100n).toString().padStart(2, "0")}`;
const monthlyCents = (row, month, metric) =>
  row.cents + BigInt(month) * 5700n + (metric === "billed_cost" ? 10000n : 0n);
const priorCents = (cents, month) => (cents * (month % 2 ? 9n : 8n)) / 10n;
const periodCents = (row, metric) =>
  Array.from({ length: 6 }, (_, month) => monthlyCents(row, month, metric)).reduce(
    (sum, cents) => sum + cents,
    0n,
  );
const periodPriorCents = (row, metric) =>
  Array.from({ length: 6 }, (_, month) =>
    priorCents(monthlyCents(row, month, metric), month),
  ).reduce((sum, cents) => sum + cents, 0n);
const costText = (cents) =>
  "USD " + money(cents).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
function queryData(spec) {
  if (spec.distinct) {
    const dimension = spec.dimensions[0];
    const names = new Set(providerRows.map((row) => row[dimension] || "Platform"));
    const rows = Array.from(names, (name) => ({ [dimension]: name }));
    return { rows, row_count: rows.length };
  }
  const matches = (row, filter) =>
    !filter ||
    (filter.type === "and"
      ? filter.filters.every((item) => matches(row, item))
      : filter.op === "eq"
        ? row[filter.column] === filter.value
        : filter.op === "neq"
          ? row[filter.column] !== filter.value
          : filter.op === "in"
            ? filter.value.includes(row[filter.column])
            : !filter.value.includes(row[filter.column]));
  const selectedRows = providerRows.filter((row) => matches(row, spec.filters));
  const metrics = spec.metrics || ["effective_cost"];
  const metric = metrics.find((item) => item !== "count") || "effective_cost";
  const coverage = [
    {
      metric,
      status: "partial",
      input_rows: "1500",
      observed_rows: "1440",
      provider_semantics_verified: false,
    },
  ];
  if (state.empty)
    return { rows: [], row_count: 0, coverage: [], comparison_coverage: [] };
  const group = spec.dimensions?.[0];
  const groups = Map.groupBy(selectedRows, (row) => row[group] || "Platform");
  const sum = (rows, amount) => rows.reduce((total, row) => total + amount(row), 0n);
  const values = (value, previous) => ({
    [metric]: money(value),
    ...(spec.comparison
      ? {
          [`${metric}_previous`]: money(previous),
          [`${metric}_delta`]: money(value - previous),
          [`${metric}_delta_pct`]: previous === 0n
            ? null
            : money(((value - previous) * 10000n + previous / 2n) / previous),
        }
      : {}),
    billing_currency: "USD",
    count: "250",
  });
  let rows;
  if (!group)
    rows = [
      {
        ...values(
          selectedRows.reduce((sum, row) => sum + periodCents(row, metric), 0n),
          selectedRows.reduce((sum, row) => sum + periodPriorCents(row, metric), 0n),
        ),
        count: String(selectedRows.length * 500),
      },
    ];
  else if (spec.include_time_series === false)
    rows = Array.from(groups, ([name, members]) => ({
      [group]: name,
      ...values(sum(members, (row) => periodCents(row, metric)),
        sum(members, (row) => periodPriorCents(row, metric))),
      count: String(members.length * 500),
    }));
  else
    rows = Array.from({ length: 6 }, (_, month) =>
      Array.from(groups, ([name, members]) => ({
        [group]: name,
        period: `2026-${String(month + 4).padStart(2, "0")}-01`,
        ...values(
          sum(members, (row) => monthlyCents(row, month, metric)),
          sum(members, (row) => priorCents(monthlyCents(row, month, metric), month)),
        ),
        count: String(members.length * (month < 2 ? 84 : 83)),
      })),
    ).flat();
  return {
    rows,
    row_count: rows.length,
    coverage,
    comparison_coverage: coverage,
  };
}
async function body(request) {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  return chunks.length ? JSON.parse(Buffer.concat(chunks)) : {};
}
const server = createServer(async (request, response) => {
  const path = new URL(request.url, "http://localhost").pathname;
  response.setHeader("Cache-Control", "no-store");
  try {
    if (path.startsWith("/api/v1/")) {
      response.setHeader("Content-Type", "application/json");
      const writer = request.headers.authorization === "Bearer " + key;
      const reader = state.mode === "demo" || writer;
      let data;
      if (path.endsWith("/capabilities"))
        data = {
          mode: state.mode,
          role: writer ? "writer" : reader ? "reader" : null,
          can_read: reader,
          can_write: writer,
          can_edit: writer,
          can_publish: writer,
        };
      else if (path.endsWith("/health"))
        data = { status: "ok", version: "ux-review-fixture" };
      else if (!reader) {
        response.statusCode = 401;
        response.end(
          JSON.stringify({
            success: false,
            error: { message: "Unauthorized" },
          }),
        );
        return;
      } else if (path.endsWith("/schema")) {
        await initialSchema.promise;
        data = {
          columns: [
            { name: "provider_name", data_type: "text" },
            { name: "service_name", data_type: "text" },
            { name: "region_name", data_type: "text" },
          ],
          tag_keys: ["Team", "Environment"],
          metrics: ["effective_cost", "billed_cost"].map((name) => ({
            name,
            aggregation: "sum",
            datasets: ["CostAndUsage"],
          })),
        };
      } else if (path.endsWith("/dimensions")) data = { dimensions };
      else if (path.endsWith("/allocation-streams")) data = { streams: [] };
      else if (path.endsWith("/dimensions/validate"))
        data = { dimension: (await body(request)).dimension };
      else if (path.endsWith("/dimensions/preview")) {
        const { dimension } = await body(request);
        data = {
          dimension: { ...dimension, definition_hash: "reviewed-fixture-hash" },
          summary: {
            total_records: 1500,
            matched_records: 1200,
            fallback_records: 300,
            buckets: 2,
          },
          rows: [
            {
              [dimension.name]: "Product engineering",
              effective_cost: "85504.02",
              billing_currency: "USD",
              count: 1200,
            },
            {
              [dimension.name]: dimension.fallback,
              effective_cost: "24000.00",
              billing_currency: "USD",
              count: 300,
            },
          ],
        };
      } else if (path === "/api/v1/change-sets" && request.method === "GET") {
        assert.equal(new URL(request.url, "http://localhost").searchParams.get('status'), 'draft', 'Active drafts are selected on the server before limiting results');
        // List summaries omit asset definitions and validation evidence.
        data = stagedProposal?.status === 'draft' ? [{
          id: stagedProposal.id, revision: stagedProposal.revision, status: stagedProposal.status,
          title: stagedProposal.title, author: stagedProposal.author, updated_by: stagedProposal.updated_by,
        }] : [];
      } else if (path === "/api/v1/change-sets" && request.method === "POST") {
        const proposal = await body(request);
        stagedProposal = {
          id: 1,
          revision: 1,
          status: "draft",
          title: proposal.title,
          proposal,
          base_model: { dimensions, charts: [] },
          author: "writer",
          updated_by: "writer",
          data_revision: proposalDataRevision,
          events: [],
          validation: null,
        };
        data = stagedProposal;
      } else if (path === "/api/v1/change-sets/1") {
        if (request.method === "POST") {
          const edit = await body(request);
          const failure =
            state.failProposalSave || (!edit.proposal.title.trim() ? 422 : 0);
          if (failure) {
            state.failProposalSave = 0;
            response.statusCode = failure;
            response.end(
              JSON.stringify({
                success: false,
                error: {
                  message:
                    failure === 422
                      ? "Provide a title"
                      : "Service temporarily unavailable",
                },
              }),
            );
            return;
          }
          stagedProposal = {
            ...stagedProposal,
            title: edit.proposal.title,
            proposal: edit.proposal,
            revision: stagedProposal.revision + 1,
          };
        }
        data = { ...stagedProposal, data_revision: proposalDataRevision };
      } else if (path === "/api/v1/change-sets/1/validate") {
        validationCount += 1;
        stagedProposal.validation = {
          id: validationCount,
          revision: stagedProposal.revision,
          data_revision: proposalDataRevision,
          status: "passed",
          evidence: {
            charts: stagedProposal.proposal.charts.map((c) => ({
              chart: c.name,
              title: c.title,
              after: { ...queryData(c.spec), query: c.spec },
            })),
            impact: [],
          },
        };
        data = { id: validationCount, status: "running" };
      } else if (path.startsWith("/api/v1/validation-runs/")) {
        validationPolls += 1;
        if (state.interruptedValidation) {
          stagedProposal.validation = {
            ...stagedProposal.validation,
            status: "failed",
            error: "Validation was interrupted; validate again",
          };
          state.interruptedValidation = false;
        }
        data = stagedProposal.validation;
      } else if (path === "/api/v1/change-sets/1/commit") {
        const req = await body(request);
        assert.equal(req.validation_id, stagedProposal.validation.id);
        assert.equal(req.expected_revision, stagedProposal.revision);
        assert.equal(stagedProposal.validation.status, "passed");
        sharedCharts = stagedProposal.proposal.charts;
        dimensions.push(...stagedProposal.proposal.dimensions);
        stagedProposal = { ...stagedProposal, status: "committed" };
        data = { id: 1, change_set_id: 1 };
      } else if (path === "/api/v1/charts") data = sharedCharts;
      else if (path === "/api/v1/releases") data = [];
      else if (path.startsWith("/api/v1/charts/") && path.endsWith("/result")) {
        const name = decodeURIComponent(
          path.slice("/api/v1/charts/".length, -"/result".length),
        );
        const chart = sharedCharts.find((item) => item.name === name);
        assert.ok(
          chart,
          "Published chart must exist before opening its results",
        );
        data = {
          chart,
          result: { ...queryData(chart.spec), query: chart.spec },
        };
      } else if (path.endsWith("/query")) {
        const payload = await body(request);
        state.queries.push(payload);
        if (
          state.failQueries ||
          (state.failBreakdown &&
            payload.spec?.dimensions?.length &&
            payload.spec.include_time_series === false) ||
          (state.failDistinct && payload.spec?.distinct)
        ) {
          response.statusCode = 503;
          response.end(
            JSON.stringify({
              success: false,
              error: { message: "The data service is temporarily unavailable" },
            }),
          );
          return;
        }
        if (payload.format === "csv") {
          state.exports.push(payload);
          response.setHeader("Content-Type", "text/csv");
          const rows = queryData(payload.spec).rows;
          const columns = Object.keys(rows[0] || {});
          response.end(
            [columns.join(","), ...rows.map((row) => columns.map((column) => row[column]).join(","))].join("\n") + "\n",
          );
          return;
        }
        data = queryData(payload.spec);
      } else data = {};
      response.end(JSON.stringify({ success: true, data }));
      return;
    }
    const file =
      path === "/favicon.svg" || path.startsWith("/js/") || path.startsWith("/css/")
        ? resolve(process.env.COSTTORCH_UI_DIR || "ui", "." + path)
        : resolve(process.env.COSTTORCH_UI_DIR || "ui", "index.html");
    response.setHeader(
      "Content-Type",
      extname(file) === ".svg" ? "image/svg+xml" : extname(file) === ".js"
        ? "text/javascript"
        : extname(file) === ".css"
          ? "text/css"
          : "text/html",
    );
    response.end(readFileSync(file));
  } catch (error) {
    response.statusCode = 500;
    response.end(
      JSON.stringify({ success: false, error: { message: error.message } }),
    );
  }
});
server.listen(serveOnly ? Number(process.env.UX_PORT || 4173) : 0, "127.0.0.1");
await once(server, "listening");
const url = "http://127.0.0.1:" + server.address().port;
if (serveOnly) {
  console.log(`CostTorch UX fixture preview: ${url}${explorePath}`);
  console.log(
    "Synthetic multi-provider data; demo access. Rebuild ui/ to preview edits. Ctrl+C stops this server.",
  );
  await new Promise((resolve) => {
    process.once("SIGINT", resolve);
    process.once("SIGTERM", resolve);
  });
  await new Promise((resolve) => server.close(resolve));
  process.exit(0);
}

const binary =
  process.env.BROWSER_BIN ||
  [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/chromium",
    "/usr/bin/google-chrome",
  ].find(existsSync);
if (!binary) {
  server.close();
  throw new Error("Set BROWSER_BIN to an installed Chrome/Chromium executable");
}
const profile = mkdtempSync(join(tmpdir(), "costtorch-ux-browser-"));
const downloadPath = join(profile, "downloads");
mkdirSync(downloadPath);
const screenshotDir = process.env.UX_SCREENSHOTS;
if (screenshotDir) mkdirSync(screenshotDir, { recursive: true });
const sandboxFlags = process.getuid?.() === 0 ? ["--no-sandbox"] : [];
// A separate Unix process group lets cleanup stop this test's browser children
// without ever signaling another browser or user profile.
const ownProcessGroup = process.platform !== "win32";
const chrome = spawn(
  binary,
  [
    ...sandboxFlags,
    "--headless=new",
    "--remote-debugging-port=0",
    "--user-data-dir=" + profile,
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "about:blank",
  ],
  { stdio: "ignore", detached: ownProcessGroup },
);
let socket;
let sequence = 0;
const pending = new Map();
const downloads = new EventEmitter();
const browserErrors = [];
const layoutFailures = [];
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function command(method, params = {}) {
  const id = ++sequence;
  const result = new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(new Error("Browser command timed out: " + method));
    }, 10000);
    pending.set(id, {
      method,
      resolve: (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      reject: (error) => {
        clearTimeout(timer);
        reject(error);
      },
    });
  });
  socket.send(JSON.stringify({ id, method, params }));
  return result;
}
async function evaluate(expression) {
  const result = await command("Runtime.evaluate", {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.exceptionDetails)
    throw new Error(
      "Browser evaluation failed: " + JSON.stringify(result.exceptionDetails),
    );
  return result.result.value;
}
async function eventually(expression, reason = expression) {
  return waitForBrowserCondition(evaluate, expression, { reason });
}
async function clickText(text, selector = "button, a, summary") {
  const point = await evaluate(`(async () => {
    const {point} = await (${readyBrowserControl.toString()})(() => [...document.querySelectorAll(${JSON.stringify(selector)})].find(item => item.textContent.trim() === ${JSON.stringify(text)} && item.getClientRects().length), ${JSON.stringify(text)});
    return point;
  })()`);
  await command("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
  await command("Input.dispatchMouseEvent", {
    type: "mousePressed",
    button: "left",
    clickCount: 1,
    ...point,
  });
  await command("Input.dispatchMouseEvent", {
    type: "mouseReleased",
    button: "left",
    clickCount: 1,
    ...point,
  });
}
async function setField(label, value) {
  await evaluate(`(async () => {
    const {element} = await (${readyBrowserControl.toString()})(() => {
      const label = [...document.querySelectorAll('label')].find(item => item.textContent.trim() === ${JSON.stringify(label)} && item.getClientRects().length);
      return label && (document.getElementById(label.htmlFor) || label.querySelector('input,select,textarea'));
    }, ${JSON.stringify(label)});
    const prototype = element.tagName === 'SELECT' ? HTMLSelectElement.prototype : element.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(element, ${JSON.stringify(value)});
    element.dispatchEvent(new Event(element.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
  })()`);
}
async function setAriaField(label, value) {
  await evaluate(`(async () => {
    const {element} = await (${readyBrowserControl.toString()})(() => [...document.querySelectorAll('input,select,textarea')].find(item => item.getAttribute('aria-label') === ${JSON.stringify(label)} && item.getClientRects().length), ${JSON.stringify(label)});
    const prototype = element.tagName === 'SELECT' ? HTMLSelectElement.prototype : element.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(element, ${JSON.stringify(value)});
    element.dispatchEvent(new Event(element.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }));
  })()`);
}
async function signIn() {
  await eventually('document.body.innerText.includes("Private CostTorch")');
  await setField("API key", key);
  await clickText("Sign in");
  await eventually('document.body.innerText.includes("Amazon Web Services")');
}
async function viewport(width, height = 1000) {
  await setBrowserViewport(command, evaluate, width, height);
  await evaluate("window.scrollTo(0,0)");
}
async function screenshot(name) {
  if (!screenshotDir) return;
  // Chart.js animates for 300 ms; capture the settled values rather than an
  // intermediate bar height. This delay is absent from normal CI runs.
  await wait(400);
  const { data } = await command("Page.captureScreenshot", {
    format: "png",
    captureBeyondViewport: false,
  });
  writeFileSync(
    join(screenshotDir, name + ".png"),
    Buffer.from(data, "base64"),
  );
}
async function assertNoOverflow(context) {
  const dimensions = await evaluate(
    "({ width:innerWidth, scroll:document.documentElement.scrollWidth, body:document.body.scrollWidth })",
  );
  if (
    dimensions.scroll > dimensions.width + 1 ||
    dimensions.body > dimensions.width + 1
  )
    layoutFailures.push(
      `${context}: horizontal page overflow ${JSON.stringify(dimensions)}`,
    );
  const clipped =
    await evaluate(`(() => [...document.querySelectorAll('h1,h2,label,button,input,select')].filter(element => {
    if (!element.getClientRects().length || getComputedStyle(element).visibility === 'hidden') return false;
    const rect = element.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return false;
    if (element.closest('[role="dialog"]') || element.closest('table')) return false;
    return rect.left < -2 || rect.right > innerWidth + 2;
  }).map(element => ({ text:element.textContent.trim().slice(0,70), label:element.getAttribute('aria-label'), tag:element.tagName })))()`);
  if (clipped.length)
    layoutFailures.push(
      `${context}: critical controls/headings extend outside viewport: ${JSON.stringify(clipped)}`,
    );
}
async function chooseGroup(label, ariaLabel = "Group by") {
  await evaluate(
    `(() => { const input = [...document.querySelectorAll('input[role="combobox"]')].find(element => element.getAttribute('aria-label') === ${JSON.stringify(ariaLabel)} && element.getClientRects().length); if (!input) throw new Error('Grouping combobox missing'); input.focus(); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,${JSON.stringify(label)}); input.dispatchEvent(new Event('input',{bubbles:true})); })()`,
  );
  await eventually(
    `Array.from(document.querySelectorAll('[role="option"]')).some(element => element.textContent.trim() === ${JSON.stringify(label)})`,
  );
  await clickText(label, '[role="option"]');
}
async function openMobileEditor() {
  await evaluate(
    `(() => { const button = [...document.querySelectorAll('button')].find(element => /Edit view controls/.test(element.getAttribute('aria-label') || '') && element.getClientRects().length); if (!button) throw new Error('Mobile edit-view action missing'); button.click() })()`,
  );
  await eventually("Boolean(document.querySelector('[role=\"dialog\"]'))");
}

async function assertComparisonRequests(since, timeRange, comparison, context) {
  let queries;
  for (let attempt = 0; attempt < 100; attempt++) {
    queries = state.queries.slice(since).filter(({ spec }) => !spec.distinct);
    if (queries.length >= 3) break;
    await wait(100);
  }
  assert.equal(queries.length, 3, `${context} refreshes trend, breakdown, and scope`);
  assert.ok(queries.some(({ spec }) => spec.dimensions.length && spec.include_time_series === true), `${context} requests a trend`);
  assert.ok(queries.some(({ spec }) => spec.dimensions.length && spec.include_time_series === false), `${context} requests a full-period breakdown`);
  assert.ok(queries.some(({ spec }) => !spec.dimensions.length), `${context} requests the full scope`);
  for (const { spec } of queries) {
    assert.deepEqual(spec.time_range, timeRange, `${context} uses the same exclusive date window in every request`);
    assert.deepEqual(spec.comparison, comparison, `${context} compares every request with the preceding selected period`);
  }
}

async function assertPeriodBreakdown(group, metric) {
  const expected = queryData({ ...baseSpec, dimensions: [group], metrics: [metric], include_time_series: false }).rows;
  const actual = await evaluate(`Array.from(document.querySelectorAll('tbody tr')).map(row=>Array.from(row.querySelectorAll('td')).map(cell=>cell.innerText.trim()))`);
  assert.equal(actual.length, expected.length, "The breakdown has one row per group for the entire six-month period");
  assert.equal(await evaluate(`Array.from(document.querySelectorAll('thead th')).some(cell=>cell.textContent.trim().startsWith('Period'))`), false, "The period breakdown has no monthly period column");
  for (const row of expected) {
    const cells = actual.find((cells) => cells[0] === row[group]);
    assert.ok(cells, `Breakdown includes ${row[group]}`);
    assert.ok(cells.includes(costText(periodCents(providerRows.find((provider)=>provider[group]===row[group]), metric))), `${row[group]} shows its exact entire-period cost`);
    assert.ok(cells.includes("+" + row[`${metric}_delta_pct`] + "%"), `${row[group]} comparison is recalculated from period totals`);
  }
  return actual;
}

let testFailure;
try {
  const portFile = join(profile, "DevToolsActivePort");
  for (let attempt = 0; attempt < 100 && !existsSync(portFile); attempt++)
    await wait(100);
  const [port] = readFileSync(portFile, "utf8").split("\n");
  const targets = await fetch("http://127.0.0.1:" + port + "/json/list").then(
    (response) => response.json(),
  );
  socket = new WebSocket(
    targets.find((target) => target.type === "page").webSocketDebuggerUrl,
  );
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true });
    socket.addEventListener("error", reject, { once: true });
  });
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    if (message.method === "Runtime.exceptionThrown")
      browserErrors.push(message.params.exceptionDetails.text);
    if (message.method === "Browser.downloadProgress" && message.params.state !== "inProgress")
      downloads.emit("finished", message.params.state);
    if (!message.id) return;
    const item = pending.get(message.id);
    if (!item) return;
    pending.delete(message.id);
    if (message.error) item.reject(new BrowserCommandError(item.method, message.error));
    else item.resolve(message.result);
  });
  await command("Runtime.enable");
  await command("Page.enable");
  // Navigation can expose a document before its body exists. Exercise that
  // state in the real browser before loading the application fixture.
  await eventually("Boolean(document.body)");
  await evaluate("document.body?.remove()");
  const bodylessPoll = eventually('document.body.innerText.includes("Fixture document ready")')
    .then(() => null, (error) => error);
  await evaluate(`document.documentElement.appendChild(Object.assign(document.createElement('body'), {innerText: 'Fixture document ready'}))`);
  assert.equal(await bodylessPoll, null, "Navigation polling waits for the document body instead of throwing");
  // Destroy the context while Runtime.evaluate is awaiting a readiness Promise.
  const navigationPoll = eventually(`(async () => {
    if (!document.body.innerText.includes('Fixture navigation ready')) {
      window.fixtureReadinessPending = true;
      await new Promise(() => {});
    }
    return document.body.innerText.includes('Fixture navigation ready');
  })()`).then(() => null, (error) => error);
  await eventually("window.fixtureReadinessPending === true");
  await command("Page.navigate", { url: "data:text/html,<body>Fixture navigation ready</body>" });
  assert.equal(await navigationPoll, null, "Readiness polling survives navigation destroying its pending evaluation context");
  const directEvaluation = evaluate("window.fixtureActionPending = true; new Promise(() => {})")
    .then(() => null, (error) => error);
  await eventually("window.fixtureActionPending === true");
  await command("Page.navigate", { url: "data:text/html,<body>Fixture action navigation ready</body>" });
  const directFailure = await directEvaluation;
  assert.ok(directFailure instanceof BrowserCommandError, "Direct action evaluations still fail when navigation interrupts them");
  assert.equal(directFailure.method, "Runtime.evaluate");
  await eventually('document.body.innerText.includes("Fixture action navigation ready")');
  await evaluate(`window.fixtureEnterControls = () => {
    document.body.innerHTML = '<style>#fixture-enter-panel { width:300px; padding:20px; opacity:.2; transform:translateX(0); transition:opacity 200ms, transform 200ms; }</style><div id="fixture-enter-panel" data-enter data-transition><label for="fixture-enter-field">Fixture field</label><input id="fixture-enter-field"><button>Fixture action</button></div>';
    const panel = document.getElementById('fixture-enter-panel');
    window.fixtureControlsEntered = false;
    window.fixtureControlActedEarly = false;
    for (const event of ['input', 'click']) panel.addEventListener(event, () => { if (!window.fixtureControlsEntered) window.fixtureControlActedEarly = true; });
    panel.offsetHeight;
    setTimeout(() => {
      panel.style.opacity = '1';
      panel.style.transform = 'translateX(120px)';
      Promise.allSettled(panel.getAnimations().map(animation => animation.finished)).then(() => {
        panel.removeAttribute('data-enter');
        panel.removeAttribute('data-transition');
        window.fixtureControlsEntered = true;
      });
    }, 80);
  }; window.fixtureEnterControls()`);
  await setField('Fixture field', 'After entrance');
  assert.equal(await evaluate('window.fixtureControlActedEarly'), false, 'Field changes wait for the ancestor entrance transition to finish');
  await evaluate('window.fixtureEnterControls()');
  await clickText('Fixture action');
  assert.equal(await evaluate('window.fixtureControlActedEarly'), false, 'Clicks wait for ancestor entrance after the initial center appears stable');
  await command("Page.addScriptToEvaluateOnNewDocument", {
    source: `(() => {
      const OriginalDate = Date;
      const fixedNow = OriginalDate.parse(${JSON.stringify(browserNow)});
      window.Date = class extends OriginalDate {
        constructor(...args) { super(...(args.length ? args : [fixedNow])); }
        static now() { return fixedNow; }
      };
    })()`,
  });
  await command("Browser.setDownloadBehavior", {
    behavior: "allow",
    downloadPath,
    eventsEnabled: true,
  });
  // The fixed fixture clock cannot advance Chart.js animations. Exercise the
  // reduced-motion path so screenshots and keyboard tests see the final plot.
  await command("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }, { name: "prefers-color-scheme", value: "light" }] });
  await viewport(1440);
  await command("Page.navigate", { url: url + legacyExplorePath });
  await eventually('document.body.innerText.includes("Private CostTorch")');
  assert.deepEqual(
    await evaluate('({ now:Date.now(), iso:new Date().toISOString() })'),
    { now:Date.parse(browserNow), iso:new Date(browserNow).toISOString() },
    "The fixed fixture clock applies to the new application document",
  );
  await setField("API key", key);
  await clickText("Sign in");
  await eventually('document.body.innerText.includes("Amazon Web Services")');
  // Resolve the schema after the shared view's first query has rendered.
  initialSchema.resolve();
  await eventually('Boolean(document.querySelector(\'option[value="billed_cost"]\'))');
  // Count after the 250 ms refresh debounce, even if the schema arrives late.
  const schemaSettled = evaluate('new Promise(resolve => setTimeout(resolve, 350))');
  assert.equal(
    await evaluate('Boolean(document.querySelector(\'[aria-label="Data confidence"]\'))'),
    false,
    "Explore keeps the data confidence explanation outside its analysis flow",
  );
  await assertPeriodBreakdown("provider", "effective_cost");
  assert.ok(state.queries.some(({spec})=>spec.dimensions?.[0]==="provider"&&spec.include_time_series===false), "The breakdown requests an aggregate independently of the trend");
  assert.ok(state.queries.some(({spec})=>spec.dimensions?.[0]==="provider"&&spec.include_time_series===true), "The chart retains its time series query");
  assert.match(await evaluate('document.querySelector("canvas").closest("section").innerText'), /monthly trend/, "The chart identifies its time granularity");
  const overview = await evaluate(`document.querySelector('[aria-label="Cost overview"]').innerText`);
  assert.match(overview, /Apr 1.*Sep 30, 2026/);
  assert.ok(overview.includes(costText(providerRows.reduce((sum, row) => sum + periodPriorCents(row, "effective_cost"), 0n))));
  assert.ok(overview.includes("+" + costText(providerRows.reduce((sum, row) => sum + periodCents(row, "effective_cost") - periodPriorCents(row, "effective_cost"), 0n))));
  assert.equal(await evaluate(`document.fonts.ready.then(() => [...document.fonts].some(face => face.family.includes("Inter Variable") && face.status === "loaded"))`), true, "Inter loads from the embedded UI");
  const seriesPainted = index => `(() => {
    const canvas = document.querySelector("canvas");
    const swatch = document.querySelectorAll('[aria-label="Chart series legend"] button span:first-child')[${index}];
    const [r, g, b] = swatch.style.borderColor.match(/[0-9]+/g).map(Number);
    const pixels = canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height).data;
    for (let i = 0; i < pixels.length; i += 4) {
      if (pixels[i] === r && pixels[i + 1] === g && pixels[i + 2] === b && pixels[i + 3] === 255) return true;
    }
    return false;
  })()`;
  await eventually(seriesPainted(0), "The first provider's bars match its legend swatch");
  await evaluate(`document.querySelector('[aria-label="Hide Amazon Web Services"]').focus()`);
  for (const type of ["keyDown", "keyUp"]) {
    await command("Input.dispatchKeyEvent", { type, key: " ", code: "Space", windowsVirtualKeyCode: 32 });
  }
  await eventually(`document.querySelector('[aria-label="Show Amazon Web Services"]')?.getAttribute("aria-pressed") === "false"`);
  await eventually("!" + seriesPainted(0), "Keyboard activation hides the series on the canvas");
  // An OS change must repaint the chart without resetting the active analysis.
  const appearance = choice => evaluate(`document.querySelector('aside .appearance-picker input[value="${choice}"]').click()`);
  const scheme = value => command("Emulation.setEmulatedMedia", { features: [
    { name: "prefers-color-scheme", value }, { name: "prefers-reduced-motion", value: "reduce" },
  ] });
  const canvasColor = 'getComputedStyle(document.body).backgroundColor';
  const swatch = `document.querySelector('[aria-label="Chart series legend"] button span').style.borderColor`;
  await eventually('document.querySelector(\'aside .appearance-picker input[value="system"]\').checked');
  const lightSurface = await evaluate(canvasColor);
  const lightSeries = await evaluate(swatch);
  await scheme("dark");
  await eventually('matchMedia("(prefers-color-scheme: dark)").matches');
  await eventually(`${canvasColor} !== "${lightSurface}" && ${swatch} !== "${lightSeries}"`);
  await eventually(`document.querySelector('[aria-label="Show Amazon Web Services"]')?.getAttribute("aria-pressed") === "false"`);
  await eventually(seriesPainted(1), "Dark bars match the active legend swatch");
  await appearance("light");
  await eventually(`${canvasColor} === "${lightSurface}" && ${swatch} === "${lightSeries}"`);
  await eventually(seriesPainted(1), "Light bars match the active legend swatch");
  await appearance("dark");
  await scheme("light");
  await eventually(`${canvasColor} !== "${lightSurface}" && ${swatch} !== "${lightSeries}"`);
  assert.equal(await evaluate('localStorage.getItem("costtorch:appearance")'), "dark");
  await screenshot("explorer-dark-hidden");
  await appearance("system");
  await eventually(`${canvasColor} === "${lightSurface}" && ${swatch} === "${lightSeries}"`);
  assert.equal(await evaluate('localStorage.getItem("costtorch:appearance")'), null);
  await setAriaField("Filter breakdown rows", "Azure");
  await eventually('document.querySelectorAll("tbody tr").length === 1');
  assert.ok(await evaluate(`Boolean(document.querySelector('[aria-label="Show Amazon Web Services"]'))`), "Searching table rows preserves chart series visibility");
  await clickText("Show all", '[aria-label="Chart series legend"] button');
  await setAriaField("Filter breakdown rows", "");
  await eventually('document.querySelectorAll("tbody tr").length === 3');
  const movers = await evaluate(`Array.from(document.querySelectorAll('section[aria-labelledby="cost-changes"] li button')).map(button => button.getAttribute('aria-label'))`);
  assert.deepEqual(movers, providerRows.map((row) => `Inspect ${row.provider} change, +${costText(periodCents(row, "effective_cost") - periodPriorCents(row, "effective_cost"))}`));
  await schemaSettled;
  await assertComparisonRequests(0, baseSpec.time_range, baseSpec.comparison, "A legacy shared URL whose selected metric and dimension survived schema loading");
  await evaluate(`document.querySelector('section[aria-labelledby="cost-changes"] li button').click()`);
  await eventually('Boolean(document.querySelector(\'[role="dialog"] pre\'))');
  await clickText("Close", '[role="dialog"] button');
  await eventually("!document.querySelector('[role=\"dialog\"]')");
  await evaluate(`document.querySelector('thead th button').click()`);
  await eventually(`document.querySelector('tbody tr td').textContent.trim()==='Amazon Web Services'`);
  assert.deepEqual(await evaluate(`Array.from(document.querySelectorAll('tbody tr')).map(row=>row.querySelector('td').textContent.trim())`), ["Amazon Web Services", "Google Cloud", "Microsoft Azure"], "Sorting orders whole-period groups");
  await evaluate(`document.querySelector('button[aria-label="View details for Amazon Web Services"]').click()`);
  await eventually("Boolean(document.querySelector('[role=\"dialog\"] pre'))");
  assert.deepEqual(await evaluate(`JSON.parse(document.querySelector('[role="dialog"] pre').textContent)`), queryData({...baseSpec,include_time_series:false}).rows[0], "Row details expose the exact aggregate and aggregate comparison");
  await clickText("Close", '[role="dialog"] button');
  await eventually("!document.querySelector('[role=\"dialog\"]')");
  await clickText("Dates & display options", "summary");
  assert.equal(
    await evaluate('Array.from(document.querySelectorAll("label")).some(label => label.textContent.trim() === "Compare to previous period")'),
    false,
    "Desktop display options cannot disable previous-period comparison",
  );
  await setField("Chart granularity", "daily");
  await eventually('document.querySelector("canvas").closest("section").innerText.includes("daily trend")');
  await assertPeriodBreakdown("provider", "effective_cost");
  const dailyQueries = state.queries.filter(({spec})=>spec.time_range?.granularity==="daily"&&!spec.distinct);
  assert.ok(dailyQueries.length >= 3, "Changing chart granularity refreshes the trend, breakdown, and scope");
  for (const {spec} of dailyQueries) {
    assert.deepEqual(spec.comparison, baseSpec.comparison, "Changing chart granularity preserves the prior full-period comparison window");
  }
  await setField("Chart granularity", "monthly");
  await eventually('document.querySelector("canvas").closest("section").innerText.includes("monthly trend")');
  await assertPeriodBreakdown("provider", "effective_cost");
  const beforeDateLayout = state.queries.length;
  await clickText("By date", '[aria-label="Breakdown layout"] button');
  await eventually('new URLSearchParams(location.search).get("table") === "date"');
  const datedTable = 'table[aria-label="Cost breakdown by date"]';
  assert.deepEqual(await evaluate(`Array.from(document.querySelectorAll('${datedTable} time')).map(cell=>cell.dateTime)`), [
    "2026-04-01", "2026-05-01", "2026-06-01", "2026-07-01", "2026-08-01", "2026-09-01",
  ], "By date displays UTC months from the chart query");
  assert.deepEqual(await evaluate(`Array.from(document.querySelectorAll('${datedTable} tbody tr:first-child td')).map(cell=>cell.textContent.trim())`),
    Array.from({ length: 6 }, (_, month) => costText(monthlyCents(providerRows[0], month, "effective_cost"))),
    "By date presents each month's exact amount in the existing breakdown order");
  assert.equal(state.queries.length, beforeDateLayout, "Changing the breakdown layout does not make a new query");
  await clickText("Summary", '[aria-label="Breakdown layout"] button');
  await eventually('!new URLSearchParams(location.search).has("table")');
  await assertPeriodBreakdown("provider", "effective_cost");
  await clickText("Dates & display options", "summary");
  assert.deepEqual(
    await evaluate(
      `(() => { const label=[...document.querySelectorAll('label')].find(item=>item.textContent.trim()==='Metric'&&item.getClientRects().length); return [...document.getElementById(label.htmlFor).options].map(option=>option.value) })()`,
    ),
    ["effective_cost", "billed_cost"],
    "Canonical API dataset names must populate the metric selector",
  );
  assert.ok(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).some(button => button.textContent.trim() === "Sign out" && button.getClientRects().length)',
    ),
    "Desktop users must be able to sign out",
  );
  const chartTop = await evaluate(
    'document.querySelector("canvas")?.getBoundingClientRect().top',
  );
  assert.ok(
    chartTop > 0 && chartTop < 900,
    `Primary analysis must appear in the first desktop viewport; chart starts at ${chartTop}`,
  );
  await assertNoOverflow("Desktop explorer");
  await screenshot("explorer-desktop");
  if (screenshotDir) {
    await evaluate(`document.querySelector('tbody').closest('section').scrollIntoView({block:'center'})`);
    await screenshot("explorer-breakdown-desktop");
    await evaluate("window.scrollTo(0,0)");
  }

  const monthToDateOptions = await evaluate(`(() => {
    const label = [...document.querySelectorAll('label')].find(item => item.textContent.trim() === 'Period' && item.getClientRects().length);
    return [...document.getElementById(label.htmlFor).options].map(option => ({ value: option.value, label: option.textContent.trim() }));
  })()`);
  assert.ok(monthToDateOptions.some(option => option.value === "month-to-date" && option.label === "Month to date"), "The desktop period selector offers the current month through today");
  const monthToDateQueryStart = state.queries.length;
  await setField("Period", "month-to-date");
  await assertComparisonRequests(monthToDateQueryStart, monthToDateRange, monthToDateComparison, "Desktop month to date");
  await eventually('new URL(location.href).searchParams.get("preset") === "month-to-date"');
  const monthToDateUrl = await evaluate("location.href");
  const sharedMonthToDate = new URL(monthToDateUrl);
  const sharedMonthToDateSpec = JSON.parse(sharedMonthToDate.searchParams.get("q"));
  assert.deepEqual(sharedMonthToDateSpec.time_range, monthToDateRange, "The shared URL includes the UTC month start through an exclusive tomorrow");
  assert.deepEqual(sharedMonthToDateSpec.comparison, monthToDateComparison, "The shared URL retains the immediately preceding equal-length period");
  const reloadQueryStart = state.queries.length;
  await command("Page.reload");
  await signIn();
  await assertComparisonRequests(reloadQueryStart, monthToDateRange, monthToDateComparison, "Reloading the shared month-to-date URL");
  assert.equal(await evaluate(`(() => {
    const label = [...document.querySelectorAll('label')].find(item => item.textContent.trim() === 'Period' && item.getClientRects().length);
    return document.getElementById(label.htmlFor).value;
  })()`), "month-to-date", "Reloading preserves the selected month-to-date preset");
  await screenshot("explorer-month-to-date-desktop");

  assert.deepEqual(await evaluate(`[...document.querySelectorAll('[aria-label="Main navigation"] a')].map(link => link.textContent.trim())`), ["Cost Explorer", "Published charts", "Ingestion", "Dimensions"]);
  await clickText("Published charts", 'a[href="/charts"]');
  await eventually('location.pathname === "/charts" && document.querySelector("h1")?.textContent === "Published charts"');
  assert.equal(await evaluate("document.title"), "CostTorch — Published charts");
  await assertNoOverflow("Published charts");

  await command("Page.navigate", { url: monthToDateUrl });
  await signIn();
  await viewport(390);
  await openMobileEditor();
  await viewport(768);
  await eventually(`!document.querySelector('[role="dialog"]')`);
  await viewport(390);
  await openMobileEditor();
  assert.equal(await evaluate('Array.from(document.querySelectorAll(\'[role="dialog"] label\')).some(label => label.textContent.trim() === "Compare to previous period")'), false, "The mobile editor cannot disable previous-period comparison");
  assert.equal(await evaluate(`(() => {
    const label = [...document.querySelectorAll('[role="dialog"] label')].find(item => item.textContent.trim() === 'Period');
    const select = document.getElementById(label.htmlFor);
    return select.value === 'month-to-date' && [...select.options].some(option => option.value === 'month-to-date' && option.textContent.trim() === 'Month to date');
  })()`), true, "The mobile period selector offers and restores month to date");
  const mobilePriorQueryStart = state.queries.length;
  await setField("Period", "last-month");
  await assertComparisonRequests(mobilePriorQueryStart, { start: "2026-09-11", end: "2026-10-11", granularity: "monthly" }, { period: "month", offset_periods: 1 }, "Changing the mobile period");
  const calendarMonthQueryStart = state.queries.length;
  await setField("Period", "previous-calendar-month");
  await assertComparisonRequests(calendarMonthQueryStart, { start: "2026-09-01", end: "2026-10-01", granularity: "monthly" }, { period: "month", offset_periods: 1 }, "Previous calendar month");
  const mobileMonthToDateQueryStart = state.queries.length;
  await setField("Period", "month-to-date");
  await assertComparisonRequests(mobileMonthToDateQueryStart, monthToDateRange, monthToDateComparison, "Mobile month to date");
  assert.equal(await evaluate(`(() => {
    const value = text => { const label = [...document.querySelectorAll('[role="dialog"] label')].find(item => item.textContent.trim() === text); return document.getElementById(label.htmlFor).value; };
    return value('Start') === '2026-10-01' && value('End (exclusive)') === '2026-10-12';
  })()`), true, "The mobile date fields include today and display tomorrow as the exclusive end");
  await screenshot("explorer-month-to-date-mobile");
  await clickText("Done", '[role="dialog"] button');
  await eventually("!document.querySelector('[role=\"dialog\"]')");
  await clickText("", 'button[aria-label="Open navigation"]');
  await eventually("Boolean(document.querySelector('[role=\"dialog\"]'))");
  await clickText("Dimensions", '[role="dialog"] a');
  await eventually('location.pathname === "/dimensions" && !document.querySelector(\'[role="dialog"]\')');
  await clickText("History", 'a[href="/dimensions/history"]');
  await eventually('location.pathname === "/dimensions/history" && document.body.innerText.includes("Publication history")');
  await viewport(320);
  await assertNoOverflow("320px publication history");
  await viewport(1440);
  await command("Page.navigate", { url: url + explorePath });
  await signIn();

  await setField("Metric", "billed_cost");
  await eventually(
    'document.querySelector("canvas")?.getAttribute("aria-label").includes("Billed Cost")',
  );
  const priorBreakdown = await assertPeriodBreakdown("provider", "billed_cost");
  const priorScope = await evaluate(`document.querySelector('[aria-label="Cost overview"]')?.innerText`);
  assert.ok(priorScope?.includes(costText(providerRows.reduce((sum,row)=>sum+periodCents(row,"billed_cost"),0n))), "The overview reflects the complete selected period");
  state.failBreakdown = true;
  await chooseGroup("Service");
  await setField("Metric", "effective_cost");
  await eventually(
    'Array.from(document.querySelectorAll(\'[role="alert"]\')).some(element => element.textContent.toLowerCase().includes("previous results"))',
  );
  assert.match(
    await evaluate(
      'document.querySelector("canvas")?.getAttribute("aria-label")',
    ),
    /Billed Cost.*Provider/,
    "Failed grouping refresh must retain the previous result labels",
  );
  assert.deepEqual(await evaluate(`Array.from(document.querySelectorAll('tbody tr')).map(row=>Array.from(row.querySelectorAll('td')).map(cell=>cell.innerText.trim()))`), priorBreakdown, "A failed breakdown refresh retains prior aggregate rows even when trend and scope requests succeed");
  assert.equal(await evaluate(`document.querySelector('[aria-label="Cost overview"]')?.innerText`), priorScope, "A failed breakdown refresh cannot advance the overview");
  assert.equal(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button => button.textContent.trim() === "Export CSV" && button.getClientRects().length)?.disabled',
    ),
    true,
    "Stale views cannot be exported as if they reflect current controls",
  );
  assert.equal(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button => button.textContent.trim() === "Save view" && button.getClientRects().length)?.disabled',
    ),
    true,
    "Stale views cannot be saved as if they reflect current controls",
  );
  await screenshot("explorer-failed-refresh");
  state.failBreakdown = false;
  await setField("Metric", "billed_cost");
  await clickText("Retry");
  await eventually(
    'document.querySelector("canvas")?.getAttribute("aria-label").includes("Service")',
  );
  await assertPeriodBreakdown("service", "billed_cost");
  const [download] = await Promise.all([
    once(downloads, "finished", { signal: AbortSignal.timeout(10000) }),
    clickText("Export CSV"),
  ]);
  assert.equal(download[0], "completed", "Chrome finished writing the CSV download");
  assert.equal(
    state.exports.at(-1)?.spec.dimensions[0],
    "service",
    "Export must use the current grouping",
  );
  assert.equal(
    state.exports.at(-1)?.spec.metrics[0],
    "billed_cost",
    "Export must use the current metric",
  );
  assert.equal(state.exports.at(-1)?.spec.include_time_series, false, "CSV exports the same entire-period breakdown as the table");
  const exportedCsv = readFileSync(join(downloadPath, "costtorch-export.csv"), "utf8");
  assert.match(exportedCsv, /billing_currency/, "Export must produce a usable CSV download");
  assert.equal(exportedCsv.trim().split("\n").length, 4, "CSV contains one aggregate row per group");
  assert.ok(exportedCsv.includes(money(periodCents(providerRows[0], "billed_cost"))), "CSV preserves the exact entire-period total");
  assert.equal(exportedCsv.split("\n")[0].split(",").includes("period"), false, "CSV has no monthly period column");

  await clickText("Filters");
  state.failDistinct = true;
  await clickText("Add filter");
  await chooseGroup("Provider", "Filter dimension");
  await clickText("Select values…");
  await eventually(
    'document.body.innerText.includes("Couldn’t load filter values")',
  );
  state.failDistinct = false;
  await clickText("Retry values");
  await eventually(
    'Array.from(document.querySelectorAll(\'[role="option"]\')).some(option => option.textContent.trim() === "Microsoft Azure")',
  );
  await clickText("Microsoft Azure", '[role="option"]');
  await command("Input.dispatchKeyEvent", {
    type: "keyDown",
    key: "Escape",
    code: "Escape",
    windowsVirtualKeyCode: 27,
  });
  await eventually(`document.activeElement?.getAttribute('aria-haspopup') === 'listbox' && document.activeElement.textContent.trim() === 'Microsoft Azure'`, "Escape returns focus to the filter value trigger");
  await eventually(
    'document.querySelector("tbody")?.innerText.includes("Azure Database for PostgreSQL") && !document.querySelector("tbody")?.innerText.includes("Elastic Compute Cloud")',
  );
  await clickText("View", "tbody button");
  await eventually("Boolean(document.querySelector('[role=\"dialog\"]'))");
  assert.match(
    await evaluate("document.querySelector('[role=\"dialog\"]').innerText"),
    /Azure Database for PostgreSQL/,
    "Row details must identify the selected result",
  );
  await command("Input.dispatchKeyEvent", {
    type: "keyDown",
    key: "Escape",
    code: "Escape",
    windowsVirtualKeyCode: 27,
  });
  await eventually("!document.querySelector('[role=\"dialog\"]')");
  state.failBreakdown = true;
  await clickText("Microsoft Azure", 'button[aria-haspopup="listbox"]');
  await clickText("Microsoft Azure", '[role="option"]');
  await clickText("Google Cloud", '[role="option"]');
  await command("Input.dispatchKeyEvent", {
    type: "keyDown",
    key: "Escape",
    code: "Escape",
    windowsVirtualKeyCode: 27,
  });
  await eventually('Array.from(document.querySelectorAll(\'[role="alert"]\')).some(element => element.textContent.toLowerCase().includes("previous results"))');
  assert.match(await evaluate('document.querySelector("tbody").innerText'), /Azure Database for PostgreSQL/, "A failed filter refresh retains the previous filtered results");
  const retainedFilterScope = await evaluate('Array.from(document.querySelectorAll("p")).find(element => element.textContent.startsWith("Results scope:"))?.textContent');
  assert.match(retainedFilterScope || "", /Results scope:.*Provider.*Microsoft Azure/, "The retained results identify their last successful provider filter");
  assert.doesNotMatch(retainedFilterScope, /Google Cloud/, "The failed draft provider filter cannot relabel retained results");
  await screenshot("explorer-failed-filter-refresh");
  state.failBreakdown = false;
  await clickText("Retry");
  await eventually('document.querySelector("tbody")?.innerText.includes("BigQuery") && !document.querySelector("tbody")?.innerText.includes("Azure Database for PostgreSQL")');
  assert.equal(await evaluate('Array.from(document.querySelectorAll("p")).some(element => element.textContent.startsWith("Results scope:"))'), false, "A successful refresh clears the retained-scope qualification");
  await clickText("", 'button[aria-label="Remove filter"]');
  await eventually(
    'document.querySelector("tbody")?.innerText.includes("Elastic Compute Cloud")',
  );

  await clickText("Save view");
  await eventually("Boolean(document.querySelector('[role=\"dialog\"]'))");
  await command("Input.dispatchKeyEvent", {
    type: "keyDown",
    key: "Escape",
    code: "Escape",
    windowsVirtualKeyCode: 27,
  });
  await eventually("!document.querySelector('[role=\"dialog\"]')");
  assert.match(
    await evaluate("document.activeElement?.textContent"),
    /Save view/,
    "Closing a modal must restore focus to its trigger",
  );
  await clickText("Save view");
  await setField("View name", "Monthly service review");
  await clickText("Save view", '[role="dialog"] button');
  await eventually("!document.querySelector('[role=\"dialog\"]')");
  assert.ok(
    await evaluate(
      'localStorage.getItem("costtorch:saved-views").includes("Monthly service review")',
    ),
    "Saved views must persist in this browser",
  );

  const viewsTriggerLabel = 'button[aria-label="My views"] > span:not([aria-hidden])';
  await evaluate(`Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText: async (value) => { window.copiedViewLink = value; } },
  })`);
  await clickText("My views", viewsTriggerLabel);
  await clickText("Copy view link");
  await eventually('document.querySelector(\'section[aria-label="My views"] [role="status"]\')?.textContent === "View link copied."');
  const copiedViewLink = new URL(await evaluate('window.copiedViewLink'));
  assert.equal(copiedViewLink.pathname, '/explore');
  const copiedSpec = JSON.parse(copiedViewLink.searchParams.get('q'));
  assert.deepEqual(copiedSpec.dimensions, ['service']);
  assert.deepEqual(copiedSpec.metrics, ['billed_cost']);
  assert.equal(copiedViewLink.search, await evaluate('JSON.parse(localStorage.getItem("costtorch:saved-views"))[0].searchParams'));

  await evaluate(`Object.defineProperty(navigator, 'clipboard', { configurable: true, value: undefined })`);
  await clickText("Copy view link");
  await eventually(`(() => {
    const field = document.querySelector('input[aria-label="View link"]');
    return field && document.activeElement === field && field.selectionEnd === field.value.length;
  })()`);
  assert.equal(await evaluate(`document.querySelector('input[aria-label="View link"]').value`), copiedViewLink.href);
  await command("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await eventually('!document.querySelector(\'section[aria-label="My views"]\')');
  assert.match(await evaluate('document.activeElement.textContent'), /My views/);

  for (const width of [768, 390, 320]) {
    await viewport(width);
    await assertNoOverflow(`${width}px explorer`);
    await screenshot(`explorer-${width}`);
    await clickText("My views", viewsTriggerLabel);
    await eventually(`(() => {
      const panel = document.querySelector('section[aria-label="My views"]')?.getBoundingClientRect();
      return panel?.width > 0 && panel.left >= 0 && panel.right <= innerWidth;
    })()`, `${width}px sharing panel fits the viewport`);
    await command("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await eventually('!document.querySelector(\'section[aria-label="My views"]\')');
    if (width < 640) {
      const cards = await evaluate(`Array.from(document.querySelectorAll('ul[aria-label="Cost breakdown results"] article')).map(card=>card.innerText)`);
      assert.equal(cards.length, 3, `${width}px mobile breakdown shows one card per whole-period group`);
      for (const row of providerRows) assert.ok(cards.some(card=>card.includes(row.service)&&card.includes(costText(periodCents(row,"billed_cost")))), `${width}px mobile cards show exact entire-period costs`);
      if (screenshotDir) {
        await evaluate(`document.querySelector('ul[aria-label="Cost breakdown results"]').closest('section').scrollIntoView({block:'start'})`);
        await screenshot(`explorer-breakdown-${width}`);
      }
      await clickText("View details", 'ul[aria-label="Cost breakdown results"] button');
      await eventually("Boolean(document.querySelector('[role=\"dialog\"] pre'))");
      const mobileDetail = await evaluate(`JSON.parse(document.querySelector('[role="dialog"] pre').textContent)`);
      assert.equal(Object.hasOwn(mobileDetail, "period"), false, `${width}px mobile details contain an entire-period result`);
      assert.equal(mobileDetail.billed_cost, money(periodCents(providerRows.find(row=>row.service===mobileDetail.service), "billed_cost")), `${width}px mobile details preserve the exact aggregate`);
      await clickText("Close", '[role="dialog"] button');
      await eventually("!document.querySelector('[role=\"dialog\"]')");
      await openMobileEditor();
      assert.equal(await evaluate('Array.from(document.querySelectorAll(\'[role="dialog"] label\')).some(label => label.textContent.trim() === "Compare to previous period")'), false, `${width}px mobile controls cannot disable comparison`);
      assert.ok(
        !(
          await evaluate(
            "document.querySelector('[role=\"dialog\"]').innerText",
          )
        ).match(/Changes apply live[\s\S]*\nApply$/),
        "Live changes must not end with a misleading Apply action",
      );
      await screenshot(`explorer-controls-${width}`);
      await command("Input.dispatchKeyEvent", {
        type: "keyDown",
        key: "Escape",
        code: "Escape",
        windowsVirtualKeyCode: 27,
      });
      await eventually("!document.querySelector('[role=\"dialog\"]')");
    }
  }
  await clickText("By date", '[aria-label="Breakdown layout"] button');
  await eventually(`!!document.querySelector('${datedTable}')`);
  await assertNoOverflow("320px date breakdown");
  assert.equal(await evaluate(`(() => { const region = document.querySelector('${datedTable}').parentElement; return region.scrollWidth > region.clientWidth; })()`), true, "The dates scroll inside the table at a narrow viewport");
  await clickText("Summary", '[aria-label="Breakdown layout"] button');
  await viewport(390);
  await evaluate('document.documentElement.style.fontSize="32px"');
  await assertNoOverflow("390px explorer at 200% text");
  await screenshot("explorer-390-text-200");
  await evaluate('document.documentElement.style.fontSize=""');

  await viewport(1440);
  await evaluate(
    "history.pushState({}, '', '/dimensions'); window.dispatchEvent(new PopStateEvent('popstate'))",
  );
  await eventually('document.body.innerText.includes("Business unit")');
  assert.equal(
    await evaluate(
      'Array.from(document.querySelectorAll("input")).some(input => input.placeholder === "business_unit" && input.getClientRects().length)',
    ),
    false,
    "Dimensions must open a library before a blank builder",
  );
  await screenshot("dimensions-library-desktop");
  const advancedBefore = JSON.stringify(
    dimensions.find((item) => item.name === "extracted_team"),
  );
  await clickText("Inspect rules");
  await eventually('document.body.innerText.includes("Advanced definition")');
  assert.equal(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).some(button => /Continue to preview|Test on cost data|Save draft/.test(button.textContent))',
    ),
    false,
    "Advanced definitions must not enter a lossy visual editor",
  );
  await clickText("View saved definition");
  assert.match(
    await evaluate(
      "document.querySelector('pre[aria-label=\"Saved dimension definition\"]').textContent",
    ),
    /team-\(\.\*\)/,
    "Inspecting an advanced definition must preserve the original extraction",
  );
  await clickText("Back to dimensions");
  assert.equal(
    JSON.stringify(dimensions.find((item) => item.name === "extracted_team")),
    advancedBefore,
    "Inspection must not mutate the stored advanced definition",
  );
  await clickText("New grouping");
  await clickText("Back to dimensions");
  assert.equal(
    await evaluate("Boolean(document.querySelector('[role=\"dialog\"]'))"),
    false,
    "Unchanged drafts should return to the library without a discard prompt",
  );
  await clickText("New grouping");
  await setField("Display label", "Unsaved review draft");
  await clickText("Back to dimensions");
  await eventually(
    'document.body.innerText.includes("Discard draft changes?")',
  );
  assert.match(
    await evaluate("document.activeElement.textContent"),
    /Keep editing/,
    "Discard confirmation should initially focus the non-destructive action",
  );
  await clickText("Keep editing");
  await eventually("!document.querySelector('[role=\"dialog\"]')");
  assert.equal(
    await evaluate(
      'Array.from(document.querySelectorAll("input")).some(input => input.value === "Unsaved review draft")',
    ),
    true,
    "Keeping a draft must retain entered values",
  );
  assert.match(
    await evaluate("document.activeElement.textContent"),
    /Back to dimensions/,
    "Cancelling discard should restore the initiating control",
  );
  await clickText("Back to dimensions");
  await clickText("Discard changes");
  await eventually('document.body.innerText.includes("Group by dimension")');
  await eventually("!document.querySelector('[role=\"dialog\"]')");
  await clickText("New grouping");
  await eventually(
    'Array.from(document.querySelectorAll("input")).some(input => input.placeholder === "business_unit")',
  );
  assert.equal(
    await evaluate(
      'Array.from(document.querySelectorAll("input")).some(input => input.value === "Unsaved review draft")',
    ),
    false,
    "A discarded draft must not leak into the next new grouping",
  );
  await clickText("Back to dimensions");
  await viewport(390);
  await evaluate('document.documentElement.style.fontSize="32px"');
  await assertNoOverflow("390px dimension library at 200% text");
  await screenshot("dimensions-library-390-text-200");
  await evaluate('document.documentElement.style.fontSize=""');
  await viewport(1440);
  await clickText("New grouping");
  await eventually(
    'Array.from(document.querySelectorAll("input")).some(input => input.placeholder === "business_unit")',
  );
  await setField("Name", "review_group");
  await setField("Display label", "Review grouping");
  await setField("Element name", "Product engineering");
  await evaluate(
    `(() => { const input=document.querySelector('input[aria-label="Match value"]'); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,'Amazon Web Services'); input.dispatchEvent(new Event('input',{bubbles:true})); })()`,
  );
  assert.notEqual(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button => button.textContent.includes("Save draft"))?.disabled',
    ),
    false,
    "Untested dimensions cannot be applied",
  );
  await clickText("Continue to preview");
  await eventually(
    'Array.from(document.querySelectorAll("button")).some(button => button.textContent.trim() === "Test on cost data")',
  );
  assert.equal(
    await evaluate("document.activeElement.tagName"),
    "H2",
    "Keyboard focus should follow the transition to preview",
  );
  await clickText("Test on cost data");
  await eventually('document.body.innerText.includes("Test results")');
  assert.equal(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button => button.textContent.includes("Save draft"))?.disabled',
    ),
    false,
    "Successful preview enables apply for a writer",
  );
  await clickText("Back to definition");
  await setField("Display label", "Changed after preview");
  assert.notEqual(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button => button.textContent.includes("Save draft"))?.disabled',
    ),
    false,
    "Editing a tested draft must invalidate its preview",
  );
  for (const width of [768, 390, 320]) {
    await viewport(width);
    await assertNoOverflow(`${width}px dimension builder`);
    await screenshot(`dimensions-builder-${width}`);
  }
  await viewport(1440);
  await clickText("Continue to preview");
  await eventually(
    'Array.from(document.querySelectorAll("button")).some(button => button.textContent.trim() === "Test on cost data")',
  );
  assert.equal(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button => button.textContent.includes("Save draft"))?.disabled',
    ),
    true,
    "Changed drafts require a fresh preview",
  );
  await clickText("Test on cost data");
  await eventually(
    'Array.from(document.querySelectorAll("button")).find(button => button.textContent.includes("Save draft"))?.disabled === false',
  );
  await clickText("Save draft");
  await eventually(
    'document.body.innerText.includes("Promote draft")',
  );
  assert.ok(
    stagedProposal.proposal.dimensions.some(
      (item) => item.name === "review_group",
    ),
    "Staging persists the reviewed draft",
  );
  assert.equal(
    dimensions.some((item) => item.name === "review_group"),
    false,
    "Staging must not publish dimensions",
  );
  await eventually('document.body.innerText.includes("Ready")');
  assert.equal(await evaluate('location.pathname'), '/dimensions/drafts/1', 'Saved drafts open in Dimensions');
  assert.equal(await evaluate('document.title'), 'CostTorch — Dimensions');
  assert.equal(await evaluate(`Array.from(document.querySelectorAll('[aria-label="Main navigation"] a')).some(a=>a.textContent.trim()==="Proposals")`), false, 'Main navigation has no approval-oriented Proposals tab');
  await clickText('Drafts', 'a');
  await eventually('location.pathname === "/dimensions/drafts" && document.body.innerText.includes("draft")');
  await eventually('Array.from(document.querySelectorAll("a")).some(a=>a.getAttribute("href")==="/dimensions/drafts/1")');
  await screenshot('dimension-drafts-list');
  await evaluate(`history.pushState({}, '', '/proposals/1?source=agent#results'); window.dispatchEvent(new PopStateEvent('popstate'))`);
  await eventually('location.pathname === "/dimensions/drafts/1" && document.body.innerText.includes("Promote draft")');
  assert.equal(await evaluate('location.search+location.hash'), '?source=agent#results', 'Old agent draft links preserve their context');
  state.failProposalSave = 503;
  await setField("Draft name", "Reviewed team analysis");
  await eventually('document.body.innerText.includes("Draft not saved")');
  await clickText('Published', 'a');
  assert.equal(await evaluate('location.pathname'), '/dimensions/drafts/1', 'Navigation cannot discard edits after a failed save');
  assert.equal(await evaluate('Array.from(document.querySelectorAll("input")).find(input=>input.value==="Reviewed team analysis")?.value'), 'Reviewed team analysis', 'Blocked navigation preserves local draft edits');
  await eventually('document.body.innerText.includes("Your edits are not saved yet")');
  await clickText('Cost Explorer', 'a');
  assert.equal(await evaluate('location.pathname'), '/dimensions/drafts/1', 'Sidebar navigation also preserves unsaved edits');
  assert.equal(
    await evaluate(
      'document.body.innerText.includes("Someone changed this draft")',
    ),
    false,
    "Network save failures must preserve edits without reporting a collaboration conflict",
  );
  await clickText("Retry save");
  await eventually(
    'document.body.innerText.includes("Revision 2") && document.body.innerText.includes("Ready")',
  );
  assert.equal(
    stagedProposal.title,
    "Reviewed team analysis",
    "Retry saves the same preserved edits",
  );
  await clickText('Drafts', 'a');
  await eventually('location.pathname === "/dimensions/drafts"');
  await eventually(`Boolean(document.querySelector('a[href="/dimensions/drafts/1"]'))`);
  await evaluate(`document.querySelector('a[href="/dimensions/drafts/1"]').click()`);
  await eventually('location.pathname === "/dimensions/drafts/1" && document.body.innerText.includes("Ready")');
  await clickText('Use the in-app assistant');
  await setField('Analysis request', 'Group weekly costs by product');
  await eventually('Array.from(document.querySelectorAll("button")).find(button=>button.textContent.trim()==="Ask assistant")?.disabled === false');
  await clickText('Advanced definition');
  await setAriaField('Draft JSON', '{"unfinished":');
  await eventually('document.body.innerText.includes("Use definition to save your JSON edits")');
  await setField('Draft name', 'An edit that must preserve pending JSON');
  await eventually('document.body.innerText.includes("Use definition or discard your JSON edits before editing these fields")');
  assert.equal(await evaluate(`document.querySelector('textarea[aria-label="Draft JSON"]').value`), '{"unfinished":', 'Structured edits cannot overwrite unapplied JSON');
  assert.equal(await evaluate('Array.from(document.querySelectorAll("button")).find(button=>button.textContent.trim()==="Ask assistant").disabled'), true, 'The optional assistant cannot overwrite unapplied JSON');
  assert.equal(await evaluate('Array.from(document.querySelectorAll("button")).find(button=>button.textContent.trim()==="Promote draft").disabled'), true, 'Unapplied advanced edits cannot accidentally promote the saved definition');
  await clickText('Published', 'a');
  assert.equal(await evaluate('location.pathname'), '/dimensions/drafts/1', 'Navigation also preserves unapplied JSON edits');
  await clickText('Discard edits and reload');
  await eventually('document.body.innerText.includes("Ready") && !document.body.innerText.includes("Your edits are not saved yet")');
  await setAriaField('Draft JSON', JSON.stringify(stagedProposal.proposal));
  await clickText('Use definition');
  await eventually('Array.from(document.querySelectorAll("button")).find(button=>button.textContent.trim()==="Promote draft")?.disabled === false');
  await clickText('Drafts', 'a');
  await eventually(`location.pathname === "/dimensions/drafts" && Boolean(document.querySelector('a[href="/dimensions/drafts/1"]'))`);
  await evaluate(`document.querySelector('a[href="/dimensions/drafts/1"]').click()`);
  await eventually('location.pathname === "/dimensions/drafts/1" && document.body.innerText.includes("Ready")');
  await setField("Draft name", "");
  await eventually(
    'document.body.innerText.includes("Definition needs correction")',
  );
  assert.equal(
    await evaluate(
      'document.body.innerText.includes("Someone changed this draft")',
    ),
    false,
    "Invalid definitions must remain editable without reload",
  );
  await setField("Draft name", "Reviewed team analysis");
  await eventually(
    'document.body.innerText.includes("Ready") && !document.body.innerText.includes("Draft not saved")',
  );
  const validationsBeforeIngestion = validationCount;
  proposalDataRevision += 1;
  for (
    let attempt = 0;
    attempt < 100 && validationCount === validationsBeforeIngestion;
    attempt++
  )
    await wait(100);
  assert.ok(
    validationCount > validationsBeforeIngestion,
    "New data must automatically invalidate and refresh validation",
  );
  await eventually('document.body.innerText.includes("Ready")');
  stagedProposal.validation = {
    ...stagedProposal.validation,
    status: "running",
  };
  state.interruptedValidation = true;
  await eventually(
    'document.body.innerText.includes("Validation was interrupted")',
  );
  assert.ok(
    validationPolls > 0,
    "Workspace polls validation jobs so interrupted work can recover",
  );
  await clickText("Validate results");
  await eventually('document.body.innerText.includes("Ready")');
  await clickText("Add rule");
  await setAriaField("Rule 2 condition 1 field", "tag:Team");
  await setAriaField("Rule 2 condition 1 comparison", "in");
  await setAriaField("Rule 2 condition 1 value", '["Platform, Shared","Data"]');
  await setAriaField("Rule 2 result mode", "source");
  await setAriaField("Rule 2 source", "tag:Team");
  await eventually('document.body.innerText.includes("Ready")');
  assert.deepEqual(
    stagedProposal.proposal.dimensions[0].rules[1].conditions[0].value,
    ["Platform, Shared", "Data"],
    "List controls must preserve commas inside members",
  );
  assert.equal(
    stagedProposal.proposal.dimensions[0].rules[1].value_from,
    "tag:Team",
    "Source rule edits must persist",
  );
  await setAriaField("Rule 2 result mode", "extract");
  await setAriaField("Rule 2 source", "resource_name");
  await setAriaField("Rule 2 extraction pattern", "team-(.*)");
  await eventually('document.body.innerText.includes("Ready")');
  assert.deepEqual(
    stagedProposal.proposal.dimensions[0].rules[1].extract,
    { column: "resource_name", pattern: "team-(.*)", group: 1 },
    "Extraction controls preserve complete typed settings",
  );
  stagedProposal.validation.evidence.impact = [
    {
      dimension: "review_group",
      metric: "effective_cost",
      before: null,
      after: { rows: [] },
      coverage: {
        metric: "effective_cost",
        positive_amount: "9007199254740993.03",
        credit_amount: "-2.01",
        net_amount: "9007199254740991.02",
        records: "4",
        unassigned_positive_amount: "3.01",
        unassigned_credit_amount: "-2.01",
        unassigned_net_amount: "1.00",
        unassigned_records: "1",
        fallback_records: "1",
        missing_value_records: "0",
      },
    },
  ];
  await clickText("Impact");
  await eventually(
    'document.body.innerText.includes("25.00% of records unassigned") && document.body.innerText.includes("9007199254740993.03") && document.body.innerText.includes("-2.01")',
  );
  await clickText("Changes");
  await eventually(
    'document.body.innerText.includes("Before:") && document.body.innerText.includes("After:") && document.body.innerText.includes("capture 1 from resource_name")',
  );
  await evaluate(
    `(() => { const buttons=[...document.querySelectorAll('button')].filter(b=>b.textContent.trim()==='Add AND condition');buttons[1].click() })()`,
  );
  await eventually(
    'Array.from(document.querySelectorAll("input")).some(i=>i.getAttribute("aria-label")==="Rule 2 condition 2 field")',
  );
  await evaluate(
    `(() => { const buttons=[...document.querySelectorAll('button')].filter(b=>b.textContent.trim()==='Remove condition');buttons.at(-1).click() })()`,
  );
  await evaluate(
    `(() => { const buttons=[...document.querySelectorAll('button')].filter(b=>b.textContent.trim()==='Remove rule');buttons[1].click() })()`,
  );
  await eventually('document.body.innerText.includes("Ready")');
  assert.equal(
    stagedProposal.proposal.dimensions[0].rules.length,
    1,
    "Rule and condition removal persists without JSON editing",
  );
  await clickText("Results");
  for (const width of [1440, 390, 320]) {
    await viewport(width);
    await assertNoOverflow(`${width}px proposal workspace`);
    await screenshot(`proposal-workspace-${width}`);
  }
  await viewport(390);
  await evaluate('document.documentElement.style.fontSize="32px"');
  await assertNoOverflow("390px proposal at 200% text");
  await evaluate('document.documentElement.style.fontSize=""');
  await viewport(1440);
  stagedProposal = {
    ...stagedProposal,
    revision: stagedProposal.revision + 1,
    title: "Agent refinement",
    proposal: { ...stagedProposal.proposal, title: "Agent refinement" },
  };
  await eventually(
    'document.body.innerText.includes("Someone changed this draft")',
  );
  await clickText("Reload current draft");
  await eventually(
    'document.body.innerText.includes("Agent refinement") && document.body.innerText.includes("Ready")',
  );
  await clickText("Promote draft");
  await eventually(
    'document.body.innerText.includes("Published to your organization")',
  );
  assert.equal(sharedCharts.length, 1, "Commit must publish the chart");
  assert.ok(
    dimensions.some((item) => item.name === "review_group"),
    "Commit must publish its dimension",
  );
  await clickText(`Open ${sharedCharts[0].title}`);
  await eventually(
    'location.pathname.startsWith("/charts/") && document.body.innerText.includes("result rows") && [...document.querySelectorAll("a")].some(a=>a.getAttribute("href")==="/charts" && a.textContent.trim()==="← Published charts")',
  );
  assert.ok(
    await evaluate('Boolean(document.querySelector("canvas"))'),
    "Published chart must render from the shared result endpoint",
  );
  await clickText("← Published charts");
  await eventually(
    `document.body.innerText.includes(${JSON.stringify(sharedCharts[0].title)})`,
  );
  await evaluate(`history.pushState({}, '', '/dimensions/drafts'); window.dispatchEvent(new PopStateEvent('popstate'))`);
  await eventually('document.body.innerText.includes("No active drafts")');
  assert.equal(await evaluate('Array.from(document.querySelectorAll("a")).some(a=>a.getAttribute("href")==="/dimensions/drafts/1")'), false, 'Promoted drafts leave the active drafts list');
  for (const width of [1440,390,320]) {
    await viewport(width);
    await assertNoOverflow(`${width}px dimension drafts`);
    await screenshot(`dimension-drafts-${width}`);
  }
  await viewport(1440);
  stagedProposal = {
    ...stagedProposal,
    status: 'draft',
    title: 'Agent chart draft',
    proposal: { ...stagedProposal.proposal, title: 'Agent chart draft', dimensions: [] },
    validation: null,
  };
  await eventually('document.body.innerText.includes("Agent chart draft")');
  await evaluate(`document.querySelector('a[href="/dimensions/drafts/1"]').click()`);
  await eventually('location.pathname === "/dimensions/drafts/1" && document.body.innerText.includes("Agent chart draft")');
  assert.equal(stagedProposal.proposal.dimensions.length, 0, 'Externally staged chart-only drafts remain accessible');
  await clickText('Drafts', 'a');
  await eventually('location.pathname === "/dimensions/drafts"');
  await clickText('New dimension');
  await eventually('location.pathname==="/dimensions" && document.body.innerText.includes("Define the grouping")');
  await clickText('Back to dimensions');
  await eventually('document.body.innerText.includes("Group by dimension")');

  await evaluate(
    "history.pushState({}, '', '/dimensions'); window.dispatchEvent(new PopStateEvent('popstate'))",
  );
  await eventually('document.body.innerText.includes("Group by dimension")');
  await clickText("Sign out");
  await eventually('document.body.innerText.includes("Private CostTorch")');
  await setField("API key", key);
  await clickText("Sign in");
  await eventually('document.body.innerText.includes("Group by dimension")');
  await viewport(390);
  await clickText("", 'button[aria-label="Open navigation"]');
  await eventually("Boolean(document.querySelector('[role=\"dialog\"]'))");
  await eventually(
    `(() => { const button=[...document.querySelectorAll('[role="dialog"] button')].find(button=>button.textContent.trim()==='Sign out'); if(!button) return false; const rect=button.getBoundingClientRect(); return rect.left >= 24 && button.contains(document.elementFromPoint(rect.left+rect.width/2,rect.top+rect.height/2)) })()`,
    "Mobile sign-out is visible and can receive pointer input",
  );
  await screenshot("mobile-navigation");
  await clickText("Sign out", '[role="dialog"] button');
  await eventually('document.body.innerText.includes("Private CostTorch")');
  assert.equal(
    await evaluate("Boolean(document.querySelector('[role=\"dialog\"]'))"),
    false,
    "Mobile sign-out should close navigation and show the sign-in form",
  );
  await viewport(1440);
  state.mode = "demo";
  await command("Page.navigate", { url: url + "/dimensions" });
  await eventually('document.body.innerText.includes("Read-only")');
  await clickText("New grouping");
  assert.notEqual(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button => button.textContent.includes("Save draft"))?.disabled',
    ),
    false,
    "Demo drafts cannot be applied",
  );

  state.empty = true;
  await command("Page.navigate", { url: url + explorePath });
  await eventually(
    'document.body.innerText.toLowerCase().includes("no costs")',
  );
  assert.ok(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).some(button => /reset|clear|date|retry/i.test(button.textContent) && button.getClientRects().length)',
    ),
    "No-result views must provide a recovery action",
  );
  await screenshot("explorer-empty");
  state.empty = false;
  state.failQueries = true;
  await command("Page.navigate", { url: url + explorePath });
  await eventually(
    'document.body.innerText.includes("couldn’t load") || document.body.innerText.includes("unavailable")',
  );
  state.failQueries = false;
  await clickText("Retry");
  await eventually('document.body.innerText.includes("Amazon Web Services")');

  const aws = providerRows[0];
  const otherAwsServices = Array.from({ length: 50 }, (_, i) => ({
    ...aws, service: `Storage service ${i + 1}`, cents: 123456n + BigInt(i),
  }));
  providerRows.push(...otherAwsServices);
  const providerFilter = { type: "condition", column: "provider", op: "in", value: ["Amazon Web Services", "Microsoft Azure"] };
  const regionFilter = { type: "condition", column: "region", op: "neq", value: "Europe West" };
  const drillSpec = { ...baseSpec, filters: { type: "and", filters: [providerFilter, regionFilter] } };
  await command("Page.navigate", { url: url + "/explore?q=" + encodeURIComponent(JSON.stringify(drillSpec)) });
  await eventually('document.querySelector("tbody")?.innerText.includes("Microsoft Azure")');
  await setAriaField("Filter breakdown rows", "Amazon");
  await clickText("Amazon Web Services", "tbody button");
  await eventually('document.querySelector("tbody")?.innerText.includes("Elastic Compute Cloud")');
  const groupNames = "Array.from(document.querySelectorAll('tbody tr > :first-child'), cell => cell.innerText.trim()).sort()";
  const firstPage = await evaluate(groupNames);
  assert.equal(firstPage.length, 50);
  await clickText("Next rows", '[aria-label="Breakdown row pages"] button');
  await eventually('document.querySelectorAll("tbody tr").length === 1');
  const secondPage = await evaluate(groupNames);
  assert.deepEqual([...firstPage, ...secondPage].sort(), [aws, ...otherAwsServices].map(row => row.service).sort(), "Every service of the selected provider is reachable");
  const selectedProvider = { ...providerFilter, op: "eq", value: "Amazon Web Services" };
  const selectedService = { type: "condition", column: "service", op: "eq", value: secondPage[0] };
  function assertDrillQuery(dimension, filters) {
    const request = state.queries.findLast(({ spec }) => !spec.distinct && spec.dimensions.length && !spec.include_time_series);
    assert.deepEqual(request.spec.dimensions, [dimension]);
    assert.deepEqual(request.spec.time_range, baseSpec.time_range);
    assert.equal(request.spec.filters.type, "and");
    const byColumn = (a, b) => a.column.localeCompare(b.column);
    assert.deepEqual(request.spec.filters.filters.toSorted(byColumn), filters.toSorted(byColumn));
  }
  assertDrillQuery("service", [selectedProvider, regionFilter]);
  await setField("Drill down to", "business_unit");
  await clickText("By date", '[aria-label="Breakdown layout"] button');
  await clickText(secondPage[0], 'table[aria-label="Cost breakdown by date"] tbody button');
  await eventually('document.querySelector("tbody")?.innerText.includes("Product engineering")');
  assert.deepEqual(await evaluate(groupNames), ["Product engineering"], "The next click uses the chosen custom dimension");
  assertDrillQuery("business_unit", [selectedProvider, regionFilter, selectedService]);
  await evaluate("history.back()");
  await eventually('document.querySelector("tbody")?.innerText.includes("Elastic Compute Cloud")');
  assertDrillQuery("service", [selectedProvider, regionFilter]);
  await command("Page.reload");
  await eventually(`(() => {
    const label = [...document.querySelectorAll('label')].find(item => item.textContent.trim() === 'Drill down to' && item.getClientRects().length);
    return label && document.getElementById(label.htmlFor)?.value === 'business_unit' && document.querySelector('tbody')?.innerText.includes('Elastic Compute Cloud');
  })()`, "Reloading preserves the chosen next dimension for Service");
  await evaluate("history.forward()");
  await eventually('document.querySelector("tbody")?.innerText.includes("Product engineering")');
  assertDrillQuery("business_unit", [selectedProvider, regionFilter, selectedService]);
  assert.deepEqual(
    browserErrors,
    [],
    "Browser must have no uncaught JavaScript errors",
  );
  assert.deepEqual(
    layoutFailures,
    [],
    "Responsive and enlarged-text layouts must not clip critical content",
  );
  console.log(
    "Real Chrome UX: automatic preceding-period comparison, legacy shared URLs, month-to-date desktop/mobile/share/reload, chart and history navigation, whole-period breakdown, independent chart granularity, aggregate sorting/details/mobile/export, stale filter scope recovery, analysis hierarchy, modal focus, 1440/768/390/320 layouts, 200% text, dimension staging, durable proposal edits, save error recovery, data revision refresh, interrupted validation recovery, rule/source/extraction editing, readable diffs, exact assignment coverage, agent handoff, atomic chart publication, desktop logout, read-only and empty/error recovery passed",
  );
} catch (error) {
  testFailure = error;
  throw error;
} finally {
  initialSchema.resolve();
  await cleanupBrowser({
    chrome,
    ownProcessGroup,
    socket,
    server,
    profile,
    testFailure,
    captureScreenshot: () => screenshot("last-state"),
  });
}

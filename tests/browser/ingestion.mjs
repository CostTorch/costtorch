// Real browser ingestion acceptance against deterministic source lifecycle fixtures.
// Run after ui:build; --serve opens the same fixture for independent visual QA.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve } from "node:path";
import { cleanupBrowser } from "./lifecycle.mjs";
import { BrowserCommandError, setBrowserViewport, waitForBrowserCondition } from "./readiness.mjs";
import { readyBrowserControl } from "./control-readiness.mjs";

const serveOnly = process.argv.includes("--serve");
const key = "disposable-ingestion-reader-key-".repeat(2);
const exact = "9007199254740993";
const state = {
  mode: "demo",
  failSources: false,
  failImports: false,
  emptySources: false,
  holdAws: false,
  held: [],
  requests: [],
  unauthorized: 0,
  writer: false,
  manageSources: false,
  profilesEmpty: false,
  failConnection: false,
  failCreate: false,
  created: [],
  readOnlySources: [],
  writes: [],
  scanNumber: 18,
  scanReads: 0,
  holdScan: false,
  s3Runs: [],
};
const timestamp = "2026-10-11T12:00:00Z";
function run(id, fields = {}) {
  return {
    id,
    dataset: "cost_and_usage",
    status: "success",
    records_total: exact,
    records_ingested: exact,
    records_deduped: "0",
    records_rejected: "0",
    records_replaced: "0",
    focus_version_detected: "1.2",
    focus_version_declared: "1.3",
    created_at: timestamp,
    started_at: timestamp,
    completed_at: timestamp,
    delivery_id: "90",
    replayed: false,
    active: true,
    processing_error: null,
    ...fields,
  };
}
const awsRuns = [
  run("302", { status: "partial_success", records_total: "9007199254740995", records_rejected: "2" }),
  run("301", { records_ingested: "0", records_deduped: exact, replayed: true }),
];
const olderRuns = [
  run("300", { status: "failed", records_total: null, records_ingested: null, records_deduped: null, records_rejected: null, records_replaced: null, focus_version_declared: null, delivery_id: null, active: null }),
  run("299", { status: "running", records_total: null, records_ingested: null, records_deduped: null, records_rejected: null, records_replaced: null, completed_at: null, focus_version_declared: null, delivery_id: null, active: null }),
];
const azureRun = run("201", {
  dataset: "contract_commitment", records_total: "17", records_ingested: "17",
  focus_version_detected: "1.3", focus_version_declared: null, delivery_id: null, active: null,
});
const azureFailure = run("202", {
  dataset: "contract_commitment", status: "failed", records_total: null,
  records_ingested: "0", records_deduped: "0", records_rejected: null,
  focus_version_detected: "1.3", focus_version_declared: null, delivery_id: null, active: null,
  processing_error: {
    code: "input_unreadable", message: "The FOCUS export could not be decoded.",
    next_step: "Provide a valid CSV or JSON Lines export using a new file name.",
  },
});
function source(id, name, fields = {}) {
  return {
    id, name, connector: "file", status: "active", watermark: null,
    created_at: timestamp, updated_at: timestamp, import_count: "0",
    records_ingested: "0", last_import: null, ...fields,
  };
}
const sources = [
  source("11", "AWS daily export", { import_count: "4", records_ingested: exact, last_import: awsRuns[0] }),
  source("22", "Azure contracts", { status: "paused", import_count: "2", records_ingested: "17", last_import: azureFailure }),
  source("33", "GCP billing periods"),
  source("44", "Very long provider-aware financial export source " + "account-namespace-".repeat(8)),
];
const s3Connection = {
  profile_id: "operator-storage", endpoint: "https://storage.example", region: "eu-central-1", auth_method: "server_environment",
  bucket: "focus-exports", prefix: "daily/", enabled: true, poll_interval_seconds: 300, settle_delay_seconds: 60,
  expected_drop_interval_seconds: null, strict_mode: false, focus_version_declared: null, expected_dataset: null,
  last_checked_at: null, last_connected_at: null, last_new_object_at: null, last_imported_at: null, next_poll_at: null, last_connection_error: null,
};
function completeFixtureScan(selected) {
  const sync = selected.latest_sync;
  const partial = sync.id === "20";
  sync.status = partial ? "partial" : "completed";
  sync.completed_at = timestamp;
  sync.objects_found = "2";
  sync.objects_imported = sync.id === "19" ? "1" : "0";
  sync.objects_skipped = partial || sync.id === "19" ? "1" : "2";
  sync.objects_failed = partial ? "1" : "0";
  sync.processing_error = partial ? { code: "files_failed", message: "One file could not be imported.", next_step: "Review the file's import details and provide a corrected FOCUS file using a new object key." } : null;
  selected.connection.last_new_object_at = timestamp;
  selected.connection.last_imported_at = timestamp;
  if (sync.id === "19") state.s3Runs.unshift(run("401", { records_total: "17", records_ingested: "17", object_key: "daily/2026-10-11.csv.gz", source_object_id: "91", sync_run_id: "19" }));
  if (partial) state.s3Runs.unshift(run("402", { status: "failed", records_total: null, records_ingested: "0", records_deduped: null, records_rejected: null, object_key: "daily/malformed.jsonl", source_object_id: "92", sync_run_id: "20", processing_error: azureFailure.processing_error }));
  selected.import_count = String(state.s3Runs.length);
  selected.records_ingested = "17";
  selected.last_import = state.s3Runs[0];
  selected.files_with_processing_issues = "1";
}
async function requestBody(request) {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  return chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : {};
}
function answer(response, data, status = 200) {
  response.statusCode = status;
  response.end(JSON.stringify(status >= 200 && status < 300
    ? { success: true, data }
    : { success: false, error: { message: "Ingestion service temporarily unavailable" } }));
}
function projectSource(source, writer) {
  return { ...source, can_manage_source: writer && source.can_manage_source !== false };
}
const server = createServer(async (request, response) => {
  const parsed = new URL(request.url, "http://localhost");
  const path = parsed.pathname;
  response.setHeader("Cache-Control", "no-store");
  if (path.startsWith("/api/v1/")) {
    response.setHeader("Content-Type", "application/json");
    state.requests.push({ path, method: request.method, query: parsed.search });
    const signedIn = request.headers.authorization === "Bearer " + key;
    const reader = state.mode === "demo" || signedIn;
    const writer = state.mode === "private" && signedIn && state.writer;
    if (path === "/api/v1/capabilities") {
      answer(response, { mode: state.mode, role: writer ? "writer" : reader ? "reader" : null,
        can_read: reader, can_write: writer, can_edit: writer, can_publish: writer, can_manage_ingestion_sources: writer && state.manageSources });
    } else if (path === "/api/v1/health") {
      answer(response, { status: "ok", version: "ingestion-browser-fixture" });
    } else if (!reader) {
      state.unauthorized += 1;
      answer(response, null, 401);
    } else if (path === "/api/v1/ingestion/connection-profiles") {
      answer(response, { profiles: state.profilesEmpty ? [] : [{ id: "operator-storage", label: "Approved object storage", endpoint: "https://storage.example", region: "eu-central-1", allow_http: false, auth_method: "server_credentials" }] });
    } else if (request.method !== "GET") {
      if (!writer) { answer(response, null, 403); return; }
      const payload = await requestBody(request);
      state.writes.push({ path, method: request.method, payload });
      if (path === "/api/v1/ingestion/sources" && request.method === "POST") {
        if (state.failCreate) { answer(response, null, 503); return; }
        const created = source("55", payload.name, { connector: "s3", connection: { ...s3Connection, ...payload.config }, latest_sync: null });
        state.created.push(created);
        answer(response, projectSource(created, writer));
      } else if (path.endsWith("/test")) {
        const error = state.failConnection ? { code: "storage_access", message: "The storage profile could not list the bucket.", next_step: "Grant list and read access for this bucket and folder prefix." } : null;
        const connected = state.created[0].connection;
        connected.last_checked_at = timestamp;
        connected.last_connection_error = error;
        if (!error) connected.last_connected_at = timestamp;
        connected.list_access_verified = !error;
        connected.object_read_access_verified = null;
        answer(response, { status: error ? "failed" : "connected", checked_at: timestamp, error, list_access_verified: !error, object_read_access_verified: null });
      } else if (path.endsWith("/sync")) {
        const existing = state.created[0].latest_sync;
        const upgrade = existing?.status === "queued" && existing.trigger === "scheduled" && !state.created[0].connection.enabled;
        if (!upgrade) state.scanNumber += 1;
        state.scanReads = 0;
        const id = upgrade ? existing.id : String(state.scanNumber);
        const status = id === "20" ? "running" : "queued";
        state.created[0].latest_sync = { id, status, trigger: "manual", started_at: status === "running" ? timestamp : null, completed_at: null, objects_found: null, objects_imported: null, objects_skipped: null, objects_failed: null, processing_error: null };
        answer(response, { sync_id: id, status }, 202);
      } else if (request.method === "PATCH") {
        state.created[0].connection.enabled = payload.enabled;
        state.created[0].status = payload.enabled ? "active" : "paused";
        answer(response, projectSource(state.created[0], writer));
      } else answer(response, null, 404);
    } else if (path === "/api/v1/ingestion/sources") {
      if (state.failSources) answer(response, null, 503);
      else if (state.emptySources) answer(response, { sources: [], next_after: null });
      else answer(response, parsed.searchParams.get("after") === "0"
        ? { sources: sources.slice(0, 2).map((source) => projectSource(source, writer)), next_after: "22" }
        : { sources: [...sources.slice(2), ...state.created, ...state.readOnlySources].map((source) => projectSource(source, writer)), next_after: null });
    } else if (/^\/api\/v1\/ingestion\/sources\/\d+$/.test(path)) {
      const selected = [...sources, ...state.created, ...state.readOnlySources].find((source) => source.id === path.split("/").at(-1));
      if (state.failSources) { answer(response, null, 503); return; }
      if (selected?.id === "55" && ["queued", "running"].includes(selected.latest_sync?.status)) {
        if (state.holdScan) {
          const held = { response, data: selected, aborted: false, scan: true };
          response.on("close", () => { if (!response.writableEnded) held.aborted = true; });
          state.held.push(held);
          return;
        }
        if (selected.connection.enabled || selected.latest_sync.trigger === "manual") {
          state.scanReads += 1;
          if (state.scanReads === 2) { selected.latest_sync.status = "running"; selected.latest_sync.started_at = timestamp; }
          if (state.scanReads >= 3) completeFixtureScan(selected);
        }
      }
      answer(response, selected ? projectSource(selected, writer) : null, selected ? 200 : 404);
    } else if (/^\/api\/v1\/ingestion\/sources\/\d+\/imports$/.test(path)) {
      if (state.failImports) answer(response, null, 503);
      else if (path.includes("/11/")) {
        const data = parsed.searchParams.get("before") === "0"
          ? { imports: awsRuns, next_before: "301" }
          : { imports: olderRuns, next_before: null };
        if (state.holdAws) {
          const held = { response, data, aborted: false };
          response.on("close", () => { if (!response.writableEnded) held.aborted = true; });
          state.held.push(held);
        } else answer(response, data);
      } else if (path.includes("/22/")) answer(response, { imports: [azureFailure, azureRun], next_before: null });
      else if (path.includes("/55/")) answer(response, { imports: state.s3Runs, next_before: null });
      else answer(response, { imports: [], next_before: null });
    } else answer(response, {});
    return;
  }
  const file = path === "/favicon.svg" || path.startsWith("/js/") || path.startsWith("/css/")
    ? resolve("ui", "." + path) : resolve("ui/index.html");
  response.setHeader("Content-Type", extname(file) === ".svg" ? "image/svg+xml" : extname(file) === ".js"
    ? "text/javascript" : extname(file) === ".css" ? "text/css" : "text/html");
  response.end(readFileSync(file));
});
server.listen(serveOnly ? Number(process.env.INGESTION_PORT || 4174) : 0, "127.0.0.1");
await once(server, "listening");
const url = "http://127.0.0.1:" + server.address().port;
if (serveOnly) {
  console.log(`CostTorch ingestion fixture: ${url}/ingestion`);
  await new Promise((resolve) => { process.once("SIGINT", resolve); process.once("SIGTERM", resolve); });
  await new Promise((resolve) => server.close(resolve));
  process.exit(0);
}

const binary = process.env.BROWSER_BIN || [
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/chromium", "/usr/bin/google-chrome",
].find(existsSync);
if (!binary) {
  server.close();
  throw new Error("Set BROWSER_BIN to an installed Chrome/Chromium executable");
}
const profile = mkdtempSync(join(tmpdir(), "costtorch-ingestion-browser-"));
const screenshotDir = process.env.INGESTION_SCREENSHOTS;
if (screenshotDir) mkdirSync(screenshotDir, { recursive: true });
const ownProcessGroup = process.platform !== "win32";
const chrome = spawn(binary, [
  ...(process.getuid?.() === 0 ? ["--no-sandbox"] : []),
  "--headless=new", "--remote-debugging-port=0", "--user-data-dir=" + profile,
  "--no-first-run", "--no-default-browser-check", "--disable-background-networking", "about:blank",
], { stdio: "ignore", detached: ownProcessGroup });
let socket;
let sequence = 0;
const pending = new Map();
const browserErrors = [];
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function command(method, params = {}) {
  const id = ++sequence;
  const result = new Promise((resolve, reject) => {
    const timer = setTimeout(() => { pending.delete(id); reject(new Error("Browser command timed out: " + method)); }, 10000);
    pending.set(id, {
      method,
      resolve: (value) => { clearTimeout(timer); resolve(value); },
      reject: (error) => { clearTimeout(timer); reject(error); },
    });
  });
  socket.send(JSON.stringify({ id, method, params }));
  return result;
}
async function evaluate(expression) {
  const result = await command("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
  if (result.exceptionDetails) throw new Error("Browser evaluation failed: " + JSON.stringify(result.exceptionDetails));
  return result.result.value;
}
async function eventually(expression) {
  return waitForBrowserCondition(evaluate, expression);
}
async function click(text, aria = false) {
  const point = await evaluate(`(async () => {
    const {point} = await (${readyBrowserControl.toString()})(() => [...document.querySelectorAll('button,a,summary')].find(item => ${aria ? "item.getAttribute('aria-label')" : "item.textContent.trim()"} === ${JSON.stringify(text)} && item.getClientRects().length), ${JSON.stringify(text)});
    return point;
  })()`);
  for (const type of ["mousePressed", "mouseReleased"]) {
    await command("Input.dispatchMouseEvent", { type, button: "left", clickCount: 1, ...point });
  }
}
async function setInput(selector, value) {
  await evaluate(`(async () => {
    const {element:input} = await (${readyBrowserControl.toString()})(() => document.querySelector(${JSON.stringify(selector)}), ${JSON.stringify(selector)});
    const prototype = input.tagName === 'SELECT' ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(prototype,'value').set.call(input,${JSON.stringify(value)});
    input.dispatchEvent(new Event(input.tagName === 'SELECT' ? 'change' : 'input',{bubbles:true}));
  })()`);
}
async function screenshot(name) {
  if (!screenshotDir) return;
  const { data } = await command("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  writeFileSync(join(screenshotDir, name + ".png"), Buffer.from(data, "base64"));
}
async function screenshotHistory(name) {
  if (!screenshotDir) return;
  await evaluate(`document.querySelector('[aria-label="Import history"]').scrollIntoView({block:'start'})`);
  await screenshot(name);
  await evaluate("window.scrollTo(0,0)");
}
async function assertMobile(name) {
  await setBrowserViewport(command, evaluate, 393, 852);
  const size = await evaluate("({width:innerWidth,document:document.documentElement.scrollWidth,body:document.body.scrollWidth})");
  assert.equal(size.width, 393, name + ": mobile viewport applied");
  assert.ok(size.document <= size.width + 1 && size.body <= size.width + 1, name + ": page horizontal overflow " + JSON.stringify(size));
  await screenshot(name);
}
const history = "document.querySelector('[aria-label=\"Import history\"]')?.innerText || ''";
let testFailure;
try {
  const portFile = join(profile, "DevToolsActivePort");
  for (let attempt = 0; attempt < 100 && !existsSync(portFile); attempt++) await wait(100);
  const [port] = readFileSync(portFile, "utf8").split("\n");
  const targets = await fetch("http://127.0.0.1:" + port + "/json/list").then((response) => response.json());
  socket = new WebSocket(targets.find((target) => target.type === "page").webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true });
    socket.addEventListener("error", reject, { once: true });
  });
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    if (message.method === "Runtime.exceptionThrown") browserErrors.push(message.params.exceptionDetails.text);
    if (!message.id) return;
    const item = pending.get(message.id);
    if (!item) return;
    pending.delete(message.id);
    if (message.error) item.reject(new BrowserCommandError(item.method, message.error));
    else item.resolve(message.result);
  });
  await command("Runtime.enable");
  await command("Emulation.setDeviceMetricsOverride", { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false });
  await command("Page.navigate", { url: url + "/ingestion" });
  await eventually('document.body.innerText.includes("AWS daily export")');
  assert.equal(await evaluate("document.title"), "CostTorch — Ingestion");
  assert.equal(state.requests.some((request) => request.path.endsWith("/imports")), false, "History loads only after choosing a source");
  assert.equal(await evaluate(`Boolean(document.querySelector('a[href="/ingestion"]'))`), true, "Ingestion is discoverable in the navigation");
  assert.equal(await evaluate('document.body.innerText.includes("9,007,199,254,740,993")'), true, "Cumulative counts retain integer precision");
  assert.equal(await evaluate('document.body.innerText.includes("Paused")'), true, "Configured source state is visible");
  assert.equal(await evaluate('document.body.innerText.includes("The FOCUS export could not be decoded.")'), true, "Latest processing failures are visible in source inventory");
  assert.equal(await evaluate('[...document.querySelectorAll("button")].some(button=>/pause|resume|import now/i.test(button.textContent))'), false, "Reader screen does not invent source lifecycle controls");
  await setInput('input[aria-label="Search sources"]', "Azure");
  await eventually('![...document.querySelectorAll("button")].some(button=>button.getAttribute("aria-label")==="View imports for AWS daily export")');
  await setInput('input[aria-label="Search sources"]', "");
  await click("View imports for AWS daily export", true);
  await eventually(`(${history}).includes("AWS daily export imports") && (${history}).includes("Partially imported")`);
  const initialHistory = await evaluate(history);
  assert.ok(initialHistory.includes("9,007,199,254,740,993"), "Per-attempt counts retain integer precision");
  assert.ok(initialHistory.includes("FOCUS 1.3") && initialHistory.includes("Header hint: 1.2"), "Declared specification is distinct from inferred headers");
  assert.ok(/replay/i.test(initialHistory), "Replayed attempts remain visible");
  await click("Details for import 302", true);
  await eventually(`(${history}).includes("2 records were rejected during input validation.")`);
  await click("Details for import 301", true);
  await eventually(`(${history}).includes("A replay reuses the delivery and adds no records.")`);
  assert.equal(await evaluate(`(() => {
    const row = [...document.querySelectorAll('[aria-label="Source import history"] tbody tr')].find(row => row.innerText.includes('Replay'));
    return row?.querySelectorAll('td')[3]?.innerText.trim();
  })()`), "0", "Replay counts report zero newly imported rows");
  await click("Load older imports");
  await eventually(`(${history}).includes("Unfinished") && (${history}).includes("Failed")`);
  assert.ok((await evaluate(history)).includes("Completion has not been recorded"), "Unfinished attempts do not claim active execution");
  assert.ok(state.requests.some((request) => request.query.includes("before=301")), "Older history uses the returned cursor");
  await click("Load more sources");
  await eventually('document.body.innerText.includes("GCP billing periods")');
  assert.ok(state.requests.some((request) => request.query.includes("after=22")), "Source pagination uses the returned cursor");
  await assertMobile("ingestion-mobile-history");
  await screenshotHistory("ingestion-mobile-import-details");
  await command("Emulation.setDeviceMetricsOverride", { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false });
  await screenshot("ingestion-desktop-history");
  await screenshotHistory("ingestion-desktop-import-details");

  state.failSources = true;
  state.failImports = true;
  await click("Refresh");
  await eventually('document.body.innerText.includes("showing previous results")');
  assert.ok((await evaluate(history)).includes("9,007,199,254,740,993"), "Failed refresh retains previous history");
  assert.ok(await evaluate('document.body.innerText.toLowerCase().includes("previous") || document.body.innerText.toLowerCase().includes("stale")'), "Retained data is explicitly identified as stale");
  state.failSources = false;
  state.failImports = false;
  await click("Refresh");
  await eventually(`(${history}).includes("Partially imported") && !document.body.innerText.includes("showing previous results")`);

  state.holdAws = true;
  await click("Refresh");
  for (let attempt = 0; attempt < 100 && state.held.length === 0; attempt++) await wait(20);
  assert.ok(state.held.length > 0, "Fixture holds the previous source request");
  // Refresh also replaces the inventory rows. Pick the new source once its
  // row is committed while the old source's history request is still pending.
  await eventually(`document.querySelector('section[aria-labelledby="ingestion-sources-heading"]')?.getAttribute('aria-busy') === 'false'`);
  await click("View imports for Azure contracts", true);
  await eventually(`(${history}).includes("Azure contracts imports") && (${history}).includes("Contract Commitment")`);
  for (const held of state.held) answer(held.response, held.data);
  state.holdAws = false;
  await wait(200);
  assert.equal((await evaluate(history)).includes("9,007,199,254,740,993"), false, "Late previous-source responses cannot leak into selected history");
  assert.ok(state.held.some((held) => held.aborted), "Changing sources aborts the previous import request");
  assert.ok((await evaluate(history)).includes("Not declared"), "Undeclared specification is reported honestly");
  await click("Details for import 202", true);
  await eventually(`(${history}).includes("The FOCUS export could not be decoded.") && (${history}).includes("Provide a valid CSV or JSON Lines export using a new file name.")`);
  await click("Load more sources");
  await eventually('document.body.innerText.includes("GCP billing periods")');
  await click("View imports for GCP billing periods", true);
  await eventually(`(${history}).toLowerCase().includes("no recorded imports")`);
  await assertMobile("ingestion-mobile-empty-history");
  await command("Emulation.setDeviceMetricsOverride", { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false });

  state.emptySources = true;
  await command("Page.navigate", { url: url + "/ingestion" });
  await eventually('document.body.innerText.toLowerCase().includes("no data sources yet")');
  await assertMobile("ingestion-mobile-empty-sources");
  state.emptySources = false;
  state.failSources = true;
  await command("Page.navigate", { url: url + "/ingestion" });
  await eventually('document.body.innerText.includes("unavailable")');
  state.failSources = false;
  await click("Retry sources");
  await eventually('document.body.innerText.includes("AWS daily export")');
  state.failImports = true;
  await click("View imports for AWS daily export", true);
  await eventually(`(${history}).includes("unavailable")`);
  state.failImports = false;
  await click("Retry imports");
  await eventually(`(${history}).includes("Partially imported")`);

  state.mode = "private";
  await command("Page.navigate", { url: url + "/ingestion" });
  await eventually('document.body.innerText.includes("Private CostTorch")');
  assert.equal(state.unauthorized, 0, "Private ingestion routes stay unmounted before authentication");
  await setInput("#costtorch-api-key", key);
  await click("Sign in");
  await eventually('document.body.innerText.includes("AWS daily export")');
  await click("View imports for AWS daily export", true);
  await eventually(`(${history}).includes("Partially imported")`);
  assert.ok(state.requests.every((request) => request.method === "GET"), "Reader monitoring requires no write requests");

  state.writer = true;
  await command("Emulation.setDeviceMetricsOverride", { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false });
  await command("Page.navigate", { url: url + "/ingestion" });
  await eventually('document.body.innerText.includes("Private CostTorch")');
  await setInput("#costtorch-api-key", key);
  await click("Sign in");
  await eventually('document.body.innerText.includes("AWS daily export")');
  assert.equal(await evaluate('[...document.querySelectorAll("button")].some(button=>button.textContent.trim()==="Add source")'), false, "Servers without source-management support do not expose unavailable write controls");
  state.manageSources = true;
  await command("Page.navigate", { url: url + "/ingestion" });
  await eventually('document.body.innerText.includes("Private CostTorch")');
  await setInput("#costtorch-api-key", key);
  await click("Sign in");
  await eventually('[...document.querySelectorAll("button")].some(button=>button.textContent.trim()==="Add source")');
  state.profilesEmpty = true;
  await click("Add source");
  await eventually('document.body.innerText.includes("No storage profiles are configured.")');
  assert.ok(await evaluate('document.body.innerText.includes("COSTTORCH_S3_CONNECTION_PROFILES")'), "Missing storage profiles provide an operator setup path");
  await click("Cancel");
  state.profilesEmpty = false;
  await click("Add source");
  await eventually(`Boolean(document.querySelector('input[aria-label="Source name"]'))`);
  await setInput('input[aria-label="Source name"]', "Recurring FOCUS exports");
  await setInput('input[aria-label="Bucket"]', "focus-exports");
  await setInput('input[aria-label="Folder prefix"]', "daily");
  await click("Export expectations");
  await setInput('select[aria-label="Expected file arrival"]', "86400");
  await setInput('select[aria-label="Declared FOCUS specification"]', "1.3");
  await screenshot("ingestion-desktop-source-setup");
  await assertMobile("ingestion-mobile-source-setup");
  assert.equal(await evaluate('[...document.querySelectorAll("input")].some(input=>/password|secret|access.key/i.test(input.getAttribute("aria-label") || ""))'), false, "Source setup never asks the browser to store storage credentials");
  state.failCreate = true;
  await click("Save source");
  await eventually('document.body.innerText.includes("Ingestion service temporarily unavailable")');
  assert.equal(await evaluate(`(() => { const error = document.querySelector('[role="dialog"] [role="alert"]'); const bounds = error?.getBoundingClientRect(); return bounds?.top >= 0 && bounds?.bottom <= innerHeight; })()`), true, "Source setup errors become visible when saving from the bottom of a long form");
  state.failCreate = false;
  await click("Save source");
  await eventually('document.body.innerText.includes("Recurring FOCUS exports connection")');
  assert.equal(state.created.length, 1);
  assert.deepEqual(state.writes[0].payload, {
    name: "Recurring FOCUS exports", connector: "s3", enabled: true,
    config: { profile_id: "operator-storage", bucket: "focus-exports", prefix: "daily/", poll_interval_seconds: 300, settle_delay_seconds: 60, expected_drop_interval_seconds: 86400, strict_mode: false, focus_version_declared: "1.3", expected_dataset: null },
  }, "Writer source setup sends the agreed immutable-file configuration");
  await eventually('document.body.innerText.includes("Waiting for first file")');
  state.failConnection = true;
  await click("Test connection");
  await eventually('document.body.innerText.includes("The storage profile could not list the bucket.")');
  assert.ok(await evaluate('document.body.innerText.includes("Grant list and read access for this bucket and folder prefix.")'), "Connection failures give an actionable safe next step");
  state.failConnection = false;
  await click("Test connection");
  await eventually('document.body.innerText.includes("Last check succeeded")');
  assert.ok(await evaluate('document.body.innerText.includes("Object read not verified by the latest check")'), "A list-only probe does not claim verified object read access across unchecked files");
  assert.ok(await evaluate('document.body.innerText.includes("Waiting for first file")'), "Successful storage checks do not imply new files have arrived");
  await click("Sync now");
  await eventually('document.body.innerText.includes("File scan request accepted.")');
  await eventually('document.body.innerText.includes("Completion has not been recorded.")');
  assert.equal(await evaluate('[...document.querySelectorAll("button")].find(button=>button.textContent.trim()==="Sync now").disabled'), true, "An unfinished scan prevents duplicate requests from the button");
  await click("Pause scheduled checks");
  await eventually('document.body.innerText.includes("Scheduled checks paused. A file already being processed can finish.")');
  await eventually('document.body.innerText.includes("Scan completed")');
  await eventually(`(${history}).includes("2026-10-11.csv.gz")`);
  assert.ok(await evaluate(`document.querySelector('[aria-label="Source connection"]').innerText.includes("1 file needs attention")`), "Unresolved file issues remain visible when the latest import and file scan succeed");
  assert.ok(await evaluate('[...document.querySelectorAll("article")].find(article=>article.innerText.includes("Recurring FOCUS exports")).innerText.includes("1 file needs attention")'), "Mobile source inventory retains unresolved file attention separately from latest success");
  assert.ok(await evaluate(`[...document.querySelectorAll('[aria-label="Ingestion sources"] tbody tr')].find(row=>row.textContent.includes("Recurring FOCUS exports")).textContent.includes("1 file needs attention")`), "Desktop source inventory retains unresolved file attention separately from latest success");
  assert.ok(state.requests.filter((request) => request.path === "/api/v1/ingestion/sources/55").length >= 3, "Recorded scan states refresh automatically through completion");
  assert.equal(state.created[0].connection.enabled, false, "Pausing scheduled checks does not cancel the current scan or erase history");
  await click("Resume scheduled checks");
  await eventually('document.body.innerText.includes("Scheduled checks resumed.")');
  await click("Refresh");
  await eventually('document.body.innerText.includes("Latest file scan")');
  assert.ok(state.requests.some((request) => request.path === "/api/v1/ingestion/sources/55"), "Selected page-two source details refresh independently of source page one");
  await eventually(`document.querySelectorAll('button[aria-label="View imports for Recurring FOCUS exports"]').length === 0`);
  assert.equal(await evaluate(`document.querySelectorAll('button[aria-label="View imports for Recurring FOCUS exports"]').length`), 0, "Refresh has returned inventory to page one while keeping selected source details");
  state.failSources = true;
  await click("Refresh");
  await eventually('document.body.innerText.includes("Couldn\'t refresh connection details — showing previous results.")');
  assert.ok(await evaluate('document.body.innerText.includes("Latest file scan")'), "Failed metadata refresh retains the selected scan with a stale qualifier");
  state.failSources = false;
  await click("Refresh");
  await eventually('!document.body.innerText.includes("Couldn\'t refresh connection details — showing previous results.")');
  await click("Pause scheduled checks");
  await eventually('document.body.innerText.includes("Scheduled checks paused.")');
  state.failSources = true;
  await click("Sync now");
  await eventually('document.body.innerText.includes("Couldn\'t refresh connection details — showing previous results.")');
  assert.ok(await evaluate('document.body.innerText.includes("Scan started; completion not yet recorded")'), "An already-started receipt is not relabeled queued when polling fails");
  assert.ok(await evaluate(`(${history}).includes("2026-10-11.csv.gz")`), "Failed scan polling retains prior history");
  state.failSources = false;
  await click("Refresh");
  await eventually('document.body.innerText.includes("Scan completed with issues")');
  await eventually(`(${history}).includes("malformed.jsonl")`);
  assert.ok(await evaluate('document.body.innerText.includes("One file could not be imported.")'), "A completed scan exposes safe file-processing errors separately from connection health");
  await click("Details for import 402", true);
  assert.ok(await evaluate(`(${history}).includes("daily/malformed.jsonl") && (${history}).includes("Provide a valid CSV or JSON Lines export using a new file name.")`), "File details identify the object and actionable import error");
  assert.equal(state.created[0].connection.enabled, false, "Manual sync deliberately runs a paused source without resuming its schedule");
  state.holdScan = true;
  await click("Sync now");
  await eventually('document.body.innerText.includes("File scan request accepted.")');
  for (let attempt = 0; attempt < 50 && !state.held.some((held) => held.scan); attempt++) await wait(50);
  assert.ok(state.held.some((held) => held.scan), "The pending metadata request reached the fixture");
  await click("View imports for AWS daily export", true);
  await eventually(`(${history}).includes("Partially imported")`);
  for (let attempt = 0; attempt < 50 && !state.held.filter((held) => held.scan).every((held) => held.aborted); attempt++) await wait(50);
  assert.ok(state.held.filter((held) => held.scan).every((held) => held.aborted), "Source selection cancels the previous scan metadata request");
  assert.equal(await evaluate(`(${history}).includes("malformed.jsonl")`), false, "A previous source's file errors do not leak into the selected source history");
  state.holdScan = false;
  await click("Load more sources");
  await eventually('document.body.innerText.includes("Recurring FOCUS exports")');
  await click("View imports for Recurring FOCUS exports", true);
  await eventually('document.body.innerText.includes("Scan completed")');
  await eventually(`(${history}).includes("malformed.jsonl")`);
  state.scanNumber = 22;
  state.scanReads = 0;
  state.created[0].latest_sync = { id: "22", status: "queued", trigger: "scheduled", started_at: null, completed_at: null, objects_found: null, objects_imported: null, objects_skipped: null, objects_failed: null, processing_error: null };
  await click("Refresh");
  await eventually('document.body.innerText.includes("Scan queued; completion not yet recorded")');
  assert.equal(await evaluate('[...document.querySelectorAll("button")].find(button=>button.textContent.trim()==="Sync now").disabled'), false, "A paused scheduled queue can be deliberately resumed by manual sync");
  await click("Sync now");
  assert.equal(state.created[0].latest_sync.id, "22", "Manual sync reuses the paused scheduled queue rather than creating duplicate work");
  await eventually('document.body.innerText.includes("Scan completed")');
  await click("Resume scheduled checks");
  await eventually('document.body.innerText.includes("Scheduled checks resumed.")');
  state.readOnlySources.push(source("66", "Read-only FOCUS source", { connector: "s3", can_manage_source: false, connection: { ...s3Connection, prefix: "outside/" }, latest_sync: null }));
  await click("Refresh");
  await click("Load more sources");
  await eventually('document.body.innerText.includes("Read-only FOCUS source")');
  const writesBeforeReadOnly = state.writes.length;
  await click("View imports for Read-only FOCUS source", true);
  await eventually('document.body.innerText.includes("Your writer credentials do not manage this source.")');
  assert.equal(await evaluate(`document.querySelector('[aria-label="Source connection"]').querySelectorAll('button').length`), 0, "Global writer role does not expose mutation controls for an unowned source");
  assert.equal(state.writes.length, writesBeforeReadOnly, "Viewing an unowned source sends no mutations");
  await click("View imports for Recurring FOCUS exports", true);
  await eventually('document.body.innerText.includes("Latest file scan")');
  await evaluate(`document.querySelector('[aria-label="Source connection"]').scrollIntoView({block:'start'})`);
  await assertMobile("ingestion-mobile-source-connection");
  await command("Emulation.setDeviceMetricsOverride", { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false });
  await evaluate(`document.querySelector('[aria-label="Source connection"]').scrollIntoView({block:'start'})`);
  await screenshot("ingestion-desktop-source-connection");

  state.writer = false;
  await command("Page.navigate", { url: url + "/ingestion" });
  await eventually('document.body.innerText.includes("Private CostTorch")');
  await setInput("#costtorch-api-key", key);
  await click("Sign in");
  await eventually('document.body.innerText.includes("AWS daily export")');
  await click("Load more sources");
  await eventually('document.body.innerText.includes("Recurring FOCUS exports")');
  await click("View imports for Recurring FOCUS exports", true);
  await eventually('document.body.innerText.includes("Latest file scan")');
  assert.ok(await evaluate('document.body.innerText.includes("Writer access is required to test, sync, or change this source.")'), "Reader permission does not imply source management is unavailable on the server");
  assert.equal(await evaluate('[...document.querySelectorAll("button")].some(button=>/^(Add source|Test connection|Sync now|Pause scheduled checks|Resume scheduled checks)$/.test(button.textContent.trim()))'), false, "Readers inspect S3 connections and scans without writer controls");
  assert.deepEqual(browserErrors, [], "Ingestion has no uncaught browser errors");
  console.log("Real Chrome ingestion fixture: source/history monitoring, exact counts, safe file errors, source-change cancellation, profile-based S3 setup, bounded async scan progress, paused manual sync, error recovery, reader access and 393×852 layouts passed");
} catch (error) {
  testFailure = error;
  throw error;
} finally {
  for (const held of state.held) if (!held.response.writableEnded) held.response.destroy();
  await cleanupBrowser({ chrome, ownProcessGroup, socket, server, profile, testFailure, captureScreenshot: () => screenshot("last-state") });
}

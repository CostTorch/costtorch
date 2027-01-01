import { test } from "node:test";
import { strict as A } from "node:assert";
import { loadCapabilities, loginWithCredential, logout } from "../../frontend/src/lib/access.mjs";
import {
  appendUniqueRecords,
  datasetLabel,
  filterSources,
  focusSpecification,
  formatRecordCount,
  importStatus,
  loadIngestionSources,
  loadSourceImports,
  processingProblem,
  sourceStatus,
  connectionFreshness,
  loadConnectionProfiles,
  createS3Source,
  testSourceConnection,
  syncSource,
  setSourceEnabled,
  loadIngestionSource,
  pendingSourceScan,
  pollSourceScan,
  sourceFileName,
  formatSourceInterval,
  sourceAttention,
} from "../../frontend/src/lib/ingestion.mjs";

const source = {
  id: "9007199254740993",
  name: "AWS production export",
  connector: "file",
  status: "active",
  import_count: "3",
  records_ingested: "9007199254740993123",
  last_import: { focus_version_declared: "1.3", focus_version_detected: "1.4" },
};
const envelope = (data, status = 200) =>
  new Response(JSON.stringify({ success: status >= 200 && status < 300, data }), { status });

test("import counters keep every digit and distinguish missing counts from zero", () => {
  A.equal(formatRecordCount("9007199254740993123"), "9,007,199,254,740,993,123");
  A.equal(formatRecordCount("0"), "0");
  A.equal(formatRecordCount(null), "—");
  A.equal(formatRecordCount(undefined), "—");
  A.equal(formatRecordCount("-1"), "—");
  A.equal(formatRecordCount(9007199254740992), "—");
});

test("unresolved file attention survives successful scans and keeps exact counts", () => {
  A.equal(sourceAttention({ files_with_processing_issues: "1", latest_sync: { status: "completed" } }), "1 file needs attention");
  A.equal(sourceAttention({ files_with_processing_issues: "9007199254740993", last_import: { status: "success" } }), "9,007,199,254,740,993 files need attention");
  for (const count of [null, undefined, "0", "-1", 1]) A.equal(sourceAttention({ files_with_processing_issues: count }), null);
});

test("FOCUS declarations remain separate from header model hints", () => {
  A.deepEqual(focusSpecification(source.last_import), {
    declared: "FOCUS 1.3",
    hint: "Header hint: 1.4",
  });
  A.deepEqual(focusSpecification({ focus_version_detected: "1.2" }), {
    declared: "Not declared",
    hint: "Header hint: 1.2",
  });
  A.deepEqual(focusSpecification(null), { declared: "Not declared", hint: null });
});

test("source settings and import outcomes use distinct labels", () => {
  A.deepEqual(sourceStatus("active"), { label: "Active", color: "teal" });
  A.deepEqual(importStatus("partial_success"), { label: "Partially imported", color: "amber" });
  A.deepEqual(importStatus("success"), { label: "Imported", color: "teal" });
  A.deepEqual(importStatus("failed"), { label: "Failed", color: "red" });
  A.deepEqual(importStatus("rejected"), { label: "Rejected", color: "red" });
  A.deepEqual(importStatus("running"), { label: "Unfinished", color: "amber", hint: "Completion has not been recorded" });
  A.deepEqual(importStatus("custom_state"), { label: "custom state", color: "zinc" });
  A.deepEqual(importStatus(null), { label: "No imports", color: "zinc" });
  A.deepEqual(importStatus("toString"), { label: "toString", color: "zinc" });
  A.deepEqual(importStatus("__proto__"), { label: "  proto  ", color: "zinc" });
});

test("processing errors expose the safe explanation and next step without raw diagnostics", () => {
  const processing_error = { code: "delivery_conflict", message: "This export overlaps an active delivery.", next_step: "Provide a new file with explicit correction intent." };
  A.deepEqual(processingProblem({ status: "failed", processing_error, error_message: "secret SQL and original billing cells" }), processing_error);
  A.equal(processingProblem({ status: "success" }), null);
  A.equal(processingProblem({ status: "running" }), null);
  A.equal(processingProblem({ status: "failed", error_message: "untrusted original cell" }).code, "error_unavailable");
  A.ok(!JSON.stringify(processingProblem({ status: "failed", error_message: "untrusted original cell" })).includes("untrusted original cell"));
});

test("partial and rejected imports explain structural validation using exact record counts", () => {
  A.deepEqual(processingProblem({ status: "partial_success", records_rejected: "9007199254740993" }), {
    code: "records_rejected", message: "9,007,199,254,740,993 records were rejected during input validation.",
    next_step: "Correct the FOCUS export, then provide a new file for import.",
  });
  A.equal(processingProblem({ status: "rejected", records_rejected: "1" }).message, "1 record was rejected during input validation.");
  A.equal(processingProblem({ status: "rejected", records_rejected: null }).message, "Input validation rejected records in this export.");
  A.deepEqual(processingProblem({ status: "partial_success", records_rejected: "2", processing_error: {
    code: "rows_rejected", message: "Input records failed validation.", next_step: "Use an explicit correction when required.",
  } }), { code: "rows_rejected", message: "2 records were rejected during input validation.", next_step: "Use an explicit correction when required." });
});

test("source search matches actual names, connectors, statuses, and FOCUS declarations", () => {
  const sources = [source, { id: "2", name: "Azure team", connector: "file", status: "paused" }];
  A.deepEqual(filterSources(sources, "  AWS  "), [source]);
  A.deepEqual(filterSources(sources, "1.3"), [source]);
  A.deepEqual(filterSources(sources, "paused"), [sources[1]]);
  A.deepEqual(filterSources(sources, "file"), sources);
  A.deepEqual(filterSources(sources, "no match"), []);
  A.deepEqual(filterSources(sources, ""), sources);
});

test("cursor pages do not duplicate overlapping source or import identities", () => {
  const previous = [{ id: "9007199254740993", status: "running" }, { id: "2" }];
  const incoming = [{ id: "9007199254740993", status: "success" }, { id: "3" }];
  A.deepEqual(appendUniqueRecords(previous, incoming), [incoming[0], previous[1], incoming[1]]);
  A.deepEqual(previous[0], { id: "9007199254740993", status: "running" });
});

test("dataset labels cover all tracked FOCUS datasets without inventing unknown types", () => {
  A.equal(datasetLabel("CostAndUsage"), "Cost and Usage");
  A.equal(datasetLabel("cost_and_usage"), "Cost and Usage");
  A.equal(datasetLabel("BillingPeriod"), "Billing Period");
  A.equal(datasetLabel("invoice_detail"), "Invoice Detail");
  A.equal(datasetLabel("contract_commitment"), "Contract Commitment");
  A.equal(datasetLabel("SkuPrice"), "SKU Price");
  A.equal(datasetLabel("sku_price"), "SKU Price");
  A.equal(datasetLabel(null), "Unknown dataset");
  A.equal(datasetLabel("future_dataset"), "future dataset");
  A.equal(datasetLabel("toString"), "toString");
  A.equal(datasetLabel("__proto__"), "  proto  ");
});

test("source and history requests preserve exact identities and use bounded cursor pagination", async () => {
  logout();
  const requests = [];
  const signal = new AbortController().signal;
  const transport = async (url, options) => {
    requests.push({ url, options });
    return url.includes("/imports?")
      ? envelope({ imports: [{ id: "9007199254740994", records_ingested: "9007199254740993123" }], next_before: "9007199254740994" })
      : envelope({ sources: [source], next_after: source.id });
  };
  const sources = await loadIngestionSources({ after: "9007199254740992", signal }, transport);
  const imports = await loadSourceImports(source.id, { before: "9007199254740994", signal }, transport);
  A.equal(requests[0].url, "/api/v1/ingestion/sources?after=9007199254740992&limit=100");
  A.equal(requests[1].url, "/api/v1/ingestion/sources/9007199254740993/imports?before=9007199254740994&limit=25");
  A.equal(requests[0].options.signal, signal);
  A.equal(requests[0].options.credentials, "same-origin");
  A.equal(new Headers(requests[0].options.headers).has("authorization"), false);
  A.equal(sources.sources[0].records_ingested, "9007199254740993123");
  A.equal(imports.imports[0].records_ingested, "9007199254740993123");
});

test("invalid pagination is rejected before making a request", async () => {
  let called = false;
  const transport = async () => { called = true; };
  await A.rejects(loadSourceImports("../private", {}, transport), TypeError);
  await A.rejects(loadSourceImports("0", {}, transport), TypeError);
  await A.rejects(loadIngestionSources({ after: "-1" }, transport), TypeError);
  await A.rejects(loadIngestionSources({ limit: 0 }, transport), TypeError);
  A.equal(called, false);
});

test("failed and malformed responses produce a retryable error without emptying real data", async () => {
  await A.rejects(
    loadIngestionSources({}, async () => new Response(JSON.stringify({ success: false, error: { message: "Access denied" } }), { status: 403 })),
    (error) => error.message === "Access denied" && error.status === 403,
  );
  await A.rejects(loadIngestionSources({}, async () => envelope({ sources: [], next_after: "unsafe cursor" })), /unreadable/i);
  await A.rejects(loadSourceImports("1", {}, async () => envelope({ sources: [] })), /unreadable/i);
  await A.rejects(loadIngestionSources({}, async () => new Response("<html>Unavailable</html>", { status: 503 })), /unreadable/i);
});

test("file freshness only becomes overdue when an expected delivery cadence is configured", () => {
  const connection = { last_new_object_at: "2026-10-10T12:00:00Z", expected_drop_interval_seconds: null };
  const now = Date.parse("2026-10-11T14:00:00Z");
  A.equal(connectionFreshness(connection, now).label, "Last file observed");
  A.equal(connectionFreshness({ ...connection, expected_drop_interval_seconds: 86400 }, now).label, "New file overdue");
  A.equal(connectionFreshness({ ...connection, expected_drop_interval_seconds: 172800 }, now).label, "Within expected cadence");
  A.equal(connectionFreshness({ last_new_object_at: null }, now).label, "Waiting for first file");
});

test("S3 setup and controls use safe configured profiles and explicit bearer writer requests", async (t) => {
  logout();
  t.after(logout);
  const key = "ingestion-test-writer-key-".repeat(2);
  await loginWithCredential(key, async () => envelope({ mode: "private", role: "writer", can_read: true, can_write: true }));
  const requests = [];
  const transport = async (path, options) => {
    requests.push({ path, options });
    const data = path.endsWith("connection-profiles") ? { profiles: [{ id: "operator-storage", label: "Storage", endpoint: "https://storage.example", region: "eu-central-1", auth_method: "server_credentials" }] }
      : path.endsWith("/test") ? { status: "connected", checked_at: "2026-10-11T12:00:00Z", error: null }
      : path.endsWith("/sync") ? { sync_id: "17", status: "queued" }
      : { ...source, connector: "s3" };
    return envelope(data, path.endsWith("/sync") ? 202 : 200);
  };
  const config = { profile_id: "operator-storage", bucket: "focus", prefix: "daily/", poll_interval_seconds: 300, settle_delay_seconds: 60, expected_drop_interval_seconds: null, strict_mode: false, focus_version_declared: null, expected_dataset: null };
  await loadConnectionProfiles({}, transport);
  await createS3Source({ name: "FOCUS drops", connector: "s3", enabled: true, config }, transport);
  await testSourceConnection("12", transport);
  await syncSource("12", transport);
  await setSourceEnabled("12", false, transport);
  A.equal(requests[0].path, "/api/v1/ingestion/connection-profiles");
  A.deepEqual(JSON.parse(requests[1].options.body), { name: "FOCUS drops", connector: "s3", enabled: true, config });
  A.equal(requests[2].path, "/api/v1/ingestion/sources/12/test");
  A.equal(requests[3].path, "/api/v1/ingestion/sources/12/sync");
  A.equal(requests[4].options.method, "PATCH");
  A.deepEqual(JSON.parse(requests[4].options.body), { enabled: false });
  A.ok(requests.every(({ options }) => options.credentials === "omit"));
  A.ok(requests.every(({ options }) => new Headers(options.headers).get("authorization") === "Bearer " + key));
  A.ok(requests.every(({ options }) => !new Headers(options.headers).has("x-costtorch-csrf")));
});

test("SAML administrator source controls use same-origin cookies and session CSRF", async (t) => {
  logout();
  t.after(logout);
  const csrf = "ingestion-session-csrf-token";
  await loadCapabilities(async () => envelope({ mode: "private", role: "administrator", can_read: true, can_write: true, signed_in: true, csrf_token: csrf }));
  const requests = [];
  const transport = async (path, options) => {
    requests.push({ path, options });
    const data = path.endsWith("connection-profiles") ? { profiles: [] }
      : path.endsWith("/test") ? { status: "connected", checked_at: "2026-10-11T12:00:00Z", error: null }
      : path.endsWith("/sync") ? { sync_id: "17", status: "queued" }
      : { ...source, connector: "s3" };
    return envelope(data, path.endsWith("/sync") ? 202 : 200);
  };
  await loadConnectionProfiles({}, transport);
  await createS3Source({ name: "FOCUS drops", connector: "s3", enabled: true, config: { profile_id: "operator-storage", bucket: "focus", prefix: "daily/", poll_interval_seconds: 300, settle_delay_seconds: 60, expected_drop_interval_seconds: null, strict_mode: false, focus_version_declared: null, expected_dataset: null } }, transport);
  await testSourceConnection("12", transport);
  await syncSource("12", transport);
  await setSourceEnabled("12", false, transport);
  A.deepEqual(requests.map(({ options }) => options.method || "GET"), ["GET", "POST", "POST", "POST", "PATCH"]);
  for (const { options } of requests) {
    A.equal(options.credentials, "same-origin");
    A.equal(new Headers(options.headers).get("x-costtorch-csrf"), csrf);
    A.equal(new Headers(options.headers).has("authorization"), false);
  }
});

test("selected source metadata can refresh independently of inventory pagination", async () => {
  const requests = [];
  const signal = new AbortController().signal;
  const loaded = await loadIngestionSource("9007199254740993", { signal }, async (path, options) => {
    requests.push({ path, options });
    return envelope(source);
  });
  A.equal(loaded.id, source.id);
  A.equal(requests[0].path, "/api/v1/ingestion/sources/9007199254740993");
  A.equal(requests[0].options.signal, signal);
});

test("scan refresh follows recorded queued/running states and stops when completion is recorded", async () => {
  A.equal(pendingSourceScan({ latest_sync: { status: "queued" } }), true);
  A.equal(pendingSourceScan({ latest_sync: { status: "running" } }), true);
  A.equal(pendingSourceScan({ latest_sync: { status: "success" } }), false);
  A.equal(pendingSourceScan(source), false);
  const states = ["queued", "running", "success"];
  const observed = [];
  const waits = [];
  const result = await pollSourceScan(source.id, {
    onUpdate: (fresh) => observed.push(fresh.latest_sync.status),
    wait: async (delay) => waits.push(delay),
  }, async () => envelope({ ...source, latest_sync: { id: "19", status: states.shift() } }));
  A.deepEqual(observed, ["queued", "running", "success"]);
  A.deepEqual(waits, [3000, 3000]);
  A.equal(result.reason, "completed");
});

test("unfinished scan refresh is bounded and retains the final recorded state", async () => {
  let requests = 0;
  const result = await pollSourceScan(source.id, { attempts: 3, wait: async () => {} }, async () => {
    requests += 1;
    return envelope({ ...source, latest_sync: { id: "19", status: "running" } });
  });
  A.equal(requests, 3);
  A.equal(result.reason, "limit");
  A.equal(result.source.latest_sync.status, "running");
});

test("scan refresh deadline stops a waiting refresh without inventing completion", async () => {
  const result = await pollSourceScan(source.id, { maxDurationMs: 30, intervalMs: 1000 }, async () => envelope({ ...source, latest_sync: { status: "running" } }));
  A.equal(result.reason, "limit");
  A.equal(result.source.latest_sync.status, "running");
});

test("metadata timeout before the first observation remains a refresh failure", async () => {
  await A.rejects(pollSourceScan(source.id, { maxDurationMs: 30 }, async (_, { signal }) => new Promise((resolve, reject) => {
    const timer = setTimeout(() => resolve(envelope(source)), 100);
    signal.addEventListener("abort", () => { clearTimeout(timer); reject(signal.reason); }, { once: true });
  })), (error) => error.name === "TimeoutError");
  await A.rejects(pollSourceScan(source.id, { maxDurationMs: 30 }, async () => {
    await new Promise((resolve) => setTimeout(resolve, 50));
    return envelope(source);
  }), (error) => error.name === "TimeoutError");
});

test("source changes abort pending scan refresh and failed refresh does not become empty success", async () => {
  const controller = new AbortController();
  let requests = 0;
  const observed = [];
  await A.rejects(pollSourceScan(source.id, {
    signal: controller.signal,
    onUpdate: (fresh) => observed.push(fresh),
    wait: async () => controller.abort(),
  }, async () => {
    requests += 1;
    return envelope({ ...source, latest_sync: { status: "queued" } });
  }), (error) => error.name === "AbortError");
  A.equal(requests, 1);
  A.equal(observed.length, 1);
  await A.rejects(pollSourceScan(source.id, {}, async () => new Response("unavailable", { status: 503 })), /unreadable/i);
});

test("history uses safe object identity and connection intervals use familiar units", () => {
  A.equal(sourceFileName({ object_key: "billing/focus/2026-10-11.csv.gz" }), "2026-10-11.csv.gz");
  A.equal(sourceFileName({ object_key: "reserved%20name.jsonl" }), "reserved%20name.jsonl");
  A.equal(sourceFileName({}), null);
  A.equal(formatSourceInterval(300), "5 minutes");
  A.equal(formatSourceInterval(86400), "1 day");
  A.equal(formatSourceInterval(604800), "7 days");
  A.equal(formatSourceInterval(65), "65 seconds");
  A.equal(formatSourceInterval(null), "—");
});

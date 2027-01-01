import { apiFetch } from "./access.mjs";

const IMPORT_STATUSES = {
  success: { label: "Imported", color: "teal" },
  completed: { label: "Imported", color: "teal" },
  complete: { label: "Imported", color: "teal" },
  partial_success: { label: "Partially imported", color: "amber" },
  partial: { label: "Partially imported", color: "amber" },
  rejected: { label: "Rejected", color: "red" },
  failed: { label: "Failed", color: "red" },
  pending: { label: "Pending", color: "zinc" },
  running: {
    label: "Unfinished",
    color: "amber",
    hint: "Completion has not been recorded",
  },
  empty: { label: "Empty", color: "zinc" },
};

export function importStatus(status) {
  return Object.hasOwn(IMPORT_STATUSES, status) ? IMPORT_STATUSES[status] : {
    label: status ? status.replaceAll("_", " ") : "No imports",
    color: "zinc",
  };
}

export function sourceStatus(status) {
  return {
    label: status ? status[0].toUpperCase() + status.slice(1).replaceAll("_", " ") : "Unknown",
    color: status === "active" ? "teal" : status === "paused" ? "amber" : "zinc",
  };
}

// The API uses decimal integer strings. Never route counts through Number.
export function formatRecordCount(value) {
  return typeof value === "string" && /^\d+$/.test(value)
    ? value.replace(/\B(?=(\d{3})+(?!\d))/g, ",")
    : "—";
}

export function sourceAttention(source) {
  const count = source?.files_with_processing_issues;
  return typeof count === "string" && /^\d+$/.test(count) && BigInt(count) > 0n
    ? `${formatRecordCount(count)} ${BigInt(count) === 1n ? "file needs" : "files need"} attention`
    : null;
}

export function focusSpecification(run) {
  return {
    declared: run?.focus_version_declared ? `FOCUS ${run.focus_version_declared}` : "Not declared",
    hint: run?.focus_version_detected ? `Header hint: ${run.focus_version_detected}` : null,
  };
}

export function processingProblem(run) {
  const error = run?.processing_error;
  const validationRejected = ["partial_success", "partial", "rejected"].includes(run?.status);
  if (error && [error.code, error.message, error.next_step].every((value) => typeof value === "string" && value.trim())) {
    return {
      code: error.code,
      message: error.code === "rows_rejected" && validationRejected ? validationRejectionMessage(run) : error.message,
      next_step: error.next_step,
    };
  }
  if (validationRejected) {
    return {
      code: "records_rejected",
      message: validationRejectionMessage(run),
      next_step: "Correct the FOCUS export, then provide a new file for import.",
    };
  }
  return run?.status === "failed" ? {
    code: "error_unavailable",
    message: "No processing error details were recorded for this import.",
    next_step: "Check the source connection and export before retrying.",
  } : null;
}

function validationRejectionMessage(run) {
  const count = run?.records_rejected;
  const known = typeof count === "string" && /^\d+$/.test(count) && BigInt(count) > 0n;
  return known
    ? `${formatRecordCount(count)} ${BigInt(count) === 1n ? "record was" : "records were"} rejected during input validation.`
    : "Input validation rejected records in this export.";
}

export function datasetLabel(dataset) {
  const labels = {
    CostAndUsage: "Cost and Usage",
    cost_and_usage: "Cost and Usage",
    BillingPeriod: "Billing Period",
    billing_period: "Billing Period",
    InvoiceDetail: "Invoice Detail",
    invoice_detail: "Invoice Detail",
    ContractCommitment: "Contract Commitment",
    contract_commitment: "Contract Commitment",
    SkuPrice: "SKU Price",
    sku_price: "SKU Price",
  };
  return Object.hasOwn(labels, dataset) ? labels[dataset] : (dataset ? dataset.replaceAll("_", " ") : "Unknown dataset");
}

export function filterSources(sources, query) {
  const search = query.trim().toLocaleLowerCase();
  return search ? sources.filter((source) => [
    source.name,
    source.connector,
    source.status,
    source.last_import?.focus_version_declared,
    source.last_import?.focus_version_detected,
  ].some((value) => value?.toLocaleLowerCase().includes(search))) : sources;
}

export function appendUniqueRecords(previous, incoming) {
  const records = new Map(previous.map((record) => [record.id, record]));
  for (const record of incoming) records.set(record.id, record);
  return Array.from(records.values());
}

function validCursor(cursor, positive = false) {
  return typeof cursor === "string" && /^\d+$/.test(cursor)
    && (!positive || BigInt(cursor) > 0n);
}

function validatePagination(cursor, limit) {
  if (!validCursor(cursor) || !Number.isInteger(limit) || limit < 1 || limit > 1000) {
    throw new TypeError("Invalid ingestion pagination");
  }
}

async function ingestionPage(path, collection, cursor, signal, transport) {
  const response = await apiFetch(path, { signal }, transport);
  let body;
  try {
    body = await response.json();
  } catch {
    const error = new Error("The service returned an unreadable ingestion response. Try refreshing.");
    error.status = response.status;
    throw error;
  }
  if (!response.ok || !body?.success) {
    const error = new Error(body?.error?.message || "Couldn't load ingestion records. Try again.");
    error.status = response.status;
    throw error;
  }
  const page = body.data;
  if (!Array.isArray(page?.[collection])
      || !page[collection].every((record) => validCursor(record?.id, true))
      || !(page[cursor] === null || validCursor(page[cursor], true))) {
    throw new Error("The service returned an unreadable ingestion response. Try refreshing.");
  }
  return page;
}

export async function loadIngestionSources({ after = "0", limit = 100, signal } = {}, transport = globalThis.fetch) {
  validatePagination(after, limit);
  return ingestionPage(`/api/v1/ingestion/sources?after=${after}&limit=${limit}`, "sources", "next_after", signal, transport);
}

export async function loadSourceImports(id, { before = "0", limit = 25, signal } = {}, transport = globalThis.fetch) {
  if (!validCursor(id, true)) throw new TypeError("Invalid ingestion source identity");
  validatePagination(before, limit);
  return ingestionPage(`/api/v1/ingestion/sources/${id}/imports?before=${before}&limit=${limit}`, "imports", "next_before", signal, transport);
}

export function connectionFreshness(connection, now = Date.now()) {
  const observed = Date.parse(connection?.last_new_object_at);
  if (!Number.isFinite(observed)) return { label: "Waiting for first file", color: "zinc" };
  const expected = Number(connection?.expected_drop_interval_seconds);
  if (!(expected > 0)) return { label: "Last file observed", color: "zinc" };
  return now - observed > expected * 1000
    ? { label: "New file overdue", color: "amber" }
    : { label: "Within expected cadence", color: "teal" };
}

export function sourceFileName(run) {
  return typeof run?.object_key === "string" && run.object_key ? run.object_key.split("/").at(-1) || run.object_key : null;
}

export function formatSourceInterval(value) {
  const seconds = Number(value);
  if (!(seconds > 0)) return "—";
  for (const [unit, length] of [["day", 86400], ["hour", 3600], ["minute", 60]]) {
    if (seconds % length === 0) {
      const amount = seconds / length;
      return `${amount} ${unit}${amount === 1 ? "" : "s"}`;
    }
  }
  return `${seconds} seconds`;
}

async function connectionRequest(path, options, transport) {
  const response = await apiFetch(path, options, transport);
  let body;
  try { body = await response.json(); } catch { throw new Error("The source service returned an unreadable response. Try again."); }
  if (!response.ok || !body?.success) throw new Error(body?.error?.message || "The source request could not complete. Try again.");
  return body.data;
}

export async function loadConnectionProfiles({ signal } = {}, transport = globalThis.fetch) {
  const data = await connectionRequest("/api/v1/ingestion/connection-profiles", { signal }, transport);
  if (!Array.isArray(data?.profiles) || !data.profiles.every((profile) => typeof profile.id === "string" && profile.id)) {
    throw new Error("The source service returned unreadable connection profiles.");
  }
  return data.profiles;
}

function sourceControlPath(id, action = "") {
  if (!validCursor(id, true)) throw new TypeError("Invalid ingestion source identity");
  return `/api/v1/ingestion/sources/${id}${action}`;
}

export async function loadIngestionSource(id, { signal } = {}, transport = globalThis.fetch) {
  const source = await connectionRequest(sourceControlPath(id), { signal }, transport);
  if (source?.id !== id) throw new Error("The source service returned unreadable source details. Try refreshing.");
  return source;
}

export function pendingSourceScan(source) {
  return ["queued", "running"].includes((source?.latest_sync || source?.connection?.latest_sync)?.status);
}

function abortableDelay(milliseconds, signal) {
  signal?.throwIfAborted();
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", abort);
      resolve();
    }, milliseconds);
    function abort() {
      clearTimeout(timer);
      signal?.removeEventListener("abort", abort);
      reject(signal.reason || new DOMException("Scan refresh cancelled", "AbortError"));
    }
    signal?.addEventListener("abort", abort, { once: true });
    if (signal?.aborted) abort();
  });
}

// Only observed unfinished scans are followed, for at most one minute. This is
// a UI refresh policy, not evidence that a worker owns a live processing lease.
export async function pollSourceScan(id, {
  signal, onUpdate = () => {}, attempts = 20, intervalMs = 3000, maxDurationMs = 60000, wait = abortableDelay,
} = {}, transport = globalThis.fetch) {
  let source;
  const deadline = AbortSignal.timeout(maxDurationMs);
  const requestSignal = signal ? AbortSignal.any([signal, deadline]) : deadline;
  try {
    for (let attempt = 0; attempt < attempts; attempt += 1) {
      requestSignal.throwIfAborted();
      const fresh = await loadIngestionSource(id, { signal: requestSignal }, transport);
      requestSignal.throwIfAborted();
      source = fresh;
      onUpdate(source);
      if (!pendingSourceScan(source)) return { reason: "completed", source };
      if (attempt + 1 < attempts) await wait(intervalMs, requestSignal);
    }
  } catch (error) {
    if (!deadline.aborted || signal?.aborted || !source) throw error;
  }
  return { reason: "limit", source };
}

export async function createS3Source(request, transport = globalThis.fetch) {
  return connectionRequest("/api/v1/ingestion/sources", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(request),
  }, transport);
}

export async function testSourceConnection(id, transport = globalThis.fetch) {
  return connectionRequest(sourceControlPath(id, "/test"), { method: "POST" }, transport);
}

export async function syncSource(id, transport = globalThis.fetch) {
  return connectionRequest(sourceControlPath(id, "/sync"), { method: "POST" }, transport);
}

export async function setSourceEnabled(id, enabled, transport = globalThis.fetch) {
  return connectionRequest(sourceControlPath(id), {
    method: "PATCH", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ enabled }),
  }, transport);
}

import { apiFetch } from "./access.mjs";
import { addDecimals, negateDecimal } from "./decimal.mjs";

export async function proposalApi(path, body, signal) {
  const response = await apiFetch(`/api/v1${path}`, {
    method: body === undefined ? "GET" : "POST",
    headers: { "content-type": "application/json" },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal,
  });
  let result;
  try {
    result = await response.json();
  } catch {
    const error = new Error(
      "The service returned an unreadable response. Your edits are still here.",
    );
    error.status = response.status;
    throw error;
  }
  if (!response.ok || !result.success) {
    const error = new Error(result.error?.message || "Request failed");
    error.status = response.status;
    throw error;
  }
  return result.data;
}
export function proposalFailure(error) {
  return {
    kind:
      error.status === 409
        ? "conflict"
        : [400, 422].includes(error.status)
          ? "invalid"
          : "retryable",
    message: error.message || "Request failed",
  };
}
export function evidenceIsCurrent(record, run) {
  return (
    !!run &&
    run.revision === record.revision &&
    run.data_revision === record.data_revision &&
    run.engine_version === record.validation_engine_version
  );
}
export function shouldAutoValidate(record) {
  if (!record || record.status !== "draft") return false;
  const run = record.validation;
  if (!run) return true;
  if (run.status === "running") return false;
  return (
    run.revision !== record.revision ||
    (run.status === "passed" && !evidenceIsCurrent(record, run))
  );
}
export function proposalStatus(record, dirty = false) {
  if (record?.status === "committed") return "Published";
  if (dirty) return "Unsaved changes";
  const run = record?.validation;
  if (!run) return "Draft";
  if (run.revision !== record.revision) return "Outdated";
  if (run.status === "running") return "Validating";
  if (run.status === "passed" && evidenceIsCurrent(record, run))
    return "Ready";
  if (run.status === "passed") return "Outdated";
  return run.status === "failed" ? "Validation failed" : "Draft";
}
export function bucketChanges(
  before = [],
  after = [],
  dimension,
  metric = "effective_cost",
) {
  const buckets = new Map();
  for (const [rows, side] of [
    [before, "before"],
    [after, "after"],
  ])
    for (const row of rows) {
      const key = JSON.stringify(row[dimension] ?? null);
      const item = buckets.get(key) || {
        value: row[dimension] ?? null,
        before: "0",
        after: "0",
      };
      if (row[metric] != null)
        item[side] = addDecimals(item[side], row[metric]);
      buckets.set(key, item);
    }
  return [...buckets.values()].map((item) => ({
    ...item,
    delta: addDecimals(item.after, negateDecimal(item.before)),
  }));
}
export function initialProposal() {
  const end = new Date();
  const start = new Date(end);
  start.setUTCDate(start.getUTCDate() - 30);
  return {
    title: "New analysis",
    description: "",
    dimensions: [],
    charts: [
      {
        name: `analysis-${Date.now()}`,
        title: "Cloud costs",
        kind: "bar",
        spec: {
          dimensions: ["service"],
          metrics: ["effective_cost"],
          time_range: {
            start: start.toISOString().slice(0, 10),
            end: end.toISOString().slice(0, 10),
            granularity: "weekly",
          },
          sort: [],
          limit: 100,
          include_time_series: false,
        },
      },
    ],
    delete_dimensions: [],
    delete_charts: [],
    assertions: [],
  };
}

export function conditionText(condition) {
  if (["is_null", "is_not_null"].includes(condition.op)) return "";
  return ["in", "not_in"].includes(condition.op)
    ? typeof condition.value === "string"
      ? condition.value
      : JSON.stringify(condition.value ?? [])
    : String(condition.value ?? "");
}
export function conditionPatch(condition, text) {
  if (["is_null", "is_not_null"].includes(condition.op)) return { value: null };
  if (["in", "not_in"].includes(condition.op)) {
    let value;
    try {
      value = JSON.parse(text);
    } catch {
      throw new Error(
        'Enter values as a JSON array, for example ["Platform","Data"].',
      );
    }
    if (!Array.isArray(value))
      throw new Error(
        'Enter values as a JSON array, for example ["Platform","Data"].',
      );
    return { value };
  }
  return { value: text };
}
export function ruleResultMode(rule) {
  return rule.extract ? "extract" : rule.value_from ? "source" : "fixed";
}
export function setRuleResultMode(
  rule,
  mode,
  column = rule.conditions?.[0]?.column || "",
) {
  const next = { ...rule };
  delete next.value_from;
  delete next.extract;
  if (mode === "source") next.value_from = rule.value_from || column;
  if (mode === "extract")
    next.extract = rule.extract || { column, pattern: "(.*)", group: 1 };
  return next;
}
function readable(value) {
  if (value == null || value === "") return "—";
  return typeof value === "string" ? value : JSON.stringify(value);
}
export function ruleDescription(rule) {
  const conditions =
    (rule.conditions || [])
      .map(
        (c) =>
          `${c.column} ${c.op.replaceAll("_", " ")}${["is_null", "is_not_null"].includes(c.op) ? "" : ` ${readable(c.value)}`}`,
      )
      .join(" AND ") || "All remaining records";
  const result = rule.extract
    ? `capture ${rule.extract.group ?? 1} from ${rule.extract.column} using ${rule.extract.pattern}`
    : rule.value_from
      ? `value from ${rule.value_from}`
      : readable(rule.value);
  return `${conditions} → ${result}`;
}
function assetFields(asset, kind) {
  if (kind === "dimension")
    return {
      "Display name": asset.label || asset.name,
      Type: asset.type,
      "Unmatched costs": asset.fallback ?? "Other",
      Expression: asset.expression ?? null,
      ...Object.fromEntries(
        (asset.rules || []).map((r, i) => [
          `Rule ${i + 1}`,
          ruleDescription(r),
        ]),
      ),
      Allocation: asset.allocation ?? null,
    };
  const spec = asset.spec || {};
  return {
    Title: asset.title,
    Presentation: asset.kind,
    "Group by": spec.dimensions,
    Metrics: spec.metrics ?? ["effective_cost"],
    Period: spec.time_range,
    Filters: spec.filters ?? null,
    Sort: spec.sort ?? [],
    "Row limit": spec.limit ?? 100,
    "Time series": spec.include_time_series ?? false,
    Comparison: spec.comparison ?? null,
  };
}
export function proposalChanges(base, proposal) {
  const changes = [];
  for (const [kind, collection, deletion] of [
    ["dimension", "dimensions", "delete_dimensions"],
    ["chart", "charts", "delete_charts"],
  ]) {
    const existing = new Map(
      (base?.[collection] || []).map((asset) => [asset.name, asset]),
    );
    for (const asset of proposal?.[collection] || []) {
      const previous = existing.get(asset.name);
      const before = previous ? assetFields(previous, kind) : {};
      const after = assetFields(asset, kind);
      const labels = [
        ...new Set([...Object.keys(before), ...Object.keys(after)]),
      ];
      const fields = labels
        .filter(
          (label) =>
            JSON.stringify(before[label]) !== JSON.stringify(after[label]),
        )
        .map((label) => ({
          label,
          before: readable(before[label]),
          after: readable(after[label]),
        }));
      changes.push({
        kind,
        name: asset.name,
        action: previous ? (fields.length ? "Changed" : "Unchanged") : "Added",
        fields,
      });
    }
    for (const name of proposal?.[deletion] || [])
      changes.push({
        kind,
        name,
        action: "Deleted",
        fields: Object.entries(assetFields(existing.get(name) || {}, kind))
          .filter(([, v]) => v != null)
          .map(([label, v]) => ({ label, before: readable(v), after: "—" })),
      });
  }
  return changes;
}
export function unassignedPercentage(coverage) {
  if (
    !coverage ||
    !/^\d+$/.test(coverage.records) ||
    !/^\d+$/.test(coverage.unassigned_records) ||
    BigInt(coverage.records) === 0n
  )
    return null;
  const hundredths =
    (BigInt(coverage.unassigned_records) * 10000n) / BigInt(coverage.records);
  return `${hundredths / 100n}.${String(hundredths % 100n).padStart(2, "0")}%`;
}

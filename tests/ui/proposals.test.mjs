import test from "node:test";
import assert from "node:assert/strict";
import {
  proposalStatus,
  shouldAutoValidate,
  bucketChanges,
} from "../../frontend/src/lib/proposals.mjs";
test("promoted drafts are shown as published, without changing stored status", () => {
  assert.equal(proposalStatus({ status: "committed" }), "Published");
});
test("ready is tied to draft and data revisions; dirty drafts cannot commit", () => {
  const record = {
    status: "draft",
    revision: 2,
    data_revision: 10,
    validation: { status: "passed", revision: 2, data_revision: 10 },
  };
  assert.equal(proposalStatus(record), "Ready");
  const staleEngine = {
    ...record,
    validation_engine_version: "proposal-v3",
    validation: { ...record.validation, engine_version: "proposal-v2" },
  };
  assert.equal(proposalStatus(staleEngine), "Outdated");
  assert.equal(shouldAutoValidate(staleEngine), true);
  assert.equal(proposalStatus(record, true), "Unsaved changes");
  assert.equal(proposalStatus({ ...record, data_revision: 11 }), "Outdated");
  assert.equal(proposalStatus({ ...record, revision: 3 }), "Outdated");
  assert.equal(
    proposalStatus({
      ...record,
      validation: { ...record.validation, status: "failed" },
    }),
    "Validation failed",
  );
});
test("bucket impact preserves exact credits and large monetary values", () => {
  const changes = bucketChanges(
    [
      { team: "A", effective_cost: "9007199254740993.01" },
      { team: "B", effective_cost: "-2" },
    ],
    [
      { team: "A", effective_cost: "9007199254740993.03" },
      { team: "C", effective_cost: "-2" },
    ],
    "team",
  );
  assert.equal(changes[0].delta, "0.02");
  assert.equal(changes[1].delta, "2");
  assert.equal(changes[2].delta, "-2");
});

test("automatic validation refreshes stale data once and stops on failed or running work", () => {
  const record = {
    status: "draft",
    revision: 2,
    data_revision: 11,
    validation: { status: "passed", revision: 2, data_revision: 10 },
  };
  assert.equal(shouldAutoValidate(record), true);
  assert.equal(
    shouldAutoValidate({
      ...record,
      validation: { ...record.validation, data_revision: 11 },
    }),
    false,
  );
  assert.equal(
    shouldAutoValidate({
      ...record,
      validation: { ...record.validation, status: "running" },
    }),
    false,
  );
  assert.equal(
    shouldAutoValidate({
      ...record,
      validation: { ...record.validation, status: "failed" },
    }),
    false,
  );
  assert.equal(
    shouldAutoValidate({
      ...record,
      validation: { ...record.validation, status: "failed", revision: 1 },
    }),
    true,
  );
  assert.equal(shouldAutoValidate({ ...record, status: "committed" }), false);
});

test("save failures distinguish conflicts, invalid definitions, and retryable network failures", async () => {
  const { proposalFailure } =
    await import("../../frontend/src/lib/proposals.mjs");
  assert.equal(proposalFailure({ status: 409 }).kind, "conflict");
  assert.equal(proposalFailure({ status: 422 }).kind, "invalid");
  assert.equal(proposalFailure({ status: 503 }).kind, "retryable");
  assert.equal(
    proposalFailure(new TypeError("Failed to fetch")).kind,
    "retryable",
  );
});

test("readable changes report added, changed, and deleted assets without version noise", async () => {
  const { proposalChanges } =
    await import("../../frontend/src/lib/proposals.mjs");
  const previous = {
    name: "team",
    label: "Team",
    type: "custom",
    fallback: "Other",
    rules: [
      {
        conditions: [{ column: "tag:Team", op: "eq", value: "a" }],
        value: "A",
      },
    ],
    revision: 5,
    definition_hash: "old",
  };
  const edited = {
    ...previous,
    fallback: "Unassigned",
    revision: 0,
    definition_hash: undefined,
  };
  const changes = proposalChanges(
    { dimensions: [previous], charts: [{ name: "old", title: "Old" }] },
    {
      dimensions: [edited, { name: "tag:Owner", type: "tag" }],
      charts: [],
      delete_charts: ["old"],
    },
  );
  assert.deepEqual(
    changes.map((c) => [c.name, c.action]),
    [
      ["team", "Changed"],
      ["tag:Owner", "Added"],
      ["old", "Deleted"],
    ],
  );
  assert.equal(changes[0].fields.length, 1);
  assert.equal(changes[0].fields[0].label, "Unmatched costs");
  assert.equal(changes[0].fields[0].before, "Other");
  assert.equal(changes[0].fields[0].after, "Unassigned");
});

test("condition and result edits preserve list members and source/extraction rules", async () => {
  const { conditionText, conditionPatch, ruleResultMode, setRuleResultMode } =
    await import("../../frontend/src/lib/proposals.mjs");
  const condition = { column: "tag:Team", op: "in", value: ["a,b", "c"] };
  assert.equal(conditionText(condition), '["a,b","c"]');
  assert.deepEqual(conditionPatch(condition, '["a,b","d"]'), {
    value: ["a,b", "d"],
  });
  assert.throws(() => conditionPatch(condition, "a,b"), /JSON array/);
  assert.deepEqual(conditionPatch({ op: "is_null" }, "ignored"), {
    value: null,
  });
  const source = { conditions: [], value_from: "tag:Team", value: "" };
  assert.equal(ruleResultMode(source), "source");
  const extraction = setRuleResultMode(source, "extract", "resource_name");
  assert.equal(extraction.value_from, undefined);
  assert.deepEqual(extraction.extract, {
    column: "resource_name",
    pattern: "(.*)",
    group: 1,
  });
  assert.equal(ruleResultMode(extraction), "extract");
  const fixed = setRuleResultMode(extraction, "fixed");
  assert.equal(fixed.extract, undefined);
  assert.equal(fixed.value_from, undefined);
});

test("unassigned record percentages remain exact for counts beyond JavaScript integer precision", async () => {
  const { unassignedPercentage } =
    await import("../../frontend/src/lib/proposals.mjs");
  assert.equal(
    unassignedPercentage({
      records: "900719925474099300",
      unassigned_records: "225179981368524825",
    }),
    "25.00%",
  );
  assert.equal(
    unassignedPercentage({ records: "0", unassigned_records: "0" }),
    null,
  );
});

test("definition diffs treat omitted optional fields and server defaults as the same meaning", async () => {
  const { proposalChanges } =
    await import("../../frontend/src/lib/proposals.mjs");
  const base = {
    dimensions: [
      {
        name: "team",
        label: "team",
        type: "custom",
        expression: null,
        allocation: null,
        fallback: "Other",
        rules: [],
      },
    ],
    charts: [],
  };
  const proposal = {
    dimensions: [{ name: "team", type: "custom", rules: [] }],
    charts: [],
  };
  assert.deepEqual(proposalChanges(base, proposal)[0].fields, []);
});

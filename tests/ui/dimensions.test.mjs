import { test } from "node:test";
import { strict as A } from "node:assert";
import {
  blankDimension,
  blankAllocationDimension,
  tagLabel,
  buildDimensionList,
  dimensionBuilderHref,
  dimensionPayload,
  draftFingerprint,
  dimensionGroupLabel,
  dimensionGroups,
  explorerHref,
  filterDimensions,
  previewRequest,
} from "../../frontend/src/lib/dimensions.mjs";

// The fixture contains built-in, stored tag, discovered tag, and custom dimensions.
const FIXTURE = [
  { name: "provider", label: "Provider", type: "builtin" },
  { name: "tag:Team", label: 'tag:"Team"', type: "tag" },
  { name: "cost_center", label: "Cost center", type: "custom" },
];

test("tagLabel marks leading/trailing whitespace with ·", () => {
  A.equal(tagLabel("Team"), 'tag:"Team"');
  // Show one marker for each leading or trailing space.
  A.equal(tagLabel(" Owner "), 'tag:"·Owner·"');
  // Show both trailing spaces.
  A.equal(tagLabel("Team  "), 'tag:"Team··"');
  A.equal(tagLabel(" spaced"), 'tag:"·spaced"');
});

test("buildDimensionList merges dims + tag_keys without duplicates and sorts", () => {
  const dims = [{ name: "provider", label: "Provider", type: "builtin" }];
  // Add the tag that occurs only in schema discovery.
  const tagKeys = ["Service", "Team"];
  const out = buildDimensionList(dims.concat([{ name: "tag:Service", label: 'tag:"Service"', type: "tag" }]), tagKeys);

  const names = out.map((d) => d.name);
  A.ok(names.includes("provider"));
  A.ok(names.includes("tag:Service"));
  A.ok(names.includes("tag:Team"));
  // Do not duplicate a stored tag during schema discovery.
  A.equal(names.filter((n) => n === "tag:Service").length, 1);
  // Sort with the tag prefix removed.
  A.deepEqual(names, ["provider", "tag:Service", "tag:Team"]);
});

test("buildDimensionList golden: tag naming + · marking preserved", () => {
  const out = buildDimensionList(
    [{ name: "provider", label: "Provider", type: "builtin" }],
    ["Team", " Owner "]
  );
  const team = out.find((d) => d.name === "tag:Team");
  const owner = out.find((d) => d.name === "tag: Owner ");
  A.equal(team.label, 'tag:"Team"');
  // Show one marker for each leading or trailing space.
  A.equal(owner.label, 'tag:"·Owner·"');
  A.equal(owner.type, "tag");
});

test("buildDimensionList is null-safe", () => {
  A.deepEqual(buildDimensionList(null, null), []);
  A.deepEqual(buildDimensionList([], []), []);
});

test("dimensionGroupLabel maps type → group", () => {
  A.equal(dimensionGroupLabel("builtin"), "Standard dimensions");
  A.equal(dimensionGroupLabel("standard"), "Standard dimensions");
  A.equal(dimensionGroupLabel("tag"), "Tags");
  A.equal(dimensionGroupLabel("custom"), "Custom dimensions");
});

test("dimensionGroups returns three ordered groups, dropping empties", () => {
  const groups = dimensionGroups(FIXTURE);
  A.deepEqual(
    groups.map(([label]) => label),
    ["Standard dimensions", "Tags", "Custom dimensions"]
  );
});

test("dimensionGroups maps type correctly into each group", () => {
  const groups = dimensionGroups(FIXTURE);
  const byLabel = Object.fromEntries(groups.map(([l, items]) => [l, items]));
  A.deepEqual(byLabel["Standard dimensions"].map((d) => d.name), ["provider"]);
  A.deepEqual(byLabel["Tags"].map((d) => d.name), ["tag:Team"]);
  A.deepEqual(byLabel["Custom dimensions"].map((d) => d.name), ["cost_center"]);
});

test("dimensionGroups drops groups with no members", () => {
  const onlyTags = [{ name: "tag:Team", label: 'tag:"Team"', type: "tag" }];
  const groups = dimensionGroups(onlyTags);
  A.deepEqual(
    groups.map(([label]) => label),
    ["Tags"]
  );
});

test("filterDimensions: empty query returns all groups in order", () => {
  const groups = filterDimensions(FIXTURE, "");
  A.deepEqual(
    groups.map(([label]) => label),
    ["Standard dimensions", "Tags", "Custom dimensions"]
  );
});

test("filterDimensions: matches by label (case-insensitive substring)", () => {
  const groups = filterDimensions(FIXTURE, "cost center");
  A.equal(groups.length, 1);
  A.equal(groups[0][0], "Custom dimensions");
  A.equal(groups[0][1][0].name, "cost_center");
});

test("filterDimensions: matches by raw name incl. tag: prefix (team → tag:Team)", () => {
  const groups = filterDimensions(FIXTURE, "team");
  A.equal(groups.length, 1);
  A.equal(groups[0][0], "Tags");
  A.equal(groups[0][1][0].name, "tag:Team");
});

test("filterDimensions: tag:ow matches tag:Owner via raw name", () => {
  const withOwner = FIXTURE.concat([{ name: "tag:Owner", label: 'tag:"Owner"', type: "tag" }]);
  const groups = filterDimensions(withOwner, "tag:ow");
  A.equal(groups.length, 1);
  A.equal(groups[0][0], "Tags");
  A.equal(groups[0][1][0].name, "tag:Owner");
});

test("filterDimensions: case-insensitive substring on both label and name", () => {
  const groups = filterDimensions(FIXTURE, "PROV");
  A.equal(groups.length, 1);
  A.equal(groups[0][0], "Standard dimensions");
  A.equal(groups[0][1][0].name, "provider");
});

test("filterDimensions: drops a group with zero matches, preserves order otherwise", () => {
  // The raw tag names match this search.
  const groups = filterDimensions(FIXTURE, "tag");
  A.deepEqual(
    groups.map(([label]) => label),
    ["Tags"]
  );
});

test("filterDimensions: no matches anywhere → empty list", () => {
  A.deepEqual(filterDimensions(FIXTURE, "zzznomatch"), []);
});

test("dimensionPayload normalizes a draft for the automation API", () => {
  const draft = blankDimension("service_category");
  draft.name = " workload_class ";
  draft.label = "Workload class";
  draft.rules[0].conditions[0].value = "Compute";
  draft.rules[0].value = "Compute";
  A.deepEqual(dimensionPayload(draft), {
    name: "workload_class",
    label: "Workload class",
    type: "custom",
    rules: [{ conditions: [{ column: "service_category", op: "eq", value: "Compute" }], value: "Compute" }],
    fallback: "Other",
  });
});

test("dimensionPayload parses list operators and clears valueless operators", () => {
  const draft = blankDimension("provider");
  draft.rules[0].conditions = [
    { column: "provider", op: "in", value: "AWS, GCP, " },
    { column: "region", op: "is_null", value: "ignored" },
  ];
  A.deepEqual(dimensionPayload(draft).rules[0].conditions.map((condition) => condition.value), [["AWS", "GCP"], null]);
});

test("dimensionPayload preserves dynamic GroupBy rules", () => {
  const draft = blankDimension("tag:microservice");
  draft.name = "microservice";
  draft.label = "Microservice";
  draft.rules[0].resultMode = "source";
  draft.rules[0].valueFrom = "tag:microservice";
  draft.rules[0].conditions[0].op = "is_not_null";
  A.deepEqual(dimensionPayload(draft).rules[0], {
    conditions: [{ column: "tag:microservice", op: "is_not_null", value: null }],
    value_from: "tag:microservice",
  });
});

test("dimensionPayload builds a proportional shared-cost allocation", () => {
  const draft = blankAllocationDimension("microservice", "service_category");
  draft.name = "microservice_with_shared";
  draft.label = "Microservice with shared costs";
  draft.allocation.rules[0].name = "networking";
  draft.allocation.rules[0].conditions[0].value = "Networking";
  draft.allocation.rules[0].method = "proportional";
  draft.allocation.rules[0].basisConditions = [{ column: "tag:microservice", op: "is_not_null", value: "" }];
  A.deepEqual(dimensionPayload(draft), {
    name: "microservice_with_shared",
    label: "Microservice with shared costs",
    type: "allocation",
    rules: [],
    fallback: "Unallocated",
    allocation: {
      base_dimension: "microservice",
      rules: [{
        name: "networking",
        spend_filter: { type: "condition", column: "service_category", op: "eq", value: "Networking" },
        method: {
          type: "proportional",
          basis_filter: { type: "condition", column: "tag:microservice", op: "is_not_null", value: null },
        },
        recipients: { include: [], exclude: [] },
      }],
    },
  });
});

test("previewRequest keeps draft separate from the query scope", () => {
  const dimension = dimensionPayload({ ...blankDimension("provider"), name: "cloud", label: "Cloud" });
  A.deepEqual(previewRequest(dimension, "2026-01-01", "2026-02-01"), {
    dimension,
    spec: {
      dimensions: [],
      metrics: ["effective_cost"],
      time_range: { start: "2026-01-01", end: "2026-02-01", granularity: "monthly" },
      sort: [],
      limit: 100,
    },
  });
});

test("draft fingerprints and deep links are deterministic", () => {
  const dimension = { name: "business unit" };
  A.equal(draftFingerprint(dimension, "2026-01-01", "2026-02-01"), draftFingerprint(dimension, "2026-01-01", "2026-02-01"));
  A.equal(explorerHref("business unit"), "/explore?dimension=business%20unit");
  A.equal(dimensionBuilderHref("tag:Cost Center"), "/dimensions?from=tag%3ACost%20Center");
});

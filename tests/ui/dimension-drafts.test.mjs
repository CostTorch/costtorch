import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const workspace = readFileSync(
  new URL("../../frontend/src/Proposals.jsx", import.meta.url),
  "utf8",
);
const publicationHistory = readFileSync(
  new URL("../../frontend/src/components/proposals/PublicationHistory.jsx", import.meta.url),
  "utf8",
);
const section = (start, end, source = workspace) => {
  const from = source.indexOf(start);
  assert.ok(from >= 0, `Missing section: ${start}`);
  if (end === undefined) return source.slice(from);
  const to = source.indexOf(end, from + start.length);
  assert.ok(to > from, `Missing end of section: ${end}`);
  return source.slice(from, to);
};

test("dimensions drafts list contains active durable drafts and starts new dimensions in the catalog", () => {
  const list = section(
    "export function DimensionDrafts()",
    "export function DimensionDraftWorkspace()",
  );
  assert.match(list, /proposalApi\("\/change-sets\?status=draft"\)/);
  assert.match(list, /filter\(\(item\) => item\.status === "draft"\)/);
  assert.match(list, /<DimensionTabs\s*\/>/);
  assert.match(list, /href="\/dimensions\?create=grouping"/);
  assert.match(list, /to=\{`\/dimensions\/drafts\/\$\{item\.id\}`\}/);
  assert.match(list, /<AgentDraftGuide\s*\/>/);
  assert.match(list, /setInterval\(refresh, 2000\)/);
  assert.match(list, /clearInterval\(timer\)/);
  assert.doesNotMatch(list, /<Assistant|initialProposal|method:\s*"POST"/);
});

test("draft definitions place dimensions before their associated charts", () => {
  const draft = section(
    '<h2 className="font-semibold">Definition</h2>',
    'aria-label="Draft JSON"',
  );
  assert.ok(draft.indexOf("draft.dimensions.map") >= 0);
  assert.ok(
    draft.indexOf("draft.dimensions.map") < draft.indexOf("draft.charts.map"),
  );
  assert.match(draft, /Associated charts/);
});

test("dimension workspace keeps promotion self-service and tied to current validation and publisher access", () => {
  const draft = section("export function DimensionDraftWorkspace()");
  assert.match(draft, /to="\/dimensions\/drafts"/);
  assert.match(
    draft,
    /!access\.can_publish \|\| status !== "Ready" \|\| !!busy \|\| conflict/,
  );
  assert.match(draft, /\/change-sets\/\$\{id\}\/commit/);
  assert.match(draft, /expected_revision: record\.revision/);
  assert.match(draft, /validation_id: record\.validation\.id/);
  assert.match(draft, />\s*Promote draft\s*</);
  assert.match(draft, /status === "Published"/);
  assert.match(draft, /Publisher access is required to promote/);
  assert.doesNotMatch(
    draft,
    /Commit to organization|Reload current proposal|Proposal name|Loading proposal/,
  );
});

test("connected agent guidance precedes an optional collapsed in-app assistant", () => {
  const draft = section("export function DimensionDraftWorkspace()");
  assert.ok(draft.indexOf("<AgentDraftGuide") < draft.indexOf("<Assistant"));
  assert.match(
    draft,
    /<details[^>]*>[\s\S]*?<summary[^>]*>\s*Use the in-app assistant\s*<\/summary>[\s\S]*?<Assistant/,
  );
  assert.doesNotMatch(draft, /<details[^>]*\bopen\b/);
});

test("publication history links releases and rollback drafts to their dimension workspace", () => {
  assert.match(publicationHistory, /<DimensionTabs\s*\/>/);
  assert.ok(publicationHistory.includes('to={`/dimensions/drafts/${release.change_set_id}`}'));
  assert.ok(publicationHistory.includes('/releases/${release.id}/rollback'));
  assert.ok(publicationHistory.includes('navigate(`/dimensions/drafts/${draft.id}`)'));
  assert.match(publicationHistory, />\s*Stage rollback\s*</);
});

test("shared dimension navigation exposes Published and Drafts with a current route indicator", () => {
  const tabs = readFileSync(
    new URL("../../frontend/src/components/DimensionTabs.jsx", import.meta.url),
    "utf8",
  );
  assert.match(tabs, /useLocation/);
  assert.match(tabs, /pathname\.startsWith\("\/dimensions\/drafts"\)/);
  assert.match(tabs, /href: "\/dimensions", label: "Published"/);
  assert.match(tabs, /href: "\/dimensions\/drafts", label: "Drafts"/);
  assert.match(tabs, /aria-current=\{current \? "page" : undefined\}/);
});

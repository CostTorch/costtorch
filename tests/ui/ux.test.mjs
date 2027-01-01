import { test } from "node:test";
import { strict as A } from "node:assert";
import fs from "node:fs";
import { dimensionGroups } from "../../frontend/src/lib/dimensions.mjs";

const appShell = fs.readFileSync("frontend/src/AppShell.jsx", "utf8");
const explorer = fs.readFileSync("frontend/src/CostExplorer.jsx", "utf8");
const costChart = fs.readFileSync("frontend/src/components/explorer/CostChart.jsx", "utf8");
const dimensions = fs.readFileSync("frontend/src/Dimensions.jsx", "utf8");
const main = fs.readFileSync("frontend/src/main.jsx", "utf8");
const styles = fs.readFileSync("frontend/src/styles.css", "utf8");
const sidebarLayout = fs.readFileSync("frontend/src/components/ui/PageLayout.jsx", "utf8");

test("UX copy hides implementation details", () => {
  A.match(appShell, /Data service/);
  A.doesNotMatch(appShell, /CostTorch API|Axum API/);
  A.doesNotMatch(explorer, /vs previous/);
});

// Verify the ordered groups in the searchable dimension selector.
test("dimension selector groups standard, tag, and custom dimensions", () => {
  // Explorer uses the combobox and no longer emits the removed optgroup path.
  A.match(explorer, /DimensionCombobox/);
  A.doesNotMatch(explorer, /<optgroup|DimensionOptions/);
  // Pure grouping logic still emits the three ordered groups.
  const groups = dimensionGroups([
    { name: "provider", label: "Provider", type: "builtin" },
    { name: "tag:Team", label: 'tag:"Team"', type: "tag" },
    { name: "cost_center", label: "Cost center", type: "custom" },
  ]);
  A.deepEqual(
    groups.map(([label]) => label),
    ["Standard dimensions", "Tags", "Custom dimensions"]
  );
});

test("filter value menu closes on outside click and uses full-row options", () => {
  A.match(explorer, /document\.addEventListener\('pointerdown', close\)/);
  A.match(explorer, /className="flex w-full items-center/);
});

test("dimension and ingestion navigation are available and API status comes from health", () => {
  A.match(appShell, /href: ['"]\/dimensions/);
  A.doesNotMatch(appShell, /label: ['"]Proposals['"]/);
  A.doesNotMatch(appShell, /label: ['"](?:Library|Reference)['"]/);
  A.match(main, /path="library" element={<Navigate to="\/charts" replace/);
  A.match(appShell, /href: ['"]\/ingestion['"]/);
  A.match(main, /path="dimensions"/);
  A.match(main, /path="ingestion"/);
  A.match(appShell, /fetch\(['"]\/api\/v1\/health/);
  A.match(appShell, /checking|degraded/i);
  A.doesNotMatch(appShell, />online</);
});

test("appearance defaults to system with explicit light and dark overrides", () => {
  A.match(styles, /color-scheme: light dark/);
  for (const scheme of ["light", "dark"]) {
    A.ok(styles.includes(`[data-appearance="${scheme}"] { color-scheme: ${scheme}; }`));
  }
});

test("async results and chart expose accessible status and data alternatives", () => {
  A.match(explorer, /aria-live="polite"/);
  A.match(explorer, /role="status"/);
  A.match(costChart, /aria-label=.*cost chart/i);
  A.match(costChart, /aria-describedby=\{descriptionId\}/);
  A.match(explorer, /<Button[^>]+aria-label={`View details for/);
});

test("mobile layout contains wide result tables and preserves preset URL state", () => {
  A.match(sidebarLayout, /overflow-x-hidden/);
  A.match(explorer, /buildViewSearch\(spec\.spec, controls/);
  A.match(explorer, /searchParams\.get\('preset'\)/);
});

test("dimensions save validated drafts and link to Explorer", () => {
  A.match(dimensions, /Continue to preview/);
  A.match(dimensions, /Test on cost data/);
  A.ok(dimensions.includes("|| !tested"));
  A.match(dimensions, /api\('\/change-sets'/);
  A.match(dimensions, /Save draft/);
  A.match(dimensions, /Open in Explorer/);
  A.match(explorer, /Create dimension/);
  A.match(explorer, /requestedDimension/);
});

test("app shell displays deployed version and git revision once in the footer", () => {
  A.match(appShell, /git_sha/);
  A.match(appShell, /formatBuildRevision/);
  A.doesNotMatch(appShell, /data-testid="deployed-revision"/);
  A.match(appShell, /data-testid="footer-revision"/);
});

test("app shell offers licensing information and the configured build source", () => {
  A.match(appShell, /Apache-2\.0/);
  A.match(appShell, /https:\/\/www\.apache\.org\/licenses\/LICENSE-2\.0/);
  A.match(appShell, /href="\/third-party-licenses\.txt"/);
  A.match(appShell, /import\.meta\.env\.VITE_COSTTORCH_SOURCE_URL/);
  A.match(appShell, /sourceUrl && <a [^>]*href=\{sourceUrl\}[^>]*>Source code/);
});

// Static guard for the embedded Vite build. The Rust binary embeds ui/ with
// rust-embed, so production needs the built index, JS, and CSS committed.

import { test } from "node:test";
import { strict as A } from "node:assert";
import fs from "node:fs";
import path from "node:path";

const UI = path.resolve("ui");
const fsPath = (urlPath) => path.join(UI, urlPath.replace(/^\//, ""));
const resolveRelative = (importerUrl, spec) => new URL(spec, new URL(importerUrl, "file://")).pathname;

test("Vite build emits the embedded app shell and fixed asset paths", () => {
  const html = fs.readFileSync(path.join(UI, "index.html"), "utf8");
  A.match(html, /<div id="root"><\/div>/);
  A.match(html, /<script[^>]+type="module"[^>]+src="\/js\/app\.js"/);
  A.match(html, /<link[^>]+href="\/css\/app\.css"/);
});

test("every script and stylesheet referenced by index.html exists", () => {
  const html = fs.readFileSync(path.join(UI, "index.html"), "utf8");
  const refs = [
    ...html.matchAll(/<script[^>]+src=["']([^"']+)["']/g),
    ...html.matchAll(/<link[^>]+href=["']([^"']+)["']/g),
  ]
    .map((m) => m[1])
    .filter((s) => !s.startsWith("http") && !s.startsWith("data:") && !s.startsWith("#"));
  A.ok(refs.length >= 2, "index.html should reference built JS and CSS");
  const missing = refs.filter((r) => !fs.existsSync(fsPath(resolveRelative("/index.html", r))));
  A.deepEqual(missing, [], `unresolved html asset refs: ${missing.join(", ")}`);
});

test("built JS and CSS are non-trivial", () => {
  const js = fs.readFileSync(fsPath("/js/app.js"), "utf8");
  const css = fs.readFileSync(fsPath("/css/app.css"), "utf8");
  A.ok(js.length > 10_000, "React bundle should be present");
  A.ok(css.length > 1_000, "Tailwind CSS should be present");
  A.match(css, /tailwindcss/, "compiled CSS should be produced by Tailwind");
});

test("no production health-poll reload script", () => {
  const html = fs.readFileSync(path.join(UI, "index.html"), "utf8");
  A.doesNotMatch(html, /health-poll|\/api\/v1\/health[\s\S]*reload/i);
});

// Verify the imports in the built bundle, not only in source files.
test("DimensionCombobox and dimensions.mjs resolve in the built bundle", () => {
  const explorerSrc = fs.readFileSync(path.resolve("frontend/src/CostExplorer.jsx"), "utf8");
  A.match(explorerSrc, /from ['"].*components\/DimensionCombobox\.jsx['"]/);
  A.match(explorerSrc, /buildDimensionList/);
  A.ok(fs.existsSync(path.resolve("frontend/src/components/DimensionCombobox.jsx")));
  A.ok(fs.existsSync(path.resolve("frontend/src/lib/dimensions.mjs")));
  A.ok(
    fs.readFileSync(path.resolve("frontend/src/lib/dimensions.mjs"), "utf8").includes("filterDimensions"),
    "dimensions.mjs must export filterDimensions"
  );

  const js = fs.readFileSync(fsPath("/js/app.js"), "utf8");
  // The combobox's group-header label strings prove the component compiled in.
  A.match(js, /No dimensions match/);
  A.match(js, /Standard dimensions|Tags|Custom dimensions/);
});

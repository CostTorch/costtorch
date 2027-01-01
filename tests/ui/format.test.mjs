import { test } from "node:test";
import { strict as A } from "node:assert";
import { fmtMoney, fmtNum, fmtCompact, formatBuildRevision, formatCost, metricCurrency, prettyCol } from "../../frontend/src/lib/format.mjs";

test("formatCost: exact table/mobile display shares two-decimal formatting", () => {
  A.equal(formatCost("1234567.891"), "1,234,567.89");
  A.equal(formatCost("-42.5"), "-42.50");
  A.equal(formatCost(null), "—");
  A.equal(formatCost("not-a-number"), "not-a-number");
});

test("fmtMoney: explicit currencies, never an implicit dollar", () => {
  A.equal(fmtMoney(0), "0.00");
  A.equal(fmtMoney(12.5, "USD"), "USD 12.50");
  A.equal(fmtMoney(12.345, "EUR"), "EUR 12.35");
  A.equal(fmtMoney("99.999", "JPY"), "JPY 100.00");
  A.equal(fmtMoney(-5.1, "GBP"), "GBP -5.10");
});

test("fmtMoney: humanized for large values", () => {
  A.equal(fmtMoney(1500, "EUR"), "EUR 1.5K");
  A.equal(fmtMoney(2_000_000, "USD"), "USD 2.00M");
  A.equal(fmtMoney(3_400_000_000), "3.40B");
});

test("fmtMoney: cost values round-trip as strings (BigDecimal contract — never f64 storage)", () => {
  // The API emits NUMERIC as a JSON string; fmtMoney must accept it.
  A.equal(fmtMoney("1234.56"), "1.2K");
  A.equal(fmtMoney("0.00"), "0.00");
});

test("fmtMoney: non-numeric input does not throw", () => {
  A.equal(fmtMoney(null), "—");
  A.equal(fmtMoney(undefined), "—");
  A.equal(fmtMoney("abc"), "abc");
});

test("money display preserves decimal precision and rejects partial numbers", () => {
  A.equal(formatCost("9007199254740993.125", "EUR"), "EUR 9,007,199,254,740,993.13");
  A.equal(formatCost("-0.005", "USD"), "USD -0.01");
  A.equal(formatCost("1.25e3", "EUR"), "EUR 1,250.00");
  A.equal(fmtMoney("12oops", "USD"), "12oops");
  A.equal(fmtMoney("0e9", "EUR"), "EUR 0.00");
});

test("metric currency follows billing, pricing and payment denominations", () => {
  const row = { billing_currency: 'EUR', pricing_currency: 'GBP', payment_currency: 'JPY' };
  A.equal(metricCurrency(row, 'effective_cost'), 'EUR');
  A.equal(metricCurrency(row, 'effective_cost_previous'), 'EUR');
  A.equal(metricCurrency(row, 'pricing_currency_effective_cost'), 'GBP');
  A.equal(metricCurrency(row, 'payment_currency_billed_cost'), 'JPY');
  A.equal(metricCurrency(row, 'count'), undefined);
  A.equal(metricCurrency({}, 'effective_cost'), undefined);
});

test("fmtNum: thousands separators, integer", () => {
  A.equal(fmtNum(0), "0");
  A.equal(fmtNum(12345), "12,345");
  A.equal(fmtNum("999999"), "999,999");
});

test("fmtCompact: axis ticks", () => {
  A.equal(fmtCompact(0), "0");
  A.equal(fmtCompact(999), "999");
  A.equal(fmtCompact(1500), "1.5K");
  A.equal(fmtCompact(2_500_000), "2.5M");
  A.equal(fmtCompact(4_000_000_000), "4.0B");
});

test("prettyCol: snake_case → Title Case", () => {
  A.equal(prettyCol("effective_cost"), "Effective Cost");
  A.equal(prettyCol("provider"), "Provider");
  A.equal(prettyCol("effective_cost_delta_pct"), "Effective Cost Delta Pct");
});

test("formatBuildRevision: formats version and short git SHA cleanly", () => {
  A.deepEqual(
    formatBuildRevision("0.1.0", "b800f1a832ad1234567890abcdef1234567890ab"),
    {
      label: "v0.1.0 · b800f1a8",
      versionLabel: "v0.1.0",
      shortSha: "b800f1a8",
      fullSha: "b800f1a832ad1234567890abcdef1234567890ab",
      title: "CostTorch v0.1.0 (b800f1a832ad1234567890abcdef1234567890ab)",
    }
  );
  A.deepEqual(formatBuildRevision("ux-review-fixture", ""), {
    label: "ux-review-fixture",
    versionLabel: "ux-review-fixture",
    shortSha: "",
    fullSha: "",
    title: "CostTorch ux-review-fixture",
  });
  A.deepEqual(formatBuildRevision("0.1.0", "unknown"), {
    label: "v0.1.0",
    versionLabel: "v0.1.0",
    shortSha: "",
    fullSha: "",
    title: "CostTorch v0.1.0",
  });
  A.deepEqual(formatBuildRevision("", "deadbeef1234"), {
    label: "deadbeef",
    versionLabel: "",
    shortSha: "deadbeef",
    fullSha: "deadbeef1234",
    title: "CostTorch revision deadbeef1234",
  });
  A.equal(formatBuildRevision("", ""), null);
  A.equal(formatBuildRevision("", "unknown"), null);
});

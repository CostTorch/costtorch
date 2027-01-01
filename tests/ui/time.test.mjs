import { test } from "node:test";
import { strict as A } from "node:assert";
import { displayRange, comparisonWindow, periodBuckets, periodKey, buildIndex, fmtPeriod, presetRange, toDateStr } from "../../frontend/src/lib/time.mjs";

// ── periodBuckets: zero-fill ───────────────────────────────────────────

test("periodBuckets: monthly includes a partial final month", () => {
  const b = periodBuckets("2025-01-01", "2025-03-15", "monthly");
  A.equal(b.length, 3);
  A.deepEqual(b.map(x => x.key), ["2025-01-01", "2025-02-01", "2025-03-01"]);
});

test("periodBuckets: daily respects the exclusive end", () => {
  const b = periodBuckets("2025-01-01", "2025-01-07", "daily");
  A.equal(b.length, 6);
  A.equal(b[0].key, "2025-01-01");
  A.equal(b[5].key, "2025-01-06");
});

test('all chart granularities exclude a bucket beginning at the end boundary', () => {
  A.deepEqual(periodBuckets('2026-04-01', '2026-10-01', 'monthly').map(x => x.key),
    ['2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01']);
  A.deepEqual(periodBuckets('2026-09-28', '2026-10-05', 'weekly').map(x => x.key), ['2026-09-28']);
  for (const granularity of ['hourly', 'daily', 'weekly', 'monthly']) {
    A.deepEqual(periodBuckets('2026-10-03', '2026-10-03', granularity), []);
    A.deepEqual(periodBuckets('2026-10-04', '2026-10-03', granularity), []);
    A.deepEqual(periodBuckets('invalid', '2026-10-03', granularity), []);
  }
});

test("periodBuckets: hourly enumerates UTC hours", () => {
  const b = periodBuckets("2025-01-01", "2025-01-02", "hourly");
  A.equal(b.length, 24);
  A.equal(b[0].key, "2025-01-01T00:00:00Z");
  A.equal(b[23].key, "2025-01-01T23:00:00Z");
});

test("periodBuckets: weekly snaps to Monday", () => {
  // 2025-01-01 is a Wednesday → first bucket is Mon 2024-12-30.
  const b = periodBuckets("2025-01-01", "2025-01-20", "weekly");
  A.equal(b[0].key, "2024-12-30");
  // each bucket exactly 7 days apart
  for (let i = 1; i < b.length; i++) {
    const gap = Date.parse(b[i].key) - Date.parse(b[i - 1].key);
    A.equal(gap, 7 * 86400000);
  }
});

test("periodBuckets: empty range → []", () => {
  A.deepEqual(periodBuckets("", "2025-01-01", "monthly"), []);
  A.deepEqual(periodBuckets("2025-01-01", "", "monthly"), []);
});

test("periodBuckets: labels render for the right granularity", () => {
  const m = periodBuckets("2025-01-01", "2025-01-10", "monthly");
  A.match(m[0].label, /Jan.*2025/);
  const d = periodBuckets("2025-01-01", "2025-01-02", "daily");
  A.match(d[0].label, /Jan.*1/);
});

// ── periodKey / buildIndex ─────────────────────────────────────────────

test("periodKey: stable UTC date key", () => {
  A.equal(periodKey("2025-01-15"), "2025-01-15");
  A.equal(periodKey("2025-01-15T00:00:00Z"), "2025-01-15");
  A.equal(periodKey("2025-01-15T13:00:00Z", "hourly"), "2025-01-15T13:00:00Z");
});

test("buildIndex: period→dim→row map", () => {
  const rows = [
    { period: "2025-01-01", provider: "AWS", effective_cost: "10" },
    { period: "2025-01-01", provider: "GCP", effective_cost: "5" },
    { period: "2025-02-01", provider: "AWS", effective_cost: "20" },
  ];
  const idx = buildIndex(rows, "provider");
  A.equal(idx.size, 2);
  A.equal(idx.get("2025-01-01").get("AWS").effective_cost, "10");
  A.equal(idx.get("2025-02-01").get("GCP"), undefined);
});

// ── presetRange ────────────────────────────────────────────────────────

test("presetRange: known presets shift the start back; unknown → null", () => {
  const now = new Date(Date.UTC(2025, 5, 15)); // 2025-06-15
  const m = presetRange("last-month", now);
  A.equal(m.end, "2025-06-15");
  A.equal(m.start, "2025-05-15");
  A.equal(presetRange("bogus", now), null);
});

test("presetRange: previous calendar month crosses UTC month and year boundaries", () => {
  const preset = "previous-calendar-month";
  A.deepEqual(presetRange(preset, new Date("2024-02-29T19:00:00-05:00")), {
    start: "2024-02-01", end: "2024-03-01", preset,
  });
  A.deepEqual(presetRange(preset, new Date("2026-01-16T12:00:00Z")), {
    start: "2025-12-01", end: "2026-01-01", preset,
  });
});

test("presetRange: rolling windows clamp dates when the destination month is shorter", () => {
  A.deepEqual(presetRange("last-month", new Date("2024-03-31T00:05:00Z")), {
    start: "2024-02-29", end: "2024-03-31", preset: "last-month",
  });
  A.deepEqual(presetRange("last-12-months", new Date("2024-02-29T00:05:00Z")), {
    start: "2023-02-28", end: "2024-02-29", preset: "last-12-months",
  });
});

test("presetRange: month to date includes today through an exclusive tomorrow", () => {
  const now = new Date("2026-10-11T15:24:00Z");
  A.deepEqual(presetRange("month-to-date", now), {
    start: "2026-10-01", end: "2026-10-12", preset: "month-to-date",
  });
  A.equal(now.toISOString(), "2026-10-11T15:24:00.000Z");
});

test("presetRange: month to date is a valid one-day range on the first", () => {
  A.deepEqual(presetRange("month-to-date", new Date("2026-10-01T00:00:00Z")), {
    start: "2026-10-01", end: "2026-10-02", preset: "month-to-date",
  });
});

test("presetRange: month to date crosses month and year boundaries", () => {
  for (const [now, start, end] of [
    ["2024-02-29T23:59:59Z", "2024-02-01", "2024-03-01"],
    ["2026-10-31T23:59:59Z", "2026-10-01", "2026-11-01"],
    ["2026-12-31T23:59:59Z", "2026-12-01", "2027-01-01"],
  ]) {
    A.deepEqual(presetRange("month-to-date", new Date(now)), {
      start, end, preset: "month-to-date",
    });
  }
});

test("presetRange: month to date uses UTC regardless of local timezone", () => {
  const originalTimezone = process.env.TZ;
  try {
    for (const timezone of ["UTC", "America/Los_Angeles", "Pacific/Kiritimati"]) {
      process.env.TZ = timezone;
      // Both inputs straddle a local month boundary but fall on October 1 UTC.
      for (const now of ["2026-09-30T23:30:00-07:00", "2026-10-02T00:30:00+14:00"]) {
        A.deepEqual(presetRange("month-to-date", new Date(now)), {
          start: "2026-10-01", end: "2026-10-02", preset: "month-to-date",
        });
      }
    }
  } finally {
    if (originalTimezone === undefined) delete process.env.TZ;
    else process.env.TZ = originalTimezone;
  }
});

test("toDateStr: yyyy-mm-dd", () => {
  A.equal(toDateStr(new Date(Date.UTC(2025, 0, 9))), "2025-01-09");
});

test("fmtPeriod: empty/null passthrough", () => {
  A.equal(fmtPeriod("", "monthly"), "");
  A.equal(fmtPeriod(null, "monthly"), "");
});

test("comparisonWindow: monthly shifts with calendar semantics at month end", () => {
  A.deepEqual(
    comparisonWindow("2024-03-31", "2024-04-30", { period: "month", offset_periods: 1 }),
    { start: "2024-02-29", end: "2024-03-30" },
  );
});

test("comparisonWindow: yearly shift is leap-safe", () => {
  A.deepEqual(
    comparisonWindow("2024-02-29", "2024-03-29", { period: "year", offset_periods: 1 }),
    { start: "2023-02-28", end: "2023-03-29" },
  );
});

test("report dates show included UTC days without changing exclusive query boundaries", () => {
  const range = (start, end) => displayRange({ start, end }).replace(/\s+/g, ' ')
  A.equal(range('2024-02-29', '2024-03-01'), 'Feb 29, 2024')
  A.match(range('2025-12-31', '2026-01-02'), /Dec 31, 2025.*Jan 1, 2026/)
  A.match(range('2026-04-01', '2026-10-01'), /Apr 1.*Sep 30, 2026/)
  A.equal(range('', ''), 'Invalid dates')
})

# Verifiability and Auditing

Cloud cost figures drive budgets, chargebacks, and accounting reviews. CostTorch is built so you can trace any number back to the exact revision, input bytes, SQL transform, and query that produced it.

Verifiability doesn't guarantee that an upstream cloud provider sent accurate data—it guarantees you can inspect every step CostTorch took on that data. For the step-by-step verification runbook, see [Audit a CostTorch calculation](docs/how-to/audit-calculations.md).

## Four Trust States

CostTorch separates four distinct claims instead of collapsing them into "imported successfully":

1. **Loaded** — The file passed structural checks and entered PostgreSQL®.
2. **Checked** — Conformance checks recorded which FOCUS™ rules passed, warned, or failed.
3. **Reconciled** — Source and normalized totals agree for a defined scope.
4. **Supported** — A metric's commercial meaning is verified for a specific provider profile.

Today, CostTorch provides states 1 and 2, exact source-to-normalized conservation tie-outs on Cost and Usage ingestion, and an invoice-to-cost-line tie-out. General provider semantic profiles and metric-support ratings are on the roadmap.

## Evidence Chain

A reproducible audit combines six independent pieces of evidence:

```text
CostTorch revision (git_sha from /api/v1/health)
  + Input file SHA-256 checksums (or deterministic costtorch-generate seed)
  + Applied SQLx migration state (_sqlx_migrations)
  + Exact QuerySpec request
  + Dimension / allocation definition and telemetry revision (if used)
  + Test and conformance results
```

Every stage of the calculation is plain code in this repository:

| Stage | Where to inspect |
| --- | --- |
| CSV / JSONL parsing & FOCUS 1.3 spec checks | `crates/costtorch-focus-spec/src/`, `crates/costtorch-ingest/src/focus_csv.rs` |
| Ingestion conformance & semantic warnings | `crates/costtorch-ingest/src/conformance.rs`, `validator.rs` |
| Typed persistence transforms | `crates/costtorch-ingest/src/staging_to_*.sql` |
| SQL compilation, filters, & currency/coverage checks | `crates/costtorch-query/src/query/` |
| Period comparison & shared-cost allocation | `crates/costtorch-query/src/comparison.rs`, `allocation.rs` |
| Invoice reconciliation | `crates/costtorch-query/src/reconciliation.rs` |
| HTTP & CSV serialization | `crates/costtorch-api/src/routes/` |

## Exact Decimal Arithmetic

CostTorch stores all monetary and usage values as PostgreSQL `NUMERIC` and computes in Rust with `BigDecimal`—never `f64`.

- Monetary values serialize as exact decimal JSON strings so JavaScript browsers never round large values through IEEE-754 floats.
- Percentage fields round only at the documented output boundary using half-up rounding.
- Shared-cost allocation assigns any repeating-decimal residual to the final recipient so each metric and time bucket sums exactly to the source pool.
- CSV exports keep exact numeric text and neutralize spreadsheet formula prefixes in string cells.

## Conformance Checks vs. Certification

CostTorch runs two check layers during ingestion plus a standalone FOCUS 1.3 validator:

- **Ingestion structural checks** verify mandatory headers, data types, explicit `BillingCurrency`, explicit provider/account/billing-period scope, and row widths before `COPY`. Default mode warns and skips invalid rows; strict mode rejects batches missing mandatory headers.
- **Ingestion semantic warnings** flag anomalies such as amortization mismatches, list/billed cost inconsistencies, invalid FOCUS 1.4 JSON shapes, and negative-cost classifications.
- **Standalone FOCUS 1.3 validation** (`costtorch validate` / `costtorch validate-collection`) checks pinned specification rules and optional source evidence sidecars without touching a database. It reports `passed`, `failed`, `not_applicable`, `unknown`, and `unsupported` explicitly.

None of these checks constitute FinOps Foundation certification or prove cross-provider equivalence.

## Reproducibility, Schema, and Supply Chain

- **Deterministic fixtures.** `costtorch-generate` uses a pinned `ChaCha12Rng` and is guarded by a canonical hash test. (CostTorch doesn't currently claim bit-for-bit reproducible compiled binaries across toolchains.)
- **Append-only schema.** SQLx verifies migration checksums in `_sqlx_migrations`, so a commit SHA plus `_sqlx_migrations` uniquely identifies the active schema.
- **Supply-chain checks.** `Cargo.lock` pins dependencies; CI checks `cargo audit --deny warnings`, `cargo deny check`, Rust unit/PostgreSQL integration tests, script tests, and the rebuilt UI. Run `npm run ui:browser` separately for real-browser coverage. CI does not publish images or deploy. See [dependency advisory exceptions](docs/reference/dependency-advisory-exceptions.md).

## Known Limits

- CostTorch can't verify whether an upstream provider's export is complete or truthful.
- Conformance checks don't cover every rule in every FOCUS version; unimplemented checks remain visible as `unsupported` in standalone reports.
- Queries without an explicit `sort` have no guaranteed row order.
- A passing CI run doesn't prove what's running in a live environment—always check `/api/v1/health` (`git_sha`) and delivery provenance in the target database.

## Reporting a Correctness Issue

Financial correctness bugs get top priority. Include the CostTorch revision (`git_sha`), PostgreSQL version, a minimal sanitized CSV or `costtorch-generate` seed command, the exact query request, observed vs. expected output, and any relevant logs (with secrets stripped).

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC. See [trademark notices](docs/notices.md).

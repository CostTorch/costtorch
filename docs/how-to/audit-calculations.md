# Audit a CostTorch Calculation

Reproduce and trace a financial calculation for a specific CostTorch revision. For the design principles and trust boundaries behind this runbook, read [Verifiability and auditing](../../AUDITING.md).

## Prerequisites

- The [development tools](development.md#prerequisites), `cargo-audit`, `cargo-deny` and `shasum`
- The exact CostTorch commit SHA (`git_sha` from `/api/v1/health`)
- The input FOCUS™ CSV files or deterministic `costtorch-generate` seed under review

## 1. Check Out the Exact Revision

```bash
git clone https://github.com/CostTorch/costtorch.git costtorch
cd costtorch
git switch --detach <revision>
git rev-parse HEAD
```

## 2. Check Dependencies and Supply-Chain Policy

Review the checked-out `mise.toml` before trusting it.

```bash
mise trust
mise install
cargo audit --deny warnings
cargo deny check
```

See [Dependency advisory exceptions](../reference/dependency-advisory-exceptions.md) for any active reviewed exception.

## 3. Prepare and Hash the Input Data

Use a clean input directory. For a synthetic check, generate the four FOCUS 1.4 datasets with an explicit seed and keep each file under the CLI size limit:

```bash
cargo run --locked -p costtorch-generate -- all \
  --output generated/audit \
  --accounts 1 --months 12 \
  --provider aws --provider azure \
  --density 2 \
  --seed 1
```

Record the SHA-256 checksum of every input file (synthetic or real):

```bash
shasum -a 256 generated/audit/*.csv
```

## 4. Run the Automated Test Suites

```bash
mise run db:up
mise run test:all
```

For a targeted check of FOCUS 1.4 query cases:

```bash
python3 scripts/database_tests.py --locked -p costtorch-query --test integration_v14 -- --ignored
```

## 5. Ingest and Reproduce the Query

Create an isolated database on the local Compose instance:

```bash
audit_name=costtorch_audit
docker compose exec -T postgres createdb -U costtorch "$audit_name"
```

Continue only if creation succeeded. Use the same database for migration, ingestion and serving:

```bash
audit_db="postgres://costtorch:costtorch@localhost:5433/$audit_name"
cargo run --locked -p costtorch-cli -- --database-url "$audit_db" migrate
cargo run --locked -p costtorch-cli -- --database-url "$audit_db" ingest --json generated/audit/
```

Check the receipt for rejected rows. In the same shell, set [access credentials](../reference/configuration.md#access-sso-and-scim) or run `export COSTTORCH_ACCESS_MODE=demo` for synthetic data only, then start the server:

```bash
cargo run --locked -p costtorch-cli -- --database-url "$audit_db" serve --bind 127.0.0.1:8080
```

Replay the exact query request from another terminal. Always include an explicit `sort` when comparing row order. Save both the request and response JSON as evidence.

## 6. Trace the Implementation

| Stage | Source of truth |
| --- | --- |
| FOCUS 1.3 spec & JSONL decoding | `crates/costtorch-focus-spec/src/` |
| CSV parsing, structural checks, semantic warnings | `crates/costtorch-ingest/src/focus_csv.rs`, `conformance.rs`, `validator.rs` |
| Typed SQL persistence transforms | Dataset mappings |
| Query compilation, filters, currency & coverage checks | `crates/costtorch-query/src/query/` |
| Period comparison & shared-cost allocation | `crates/costtorch-query/src/comparison.rs`, `allocation.rs` |
| Invoice reconciliation | `crates/costtorch-query/src/reconciliation.rs` |
| API & CSV formatting | `crates/costtorch-api/src/routes/` |

## 7. Record Your Audit Report

Capture these items together:
- Exact CostTorch revision (`git_sha`), Rust version, and PostgreSQL® version
- Applied migrations (`SELECT version, description FROM _sqlx_migrations ORDER BY version;`)
- Input file SHA-256 checksums (or `costtorch-generate` flags)
- Exact `QuerySpec` request and raw response
- Test commands and results, plus any conformance warnings or deviations
- Any discrepancy between observed and expected values

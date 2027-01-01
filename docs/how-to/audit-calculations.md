# Audit a calculation

Reproduce a result from a specific revision and compare it with the original report. For the limits of these checks, see [how CostTorch accounts for a total](../explanation/auditing.md).

## Prerequisites

- The [development tools](development.md#prerequisites), `cargo-audit`, `cargo-deny` and `shasum`
- The CostTorch commit ID from `data.git_sha` at `/api/v1/health`. If it reports `unknown`, use the revision recorded when you built the image.
- The original FOCUS™ files or the generator command and seed, the query, and any dimension or allocation definitions

## 1. Check out the revision

Set `REVISION` to the commit ID you recorded.

```bash
git clone https://github.com/CostTorch/costtorch.git costtorch
cd costtorch
git switch --detach "$REVISION"
git rev-parse HEAD
```

## 2. Check dependencies

Review the checked-out `mise.toml` before trusting it.

```bash
mise trust
mise install
cargo audit --deny warnings
cargo deny check
```

See [Dependency advisory exceptions](../reference/dependency-advisory-exceptions.md) for any active reviewed exception.

## 3. Prepare and hash the input files

Use a clean input directory. For a synthetic check, [install the generator](development.md#test-generator-compatibility) and generate the four FOCUS 1.4 datasets with an explicit seed and keep each file under the CLI size limit:

```bash
costtorch-generate all \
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

## 4. Run the tests

```bash
mise run db:up
mise run test:all
```

For a targeted check of FOCUS 1.4 query cases:

```bash
python3 scripts/database_tests.py --locked -p costtorch-query --test integration_v14 -- --ignored
```

## 5. Import the files and repeat the query

For the synthetic example, create a separate database on the local Compose instance. For private data, use a secured [private database](../getting-started/import.md) instead of the local test credentials.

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

## 6. Trace the calculation

| Stage | Source of truth |
| --- | --- |
| FOCUS 1.3 spec & JSONL decoding | `crates/costtorch-focus-spec/src/` |
| CSV parsing, structural checks, semantic warnings | `crates/costtorch-ingest/src/focus_csv.rs`, `conformance.rs`, `validator.rs` |
| Typed SQL transformations | `crates/costtorch-ingest/src/staging_to_*.sql` |
| Query compilation, filters, currency & coverage checks | `crates/costtorch-query/src/query/` |
| Period comparison & shared-cost allocation | `crates/costtorch-query/src/comparison.rs`, `allocation.rs` |
| Invoice reconciliation | `crates/costtorch-query/src/reconciliation.rs` |
| API & CSV formatting | `crates/costtorch-api/src/routes/` |

## 7. Record your findings

Capture these items together:

- Exact CostTorch revision (`git_sha`), Rust version, and PostgreSQL® version
- Applied migrations (`SELECT version, description FROM _sqlx_migrations ORDER BY version;`)
- Input file SHA-256 checksums (or `costtorch-generate` flags)
- Active delivery IDs, dimension definitions, allocation rules, and telemetry revisions
- Exact `QuerySpec` request and raw response
- Test commands and results, plus any conformance warnings or deviations
- Any discrepancy between observed and expected values

## Check historical currency assignments

Early deliveries could default a missing currency to USD. For a database that contains these deliveries, use a read-only role and set `DATABASE_URL` to the database you want to inspect. Run this command from the repository root in Bash. The pipe carries archived billing records. Don't log it.

```bash
set -o pipefail
psql "$DATABASE_URL" -XqAt -v ON_ERROR_STOP=1 \
  -f scripts/audit_billing_currency.sql \
  | python3 scripts/audit_billing_currency.py
```

Review `suspect_active_rows` in the summary. Check separately for rows that predate the archive with `SELECT count(*) FROM cost_lines WHERE source_row_id IS NULL;`. If you verify the correct currency for an archived delivery, submit a [replacement delivery](../reference/ingestion-and-s3.md) under a new key. Never edit the archive.

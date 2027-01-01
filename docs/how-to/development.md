# Set Up a Development Environment

Run the Rust API, PostgreSQL® 18, and the Vite web interface locally with live reload.

## Prerequisites

- Docker® with Docker Compose
- Python 3.11 or later as `python3` (the deployment tests use `tomllib`)
- [mise](https://mise.jdx.dev/) activated in your shell. Review the [pinned tools and tasks](../../mise.toml) before trusting them.
- Git

## 1. Install Toolchains and Dependencies

```bash
mise trust
mise install
cargo install cargo-watch --locked
npm ci
```

## 2. Start PostgreSQL and the Dev Servers

```bash
mise run db:up
mise run db:migrate
mise run dev
```

Leave `mise run dev` running. Axum restarts on changes in read-only [demo mode](sso-and-scim.md) by default. Vite proxies `/api` to Axum and listens on loopback.

- API health: <http://localhost:8080/api/v1/health>
- Vite UI: <http://localhost:5173/explore>

## 3. Load Sample Data

In another terminal, choose one sample set. To load the public FOCUS™ sample and synthetic fixtures:

```bash
mise run data:download
mise run db:seed
```

Or generate a small, reproducible dataset. Like `db:seed`, target `costtorch_dev` explicitly: mise's `DATABASE_URL` has no database name.

```bash
cargo run --locked -p costtorch-generate -- all \
  --output generated/dev --accounts 1 --provider aws --density 2 --seed 1
cargo run --locked -p costtorch-cli -- --database-url "${DATABASE_URL}/costtorch_dev" ingest generated/dev/
```

## 4. Run Tests and Quality Gates

Start with the [baseline checks](../../CONTRIBUTING.md#quality-gates). For older system Python versions, use `mise exec python@3.13 -- prek run --all-files`.

| Change | Additional checks |
| --- | --- |
| Database, migrations, ingestion, query or API | `mise run db:up && mise run test:e2e` |
| Web UI | `npm run ui:test`; optionally `npm run ui:browser` with Chrome or Chromium |
| Dependencies or policy | `cargo audit --deny warnings && cargo deny check` (requires `cargo-audit` and `cargo-deny`) |

`mise run test:all` adds ordinary tests to `test:e2e`. Both need PostgreSQL, `psql` on `PATH` and `CREATEDB` for [isolated test databases and cleanup](../../scripts/database_tests.py). `mise run ci` combines `test:all`, Rust static checks and `ui:test`.

To run just the charge manifest cases without PostgreSQL:

```bash
cargo test --locked -p costtorch-ingest --test focus13 focus13_charge_manifest
```

## Working on the docs

Run `npm ci --prefix docs`, then `mise run docs:dev` for live editing. Run
`mise run docs:build` to check links and `mise run docs:preview` to inspect the result.
See [contributing](../../CONTRIBUTING.md#documentation) for generated references.

## Working on the Web UI

Edit React in [`frontend/`](../../frontend/), not the compiled bundle. Commit the rebuilt and tested assets in [`ui/`](../../ui/) with your source changes. The Rust binary embeds them via `rust-embed`; operators don't need Node.js®.

## Working on the Database Schema

`migrations/` is append-only because SQLx verifies checksums in `_sqlx_migrations`. Never modify an applied migration file.

When adding a new FOCUS column:

1. Add the production and staging columns in a new numbered migration.
2. Update the dataset's staging transform.
3. For Cost and Usage, add the header to [`KNOWN_FOCUS_COLUMNS`](../../crates/costtorch-ingest/src/focus_csv.rs) so the pipeline doesn't treat it as an extension. Update [`FocusRecord`](../../crates/costtorch-core/src/focus.rs) if Rust parses it.
4. Add ingestion and query integration tests.

## Stopping Local Services

Stop `mise run dev` with Ctrl+C, then run `mise run db:down` to stop Compose and preserve the PostgreSQL volume. `mise run db:reset` deletes the entire volume, including any other databases on it.

## Updating the generator

[CostTorch Generator](../../vendor/costtorch-generator/README.md) owns the Rust library, CLI, known-output fixtures and generation tests. CostTorch owns the launcher, integration tests, optional workload catalog producer, storage publisher and ingestion worker. The generator is a pinned local path dependency. No upstream account is needed to build or test.

1. Make changes upstream, not under `vendor/`. Review the upstream source and license and record the checksum manifest digest and version in [THIRD_PARTY.md](../../THIRD_PARTY.md).
2. In a separate scratch Cargo project, add the upstream package as a Git dependency pinned to a full commit ID and run `cargo vendor`. Replace only the generator package directory with the resulting snapshot, including its Cargo checksum file.
3. Match the exact version in the workspace `Cargo.toml`, refresh `Cargo.lock` if necessary, and review the diff. Run `python3 -m unittest discover -s scripts` and all quality gates including PostgreSQL tests. A changed historical receipt hash is a compatibility break, not a fixture refresh. Keep old layouts available for retries.

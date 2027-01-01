# Set up a development environment

Use this setup to change the Rust server or React interface. To try CostTorch without installing development tools, follow the [sample tutorial](../getting-started/quick-start.md).

## Prerequisites

Install Git, Docker® with Compose v2 or later, Python 3.11 or later (`python3`), and [mise](https://mise.jdx.dev/). Activate mise in your shell. Run commands from the repository root.

## Install the tools

Review [mise.toml](../../mise.toml) before you trust it. Install `cargo-watch` only if you plan to use the live development server.

```sh
mise trust
mise install
cargo install cargo-watch --locked
npm ci
```

## Run the application

Use a separate local database for development. `mise run dev` defaults to read-only demo mode, which permits anonymous reads. Don't load private exports.

```sh
mise run db:up
mise run db:seed
mise run dev
```

`db:seed` applies migrations and imports the bundled sample. To start without sample data, use `mise run db:migrate` instead. The development tasks append `/costtorch_dev` to the base `DATABASE_URL` in `mise.toml`.

Open [Cost Explorer](http://localhost:5173/explore) and select September 2024. Vite proxies `/api` to the [local server](http://127.0.0.1:8080/api/v1/health). Press **Ctrl+C** to exit, then run `mise run db:down` to stop Compose without deleting the database volume.

## Run tests

- `mise run check` checks Rust formatting, Clippy, documentation, and unit tests without PostgreSQL®.
- `python3 -m unittest discover -s scripts` checks scripts, fixtures, and distribution inputs.
- `mise run db:up` and `mise run test:e2e` run PostgreSQL tests. Use `mise run test:all` to include unit tests. Both commands require `psql` and a database role with `CREATEDB`. The [test runner](../../scripts/database_tests.py) removes only the test databases it creates.
- `npm run ui:test` rebuilds and tests the UI. For browser tests, install Chrome or Chromium and run `npm run ui:browser` after the build.
- For dependency changes, install `cargo-audit` and `cargo-deny`, then run `cargo audit --deny warnings` and `cargo deny check`.

Before opening a pull request, run the [contribution checks](../../CONTRIBUTING.md#run-checks).

## Change the schema

SQLx verifies migration checksums in `_sqlx_migrations`. Add a new file to `migrations/` instead of changing an applied migration.

When adding a new FOCUS™ column:

1. Add the production and staging columns in a new numbered migration.
2. Update the dataset's staging transform.
3. For Cost and Usage, add the header to [`KNOWN_FOCUS_COLUMNS`](../../crates/costtorch-ingest/src/focus_csv.rs) so the pipeline doesn't treat it as an extension. Update [`FocusRecord`](../../crates/costtorch-core/src/focus.rs) if Rust parses it.
4. Add ingestion and query integration tests.

## Update the documentation

Use Node.js® 22. Run `npm ci --prefix docs` and `mise run docs:dev` for the local site. After changing CLI commands, API routes, or TOML keys, run `mise run docs:generate` and review the generated files. Run `mise run docs:build` to check navigation, links, images, and notices.

## Test generator compatibility

[CostTorch Generator](https://github.com/CostTorch/costtorch-generator) is a separate project. Only tests depend on it. To generate your own synthetic files, install its CLI:

```sh
cargo install --locked --version 0.1.0 costtorch-generator
```

When you update the test dependency in [the CLI manifest](../../crates/costtorch-cli/Cargo.toml), commit the updated lockfile. Run `cargo test --locked -p costtorch-cli` and the PostgreSQL tests to check that generated data still imports, reconciles, and validates.

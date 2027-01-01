# Architecture and trust

CostTorch ships the command line and HTTP server in one binary. The React web interface is built separately and embedded at compile time. PostgreSQL® holds the billing data and evidence. The documentation site is static and has no access to the running application.

## Follow an import

1. The [CLI](../../crates/costtorch-cli/src/main.rs), API or object worker receives an export. CSV and JSON Lines are encodings of FOCUS™ data, not provider schemas.
2. [Ingestion](../../crates/costtorch-ingest/src/pipeline.rs) checks the source, parses and validates rows, and maps known and extension columns. The [validator](../reference/focus-validation.md) has narrower version coverage than ingestion.
3. For Cost and Usage, the system compares accepted source amounts and counts with normalized candidates by currency. A mismatch aborts the transaction. Preserve archives and use delivery replacement rather than editing history.

## Follow a query

The embedded UI sends a query specification to [Axum routes](../../crates/costtorch-api/src/routes/mod.rs). Access checks gate the handlers. The [query compiler](../../crates/costtorch-query/src/query/) resolves dimensions and filters and selects permitted columns. Bind runtime values; never trust a requested identifier. Currency and coverage checks must share the calculation's database snapshot.

A chart can be reproducible without the provider's original figures being correct. Distinguish **loaded**, **checked**, **reconciled** and **commercially supported**. See [verifiability and known limits](../explanation/auditing.md) and the [audit runbook](../how-to/audit-calculations.md). Use decimal arithmetic for amounts and usage throughout.

## Make a change

Follow [development and testing](../how-to/development.md). Update `frontend/` and commit rebuilt `ui/` together. Change the [generator](https://github.com/CostTorch/costtorch-generator) in its own repository. Add migrations rather than modifying applied ones. Keep older supported datasets readable.

Read the [contribution guide](../../CONTRIBUTING.md) and [security policy](../../SECURITY.md). Use only synthetic reproductions in issues, screenshots and tests.

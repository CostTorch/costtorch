# Currency rules

CostTorch never converts currencies or sums amounts across different currencies.

## Ingestion rules

Cost and Usage deliveries require a nonempty `BillingCurrency` on each accepted row. CostTorch rejects a missing column, whitespace, or literal `null` instead of assuming USD. The default policy archives rejected rows in `ingestion_source_rows`. Strict mode rejects the batch before archiving. Replaying an existing delivery returns its original receipt without revalidating.

To check older records, see [Check historical currency assignments](../how-to/audit-calculations.md#check-historical-currency-assignments).

## Queries, comparisons, and allocations

Every monetary query checks **all filtered input rows** (before grouping, sorting, and limits) inside the same read-only `REPEATABLE READ` snapshot as the calculation itself:

- Exactly one non-empty currency per requested denomination is required; mixed or missing currencies return `422 Unprocessable Entity` (even when grouping by currency). Empty scopes are allowed.
- Filter to one currency with a normal condition, for example `{"type": "condition", "column": "billing_currency", "op": "eq", "value": "EUR"}`.
- Denominations validate independently:

| Metric family | Required currency column |
| --- | --- |
| Billing costs, commitment costs, standard unit prices | `billing_currency` |
| `pricing_currency_*` | `pricing_currency` |
| `payment_currency_*` | `payment_currency` |

- **Non-monetary queries** (`count`, usage quantities, `distinct: true`) don't require a single currency.
- **Comparisons** require both windows to agree on each denomination (an empty window contributes no currency).
- **Allocations** validate the full requested scope across targets, recipients, and basis metrics together.
- **Summary & value discovery:** `GET /api/v1/summary` returns `cost_by_currency` (with per-currency `cost_by_provider`) and sets top-level `total_effective_cost` to `null` when currencies are mixed or unknown. `GET /api/v1/dimensions/{name}/values?sort=value` works alphabetically across mixed currencies (omitting `effective_cost`), whereas default spend-ranked discovery returns `422`.

> **Rust callers:** Always execute `CompiledQuery.currency_checks` (or the combined metric-coverage query via `costtorch_query::executor`) in the same snapshot as `CompiledQuery.sql`.

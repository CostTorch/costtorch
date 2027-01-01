# REST API and queries

The base path is `/api/v1`. See the [route index](routes.md) for methods and authorization policies. Browser sign-in and [SCIM provisioning](../how-to/sso-and-scim.md) have separate flows.

## Access and discovery

Health probes and capabilities do not require a key. Private reads use a reader or authorized actor token; source management and raw evidence require additional privileges. The administrator key is not a routine analytics credential. Use HTTPS outside loopback and never put keys in URLs.

```bash
api=http://127.0.0.1:8080/api/v1
curl --fail-with-body "$api/capabilities"
curl --fail-with-body -H "Authorization: Bearer $COSTTORCH_TOKEN" "$api/schema"
```

Use the schema and `GET /dimensions` to discover available fields and groupings. `GET /summary` includes totals by currency. For the local anonymous sample, omit the Authorization header entirely.

## Query Cost and Usage

Save this as `query.json`. This example groups September's USD charges by provider; the end date is exclusive.

```json
{
  "spec": {
    "dimensions": ["provider"],
    "metrics": ["billed_cost", "effective_cost"],
    "time_range": {"start": "2024-09-01", "end": "2024-10-01", "granularity": "daily"},
    "filters": {"type": "condition", "column": "billing_currency", "op": "eq", "value": "USD"},
    "include_time_series": false,
    "limit": 100
  }
}
```

```bash
curl --fail-with-body -H "Authorization: Bearer $COSTTORCH_TOKEN" \
  -H 'Content-Type: application/json' --data-binary @query.json "$api/query"
```

With the 1,000-row sample you should see three providers. For example, the AWS row reports `18.00663861840` billed and `13.00000000000` effective in USD. Check `data.coverage` alongside `data.rows`.

JSON responses wrap results under `data` with a `success` flag. For file output add `"format": "csv"` or `"format": "ndjson"` alongside `spec`, not inside it. Treat exported cells as untrusted text in spreadsheets.

## Query fields

| Inside `spec` | How to use it |
| --- | --- |
| `dimensions` | Group by published names. Use an empty array for an overall aggregate. |
| `metrics` | Choose measures from the schema. For distinct discovery use an empty array with `distinct: true`. |
| `time_range` | Set the reporting interval and granularity; enable `include_time_series` for time buckets. |
| `filters` | A condition or nested filter tree, not SQL. Filter currencies separately for each monetary denomination. |
| `limit` | Maximum returned rows, capped at 10,000. Use explicit sorting for reproducible ordering. |
| `comparison` | For example `{"period":"month","offset_periods":1,"metrics":["effective_cost"]}` adds previous, delta and percentage fields. |

The full [query types](../../crates/costtorch-core/src/dimension.rs) define supported filter operators, sort and comparison options. Use the [allocation example](../how-to/allocate-shared-costs.md) for a published allocation. To preview changes use either a top-level `change_set_id` or inline `dimensions_defs`, never both.

## Writes and errors

- `POST /ingest` accepts CSV or its JSON envelope. The CLI and connector additionally decode JSON Lines. Follow [delivery semantics](ingestion-and-s3.md) before retrying.
- Publish dimension changes via change sets, validation runs and commit, not the retired direct dimension writes.
- On authentication or authorization failures check access mode and role. A conflict calls for inspecting the existing delivery or proposal. On validation errors check the response body and [currency constraints](currency-safety.md) before retrying.

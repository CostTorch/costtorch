# Allocate shared costs

Create, validate, and publish a shared-cost allocation dimension through the HTTP API. This example assigns shared networking spend to teams in proportion to their direct spend. Replace the dates, team names, and service category with values from your export.

## Prerequisites

- CostTorch running with migrations applied and Cost and Usage data ingested
- An existing base dimension that owns direct spend (this example uses `team`)
- An API key with `publisher` or `administrator`/`writer` permissions exported as `COSTTORCH_TOKEN`
- `curl` and `jq`

## 1. Write the allocation definition

Save this payload as `allocation-draft.json`:

```json
{
  "dimension": {
    "name": "team_with_shared_cost",
    "label": "Team with shared cost",
    "type": "allocation",
    "fallback": "Unallocated",
    "allocation": {
      "base_dimension": "team",
      "rules": [
        {
          "name": "shared-networking",
          "spend_filter": {
            "type": "condition",
            "column": "service_category",
            "op": "eq",
            "value": "Networking"
          },
          "method": {
            "type": "proportional"
          },
          "recipients": {
            "exclude": ["Unallocated"]
          }
        }
      ]
    }
  }
}
```

Rules run top to bottom: the first matching rule captures a shared cost row, and unmatched rows stay with their base-dimension owner.

## 2. Validate and preview the draft

Validate the structure without writing to the database:

```bash
curl --fail-with-body \
  -H "Authorization: Bearer $COSTTORCH_TOKEN" \
  -H 'content-type: application/json' \
  -d @allocation-draft.json \
  http://localhost:8080/api/v1/dimensions/validate | jq .
```

Preview how it distributes spend across a real date window:

```bash
jq '{
  dimension: .dimension,
  spec: {
    dimensions: [],
    metrics: [],
    filters: null,
    time_range: { start: "2025-01-01", end: "2025-04-01", granularity: "monthly" }
  }
}' allocation-draft.json \
  | curl --fail-with-body \
      -H "Authorization: Bearer $COSTTORCH_TOKEN" \
      -H 'content-type: application/json' \
      -d @- \
      http://localhost:8080/api/v1/dimensions/preview | jq .
```

Check the returned buckets and fallback counts before staging a draft.

## 3. Publish the allocation

Create a change set to publish the dimension and chart together.

1. **Create the draft:**

   ```bash
   CHANGE_SET_ID=$(jq '{
     title: "Team with shared networking",
     dimensions: [.dimension],
     charts: [{
       name: "team-with-shared-cost",
       title: "Team spend with shared networking",
       kind: "bar",
       spec: {
         dimensions: ["team_with_shared_cost"],
         metrics: ["effective_cost"],
         time_range: { start: "2025-01-01", end: "2025-04-01", granularity: "monthly" },
         include_time_series: false,
         sort: [{ column: "effective_cost", direction: "desc" }],
         limit: 100
       }
     }]
   }' allocation-draft.json \
     | curl --fail-with-body \
         -H "Authorization: Bearer $COSTTORCH_TOKEN" \
         -H 'content-type: application/json' \
         -d @- \
         http://localhost:8080/api/v1/change-sets \
     | jq -r '.data.id')
   ```

2. **Start background validation:**

   ```bash
   VALIDATION_ID=$(curl --fail-with-body \
     -H "Authorization: Bearer $COSTTORCH_TOKEN" \
     -H 'content-type: application/json' \
     -d '{"expected_revision": 1}' \
     "http://localhost:8080/api/v1/change-sets/${CHANGE_SET_ID}/validate" \
     | jq -r '.data.id')
   ```

   Poll `GET /api/v1/validation-runs/${VALIDATION_ID}` until `.data.status` is `"passed"`.

3. **Publish the validated draft:**

   ```bash
   curl --fail-with-body \
     -H "Authorization: Bearer $COSTTORCH_TOKEN" \
     -H 'content-type: application/json' \
     -d "{\"expected_revision\": 1, \"validation_id\": ${VALIDATION_ID}, \"idempotency_key\": \"alloc-${CHANGE_SET_ID}-v1\"}" \
     "http://localhost:8080/api/v1/change-sets/${CHANGE_SET_ID}/commit" | jq .
   ```

You can also do steps 2–3 visually under **Dimensions → New allocation** and **Dimensions → Drafts** in the web UI.

## 4. Query the published allocation

Use the allocation dimension as the sole grouping dimension:

```bash
curl --fail-with-body \
  -H "Authorization: Bearer $COSTTORCH_TOKEN" \
  -H 'content-type: application/json' \
  -d '{
    "spec": {
      "dimensions": ["team_with_shared_cost"],
      "metrics": ["effective_cost"],
      "time_range": { "start": "2025-01-01", "end": "2025-04-01", "granularity": "monthly" },
      "include_time_series": true
    }
  }' \
  http://localhost:8080/api/v1/query | jq .
```

Each time bucket reconciles exactly to the unallocated source total because the recipient with the largest combined weight absorbs the rounding difference. Ties go to the last recipient in name order. This keeps the rounding adjustment small relative to the recipient's share.

## Use telemetry weights (optional)

To weight a shared pool by business or infrastructure telemetry (such as request counts), upload positive exact-decimal records first:

```bash
curl --fail-with-body \
  -H "Authorization: Bearer $COSTTORCH_TOKEN" \
  -H 'content-type: application/json' \
  -d '{
    "records": [
      { "timestamp": "2025-01-01T00:00:00Z", "granularity": "monthly", "element_name": "Platform", "value": "1200000", "filters": {} },
      { "timestamp": "2025-01-01T00:00:00Z", "granularity": "monthly", "element_name": "Payments", "value": "800000", "filters": {} }
    ]
  }' \
  http://localhost:8080/api/v1/allocation-streams/requests/records/replace | jq .
```

Then set the rule method to:

```json
{ "type": "telemetry", "stream": "requests" }
```

Every batch for a given stream must use the same granularity and filter-key set. Use `/records/replace` for idempotent full writes or `/records/sum` to accumulate values. When records carry filters, keep filter groups disjoint through at least one common key.

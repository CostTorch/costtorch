# Ingestion and S3 Connector

For setup, follow [Import your own data](../getting-started/import.md). The CLI and S3 connector accept FOCUS™ 1.0–1.5 CSV and JSON Lines. HTTP uploads accept CSV directly or in a JSON envelope, not JSON Lines.

## Cost and Usage Delivery Identity

Every accepted Cost and Usage row requires an explicit provider (`ProviderName` or `ServiceProviderName`), `BillingAccountId`, `BillingCurrency`, and a positive `[BillingPeriodStart, BillingPeriodEnd)` interval. Missing scope or currency rejects the row rather than inventing defaults.

- **Identity:** `(source, delivery_key, logical_record_ordinal)`. Identical rows at different ordinals stay distinct.
- **Defaults:** `source` defaults to `file-upload`; `key` defaults to the SHA-256 of the decoded UTF-8 CSV bytes. Both are capped at 512 UTF-8 bytes.
- **Replays:** Resending the same `(source, key)` with identical CSV bytes, validation policy, mode and export profile returns the original receipt (`replayed: true`, `records_ingested: 0`). `records_deduped` counts originally accepted rows; rejected rows remain rejected. Reusing a committed key with different content or intent returns `409 Conflict`.
- **Overlap & replacement modes:**
  - `{"type": "reject_overlap"}` *(default)*: Rejects any active `(provider, billing_account_id, billing_period)` interval overlap (`incoming_start < existing_end AND existing_start < incoming_end`), including across sources.
  - `{"type": "append"}`: Explicitly accepts additive provenanced overlap (requires a distinct key if bytes match).
  - `{"type": "replace", "delivery_id": 123}`: Atomically replaces one completed, unsuperseded delivery from the same source with a non-empty, zero-rejection batch covering the exact same `(provider, account, billing_period)` tuple set. Preserves both immutable archives.
- **Legacy protection:** Overlap with legacy rows (`source_row_id IS NULL`) is rejected in all modes.

Other datasets (Billing Period, Invoice Detail, Contract Commitment, and the SKU Price preview) don't use delivery keys or overlap controls; see [Data model](../concepts/data-model.md).

### Trust Evidence & Normalization Conservation

Optional `delivery.profile` (`id`: `generic_focus` | `aws_focus` | `azure_focus` | `gcp_focus`, `version: "1"`, `dataset`, `focus_version`) records caller declarations separately from header-inferred hints.

During commit, CostTorch independently ties out accepted source `BilledCost`, `EffectiveCost`, `ListCost`, and `ContractedCost` totals and observed/null counts per currency against normalized candidate rows (supporting up to 64 currencies and 512 unique columns per delivery). Any mismatch rolls back the entire transaction.

### Read-Only Delivery Evidence

| Endpoint | Access | Returns |
| --- | --- | --- |
| `GET /api/v1/ingestion/deliveries/{id}` | Read | Metadata, digest, versions, outcome, active flag, schema-drift & tie-out trust evidence (finding values redacted for readers) |
| `GET /api/v1/ingestion/deliveries/{id}/rows?after=0&limit=100` | Source-owning writer | Ordinal-ordered source rows, issues, and exact normalized snapshots |
| `GET /api/v1/ingestion/deliveries/{id}/content` | Source-owning writer | Archived CSV attachment (re-encoded for JSON Lines; not spreadsheet-sanitized) |

## S3 Immutable-File Connector

CostTorch polls S3-compatible buckets for independent, immutable FOCUS files (case-sensitive `.csv`, `.jsonl`, `.ndjson`, plus `.gz` variants; 64 MiB limit for compressed, decoded, and canonical CSV).

- **Immutability:** Publish complete files at their final key (build temp files outside the watched prefix). Overwriting an accepted object key—even with identical bytes that produce new revision metadata—is blocked before download.
- **No multi-file snapshots:** Each file must have non-overlapping Cost and Usage billing scopes. Daily cumulative month-to-date overwrites and AWS Data Exports manifest chunk replacements aren't supported automatically.

### S3 Connection Profiles

Operators define approved storage endpoints in `COSTTORCH_S3_CONNECTION_PROFILES` (JSON array loaded at startup; source writers only select a `profile_id`):

```json
[
  {
    "id": "aws-focus",
    "label": "AWS FOCUS exports",
    "endpoint": "https://s3.us-east-1.amazonaws.com",
    "region": "us-east-1",
    "allow_http": false,
    "path_style": true,
    "allowed_buckets": ["focus-exports"],
    "credentials": {
      "type": "environment",
      "access_key_id_env": "COSTTORCH_S3_ACCESS_KEY",
      "secret_access_key_env": "COSTTORCH_S3_SECRET_KEY",
      "session_token_env": null
    }
  }
]
```

Use `{"type": "workload_identity"}` instead of `environment` to use the runtime AWS credential chain. Keep profile IDs pinned to one logical storage location (rotate credentials freely, but create a new profile + source if moving buckets). Public API metadata never exposes secrets or env var names.

### Source Configuration & Lifecycle

| Field | Default | Bounds |
| --- | --- | --- |
| `profile_id`, `bucket` | Required | Must match an operator profile and its `allowed_buckets` (if non-empty) |
| `prefix` | `""` | Relative folder ending in `/`, or empty for whole bucket (max 1,024 bytes; no `..` or leading `/`) |
| `poll_interval_seconds` | `300` | `60`–`86400` |
| `settle_delay_seconds` | `60` | `0`–`86400` (minimum object age before import) |
| `expected_drop_interval_seconds` | `null` | `60`–`2678400` (drives freshness status only, not polling) |
| `strict_mode` | `false` | Reject missing mandatory FOCUS columns |
| `focus_version_declared` | `null` | `1.0`–`1.5` |
| `expected_dataset` | `null` | `cost_and_usage`, `billing_period`, `invoice_detail`, `contract_commitment`, `sku_price` |

For a dedicated SKU Price preview prefix, set `focus_version_declared` to `"1.5"` and `expected_dataset` to `"sku_price"`. Use `"cost_and_usage"` for a separate spend prefix. CostTorch records the declared version separately from the header hint and rejects files that don't match `expected_dataset`.

Source name (max 128 bytes), profile, bucket, prefix, declarations, and `strict_mode` are immutable after creation; `PATCH /api/v1/ingestion/sources/{id}` only pauses or resumes scheduled checks (manual **Sync now** still works while paused).

- **Discovery & retries:** Each bounded scan inspects up to 100 objects and attempts up to 10 files, resuming via `scan_cursor` until the full prefix is scanned (so lower-key backfills are never missed). Scheduled scans skip unchanged failed/rejected revisions; request **Sync now** to retry them.
- **Connection probes:** `POST /api/v1/ingestion/sources/{id}/test` verifies listing and reads up to 1 byte from one eligible object on the first page (`object_read_access_verified` is `null` if the prefix is empty).
- **Concurrency & recovery:** Workers serialize per source with PostgreSQL® session advisory locks. Financial rows, import counts, and object state commit in one transaction; crashed scans recover cleanly after reacquiring the lock.

### Minimal AWS IAM Policy (Read-Only)

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "s3:ListBucket",
      "Resource": "arn:aws:s3:::focus-exports",
      "Condition": { "StringLike": { "s3:prefix": ["focus/", "focus/*"] } }
    },
    {
      "Effect": "Allow",
      "Action": "s3:GetObject",
      "Resource": "arn:aws:s3:::focus-exports/focus/*"
    }
  ]
}
```

Add `s3:GetObjectVersion` for versioned reads and scoped `kms:Decrypt` if objects use SSE-KMS.

Implementation authorities: [`crates/costtorch-ingest/src/pipeline.rs`](../../crates/costtorch-ingest/src/pipeline.rs), [`connectors/config.rs`](../../crates/costtorch-ingest/src/connectors/config.rs), [`connectors/s3.rs`](../../crates/costtorch-ingest/src/connectors/s3.rs).

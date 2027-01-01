# FOCUS™ Support and Validation

New to the specification? Start with [the data model](../concepts/data-model.md) and [glossary](../glossary.md).

CostTorch accepts FOCUS 1.0–1.5 datasets encoded as CSV or JSON Lines (`.jsonl` / `.ndjson`, optionally `.gz`). Provider-native billing schemas (such as raw AWS CUR) and Parquet decoding are out of scope.

## Supported Datasets & Ingestion Compatibility

| Dataset | Storage & Query Support |
| --- | --- |
| **Cost and Usage** | FOCUS 1.0–1.5 columns, `extended_attributes` JSONB for custom columns, immutable delivery archive |
| **Contract Commitment** | Official FOCUS 1.3 contract IDs, periods (no fabricated billing periods), `contract_commitment_cost` & `contract_commitment_quantity` |
| **Billing Period** | Issuer/month billing period state updates |
| **Invoice Detail** | Invoice-level billed costs and tie-out against `cost_lines` |
| **[SKU Price](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/v1.5/specification/datasets/sku_price/dataset.md) (1.5 preview)** | Catalog and negotiated rates in `sku_prices` are reference data only. Prices aren't charges and never contribute to spend totals. |

### What Ingestion Checks

- **Version hints:** Headers such as `ServiceProviderName` and `ContractApplied` indicate at least 1.3, and `AllocatedServiceName` indicates 1.5. A hint isn't a verified export version. Older mappings still apply, including `ServiceSubcategory` to `service_sub_category`.
- **Ambiguous exports:** A 1.5 file without any new conditional columns may have only a 1.3 header hint. Without a declaration, structural checks can report missing legacy `ProviderName` and `PublisherName`. For Cost and Usage, an explicit 1.5 export profile selects the 1.5 required headers during ingestion without changing the observed hint.
- **Structure:** CostTorch checks headers, field counts, and selected formats. Strict mode rejects a batch if a required header in the checked set is missing.
- **Semantics:** Selected checks flag potential problems, such as inconsistent costs, as warnings. Successful ingestion doesn't establish full FOCUS conformance or equivalent billing semantics across providers. The standalone `validate` and `validate-collection` commands still support **FOCUS 1.3 only**.

### FOCUS 1.5 Cost and Usage

The [1.5 Cost and Usage specification](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/v1.5/specification/datasets/cost_and_usage/dataset.md) adds four nullable columns. Earlier exports don't need these headers.

| FOCUS header | Storage type | Query dimension | Meaning |
| --- | --- | --- | --- |
| [`AllocatedServiceName`](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/v1.5/specification/datasets/cost_and_usage/columns/allocatedservicename.md) | `TEXT` | `allocated_service` | Consuming service on a split charge. `ServiceName` still names the origin service. |
| [`PrincipalId`](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/v1.5/specification/datasets/cost_and_usage/columns/principalid.md) | `TEXT` | `principal_id` | Provider-scoped identifier of the principal granted access, such as a service account. |
| [`CredentialId`](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/v1.5/specification/datasets/cost_and_usage/columns/credentialid.md) | `TEXT` | `credential_id` | Provider-scoped identifier of the credential used for the request, not the credential itself. |
| [`RequesterDetails`](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/v1.5/specification/datasets/cost_and_usage/columns/requesterdetails.md) | `JSONB` array | None | Descriptive entries for the principal and credential. Serialize the array as JSON in a CSV cell. |

**Privacy:** Never include secrets such as API keys, access tokens, or passwords. Even pseudonymous IDs and requester details can be personal data. Minimize them before ingestion and restrict access to query results, exports, and immutable delivery archives.

**Split example (#52):** A provider splits a €100 Compute charge 60/40. Both rows keep `ServiceName = Compute` and use the same `AllocatedMethodId`. Grouping `effective_cost` by `allocated_service` shows €60 for Analytics and €40 for Search; grouping by `service` shows €100 for Compute. Ingest the two allocated rows **instead of** the original €100 row, not alongside it.

### Synthetic Data

- **Synthetic provider fixtures:** The [fixture inventory](../../crates/costtorch-test-utils/fixtures/README.md) covers all 21 data generators in the [FOCUS provider directory](https://focus.finops.org/docs/implementation/get-started/get-started-with-focus-datasets/). The 19 generated CSVs target the listed versions, from Magalu Cloud (1.0) to Pinecone (1.4). Vercel and Databricks use legacy synthetic files; Vercel intentionally lacks `BillingAccountId` for rejection testing. Run `mise run data:download` to prepare local samples. Don't load overlapping samples together.
- **FOCUS 1.4 scenarios:** `costtorch-generate` lets you select any of the 21 providers with `--provider <slug>` (for example, `--provider pinecone --provider magalu`). These synthetic scenarios do not indicate which versions providers export. The managed historical demo (`costtorch demo-data`) retains its original 19 providers.

## Standalone FOCUS 1.3 Validator (`costtorch-focus-spec`)

Check a complete FOCUS 1.3 dataset instance without a database:

```bash
costtorch validate export.csv \
  --focus-version 1.3 \
  --dataset cost-and-usage \
  --metadata metadata.json \
  --context context.json > validation.json
```

- `--dataset`: `cost-and-usage` or `contract-commitment`.
- **Null handling:** Unlike ingestion, standalone validation treats empty CSV cells as null and literal `"NULL"` as a string. JSON Lines preserve exact number spelling and scalar types.
- **Limits:** 64 MiB decoded per input; 512 MiB table allocation budget (resource-limit rejections are input errors, not conformance findings).
- **Verdicts:** Each of the pinned 933 model rules + 146 metadata requirements (see [`specifications/focus/1.3/README.md`](../../specifications/focus/1.3/README.md)) reports `passed`, `failed`, `not_applicable`, `unknown` (missing evidence), or `unsupported` (unimplemented rule). Any mandatory failure yields `non_conformant`; unresolved mandatory checks yield `incomplete`; both exit non-zero.
- **Optional sidecars:**
  - `--metadata`: JSON assembling FOCUS `DataGenerator`, `DatasetInstance`, `Schema`, and optional `Recency` sections.
  - `--context`: Provider capability declarations (`ApplicabilityCriteria` names), `column_display_names` (checks word boundaries), and `metadata.artifact_schema_id` / `time_series` bindings. Omitted capabilities remain `unknown`; `false` must reflect an explicit declaration.

## Dataset Availability and Evidence Sidecars

Use `costtorch validate-collection collection.json` to validate a declared availability inventory (which doesn't assume Cost and Usage and Contract Commitment share a period or delivery):

```json
{
  "focus_version": "1.3",
  "scope": { "generator_id": "Example provider", "scope_id": "Customer exports" },
  "completeness": "complete",
  "contract_commitments_supported": true,
  "instances": [
    {
      "dataset": "cost-and-usage",
      "dataset_instance_id": "usage-1",
      "artifact": "usage.csv",
      "artifact_sha256": "<64-hex-char SHA-256 of original file bytes>",
      "metadata": "metadata.json",
      "context": "context.json"
    }
  ],
  "invoice_evidence": "invoice-evidence.json"
}
```

- Paths resolve relative to `collection.json`. SHA-256 hashes are verified against exact file bytes before decoding.
- Limits: 64 MiB per artifact/sidecar, 256 MiB aggregate decoded input, 512 MiB table allocation budget.
- `completeness: "complete"` fails if a required dataset is missing; `"partial"` leaves missing datasets `unknown` (and keeps the overall collection `incomplete`).

### Optional Source Evidence Sidecars

Add any of these keys to `collection.json` to bind independent source facts to the exact collection scope, instance IDs, and artifact SHA-256s:

| Manifest key | What it verifies | Schema authority |
| --- | --- | --- |
| `invoice_evidence` | Invoice association, currency, payment recipient, per-invoice totals, and charge inclusion | [`invoice_manifest.rs`](../../crates/costtorch-focus-spec/src/focus13/invoice_manifest.rs) |
| `period_evidence` | All 8 billing, charge, contract, and commitment bounds (exact fractional seconds) | [`period_manifest.rs`](../../crates/costtorch-focus-spec/src/focus13/period_manifest.rs) |
| `catalog_evidence` | Provider-scoped SKU bindings, public/negotiated rates, pricing units, and currencies | [`catalog_manifest.rs`](../../crates/costtorch-focus-spec/src/focus13/catalog_manifest.rs) |
| `tag_evidence` | Account/resource tag precedence, namespaces, final values, and scalar types | [`tag_manifest.rs`](../../crates/costtorch-focus-spec/src/focus13/tag_manifest.rs) |
| `entity_evidence` | Account, subaccount, resource, region, and host relationships & scoped ID uniqueness | [`entity_manifest.rs`](../../crates/costtorch-focus-spec/src/focus13/entity_manifest.rs) |
| `charge_evidence` | Allocation, reservation, commitment-discount, correction chronology, and pricing facts | [`charge_manifest.rs`](../../crates/costtorch-focus-spec/src/focus13/charge_manifest.rs) |
| `contract_evidence` | Charge applications, agreement/commitment IDs, provider-scoped history, and cost denominations | [`contract_manifest.rs`](../../crates/costtorch-focus-spec/src/focus13/contract_manifest.rs) |

Evidence sidecars are strictly validation inputs—not an alternate billing ingestion format.

## Reproducible Reference Bundle

Generate a deterministic fictional-provider FOCUS 1.3 bundle (with metadata, context, and evidence sidecars) and validate it end-to-end:

```bash
cargo run -p costtorch-generate -- reference --focus-version 1.3 --output generated/reference13
cargo run -p costtorch-cli -- validate-collection generated/reference13/collection.json
```

# Bundled provider fixtures

These committed samples let Rust tests run without downloads. Their account
scope, row ordinals, amounts, and billing periods are intentional test inputs.
Only FOCUS™ datasets belong here; native provider billing formats are out of scope.
Passing ingestion tests does not establish FOCUS conformance, invoice coverage,
or analytical equivalence between providers.

## Provenance

The [FOCUS provider directory](https://focus.finops.org/docs/implementation/get-started/get-started-with-focus-datasets/)
lists 21 data generators. We use its latest supported versions as fixture targets:

- **1.4:** Pinecone.
- **1.3:** OVHCloud, MongoDB, Snowflake, Vercel, Databricks, Oracle Cloud.
- **1.2:** AWS, Nebius, Microsoft (Azure), Google Cloud, Grafana Cloud, IBM Cloud,
  Redis, STACKIT.
- **1.0:** Alibaba Cloud, Tencent Cloud, Huawei Cloud, Cloudflare, CoreWeave,
  Magalu Cloud.

The 19 four-row CSVs are generated here, not downloaded from providers. Their
headers let CostTorch infer the target version without claiming that a provider
exports those exact columns. Vercel and Databricks use separate legacy
2,000-row synthetic fixtures. The mixed-provider sample comes from the FOCUS
project and is not part of this count.

| File | Rows | Provenance and purpose |
| --- | ---: | --- |
| `focus_sample_1000.csv` | 1,000 | [FOCUS project's mixed-provider sample](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS-Sample-Data/blob/adbdd17a132984d6e8583c149c236d2199c3f5bc/FOCUS-1.0/focus_sample.csv); AWS, Microsoft, Oracle. |
| `focus_v14_pinecone_sample.csv` | 4 | Synthetic 1.4 rows with `ServiceProviderName` set to `Pinecone`. |
| `focus_v13_vercel_sample.csv` | 2,000 | Legacy synthetic CSV, intentionally missing `BillingAccountId`; retain unchanged for rejection coverage. |
| `focus_v13_databricks_sample.csv` | 2,000 | Legacy synthetic CSV with explicit account scope; retain unchanged for compatibility coverage. |
| `focus_v13_mongodb_sample.csv` | 4 | Synthetic usage rows: Atlas Credits versus USD, three credit types, contract JSON and `x_` fields. |
| `focus_v13_snowflake_sample.csv` | 4 | Synthetic daily rows: exact versus rounded costs, storage quantity units, negative correction, unavailable invoice IDs and dimensions. |
| `focus_v13_oracle_sample.csv` | 4 | Synthetic 1.3 rows: OCID-shaped resource identifiers, availability domains, compartments, and an invoice identifier. |
| `focus_v13_ovhcloud_sample.csv` | 4 | Synthetic 1.3 rows: European region codes, project sub-accounts, and monthly invoice issuer. |
| `focus_v12_aws_sample.csv` | 4 | Synthetic 1.2 rows: ARN resource identifiers, availability zones, and deprecated `ProviderName`/`PublisherName`. |
| `focus_v12_azure_sample.csv` | 4 | Synthetic 1.2 rows: Azure Resource Manager identifiers and subscription sub-accounts. |
| `focus_v12_gcp_sample.csv` | 4 | Synthetic 1.2 rows: resource-manager identifiers, project sub-accounts, and `GiB`/`TiB` units. |
| `focus_v12_nebius_sample.csv` | 4 | Synthetic 1.2 rows with authored `x_ProjectId`, `x_TrialId`, and `x_ContractPriceId` metadata columns. |
| `focus_v12_grafana_sample.csv` | 4 | Synthetic 1.2 rows: observability services categorized under `Management` with active-series, log, and check units. |
| `focus_v12_ibm_sample.csv` | 4 | Synthetic 1.2 rows: CRN-shaped resource identifiers and resource-group sub-accounts. |
| `focus_v12_redis_sample.csv` | 4 | Synthetic 1.2 rows: documented `Databases` category, `Caching` subcategory, and subscription sub-accounts. |
| `focus_v12_stackit_sample.csv` | 4 | Synthetic 1.2 rows with the documented `x_ProjectId` and `x_ProjectName` columns beside `SubAccountId`. |
| `focus_v10_alibaba_sample.csv` | 4 | Synthetic 1.0 rows: `acs:` resource identifiers and mainland-China plus international regions. |
| `focus_v10_tencent_sample.csv` | 4 | Synthetic 1.0 rows with the documented `x_ComponentName`, `x_ComponentType`, `x_ExportTime`, and `x_OwnerAccountID` columns. |
| `focus_v10_huawei_sample.csv` | 4 | Synthetic 1.0 rows that keep `PricingUnit`, `SkuPriceId`, and `PublisherName` empty as documented. |
| `focus_v10_cloudflare_sample.csv` | 4 | Synthetic 1.0 rows with an empty region for a global edge network and request, GB, and hour units. |
| `focus_v10_coreweave_sample.csv` | 4 | Synthetic 1.0 rows: aggregated GPU-hour, GiB-hour, and IP-hour usage with documented null charge description, class, and resource fields. |
| `focus_v10_magalu_sample.csv` | 4 | Synthetic 1.0 rows with `ProviderName` set to `Magalu Cloud`. |
| `focus_v13_contract_commitment.csv` | 3 | Locally authored regression fixture with the 13 [FOCUS 1.3 Contract Commitment columns](https://focus.finops.org/docs/specification/v1-3/columns/); Spend/Usage commitments, nullable metrics, exact high-precision decimals, distinct contracts and periods. Not a provider export. |

The upstream mixed-provider sample is attributed to the FOCUS project and covered
by its [CC BY 4.0 license](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS-Sample-Data/blob/adbdd17a132984d6e8583c149c236d2199c3f5bc/license.md).
The synthetic samples are authored in this repository under its project license;
provider documents are references for field behavior, not copied datasets.

## Construction and limitations

- [MongoDB FOCUS report documentation](https://www.mongodb.com/docs/atlas/billing/focus-report/)
  describes CSV reports, pricing in Atlas Credits, contract credit types, and
  provider extension fields. The documented export excludes shortfall, tax,
  adjustment, and refund charges. The sample is usage-only. It deliberately uses
  the standard `InvoiceIssuerName` header where the provider table says
  `InvoiceIssuer`. The nested `x_CreditType` is an authored test extension, not a
  verified MongoDB field. Amounts and exchange rates are invented test values.
- [Snowflake's FOCUS 1.3 view](https://docs.snowflake.com/en/sql-reference/billing/focus_cost_usage_v1_3)
  describes daily data, distinct metered/priced storage units, rounded billed and
  effective costs, and missing invoice or conditional fields. Our sample keeps
  SKU/resource fields empty. It adds explicit synthetic `ServiceProviderName`
  because the published column table omits it; no importer should infer that
  identity from an invoice issuer. Contract IDs and balances are invented.
- [Vercel's FOCUS charges endpoint](https://vercel.com/docs/rest-api/billing/list-focus-billing-charges)
  delivers JSONL. The committed legacy CSV is a partial synthetic schema, not an
  API response. `scoped_vercel_sample_csv()` adds a synthetic account for analytics
  tests while preserving every original field and row ordinal. The updated
  generator also supplies synthetic billing periods, prices, and other standard
  columns; it does not demonstrate their availability in the actual endpoint.
- [Databricks' FOCUS 1.3 query](https://github.com/databricks-solutions/cloud-infra-costs/tree/main/focus)
  is an upstream export reference. CostTorch consumes its FOCUS output, not the native
  system tables. New generated examples use a small selection of its service
  categories, deterministic resource IDs, and standard `ServiceSubcategory`
  spelling. They do not reproduce every product or the query's pricing joins.
- [OVHcloud's bucket export](https://docs.ovhcloud.com/en/guides/manage-and-operate/cost-center/export-billing-data-to-bucket)
  pushes FOCUS 1.3 CSV to an S3-compatible bucket daily or hourly. Its public
  guide does not publish column values, so service names, region codes, and the
  invoice issuer are authored approximations.
- [Oracle Cloud Infrastructure cost reports](https://docs.oracle.com/iaas/Content/Billing/Tasks/accessingusagereports.htm)
  include FOCUS CSV partitioned by usage date with OCID resource identifiers,
  availability domains, and subscription-scoped billing accounts. The official
  FOCUS 1.0 sample names this provider `Oracle`; our 1.3 sample uses the
  directory's `Oracle Cloud`.
- [AWS Data Exports](https://docs.aws.amazon.com/cur/latest/userguide/dataexports-create-standard.html),
  [Azure cost exports](https://learn.microsoft.com/azure/cost-management-billing/costs/tutorial-export-acm-data),
  and [Google Cloud BigQuery FOCUS exports](https://docs.cloud.google.com/billing/docs/how-to/export-data-bigquery-focus-setup)
  are documented at FOCUS 1.2. The three samples use provider-flavored resource
  identifiers and account structures; prices are list-rate placeholders and the
  deprecated `ProviderName`/`PublisherName` columns carry the provider identity.
- [Nebius usage exports](https://docs.nebius.com/signup-billing/usage/export)
  produce FOCUS 1.2 CSV with provider metadata columns for the resource
  hierarchy, trials, and contract prices. The column names `x_ProjectId`,
  `x_TrialId`, and `x_ContractPriceId` are authored; only their intent is documented.
- [Grafana Cloud FOCUS data](https://grafana.com/docs/grafana-cloud/cost-management-and-billing/focus/)
  is available through its API and cost-management application. The observability
  services, categories, and units in the sample are authored.
- [IBM Cloud enterprise FOCUS reports](https://cloud.ibm.com/docs/apis/enterprise-apis/resource-usage-reports#get-a-focus-report-for-an-enterprise)
  return FOCUS 1.2 CSV for a billing month. CRN-shaped identifiers and
  resource-group sub-accounts are authored approximations.
- [Redis cost reports](https://redis.io/docs/latest/operate/rc/api/examples/generate-cost-report/)
  document a `Databases` service category, a `Caching` subcategory, service tiers
  `Redis Cloud Pro` and `Redis Cloud Essentials`, and cloud-vendor regions; the
  sample follows those values exactly.
- [STACKIT FOCUS reports](https://docs.stackit.cloud/platform/cost-and-billing/focus/)
  support FOCUS 1.1 and 1.2, surface labels as tags, and add `x_ProjectId` and
  `x_ProjectName`. The sample uses 1.2 and keeps `SubAccountId`/`SubAccountName`.
- [Pinecone's usage report guide](https://docs.pinecone.io/admin/billing/download-usage-report)
  describes a ZIP archive of FOCUS 1.4 CSV parts and offers a sample CSV.
  Our synthetic fixture adds 1.4 header markers absent from the published
  sample, which CostTorch would infer as 1.3. Header inference is not a declaration.
- [Magalu Cloud's invoice guide](https://docs.magalu.cloud/docs/finops/bss/billing-info/focus-invoice)
  describes FOCUS 1.0 data available through the Consumption API and as a CSV
  download. Our fixture models the CSV input, not an API response.
- [Alibaba Cloud's FOCUS 1.0 preview](https://www.alibabacloud.com/help/en/user-center/user-guide/export-alibaba-cloud-standard-billing-focus),
  [Tencent Cloud FOCUS 1.0](https://intl.cloud.tencent.com/document/product/555/67495),
  [Huawei Cloud FOCUS 1.0 exports](https://support.huaweicloud.com/intl/en-us/usermanual-cost/costcenter_000002_03_07.html),
  [Cloudflare billing APIs](https://developers.cloudflare.com/api/resources/billing/),
  and the [CoreWeave FOCUS export API](https://docs.coreweave.com/billing/focus-export-api)
  are documented at FOCUS 1.0, so their samples carry only the 43 original columns.
  Tencent's four `x_` columns and Huawei's empty `PricingUnit`, `SkuPriceId`, and
  `PublisherName` follow their published field tables. CoreWeave's preview documents
  aggregated hourly CoreWeave Kubernetes Service usage in GPU-hours, GiB-hours,
  and IP-hours with null `ChargeClass`, `ChargeDescription`, and `ResourceType`;
  the sample also leaves resource identity empty. Cloudflare's sample uses an
  empty region for its global network.

Generated examples use version-specific headers. The 1.0 and 1.2 fixtures
identify providers with `ProviderName`; 1.3 and 1.4 use `ServiceProviderName`.
Unknown or unavailable optional values stay empty and are never inferred by
ingestion. Contract JSON uses the specification's
[`ContractApplied` example structure](https://focus.finops.org/docs/specification/v1-3/columns/cost-and-usage/contract-applied/).
It preserves nested nulls and exact integers without floating-point conversion.
Synthetic completion of headers and account scope is test preparation, never an
ingestion fallback for incomplete real exports.

## Reproduction and local data

Regenerate **only the generated committed fixtures** (never the two legacy
2,000-row files or the upstream sample):

```sh
python3 scripts/generate_focus_v13.py --rows 4 --providers pinecone mongodb snowflake oracle ovhcloud \
  aws azure gcp nebius grafana ibm redis stackit alibaba tencent huawei cloudflare coreweave magalu \
  --output-dir crates/costtorch-test-utils/fixtures
python3 scripts/test_generate_focus_v13.py
python3 scripts/generate_focus_v13.py --list-providers
```

The two legacy 2,000-row files were created with the older generator, which used
random UUIDs and floating-point sampling. Their bytes are retained deliberately;
the replacement generator does not reproduce them. Do not regenerate them in
place. New generated files have explicit synthetic account scope and stable
identifiers. The seed defaults to 42; provider selection does not affect another
provider's output. Money and quantities use exact `Decimal` arithmetic, and each
row is projected onto its provider's FOCUS version so newer columns cannot leak
into an older sample.
The separate Contract Commitment fixture is authored directly and is not
regenerated by the Cost and Usage sample script.

`mise run data:download` downloads one pinned official 1,000-row sample and
generates the four original provider examples and copies the Contract Commitment
fixture into `data/`. Pass `--providers` (see `--list-providers`) to generate any
other directory provider locally. The commitment fixture includes extreme decimal
values for precision tests. Larger official sample sizes
are opt-in with `mise run data:download:large`, under `data/alternatives/`.
The 1K/10K/100K samples overlap; use each size in a separate empty database,
and do not ingest an entire directory recursively. Existing local downloads
are not deleted or moved by these commands. `mise run data:test` runs the
generator regression tests.

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC. See [trademark notices](../../../docs/notices.md).

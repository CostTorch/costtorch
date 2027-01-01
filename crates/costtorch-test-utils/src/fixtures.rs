//! Typed fixture builders and CSV serialization for integration tests.
//!
//! Instead of building CSV strings manually with positional arrays (error-prone,
//! hard to maintain), test data is defined using typed builders that produce
//! correct CSV for the COPY pipeline.
//!
//! # Usage
//!
//! ```rust
//! use costtorch_test_utils::fixtures::{CostLineRecord, records_to_csv};
//!
//! let usage = CostLineRecord::new().provider("AWS").account("test").service("Amazon EC2");
//! let csv = records_to_csv(&[usage.effective_cost("80").commitment_id("RI-3YR-001")]);
//! assert!(csv.contains("RI-3YR-001"));
//! ```

#![allow(
    clippy::missing_panics_doc,
    clippy::doc_markdown,
    clippy::return_self_not_must_use,
    clippy::ref_option,
    clippy::redundant_closure,
    clippy::missing_const_for_fn,
    clippy::cast_possible_truncation
)]

use chrono::{TimeZone, Utc};
use costtorch_ingest::pipeline::IngestionPipeline;
use serde::{Serialize, Serializer};
use sqlx::PgConnection;
use std::collections::BTreeMap;

/// Mixed AWS, Microsoft, and Oracle sample with 1,000 Cost and Usage rows.
pub const MULTI_PROVIDER_SAMPLE_CSV: &str = include_str!("../fixtures/focus_sample_1000.csv");

/// Legacy synthetic Vercel sample; deliberately lacks `BillingAccountId`.
/// Missing bundled samples fail compilation instead of silently skipping tests.
pub const VERCEL_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v13_vercel_sample.csv");

/// Legacy synthetic Databricks sample with explicit billing account scope.
pub const DATABRICKS_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v13_databricks_sample.csv");

/// Synthetic Pinecone FOCUS 1.4 data with explicit test account scope.
pub const PINECONE_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v14_pinecone_sample.csv");

/// Synthetic MongoDB FOCUS 1.3 data with explicit test account scope.
pub const MONGODB_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v13_mongodb_sample.csv");

/// Synthetic Snowflake FOCUS 1.3 data with explicit test account scope.
pub const SNOWFLAKE_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v13_snowflake_sample.csv");

/// Synthetic Oracle Cloud FOCUS 1.3 data with explicit test account scope.
pub const ORACLE_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v13_oracle_sample.csv");

/// Synthetic OVHcloud FOCUS 1.3 data with explicit test account scope.
pub const OVHCLOUD_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v13_ovhcloud_sample.csv");

/// Synthetic AWS FOCUS 1.2 data with explicit test account scope.
pub const AWS_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v12_aws_sample.csv");

/// Synthetic Microsoft (Azure) FOCUS 1.2 data with explicit test account scope.
pub const AZURE_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v12_azure_sample.csv");

/// Synthetic Google Cloud FOCUS 1.2 data with explicit test account scope.
pub const GCP_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v12_gcp_sample.csv");

/// Synthetic Nebius FOCUS 1.2 data with explicit test account scope.
pub const NEBIUS_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v12_nebius_sample.csv");

/// Synthetic Grafana Cloud FOCUS 1.2 data with explicit test account scope.
pub const GRAFANA_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v12_grafana_sample.csv");

/// Synthetic IBM Cloud FOCUS 1.2 data with explicit test account scope.
pub const IBM_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v12_ibm_sample.csv");

/// Synthetic Redis FOCUS 1.2 data with explicit test account scope.
pub const REDIS_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v12_redis_sample.csv");

/// Synthetic STACKIT FOCUS 1.2 data with explicit test account scope.
pub const STACKIT_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v12_stackit_sample.csv");

/// Synthetic Alibaba Cloud FOCUS 1.0 data with explicit test account scope.
pub const ALIBABA_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v10_alibaba_sample.csv");

/// Synthetic Tencent Cloud FOCUS 1.0 data with explicit test account scope.
pub const TENCENT_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v10_tencent_sample.csv");

/// Synthetic Huawei Cloud FOCUS 1.0 data with explicit test account scope.
pub const HUAWEI_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v10_huawei_sample.csv");

/// Synthetic Cloudflare FOCUS 1.0 data with explicit test account scope.
pub const CLOUDFLARE_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v10_cloudflare_sample.csv");

/// Synthetic CoreWeave FOCUS 1.0 data with explicit test account scope.
pub const COREWEAVE_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v10_coreweave_sample.csv");

/// Synthetic Magalu Cloud FOCUS 1.0 data with explicit test account scope.
pub const MAGALU_SAMPLE_CSV: &str = include_str!("../fixtures/focus_v10_magalu_sample.csv");

/// A synthetic Cost and Usage sample for a provider in the
/// [FOCUS data generator directory].
///
/// The directory supplies version targets, not the CSV data. These test
/// inputs do not establish conformance or analytical equivalence.
///
/// [FOCUS data generator directory]: https://focus.finops.org/docs/implementation/get-started/get-started-with-focus-datasets/
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSample {
    /// Stable slug used in the file name, account identifiers, and tests.
    pub provider: &'static str,
    /// Fixture identity in `ServiceProviderName` (1.3–1.4) or `ProviderName` (1.0–1.2).
    pub service_provider_name: &'static str,
    /// Minimum FOCUS version inferred from the sample's headers.
    pub focus_version: &'static str,
    /// Header that carries the provider identity for this FOCUS version.
    pub provider_header: &'static str,
    /// Committed synthetic CSV bytes.
    pub csv: &'static str,
}

/// Generated four-row samples in directory order. The legacy Vercel and
/// Databricks fixtures are separate.
pub const PROVIDER_SAMPLES: &[ProviderSample] = &[
    ProviderSample {
        provider: "pinecone",
        service_provider_name: "Pinecone",
        focus_version: "1.4",
        provider_header: "ServiceProviderName",
        csv: PINECONE_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "ovhcloud",
        service_provider_name: "OVHcloud",
        focus_version: "1.3",
        provider_header: "ServiceProviderName",
        csv: OVHCLOUD_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "mongodb",
        service_provider_name: "MongoDB",
        focus_version: "1.3",
        provider_header: "ServiceProviderName",
        csv: MONGODB_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "snowflake",
        service_provider_name: "Snowflake",
        focus_version: "1.3",
        provider_header: "ServiceProviderName",
        csv: SNOWFLAKE_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "oracle",
        service_provider_name: "Oracle Cloud",
        focus_version: "1.3",
        provider_header: "ServiceProviderName",
        csv: ORACLE_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "aws",
        service_provider_name: "AWS",
        focus_version: "1.2",
        provider_header: "ProviderName",
        csv: AWS_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "nebius",
        service_provider_name: "Nebius",
        focus_version: "1.2",
        provider_header: "ProviderName",
        csv: NEBIUS_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "azure",
        service_provider_name: "Microsoft",
        focus_version: "1.2",
        provider_header: "ProviderName",
        csv: AZURE_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "gcp",
        service_provider_name: "Google Cloud",
        focus_version: "1.2",
        provider_header: "ProviderName",
        csv: GCP_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "grafana",
        service_provider_name: "Grafana Cloud",
        focus_version: "1.2",
        provider_header: "ProviderName",
        csv: GRAFANA_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "ibm",
        service_provider_name: "IBM Cloud",
        focus_version: "1.2",
        provider_header: "ProviderName",
        csv: IBM_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "redis",
        service_provider_name: "Redis",
        focus_version: "1.2",
        provider_header: "ProviderName",
        csv: REDIS_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "stackit",
        service_provider_name: "STACKIT",
        focus_version: "1.2",
        provider_header: "ProviderName",
        csv: STACKIT_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "alibaba",
        service_provider_name: "Alibaba Cloud",
        focus_version: "1.0",
        provider_header: "ProviderName",
        csv: ALIBABA_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "tencent",
        service_provider_name: "Tencent Cloud",
        focus_version: "1.0",
        provider_header: "ProviderName",
        csv: TENCENT_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "huawei",
        service_provider_name: "Huawei Cloud",
        focus_version: "1.0",
        provider_header: "ProviderName",
        csv: HUAWEI_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "cloudflare",
        service_provider_name: "Cloudflare",
        focus_version: "1.0",
        provider_header: "ProviderName",
        csv: CLOUDFLARE_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "coreweave",
        service_provider_name: "CoreWeave",
        focus_version: "1.0",
        provider_header: "ProviderName",
        csv: COREWEAVE_SAMPLE_CSV,
    },
    ProviderSample {
        provider: "magalu",
        service_provider_name: "Magalu Cloud",
        focus_version: "1.0",
        provider_header: "ProviderName",
        csv: MAGALU_SAMPLE_CSV,
    },
];

impl ProviderSample {
    /// Look a sample up by provider slug.
    #[must_use]
    pub fn by_provider(provider: &str) -> Option<&'static Self> {
        PROVIDER_SAMPLES
            .iter()
            .find(|sample| sample.provider == provider)
    }
}

/// Minimal Billing Period CSV (6 columns).
/// Row 1: AWS open billing period
/// Row 2: Azure closed billing period
/// Row 3: AWS closed billing period
pub const BILLING_PERIODS_CSV: &str = include_str!("../fixtures/billing_periods.csv");

/// Minimal Invoice Detail CSV (22 columns).
/// Row 1: AWS invoice detail
/// Row 2: Azure invoice detail (different account)
pub const INVOICE_DETAILS_CSV: &str = include_str!("../fixtures/invoice_details.csv");

/// Synthetic account used only by the explicitly scoped Vercel test fixture.
pub const VERCEL_SAMPLE_ACCOUNT: &str = "test-vercel-sample-account";

/// Build a separate, explicitly scoped variant for Vercel analytics tests.
///
/// This is test-data preparation, not an ingestion fallback or a claim about the
/// original export's account identity. All original fields and row order remain
/// unchanged; the raw fixture is retained for rejection tests.
pub fn scoped_vercel_sample_csv() -> String {
    with_billing_account(VERCEL_SAMPLE_CSV, VERCEL_SAMPLE_ACCOUNT)
}

/// Append an explicit test account without replacing existing account identity.
pub fn with_billing_account(csv: &str, account: &str) -> String {
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let mut headers = reader.headers().expect("fixture headers").clone();
    assert!(
        !headers.iter().any(|header| header == "BillingAccountId"),
        "revisit the scoped fixture if the original sample gains account identity"
    );
    headers.push_field("BillingAccountId");
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer
        .write_record(&headers)
        .expect("scoped fixture headers");
    for record in reader.records() {
        let mut record = record.expect("fixture row");
        record.push_field(account);
        writer.write_record(&record).expect("scoped fixture row");
    }
    String::from_utf8(writer.into_inner().expect("scoped fixture CSV")).expect("UTF-8 CSV")
}

/// Seed the database with cost line records via CSV → COPY pipeline.
///
/// Serializes the records to CSV and ingests them using the production
/// pipeline. Each record is a fully typed struct — no positional strings.
pub async fn seed_cost_lines(conn: &mut PgConnection, records: &[CostLineRecord]) {
    let csv = records_to_csv(records);
    let result = IngestionPipeline::ingest_csv_on(conn, &csv)
        .await
        .expect("cost_lines seeding failed");
    assert_eq!(
        result.records_ingested as usize,
        records.len(),
        "Expected {} records ingested, got {}",
        records.len(),
        result.records_ingested
    );
}

/// Seed the database with arbitrary CSV content.
pub async fn seed_csv(conn: &mut PgConnection, csv_content: &str) {
    let _ = IngestionPipeline::ingest_csv_on(conn, csv_content)
        .await
        .expect("CSV seeding failed");
}

// Derive the FOCUS header and values from the same fields, in declaration order.
fn fixture_csv<T: Serialize + Default>(records: &[T]) -> String {
    let mut writer = csv::Writer::from_writer(Vec::new());
    if records.is_empty() {
        // The CSV writer learns column names from the first row. For an empty
        // export, keep only the header (FOCUS column names contain no newlines).
        writer.serialize(T::default()).unwrap();
        let bytes = writer.into_inner().unwrap();
        let end = bytes.iter().position(|&byte| byte == b'\n').unwrap();
        return String::from_utf8(bytes[..=end].to_vec()).unwrap();
    }
    for record in records {
        writer.serialize(record).unwrap();
    }
    String::from_utf8(writer.into_inner().unwrap()).unwrap()
}

/// Serialize cost line records to CSV for the COPY pipeline.
pub fn records_to_csv(records: &[CostLineRecord]) -> String {
    fixture_csv(records)
}

/// Serialize billing period records to CSV.
pub fn billing_periods_to_csv(records: &[BillingPeriodRecord]) -> String {
    fixture_csv(records)
}

/// Serialize invoice detail records to CSV.
pub fn invoice_details_to_csv(records: &[InvoiceDetailRecord]) -> String {
    fixture_csv(records)
}

/// Serialize contract commitment records to CSV.
pub fn contract_commitments_to_csv(records: &[ContractCommitmentRecord]) -> String {
    fixture_csv(records)
}

// ═══════════════════════════════════════════════════════════════════════
// Typed record structs
// ═══════════════════════════════════════════════════════════════════════

/// A typed cost line record for test data generation.
///
/// Set only the fields your test needs. Missing optional values become empty cells.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct CostLineRecord {
    // Provider
    pub provider_name: String,
    // Billing
    pub billing_account_id: String,
    pub billing_account_name: Option<String>,
    pub billing_currency: String,
    #[serde(serialize_with = "timestamp")]
    pub billing_period_start: chrono::DateTime<Utc>,
    #[serde(serialize_with = "timestamp")]
    pub billing_period_end: chrono::DateTime<Utc>,
    // Charge
    #[serde(serialize_with = "optional_timestamp")]
    pub charge_period_start: Option<chrono::DateTime<Utc>>,
    #[serde(serialize_with = "optional_timestamp")]
    pub charge_period_end: Option<chrono::DateTime<Utc>>,
    pub charge_category: Option<String>,
    pub charge_class: Option<String>,
    pub charge_frequency: Option<String>,
    // Cost
    pub effective_cost: Option<String>,
    pub billed_cost: Option<String>,
    pub effective_unit_price: Option<String>,
    // Pricing
    pub pricing_category: Option<String>,
    pub pricing_currency: Option<String>,
    pub pricing_currency_effective_cost: Option<String>,
    pub pricing_quantity: Option<String>,
    pub pricing_unit: Option<String>,
    // Service
    pub service_name: Option<String>,
    pub service_category: Option<String>,
    // Location
    pub region_id: Option<String>,
    pub region_name: Option<String>,
    // Resource
    pub resource_id: Option<String>,
    pub resource_name: Option<String>,
    pub resource_type: Option<String>,
    // Commitment Discount
    pub commitment_discount_id: Option<String>,
    pub commitment_discount_name: Option<String>,
    pub commitment_discount_type: Option<String>,
    pub commitment_discount_category: Option<String>,
    pub commitment_discount_status: Option<String>,
    pub commitment_discount_quantity: Option<String>,
    pub commitment_discount_unit: Option<String>,
    // Capacity Reservation
    pub capacity_reservation_id: Option<String>,
    pub capacity_reservation_name: Option<String>,
    pub capacity_reservation_status: Option<String>,
    // FOCUS 1.4
    pub commitment_program_eligibility_details: Option<String>,
    pub invoice_detail_id: Option<String>,
    // Allocation
    pub allocated_resource_id: Option<String>,
    pub allocated_resource_name: Option<String>,
    pub allocated_method_id: Option<String>,
    // Host Provider / Sub-account
    pub host_provider_name: Option<String>,
    pub sub_account_id: Option<String>,
    pub sub_account_name: Option<String>,
    pub sub_account_type: Option<String>,
    // SKU Price Details
    pub sku_price_details: Option<String>,
    // Tags
    pub tags: Option<String>,
}

/// Builder methods for CostLineRecord.
///
/// Each setter returns the updated record for chaining.
impl CostLineRecord {
    /// Create a new builder with defaults (USD, April 2026).
    pub fn new() -> Self {
        Self {
            billing_currency: "USD".to_string(),
            billing_period_start: Utc.with_ymd_and_hms(2026, 4, 1, 0, 0, 0).unwrap(),
            billing_period_end: Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap(),
            ..Default::default()
        }
    }

    // ── Provider ──
    pub fn provider(mut self, v: &str) -> Self {
        self.provider_name = v.to_string();
        self
    }
    pub fn account(mut self, v: &str) -> Self {
        self.billing_account_id = v.to_string();
        self
    }
    pub fn account_name(mut self, v: &str) -> Self {
        self.billing_account_name = Some(v.to_string());
        self
    }
    pub fn currency(mut self, v: &str) -> Self {
        self.billing_currency = v.to_string();
        self
    }
    pub fn period(mut self, start: &str, end: &str) -> Self {
        self.billing_period_start = parse_dt(start);
        self.billing_period_end = parse_dt(end);
        self
    }

    // ── Charge ──
    pub fn charge_period(mut self, start: &str, end: &str) -> Self {
        self.charge_period_start = Some(parse_dt(start));
        self.charge_period_end = Some(parse_dt(end));
        self
    }
    pub fn charge_category(mut self, v: &str) -> Self {
        self.charge_category = Some(v.to_string());
        self
    }
    pub fn charge_class(mut self, v: &str) -> Self {
        self.charge_class = Some(v.to_string());
        self
    }
    pub fn charge_frequency(mut self, v: &str) -> Self {
        self.charge_frequency = Some(v.to_string());
        self
    }

    // ── Cost ──
    pub fn effective_cost(mut self, v: &str) -> Self {
        self.effective_cost = Some(v.to_string());
        self
    }
    pub fn billed_cost(mut self, v: &str) -> Self {
        self.billed_cost = Some(v.to_string());
        self
    }
    pub fn effective_unit_price(mut self, v: &str) -> Self {
        self.effective_unit_price = Some(v.to_string());
        self
    }

    // ── Pricing ──
    pub fn pricing_category(mut self, v: &str) -> Self {
        self.pricing_category = Some(v.to_string());
        self
    }
    pub fn pricing_currency(mut self, v: &str) -> Self {
        self.pricing_currency = Some(v.to_string());
        self
    }
    pub fn pricing_currency_effective_cost(mut self, v: &str) -> Self {
        self.pricing_currency_effective_cost = Some(v.to_string());
        self
    }
    pub fn pricing_quantity(mut self, v: &str) -> Self {
        self.pricing_quantity = Some(v.to_string());
        self
    }
    pub fn pricing_unit(mut self, v: &str) -> Self {
        self.pricing_unit = Some(v.to_string());
        self
    }

    // ── Service ──
    pub fn service(mut self, v: &str) -> Self {
        self.service_name = Some(v.to_string());
        self
    }
    pub fn service_category(mut self, v: &str) -> Self {
        self.service_category = Some(v.to_string());
        self
    }

    // ── Location ──
    pub fn region(mut self, id: &str) -> Self {
        self.region_id = Some(id.to_string());
        self
    }
    pub fn region_name(mut self, v: &str) -> Self {
        self.region_name = Some(v.to_string());
        self
    }

    // ── Resource ──
    pub fn resource_id(mut self, v: &str) -> Self {
        self.resource_id = Some(v.to_string());
        self
    }
    pub fn resource_name(mut self, v: &str) -> Self {
        self.resource_name = Some(v.to_string());
        self
    }
    pub fn resource_type(mut self, v: &str) -> Self {
        self.resource_type = Some(v.to_string());
        self
    }

    // ── Commitment Discount ──
    pub fn commitment_id(mut self, v: &str) -> Self {
        self.commitment_discount_id = Some(v.to_string());
        self
    }
    pub fn commitment_name(mut self, v: &str) -> Self {
        self.commitment_discount_name = Some(v.to_string());
        self
    }
    pub fn commitment_type(mut self, v: &str) -> Self {
        self.commitment_discount_type = Some(v.to_string());
        self
    }
    pub fn commitment_category(mut self, v: &str) -> Self {
        self.commitment_discount_category = Some(v.to_string());
        self
    }
    pub fn commitment_status(mut self, v: &str) -> Self {
        self.commitment_discount_status = Some(v.to_string());
        self
    }
    pub fn commitment_quantity(mut self, v: &str) -> Self {
        self.commitment_discount_quantity = Some(v.to_string());
        self
    }
    pub fn commitment_unit(mut self, v: &str) -> Self {
        self.commitment_discount_unit = Some(v.to_string());
        self
    }

    // ── Capacity Reservation ──
    pub fn capacity_reservation_id(mut self, v: &str) -> Self {
        self.capacity_reservation_id = Some(v.to_string());
        self
    }
    pub fn capacity_reservation_name(mut self, v: &str) -> Self {
        self.capacity_reservation_name = Some(v.to_string());
        self
    }
    pub fn capacity_reservation_status(mut self, v: &str) -> Self {
        self.capacity_reservation_status = Some(v.to_string());
        self
    }

    // ── FOCUS 1.4 ──
    pub fn eligibility_details(mut self, v: &str) -> Self {
        self.commitment_program_eligibility_details = Some(v.to_string());
        self
    }
    pub fn invoice_detail_id(mut self, v: &str) -> Self {
        self.invoice_detail_id = Some(v.to_string());
        self
    }

    // ── Allocation ──
    pub fn allocated_resource_id(mut self, v: &str) -> Self {
        self.allocated_resource_id = Some(v.to_string());
        self
    }
    pub fn allocated_resource_name(mut self, v: &str) -> Self {
        self.allocated_resource_name = Some(v.to_string());
        self
    }
    pub fn allocated_method(mut self, v: &str) -> Self {
        self.allocated_method_id = Some(v.to_string());
        self
    }

    // ── Host Provider / Sub-account ──
    pub fn host_provider(mut self, v: &str) -> Self {
        self.host_provider_name = Some(v.to_string());
        self
    }
    pub fn sub_account_id(mut self, v: &str) -> Self {
        self.sub_account_id = Some(v.to_string());
        self
    }
    pub fn sub_account_name(mut self, v: &str) -> Self {
        self.sub_account_name = Some(v.to_string());
        self
    }
    pub fn sub_account_type(mut self, v: &str) -> Self {
        self.sub_account_type = Some(v.to_string());
        self
    }

    // ── SKU Price Details ──
    pub fn sku_price_details(mut self, v: &str) -> Self {
        self.sku_price_details = Some(v.to_string());
        self
    }

    // ── Tags ──
    pub fn tags(mut self, v: &str) -> Self {
        self.tags = Some(v.to_string());
        self
    }
    /// Keep tag keys sorted so identical test data produces identical CSV bytes.
    pub fn tag(mut self, key: &str, value: &str) -> Self {
        let mut existing: BTreeMap<String, String> = self
            .tags
            .take()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let _ = existing.insert(key.to_string(), value.to_string());
        self.tags = Some(serde_json::to_string(&existing).unwrap());
        self
    }

    /// Finalize the builder (no-op, but makes the pattern explicit).
    pub fn build(self) -> Self {
        self
    }
}

// ═══════════════════════════════════════════════════════════════════════
// Billing Period Record
// ═══════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct BillingPeriodRecord {
    #[serde(rename = "BillingPeriodStart")]
    pub period_start: String,
    #[serde(rename = "BillingPeriodEnd")]
    pub period_end: String,
    #[serde(rename = "BillingPeriodStatus")]
    pub status: String,
    #[serde(rename = "BillingPeriodCreated")]
    pub created: String,
    #[serde(rename = "BillingPeriodLastUpdated")]
    pub last_updated: String,
    #[serde(rename = "InvoiceIssuerName")]
    pub issuer_name: String,
}

impl BillingPeriodRecord {
    pub fn new(start: &str, end: &str, status: &str, issuer: &str) -> Self {
        Self {
            period_start: format!("{start}T00:00:00Z"),
            period_end: format!("{end}T00:00:00Z"),
            status: status.to_string(),
            created: format!("{start}T00:00:00Z"),
            last_updated: format!("{start}T12:00:00Z"),
            issuer_name: issuer.to_string(),
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
// Invoice Detail Record
// ═══════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct InvoiceDetailRecord {
    #[serde(rename = "InvoiceDetailId")]
    pub detail_id: String,
    pub invoice_id: String,
    #[serde(rename = "InvoiceIssuerName")]
    pub issuer_name: String,
    pub billing_account_id: String,
    pub billing_currency: String,
    pub billed_cost: String,
    pub charge_category: String,
    #[serde(rename = "InvoiceDetailCreated")]
    pub created: String,
    #[serde(rename = "InvoiceDetailDescription")]
    pub description: String,
    #[serde(rename = "InvoiceDetailGrain")]
    pub grain: String,
    #[serde(rename = "InvoiceDetailLastUpdated")]
    pub last_updated: String,
    #[serde(rename = "InvoiceIssueDate")]
    pub issue_date: String,
    #[serde(rename = "InvoiceIssueStatus")]
    pub issue_status: String,
    pub payment_due_date: String,
    pub payment_terms: String,
    pub reference_invoice_id: Option<String>,
    #[serde(rename = "BillingPeriodStart")]
    pub period_start: String,
    #[serde(rename = "BillingPeriodEnd")]
    pub period_end: String,
    pub payment_currency: String,
    #[serde(rename = "PaymentCurrencyBilledCost")]
    pub payment_billed_cost: String,
    #[serde(rename = "PaymentCurrencyInvoiceDetailId")]
    pub payment_detail_id: String,
    pub purchase_order_number: Option<String>,
}

impl InvoiceDetailRecord {
    pub fn new(
        detail_id: &str,
        invoice_id: &str,
        issuer: &str,
        account: &str,
        billed_cost: &str,
        charge_category: &str,
    ) -> Self {
        Self {
            detail_id: detail_id.to_string(),
            invoice_id: invoice_id.to_string(),
            issuer_name: issuer.to_string(),
            billing_account_id: account.to_string(),
            billing_currency: "USD".to_string(),
            billed_cost: billed_cost.to_string(),
            charge_category: charge_category.to_string(),
            created: "2026-05-01T00:00:00Z".to_string(),
            description: format!("{charge_category} April 2026"),
            grain: "Summary".to_string(),
            last_updated: "2026-05-02T00:00:00Z".to_string(),
            issue_date: "2026-05-01T00:00:00Z".to_string(),
            issue_status: "Issued".to_string(),
            payment_due_date: "2026-05-31T00:00:00Z".to_string(),
            payment_terms: "Net 30".to_string(),
            reference_invoice_id: None,
            period_start: "2026-04-01T00:00:00Z".to_string(),
            period_end: "2026-05-01T00:00:00Z".to_string(),
            payment_currency: "USD".to_string(),
            payment_billed_cost: billed_cost.to_string(),
            payment_detail_id: format!("PAY-{detail_id}"),
            purchase_order_number: None,
        }
    }

    pub fn purchase_order(mut self, v: &str) -> Self {
        self.purchase_order_number = Some(v.to_string());
        self
    }
    pub fn description(mut self, v: &str) -> Self {
        self.description = v.to_string();
        self
    }
}

// ═══════════════════════════════════════════════════════════════════════
// Contract Commitment Record
// ═══════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ContractCommitmentRecord {
    #[serde(rename = "ContractCommitmentId")]
    pub commitment_id: String,
    pub billing_account_id: String,
    #[serde(rename = "BillingPeriodStart")]
    pub period_start: String,
    #[serde(rename = "BillingPeriodEnd")]
    pub period_end: String,
    pub charge_category: String,
    pub charge_frequency: String,
    pub commitment_cost: String,
    pub commitment_quantity: String,
    pub commitment_unit: String,
    pub commitment_category: String,
    pub commitment_origin: String,
    pub billing_currency: String,
    pub provider_name: String,
    #[serde(rename = "ContractCommitmentLifecycleStatus")]
    pub lifecycle_status: String,
    #[serde(rename = "ContractCommitmentModel")]
    pub model: String,
    #[serde(rename = "ContractCommitmentPaymentModel")]
    pub payment_model: String,
    #[serde(rename = "ContractCommitmentApplicability")]
    pub applicability: Option<String>,
    #[serde(rename = "ContractCommitmentBenefitCategory")]
    pub benefit_category: Option<String>,
}

impl ContractCommitmentRecord {
    pub fn new(
        id: &str,
        account: &str,
        provider: &str,
        cost: &str,
        quantity: &str,
        unit: &str,
        status: &str,
        model: &str,
        payment_model: &str,
    ) -> Self {
        Self {
            commitment_id: id.to_string(),
            billing_account_id: account.to_string(),
            period_start: "2026-04-01T00:00:00Z".to_string(),
            period_end: "2026-05-01T00:00:00Z".to_string(),
            charge_category: "Purchase".to_string(),
            charge_frequency: "Recurring".to_string(),
            commitment_cost: cost.to_string(),
            commitment_quantity: quantity.to_string(),
            commitment_unit: unit.to_string(),
            commitment_category: "Committed".to_string(),
            commitment_origin: "Provider".to_string(),
            billing_currency: "USD".to_string(),
            provider_name: provider.to_string(),
            lifecycle_status: status.to_string(),
            model: model.to_string(),
            payment_model: payment_model.to_string(),
            applicability: None,
            benefit_category: None,
        }
    }

    pub fn applicability(mut self, v: &str) -> Self {
        self.applicability = Some(v.to_string());
        self
    }
    pub fn benefit_category(mut self, v: &str) -> Self {
        self.benefit_category = Some(v.to_string());
        self
    }
}

// ═══════════════════════════════════════════════════════════════════════
// Dataset-specific fixture presets
// ═══════════════════════════════════════════════════════════════════════

// Standard usage has no discount or adjustment between billed and effective cost.
// Keep divergent prices and non-usage charges explicit in the presets below.
fn usage(provider: &str, account: &str, cost: &str) -> CostLineRecord {
    CostLineRecord::new()
        .provider(provider)
        .account(account)
        .charge_category("Usage")
        .charge_frequency("Usage-Based")
        .effective_cost(cost)
        .billed_cost(cost)
}

fn september_usage(provider: &str, account: &str, cost: &str) -> CostLineRecord {
    usage(provider, account, cost).period("2024-09-01 00:00:00", "2024-10-01 00:00:00")
}

impl CostLineRecord {
    fn categorized_service(self, name: &str, category: &str) -> Self {
        self.service(name).service_category(category)
    }

    fn named_region(self, id: &str, name: &str) -> Self {
        self.region(id).region_name(name)
    }

    fn env_team(self, env: &str, team: &str) -> Self {
        self.tag("env", env).tag("team", team)
    }
}

/// V14 commitment cost lines: 7 rows covering RI, SP, corrections, and multi-provider.
///
/// | # | Provider | Service          | CommitId    | EffectiveCost | BilledCost | Eligibility   | InvoiceDetailId |
/// |---|----------|------------------|-------------|--------------:|-----------:|---------------|-----------------|
/// | 1 | AWS      | Amazon EC2       | RI-3YR-001  |         80.00 |      80.00 | RI eligible   | INV-DET-001     |
/// | 2 | AWS      | Amazon EC2       | (none)      |         20.00 |      25.00 | RI uncovered  | INV-DET-002     |
/// | 3 | AWS      | Amazon S3        | (none)      |         15.00 |      15.00 | SP uncovered  | (none)          |
/// | 4 | Azure    | Virtual Machines | SP-1YR-001  |        150.00 |     150.00 | SP eligible   | INV-DET-003     |
/// | 5 | Azure    | Blob Storage     | (none)      |         30.00 |      30.00 | (none)        | (none)          |
/// | 6 | AWS      | Amazon EC2       | RI-3YR-001  |        -40.00 |       0.00 | (none)        | INV-DET-004     |
/// | 7 | AWS      | Amazon EC2       | RI-3YR-001  |          5.00 |       5.00 | (none)        | (none)          |
pub fn v14_commitment_cost_lines() -> Vec<CostLineRecord> {
    vec![
        usage("AWS", "acct-aws-1", "80.00")
            .categorized_service("Amazon EC2", "Compute")
            .region("us-east-1")
            .resource_id("i-001")
            .commitment_id("RI-3YR-001")
            .commitment_type("Reserved Instance")
            .commitment_category("Committed")
            .eligibility_details(r#"{"ReservedInstance": {"eligible": true}}"#)
            .invoice_detail_id("INV-DET-001")
            .tag("env", "prod"),
        CostLineRecord::new()
            .provider("AWS")
            .account("acct-aws-1")
            .categorized_service("Amazon EC2", "Compute")
            .region("us-east-1")
            .resource_id("i-002")
            .charge_category("Usage")
            .charge_frequency("Usage-Based")
            .effective_cost("20.00")
            .billed_cost("25.00")
            .eligibility_details(r#"{"ReservedInstance": {"eligible": true}}"#)
            .invoice_detail_id("INV-DET-002")
            .tag("env", "prod"),
        usage("AWS", "acct-aws-1", "15.00")
            .categorized_service("Amazon S3", "Storage")
            .region("us-east-1")
            .resource_id("bucket-1")
            .eligibility_details(r#"{"SavingsPlan": {"eligible": true}}"#)
            .tag("env", "staging"),
        usage("Azure", "acct-az-1", "150.00")
            .categorized_service("Virtual Machines", "Compute")
            .region("eastus")
            .resource_id("/vm-001")
            .commitment_id("SP-1YR-001")
            .commitment_type("Savings Plan")
            .commitment_category("Committed")
            .eligibility_details(r#"{"SavingsPlan": {"eligible": true}}"#)
            .invoice_detail_id("INV-DET-003")
            .tag("env", "prod"),
        usage("Azure", "acct-az-1", "30.00")
            .categorized_service("Blob Storage", "Storage")
            .region("eastus")
            .resource_id("/st-001")
            .tag("env", "dev"),
        CostLineRecord::new()
            .provider("AWS")
            .account("acct-aws-1")
            .categorized_service("Amazon EC2", "Compute")
            .region("us-east-1")
            .charge_category("Purchase")
            .charge_frequency("Recurring")
            .effective_cost("-40.00")
            .billed_cost("0.00")
            .commitment_id("RI-3YR-001")
            .commitment_type("Reserved Instance")
            .commitment_category("Committed")
            .invoice_detail_id("INV-DET-004")
            .tag("env", "prod"),
        CostLineRecord::new()
            .provider("AWS")
            .account("acct-aws-1")
            .categorized_service("Amazon EC2", "Compute")
            .region("us-east-1")
            .resource_id("i-001")
            .charge_category("Usage")
            .charge_class("Correction")
            .charge_frequency("One-Time")
            .effective_cost("5.00")
            .billed_cost("5.00")
            .commitment_id("RI-3YR-001")
            .commitment_type("Reserved Instance")
            .commitment_category("Committed")
            .tag("env", "prod"),
    ]
}

/// V14 capacity reservation cost lines: 3 rows.
pub fn v14_capacity_reservation_cost_lines() -> Vec<CostLineRecord> {
    vec![
        usage("AWS", "acct-aws-1", "100.00")
            .categorized_service("Amazon EC2", "Compute")
            .region("us-east-1")
            .resource_id("i-001")
            .eligibility_details(r#"{"CapacityReservation": {"eligible": true}}"#)
            .capacity_reservation_id("CR-US-EAST-1-A")
            .capacity_reservation_status("Utilized")
            .tag("env", "prod"),
        usage("AWS", "acct-aws-1", "50.00")
            .categorized_service("Amazon EC2", "Compute")
            .region("us-east-1")
            .resource_id("i-002")
            .eligibility_details(r#"{"CapacityReservation": {"eligible": true}}"#)
            .tag("env", "prod"),
        usage("AWS", "acct-aws-1", "20.00")
            .categorized_service("Amazon S3", "Storage")
            .region("us-east-1")
            .resource_id("bucket-1")
            .tag("env", "staging"),
    ]
}

/// V14 multi-currency cost lines: USD, EUR, JPY.
pub fn v14_multi_currency_cost_lines() -> Vec<CostLineRecord> {
    vec![
        usage("AWS", "acct-1", "100.00")
            .categorized_service("Amazon EC2", "Compute")
            .region("us-east-1")
            .resource_id("i-001")
            .pricing_currency("USD")
            .pricing_currency_effective_cost("100.00")
            .tag("env", "prod"),
        usage("Azure", "acct-2", "92.00")
            .currency("EUR")
            .categorized_service("Virtual Machines", "Compute")
            .region("westeurope")
            .resource_id("/vm-001")
            .pricing_currency("EUR")
            .pricing_currency_effective_cost("85.00")
            .tag("env", "prod"),
        usage("GCP", "acct-3", "15000")
            .currency("JPY")
            .categorized_service("Compute Engine", "Compute")
            .region("asia-northeast1")
            .resource_id("gce-1")
            .pricing_currency("JPY")
            .pricing_currency_effective_cost("15000")
            .tag("env", "staging"),
    ]
}

/// V14 contract commitments: 3 rows (active RI, active SP, expired RI).
pub fn v14_contract_commitments() -> Vec<ContractCommitmentRecord> {
    vec![
        ContractCommitmentRecord::new(
            "RI-3YR-001",
            "acct-aws-1",
            "AWS",
            "40.00",
            "730",
            "Hours",
            "Active",
            "Reserved Instance",
            "All Upfront",
        )
        .applicability(r#"{"scope": "Regional", "appliesTo": ["Compute"]}"#)
        .benefit_category("Compute Savings"),
        ContractCommitmentRecord::new(
            "SP-1YR-001",
            "acct-az-1",
            "Azure",
            "120.00",
            "100",
            "USD/Hour",
            "Active",
            "Savings Plan",
            "No Upfront",
        )
        .applicability(r#"{"scope": "Shared", "appliesTo": ["Compute", "Storage"]}"#)
        .benefit_category("Flex Savings"),
        ContractCommitmentRecord::new(
            "RI-EXPIRED-001",
            "acct-aws-1",
            "AWS",
            "0.00",
            "0",
            "Hours",
            "Expired",
            "Reserved Instance",
            "All Upfront",
        ),
    ]
}

/// V14 invoice details: 4 rows matching the commitment cost lines.
pub fn v14_invoice_details() -> Vec<InvoiceDetailRecord> {
    vec![
        InvoiceDetailRecord::new(
            "INV-DET-001",
            "INV-AWS-2026-04",
            "Amazon Web Services",
            "acct-aws-1",
            "80.00",
            "Usage",
        )
        .description("EC2 usage April 2026"),
        InvoiceDetailRecord::new(
            "INV-DET-002",
            "INV-AWS-2026-04",
            "Amazon Web Services",
            "acct-aws-1",
            "25.00",
            "Usage",
        )
        .description("EC2 on-demand April 2026"),
        InvoiceDetailRecord::new(
            "INV-DET-003",
            "INV-AZURE-2026-04",
            "Microsoft Azure",
            "acct-az-1",
            "150.00",
            "Usage",
        )
        .description("VM usage April 2026"),
        InvoiceDetailRecord::new(
            "INV-DET-004",
            "INV-AWS-2026-04",
            "Amazon Web Services",
            "acct-aws-1",
            "0.00",
            "Purchase",
        )
        .description("RI amortized April 2026")
        .purchase_order("PO-100"),
    ]
}

/// V14 billing periods: AWS April Open, AWS March Closed, Azure April Closed.
pub fn v14_billing_periods() -> Vec<BillingPeriodRecord> {
    vec![
        BillingPeriodRecord::new("2026-04-01", "2026-05-01", "Open", "Amazon Web Services"),
        BillingPeriodRecord::new("2026-03-01", "2026-04-01", "Closed", "Amazon Web Services"),
        BillingPeriodRecord::new("2026-04-01", "2026-05-01", "Closed", "Microsoft Azure"),
    ]
}

/// Seed all V14 datasets (cost lines, contract commitments, invoice details, billing periods).
pub async fn seed_v14_all(conn: &mut PgConnection) {
    let cost_csv = records_to_csv(&v14_commitment_cost_lines());
    seed_csv(conn, &cost_csv).await;

    let cc_csv = contract_commitments_to_csv(&v14_contract_commitments());
    seed_csv(conn, &cc_csv).await;

    let inv_csv = invoice_details_to_csv(&v14_invoice_details());
    seed_csv(conn, &inv_csv).await;

    let bp_csv = billing_periods_to_csv(&v14_billing_periods());
    seed_csv(conn, &bp_csv).await;
}

/// Rich multi-cloud dataset (12 rows) used by integration_dimensions and integration_query.
///
/// | # | Provider | Account  | Service              | Category  | Region        | Tags                          | Cost  |
/// |---|----------|----------|----------------------|-----------|---------------|-------------------------------|-------|
/// | 1 | AWS      | aws-prod | Amazon EC2           | Compute   | us-east-1     | env=prod, team=platform       | 500   |
/// | 2 | AWS      | aws-prod | Amazon EC2           | Compute   | eu-west-1     | env=prod, team=backend        | 300   |
/// | 3 | AWS      | aws-prod | Amazon RDS           | Database  | us-east-1     | env=prod, team=platform       | 200   |
/// | 4 | AWS      | aws-prod | Amazon S3            | Storage   | us-west-2     | env=staging, team=data        | 80    |
/// | 5 | AWS      | aws-prod | AWS Lambda           | Compute   | us-east-1     | env=prod                      | 40    |
/// | 6 | Azure    | az-prod  | Virtual Machines     | Compute   | eastus        | env=prod, team=backend        | 400   |
/// | 7 | Azure    | az-prod  | Azure SQL Database   | Database  | eastus        | env=prod, team=platform       | 150   |
/// | 8 | Azure    | az-prod  | Blob Storage         | Storage   | westeurope    | env=dev, team=data            | 60    |
/// | 9 | Azure    | az-prod  | Azure Kubernetes     | Compute   | westeurope    | env=prod                      | 250   |
/// | 10| GCP      | gcp-prod | Compute Engine       | Compute   | us-central1   | env=prod, team=infra          | 350   |
/// | 11| GCP      | gcp-prod | Cloud SQL            | Database  | us-central1   | env=prod, team=platform       | 180   |
/// | 12| GCP      | gcp-prod | Cloud Storage        | Storage   | europe-west1  | env=staging, team=data        | 90    |
pub fn rich_multi_cloud() -> Vec<CostLineRecord> {
    vec![
        september_usage("AWS", "aws-prod", "500.00")
            .categorized_service("Amazon EC2", "Compute")
            .named_region("us-east-1", "US East")
            .resource_id("i-001")
            .env_team("prod", "platform"),
        september_usage("AWS", "aws-prod", "300.00")
            .categorized_service("Amazon EC2", "Compute")
            .named_region("eu-west-1", "EU Ireland")
            .resource_id("i-002")
            .env_team("prod", "backend"),
        september_usage("AWS", "aws-prod", "200.00")
            .categorized_service("Amazon RDS", "Database")
            .named_region("us-east-1", "US East")
            .resource_id("db-001")
            .env_team("prod", "platform"),
        september_usage("AWS", "aws-prod", "80.00")
            .categorized_service("Amazon S3", "Storage")
            .named_region("us-west-2", "US West")
            .resource_id("s3-001")
            .env_team("staging", "data"),
        september_usage("AWS", "aws-prod", "40.00")
            .categorized_service("AWS Lambda", "Compute")
            .named_region("us-east-1", "US East")
            .resource_id("fn-001")
            .tag("env", "prod"),
        september_usage("Azure", "az-prod", "400.00")
            .categorized_service("Virtual Machines", "Compute")
            .named_region("eastus", "East US")
            .resource_id("/vm-1")
            .env_team("prod", "backend"),
        september_usage("Azure", "az-prod", "150.00")
            .categorized_service("Azure SQL Database", "Database")
            .named_region("eastus", "East US")
            .resource_id("/sql-1")
            .env_team("prod", "platform"),
        september_usage("Azure", "az-prod", "60.00")
            .categorized_service("Blob Storage", "Storage")
            .named_region("westeurope", "West Europe")
            .resource_id("/bs-1")
            .env_team("dev", "data"),
        september_usage("Azure", "az-prod", "250.00")
            .categorized_service("Azure Kubernetes", "Compute")
            .named_region("westeurope", "West Europe")
            .resource_id("/aks-1")
            .tag("env", "prod"),
        september_usage("GCP", "gcp-prod", "350.00")
            .categorized_service("Compute Engine", "Compute")
            .named_region("us-central1", "US Central")
            .resource_id("gce-1")
            .env_team("prod", "infra"),
        september_usage("GCP", "gcp-prod", "180.00")
            .categorized_service("Cloud SQL", "Database")
            .named_region("us-central1", "US Central")
            .resource_id("sql-1")
            .env_team("prod", "platform"),
        september_usage("GCP", "gcp-prod", "90.00")
            .categorized_service("Cloud Storage", "Storage")
            .named_region("europe-west1", "Europe West")
            .resource_id("cs-1")
            .env_team("staging", "data"),
    ]
}

/// Simple 5-row dataset used by integration_query and integration_filter.
///
/// | # | Provider | Service          | Category  | Region       | Tags                          | Cost  |
/// |---|----------|------------------|-----------|--------------|-------------------------------|-------|
/// | 1 | AWS      | Amazon EC2       | Compute   | us-east-1    | env=prod, team=platform       | 100   |
/// | 2 | AWS      | Amazon S3        | Storage   | us-west-2    | env=staging, team=data        | 50    |
/// | 3 | Azure    | Virtual Machines | Compute   | eastus       | env=prod, team=backend        | 200   |
/// | 4 | Azure    | Blob Storage     | Storage   | westeurope   | env=dev                       | 30    |
/// | 5 | GCP      | Compute Engine   | Compute   | us-central1  | env=prod, team=infra          | 150   |
pub fn simple_multi_cloud() -> Vec<CostLineRecord> {
    vec![
        september_usage("AWS", "acct-1", "100.00")
            .categorized_service("Amazon EC2", "Compute")
            .region("us-east-1")
            .resource_id("i-aaa")
            .env_team("prod", "platform"),
        september_usage("AWS", "acct-1", "50.00")
            .categorized_service("Amazon S3", "Storage")
            .region("us-west-2")
            .resource_id("s3-b1")
            .env_team("staging", "data"),
        september_usage("Azure", "acct-2", "200.00")
            .categorized_service("Virtual Machines", "Compute")
            .region("eastus")
            .resource_id("/vm1")
            .env_team("prod", "backend"),
        september_usage("Azure", "acct-2", "30.00")
            .categorized_service("Blob Storage", "Storage")
            .region("westeurope")
            .resource_id("/st1")
            .tag("env", "dev"),
        september_usage("GCP", "acct-3", "150.00")
            .categorized_service("Compute Engine", "Compute")
            .region("us-central1")
            .resource_id("gce-1")
            .env_team("prod", "infra"),
    ]
}

/// Extended 6-row dataset with more fields (resource_name, resource_type, billing_account_name).
/// Used by integration_filter tests.
///
/// | # | Provider | Service          | Category  | Region      | ResourceId  | Tags                          | Cost |
/// |---|----------|------------------|-----------|-------------|-------------|-------------------------------|------|
/// | 1 | AWS      | Amazon EC2       | Compute   | us-east-1   | i-aaa111    | env=prod, team=platform       | 100  |
/// | 2 | AWS      | Amazon S3        | Storage   | us-west-2   | s3-bucket-1 | env=staging, team=data        | 50   |
/// | 3 | Azure    | Virtual Machines | Compute   | eastus      | /sub/rg/vm1 | env=prod, team=backend        | 200  |
/// | 4 | Azure    | Blob Storage     | Storage   | westeurope  | /sub/rg/st1 | env=dev                       | 30   |
/// | 5 | AWS      | Amazon EC2       | Compute   | eu-west-1   | (empty)     | env=prod, team=platform       | 75   |
/// | 6 | GCP      | Compute Engine   | Compute   | us-central1 | gce-inst-1  | env=prod, team=infra          | 150  |
pub fn extended_filter_data() -> Vec<CostLineRecord> {
    vec![
        september_usage("AWS", "123456789012", "100.00")
            .account_name("AWS Account")
            .categorized_service("Amazon EC2", "Compute")
            .named_region("us-east-1", "US East (N. Virginia)")
            .resource_id("i-aaa111")
            .resource_name("prod-web-1")
            .resource_type("t3.medium")
            .env_team("prod", "platform"),
        september_usage("AWS", "123456789012", "50.00")
            .account_name("AWS Account")
            .categorized_service("Amazon S3", "Storage")
            .named_region("us-west-2", "US West (Oregon)")
            .resource_id("s3-bucket-1")
            .resource_name("staging-data")
            .resource_type("Bucket")
            .env_team("staging", "data"),
        september_usage("Azure", "azure-acct-001", "200.00")
            .account_name("Azure Account")
            .categorized_service("Virtual Machines", "Compute")
            .named_region("eastus", "East US")
            .resource_id("/sub/rg/vm1")
            .resource_name("prod-vm-1")
            .resource_type("Standard_D2s_v3")
            .env_team("prod", "backend"),
        september_usage("Azure", "azure-acct-001", "30.00")
            .account_name("Azure Account")
            .categorized_service("Blob Storage", "Storage")
            .named_region("westeurope", "West Europe")
            .resource_id("/sub/rg/storage1")
            .resource_name("dev-storage")
            .resource_type("Blob")
            .tag("env", "dev"),
        september_usage("AWS", "123456789012", "75.00")
            .account_name("AWS Account")
            .categorized_service("Amazon EC2", "Compute")
            .named_region("eu-west-1", "EU (Ireland)")
            .resource_name("")
            .resource_type("t3.small")
            .env_team("prod", "platform"),
        september_usage("GCP", "gcp-proj-001", "150.00")
            .account_name("GCP Project")
            .categorized_service("Compute Engine", "Compute")
            .named_region("us-central1", "US Central (Iowa)")
            .resource_id("gce-inst-1")
            .resource_name("prod-compute-1")
            .resource_type("n1-standard-2")
            .env_team("prod", "infra"),
    ]
}

/// Multi-currency + allocation dataset (12 rows) used by integration_allocation.
///
/// AWS in USD (5 rows, no allocation) + Alibaba Cloud in CNY (7 rows, with allocation).
pub fn multicurrency_allocation_data() -> Vec<CostLineRecord> {
    let aws = |cost: &str| {
        september_usage("AWS", "aws-prod", cost)
            .account_name("AWS Production")
            .pricing_currency("USD")
    };
    let alibaba = |cost: &str| {
        september_usage("Alibaba", "ali-prod", cost)
            .account_name("Alibaba Cloud Production")
            .currency("CNY")
            .pricing_currency("CNY")
    };
    vec![
        // AWS rows (USD, no allocation)
        aws("500.00")
            .categorized_service("Amazon EC2", "Compute")
            .named_region("us-east-1", "US East (N. Virginia)")
            .resource_id("i-001")
            .resource_name("ec2-prod-web")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .env_team("prod", "platform"),
        aws("300.00")
            .categorized_service("Amazon EC2", "Compute")
            .named_region("eu-west-1", "EU (Ireland)")
            .resource_id("i-002")
            .resource_name("ec2-prod-api")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .env_team("prod", "backend"),
        aws("200.00")
            .categorized_service("Amazon RDS", "Database")
            .named_region("us-east-1", "US East (N. Virginia)")
            .resource_id("db-001")
            .resource_name("rds-prod-main")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .env_team("prod", "platform"),
        aws("80.00")
            .categorized_service("Amazon S3", "Storage")
            .named_region("us-west-2", "US West (Oregon)")
            .resource_id("s3-001")
            .resource_name("s3-data-lake")
            .pricing_quantity("1000")
            .pricing_unit("GB")
            .env_team("staging", "data"),
        aws("40.00")
            .categorized_service("AWS Lambda", "Compute")
            .named_region("us-east-1", "US East (N. Virginia)")
            .resource_id("fn-001")
            .resource_name("lambda-etl")
            .pricing_quantity("1000000")
            .pricing_unit("Invocations")
            .tag("env", "prod"),
        // Alibaba Cloud rows (CNY, with allocation)
        alibaba("2000.00")
            .categorized_service("ECS", "Compute")
            .named_region("cn-beijing", "China North 2 (Beijing)")
            .resource_id("ecs-web-01")
            .resource_name("ecs-web-server")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .allocated_resource_id("ecs-web-01")
            .allocated_resource_name("Web Server")
            .allocated_method("proportional")
            .env_team("prod", "platform"),
        alibaba("1500.00")
            .categorized_service("ECS", "Compute")
            .named_region("cn-shanghai", "China East 2 (Shanghai)")
            .resource_id("ecs-api-01")
            .resource_name("ecs-api-server")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .allocated_resource_id("ecs-api-01")
            .allocated_resource_name("API Server")
            .allocated_method("proportional")
            .env_team("prod", "backend"),
        alibaba("800.00")
            .categorized_service("RDS", "Database")
            .named_region("cn-beijing", "China North 2 (Beijing)")
            .resource_id("rds-main")
            .resource_name("rds-production")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .allocated_resource_id("rds-main")
            .allocated_resource_name("Production DB")
            .allocated_method("proportional")
            .env_team("prod", "platform"),
        alibaba("300.00")
            .categorized_service("OSS", "Storage")
            .named_region("cn-hangzhou", "China East 1 (Hangzhou)")
            .resource_id("oss-001")
            .resource_name("oss-data-bucket")
            .pricing_quantity("1000")
            .pricing_unit("GB")
            .env_team("staging", "data"),
        alibaba("1800.00")
            .categorized_service("ACK", "Compute")
            .named_region("cn-shanghai", "China East 2 (Shanghai)")
            .resource_id("ack-prod")
            .resource_name("ack-cluster")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .allocated_resource_id("ack-prod")
            .allocated_resource_name("Kubernetes Cluster")
            .allocated_method("even")
            .tag("env", "prod"),
        alibaba("600.00")
            .categorized_service("ECS", "Compute")
            .named_region("cn-beijing", "China North 2 (Beijing)")
            .resource_id("ecs-shared")
            .resource_name("ecs-shared-infra")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .allocated_resource_id("ecs-shared")
            .allocated_resource_name("Shared Infrastructure")
            .allocated_method("even")
            .env_team("prod", "infra"),
        alibaba("400.00")
            .categorized_service("SLB", "Compute")
            .named_region("cn-shanghai", "China East 2 (Shanghai)")
            .resource_id("slb-prod")
            .resource_name("slb-load-balancer")
            .pricing_quantity("730")
            .pricing_unit("Hours")
            .allocated_resource_id("slb-prod")
            .allocated_resource_name("Load Balancer")
            .allocated_method("even")
            .env_team("prod", "backend"),
    ]
}

// ═══════════════════════════════════════════════════════════════════════
// Internal helpers
// ═══════════════════════════════════════════════════════════════════════

fn timestamp<S: Serializer>(dt: &chrono::DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&dt.format("%Y-%m-%d %H:%M:%S"))
}

fn optional_timestamp<S: Serializer>(
    dt: &Option<chrono::DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match dt {
        Some(dt) => timestamp(dt, serializer),
        None => serializer.serialize_none(),
    }
}

fn parse_dt(s: &str) -> chrono::DateTime<Utc> {
    // Try parsing common formats
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return dt.with_timezone(&Utc);
    }
    // Try "YYYY-MM-DD HH:MM:SS"
    let s = s.trim();
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Utc.from_utc_datetime(&dt);
    }
    // Try "YYYY-MM-DD"
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return d
            .and_hms_opt(0, 0, 0)
            .map(|dt| Utc.from_utc_datetime(&dt))
            .expect("valid date");
    }
    panic!("Cannot parse datetime: {s}");
}

#[test]
fn fixture_tags_have_stable_key_order() {
    let record = CostLineRecord::new()
        .tag("team", "analytics")
        .tag("env", "dev")
        .tag("env", "prod");
    assert_eq!(
        record.tags.as_deref(),
        Some(r#"{"env":"prod","team":"analytics"}"#)
    );
}

#[test]
fn empty_fixture_exports_keep_their_headers() {
    assert_eq!(
        records_to_csv(&[]),
        concat!(
            "ProviderName,BillingAccountId,BillingAccountName,BillingCurrency,BillingPeriodStart,",
            "BillingPeriodEnd,ChargePeriodStart,ChargePeriodEnd,ChargeCategory,ChargeClass,",
            "ChargeFrequency,EffectiveCost,BilledCost,EffectiveUnitPrice,PricingCategory,",
            "PricingCurrency,PricingCurrencyEffectiveCost,PricingQuantity,PricingUnit,",
            "ServiceName,ServiceCategory,RegionId,RegionName,ResourceId,ResourceName,",
            "ResourceType,CommitmentDiscountId,CommitmentDiscountName,CommitmentDiscountType,",
            "CommitmentDiscountCategory,CommitmentDiscountStatus,CommitmentDiscountQuantity,",
            "CommitmentDiscountUnit,CapacityReservationId,CapacityReservationName,",
            "CapacityReservationStatus,CommitmentProgramEligibilityDetails,InvoiceDetailId,",
            "AllocatedResourceId,AllocatedResourceName,AllocatedMethodId,HostProviderName,",
            "SubAccountId,SubAccountName,SubAccountType,SkuPriceDetails,Tags\n"
        )
    );
    assert_eq!(
        billing_periods_to_csv(&[]),
        concat!(
            "BillingPeriodStart,BillingPeriodEnd,BillingPeriodStatus,BillingPeriodCreated,",
            "BillingPeriodLastUpdated,InvoiceIssuerName\n"
        )
    );
    assert_eq!(
        invoice_details_to_csv(&[]),
        concat!(
            "InvoiceDetailId,InvoiceId,InvoiceIssuerName,BillingAccountId,BillingCurrency,",
            "BilledCost,ChargeCategory,InvoiceDetailCreated,InvoiceDetailDescription,",
            "InvoiceDetailGrain,InvoiceDetailLastUpdated,InvoiceIssueDate,InvoiceIssueStatus,",
            "PaymentDueDate,PaymentTerms,ReferenceInvoiceId,BillingPeriodStart,BillingPeriodEnd,",
            "PaymentCurrency,PaymentCurrencyBilledCost,PaymentCurrencyInvoiceDetailId,",
            "PurchaseOrderNumber\n"
        )
    );
    assert_eq!(
        contract_commitments_to_csv(&[]),
        concat!(
            "ContractCommitmentId,BillingAccountId,BillingPeriodStart,BillingPeriodEnd,",
            "ChargeCategory,ChargeFrequency,CommitmentCost,CommitmentQuantity,CommitmentUnit,",
            "CommitmentCategory,CommitmentOrigin,BillingCurrency,ProviderName,ContractCommitmentLifecycleStatus,",
            "ContractCommitmentModel,ContractCommitmentPaymentModel,ContractCommitmentApplicability,",
            "ContractCommitmentBenefitCategory\n"
        )
    );
}

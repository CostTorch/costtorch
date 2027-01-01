//! Stateful, constrained synthetic data for the public B2C demo.
//!
//! The planner owns every billing-semantic field. Optional AI enrichment is
//! deliberately restricted to names and tags, then validated against the
//! catalog before a plan can be materialized as FOCUS CSV.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use bigdecimal::{BigDecimal, Zero};
use chrono::{DateTime, Datelike, Months, NaiveDate, TimeDelta, Timelike, Utc};
use serde::{Deserialize, Serialize};

use crate::catalog::products::{self, Product, product};

/// Current version of the built-in B2C story and deterministic identifiers.
///
/// Adding providers to the catalog is additive: stored plans keep their scope
/// and the new providers enter with the next planned month, so managed demo
/// deployments never collide with immutable deliveries of earlier months.
/// Bump this only when the deterministic content of *existing* scopes changes,
/// which requires a fresh demo database because delivered rows are immutable.
pub const DEFAULT_GENERATION_VERSION: &str = "b2c-v1";

const MONTHLY_ROWS: usize = 4_000;
const MAX_ENRICHED_WORKLOADS: usize = 48;
const ALLOWED_TAG_KEYS: &[&str] = &[
    "Campaign",
    "Initiative",
    "Optimization",
    "Product",
    "TechStack",
];

/// Exact demo budget in (0, one trillion], with scale -12..=12 and at most
/// 128 coefficient bits.
///
/// Preserve the input scale: stored plans are also hashed for daily replay.
#[derive(Debug, Clone)]
pub struct PlanningAmount(BigDecimal);

/// Why a decimal cannot be used as a demo budget.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum PlanningAmountError {
    /// Scale outside -12..=12 or a coefficient wider than 128 bits.
    #[error("A planning decimal exceeds the supported exact decimal bounds")]
    Precision,
    /// Budget is not in (0, one trillion].
    #[error("A planning decimal must be positive and at most one trillion")]
    Range,
}

impl TryFrom<BigDecimal> for PlanningAmount {
    type Error = PlanningAmountError;

    fn try_from(value: BigDecimal) -> Result<Self, Self::Error> {
        check_planning_precision(&value)?;
        if value <= 0 || value > 1_000_000_000_000_i64 {
            return Err(PlanningAmountError::Range);
        }
        Ok(Self(value))
    }
}

impl From<PlanningAmount> for BigDecimal {
    fn from(amount: PlanningAmount) -> Self {
        amount.0
    }
}

fn check_planning_precision(value: &BigDecimal) -> Result<(), PlanningAmountError> {
    // Even comparing a one-digit coefficient can rescale an extreme exponent.
    let (coefficient, scale) = value.as_bigint_and_scale();
    if !(-12..=12).contains(&scale) || coefficient.bits() > 128 {
        return Err(PlanningAmountError::Precision);
    }
    Ok(())
}

fn deserialize_budget<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BigDecimal, D::Error> {
    use serde::de::Error;
    // Saved budgets use JSON decimal spelling even when serialized as strings.
    let number = match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Number(n) => n,
        serde_json::Value::String(s) if s.len() <= 128 => s
            .parse::<serde_json::Number>()
            .map_err(|_| D::Error::custom("Invalid planning decimal"))?,
        _ => return Err(D::Error::custom("Invalid planning decimal")),
    };
    let value = number
        .as_str()
        .parse::<BigDecimal>()
        .map_err(D::Error::custom)?;
    PlanningAmount::try_from(value)
        .map(Into::into)
        .map_err(D::Error::custom)
}

/// Configuration shared by planning and FOCUS materialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoConfig {
    pub months: usize,
    #[serde(deserialize_with = "deserialize_budget")]
    pub annual_run_rate: BigDecimal,
    pub as_of: DateTime<Utc>,
    pub seed: u64,
    pub generation_version: String,
}

/// A validated month of provider budgets and resource identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthPlan {
    pub billing_period_start: NaiveDate,
    pub providers: Vec<ProviderMonthPlan>,
    pub enrichment: EnrichmentPlan,
    pub narrative_event: Option<String>,
    pub tag_coverage_bps: u32,
    pub allocation_coverage_bps: u32,
}

/// Provider-level constraints for one month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderMonthPlan {
    pub provider_id: String,
    #[serde(deserialize_with = "deserialize_budget")]
    pub target_cost: BigDecimal,
    pub rows: usize,
    pub unit_discount_bps: u32,
    pub commitment_coverage_bps: u32,
}

/// Historical provider totals used to continue the story into a new month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoricalMonth {
    pub billing_period_start: NaiveDate,
    pub provider_costs: BTreeMap<String, BigDecimal>,
}

/// Database-derived history, oldest to newest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySnapshot {
    pub months: Vec<HistoricalMonth>,
}

/// The four FOCUS 1.4 CSV datasets produced from a shared world plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoDatasets {
    pub cost_and_usage: String,
    pub billing_periods: String,
    pub invoice_details: String,
    pub contract_commitments: String,
}

/// AI enrichment mode exposed by the database-aware CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum AiEnrichmentMode {
    Auto,
    Off,
    Required,
}

/// Model-produced values that are safe to apply after validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrichmentPlan {
    pub workloads: Vec<WorkloadEnrichment>,
    pub event_label: Option<String>,
}

#[derive(Clone, Copy)]
struct Team {
    name: &'static str,
    owner_alias: &'static str,
    environment: &'static str,
}

impl Team {
    const fn production(name: &'static str, owner_alias: &'static str) -> Self {
        Self {
            name,
            owner_alias,
            environment: "production",
        }
    }
}

struct WorkloadNames {
    id: &'static str,
    project: &'static str,
    resource_prefix: &'static str,
}

const fn workload(
    id: &'static str,
    project: &'static str,
    resource_prefix: &'static str,
) -> WorkloadNames {
    WorkloadNames {
        id,
        project,
        resource_prefix,
    }
}

impl WorkloadNames {
    fn on(self, service_catalog_id: &str, team: Team, cost_center: &str) -> WorkloadEnrichment {
        WorkloadEnrichment {
            workload_id: self.id.to_string(),
            project_name: self.project.to_string(),
            resource_prefix: self.resource_prefix.to_string(),
            team: team.name.to_string(),
            owner_alias: team.owner_alias.to_string(),
            environment: team.environment.to_string(),
            cost_center: cost_center.to_string(),
            service_catalog_id: service_catalog_id.to_string(),
            tags: BTreeMap::new(),
        }
    }
}

impl EnrichmentPlan {
    /// Fully deterministic catalog used when enrichment is disabled or invalid.
    pub fn fallback() -> Self {
        const WEB_PLATFORM: Team = Team::production("web-platform", "web-oncall");
        const IDENTITY: Team = Team::production("identity", "identity-oncall");
        const MEDIA: Team = Team::production("media", "media-oncall");
        const PAYMENTS: Team = Team::production("payments", "payments-oncall");
        const SRE: Team = Team::production("sre", "sre-oncall");
        const DATA: Team = Team::production("data", "data-oncall");
        const ML: Team = Team::production("ml", "ml-oncall");
        const ANALYTICS: Team = Team::production("analytics", "analytics-oncall");
        const DATA_PLATFORM: Team = Team::production("data-platform", "data-platform-oncall");
        const DEVELOPER_EXPERIENCE: Team = Team {
            name: "developer-experience",
            owner_alias: "devex-oncall",
            environment: "development",
        };
        const SECURITY: Team = Team::production("security", "security-oncall");
        const PLATFORM: Team = Team::production("platform", "platform-oncall");

        let workloads = vec![
            workload("storefront", "aurora-storefront", "storefront-edge").on(
                "aws-ec2",
                WEB_PLATFORM,
                "CC-101",
            ),
            workload("identity", "northstar-identity", "identity-api")
                .on("aws-rds", IDENTITY, "CC-102"),
            workload("media", "prism-media", "media-origin").on("aws-s3", MEDIA, "CC-103"),
            workload("checkout", "atlas-checkout", "checkout-worker").on(
                "aws-lambda",
                PAYMENTS,
                "CC-104",
            ),
            workload("dr", "harbor-dr", "regional-failover").on("azure-vm", SRE, "CC-201"),
            workload("customer-data", "mosaic-customer-data", "customer-sql").on(
                "azure-sql",
                DATA,
                "CC-202",
            ),
            workload("recommendations", "pulse-recommendations", "reco-serving").on(
                "gcp-cloud-run",
                ML,
                "CC-301",
            ),
            workload("analytics", "signal-analytics", "event-warehouse").on(
                "gcp-bigquery",
                ANALYTICS,
                "CC-302",
            ),
            workload("lakehouse", "meridian-lakehouse", "etl-jobs").on(
                "databricks-jobs",
                DATA_PLATFORM,
                "CC-401",
            ),
            workload("bi", "compass-bi", "sql-warehouse").on("databricks-sql", ANALYTICS, "CC-402"),
            workload("web-edge", "horizon-web", "edge-runtime").on(
                "vercel-functions",
                WEB_PLATFORM,
                "CC-501",
            ),
            workload("preview", "horizon-preview", "preview-builds").on(
                "vercel-build",
                DEVELOPER_EXPERIENCE,
                "CC-502",
            ),
            workload("warehouse", "snowflake-warehouse", "warehouse-compute").on(
                "snowflake-warehouses",
                ANALYTICS,
                "CC-403",
            ),
            workload("data-sharing", "snowflake-sharing", "shared-datasets").on(
                "snowflake-storage",
                DATA_PLATFORM,
                "CC-404",
            ),
            workload("profile-store", "atlas-profile-store", "profile-cluster").on(
                "mongodb-atlas",
                IDENTITY,
                "CC-601",
            ),
            workload("profile-search", "atlas-profile-search", "profile-index").on(
                "mongodb-atlas-search",
                IDENTITY,
                "CC-602",
            ),
            workload("session-cache", "redis-sessions", "session-cache").on(
                "redis-pro",
                WEB_PLATFORM,
                "CC-131",
            ),
            workload("edge-delivery", "cloudflare-edge", "edge-delivery-zones").on(
                "cloudflare-cdn",
                WEB_PLATFORM,
                "CC-181",
            ),
            workload("edge-functions", "cloudflare-workers", "edge-functions").on(
                "cloudflare-workers",
                WEB_PLATFORM,
                "CC-182",
            ),
            workload(
                "edge-protection",
                "cloudflare-shield",
                "edge-protection-zones",
            )
            .on("cloudflare-ddos", SECURITY, "CC-183"),
            workload(
                "observability",
                "grafana-observability",
                "observability-stack",
            )
            .on("grafana-metrics", SRE, "CC-111"),
            workload("log-retention", "grafana-logs", "log-retention-stack").on(
                "grafana-loki",
                SRE,
                "CC-112",
            ),
            workload("erp", "oci-erp", "erp-nodes").on("oracle-compute", PLATFORM, "CC-901"),
            workload("erp-database", "oci-erp-db", "erp-database").on(
                "oracle-autonomous",
                PLATFORM,
                "CC-902",
            ),
            workload(
                "legacy-billing",
                "ibm-legacy-billing",
                "legacy-billing-servers",
            )
            .on("ibm-vsi", PAYMENTS, "CC-121"),
            workload("archive", "ibm-archive", "billing-archive").on(
                "ibm-cos",
                DATA_PLATFORM,
                "CC-122",
            ),
            workload(
                "cn-storefront",
                "alibaba-cn-storefront",
                "cn-storefront-nodes",
            )
            .on("alibaba-ecs", WEB_PLATFORM, "CC-151"),
            workload("cn-orders", "alibaba-cn-orders", "cn-orders-db").on(
                "alibaba-rds",
                PAYMENTS,
                "CC-152",
            ),
            workload("cn-media", "alibaba-cn-media", "cn-media-origin").on(
                "alibaba-oss",
                MEDIA,
                "CC-153",
            ),
            workload(
                "apac-storefront",
                "tencent-apac-storefront",
                "apac-storefront-nodes",
            )
            .on("tencent-cvm", WEB_PLATFORM, "CC-161"),
            workload("apac-media", "tencent-apac-media", "apac-media-origin").on(
                "tencent-cos",
                MEDIA,
                "CC-162",
            ),
            workload(
                "apac-transcoding",
                "huawei-apac-transcoding",
                "apac-transcoding-nodes",
            )
            .on("huawei-ecs", MEDIA, "CC-171"),
            workload("apac-media-cache", "huawei-apac-cache", "apac-media-cache").on(
                "huawei-obs",
                MEDIA,
                "CC-172",
            ),
            workload("eu-edge", "ovh-eu-edge", "eu-edge-nodes").on("ovh-instance", SRE, "CC-801"),
            workload("eu-backup", "ovh-eu-backup", "eu-backup-buckets").on(
                "ovh-object-storage",
                SRE,
                "CC-802",
            ),
            workload("de-commerce", "stackit-commerce", "de-commerce-nodes").on(
                "stackit-compute",
                PAYMENTS,
                "CC-141",
            ),
            workload(
                "de-kubernetes",
                "stackit-kubernetes",
                "de-commerce-clusters",
            )
            .on("stackit-ske", PAYMENTS, "CC-142"),
            workload("gpu-inference", "nebius-inference", "inference-nodes").on(
                "nebius-gpu",
                ML,
                "CC-101",
            ),
            workload(
                "inference-datasets",
                "nebius-datasets",
                "inference-datasets",
            )
            .on("nebius-storage", ML, "CC-102"),
            workload("gpu-training", "coreweave-training", "training-nodes").on(
                "coreweave-cks",
                ML,
                "CC-191",
            ),
            workload(
                "training-checkpoints",
                "coreweave-checkpoints",
                "training-checkpoints",
            )
            .on("coreweave-storage", ML, "CC-192"),
        ];
        Self {
            workloads,
            event_label: None,
        }
    }
}

/// One model-enriched workload. Billing semantics are intentionally absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkloadEnrichment {
    pub workload_id: String,
    pub project_name: String,
    pub resource_prefix: String,
    pub team: String,
    pub owner_alias: String,
    pub environment: String,
    pub cost_center: String,
    pub service_catalog_id: String,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
}

/// Validation or generation failure at the external-input boundary.
#[derive(Debug, thiserror::Error)]
pub enum DemoError {
    #[error("invalid demo configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid enrichment: {0}")]
    InvalidEnrichment(String),
    #[error("failed to serialize generated CSV: {0}")]
    Csv(#[from] csv::Error),
    #[error("failed to write generated CSV: {0}")]
    Io(#[from] std::io::Error),
    #[error("generated CSV was not UTF-8: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),
}

impl From<PlanningAmountError> for DemoError {
    fn from(error: PlanningAmountError) -> Self {
        Self::InvalidConfig(error.to_string())
    }
}

#[derive(Debug, Clone, Copy)]
struct ProviderSpec {
    id: &'static str,
    service_provider_name: &'static str,
    legacy_provider_name: &'static str,
    account_id: &'static str,
    account_name: &'static str,
    invoice_issuer: &'static str,
    publisher: &'static str,
    host_provider: &'static str,
    region_id: &'static str,
    region_name: &'static str,
    start_share_bps: i64,
    end_share_bps: i64,
    delivery_lag_hours: i64,
    /// Whether infrastructure commitment discounts apply to compute usage.
    commitments: bool,
    services: &'static [ServiceSpec],
}

#[derive(Debug, Clone, Copy)]
struct ServiceSpec {
    id: &'static str,
    product: Product,
    sku: &'static str,
    list_unit_price: &'static str,
}

impl Product {
    const fn demo(
        self,
        id: &'static str,
        sku: &'static str,
        list_unit_price: &'static str,
    ) -> ServiceSpec {
        ServiceSpec {
            id,
            product: self,
            sku,
            list_unit_price,
        }
    }
}

const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        id: "aws",
        service_provider_name: "Amazon Web Services",
        legacy_provider_name: "AWS",
        account_id: "AWS-ACCT-1000",
        account_name: "B2C Production",
        invoice_issuer: "Amazon Web Services, Inc.",
        publisher: "Amazon Web Services, Inc.",
        host_provider: "Amazon Web Services",
        region_id: "us-east-1",
        region_name: "US East (N. Virginia)",
        start_share_bps: 3_950,
        end_share_bps: 2_300,
        delivery_lag_hours: 8,
        commitments: true,
        services: &[
            products::AWS_EC2.demo("aws-ec2", "EC2-GENERAL", "0.096"),
            products::AWS_RDS.demo("aws-rds", "RDS-POSTGRES", "0.195"),
            products::AWS_S3.demo("aws-s3", "S3-STANDARD", "0.023"),
            products::AWS_LAMBDA.demo("aws-lambda", "LAMBDA-GBS", "0.00001667"),
            product("Amazon CloudFront", "Networking", "Distribution", "GB").demo(
                "aws-cloudfront",
                "CF-DATA",
                "0.085",
            ),
        ],
    },
    ProviderSpec {
        id: "azure",
        service_provider_name: "Microsoft",
        legacy_provider_name: "Microsoft",
        account_id: "AZ-ACCT-1000",
        account_name: "Regional and DR",
        invoice_issuer: "Microsoft Corporation",
        publisher: "Microsoft",
        host_provider: "Microsoft Azure",
        region_id: "westeurope",
        region_name: "West Europe",
        start_share_bps: 1_100,
        end_share_bps: 1_200,
        delivery_lag_hours: 12,
        commitments: true,
        services: &[
            products::AZURE_VM.demo("azure-vm", "AZ-VM-D4", "0.192"),
            product(
                "Azure SQL Database",
                "Database",
                "Microsoft.Sql/servers/databases",
                "vCore-Hours",
            )
            .demo("azure-sql", "AZ-SQL-GP", "0.504"),
            products::AZURE_BLOB.demo("azure-blob", "AZ-BLOB-HOT", "0.018"),
            products::AZURE_FUNCTIONS.demo("azure-functions", "AZ-FN-GBS", "0.000016"),
            product(
                "Azure Front Door",
                "Networking",
                "Microsoft.Cdn/profiles",
                "GB",
            )
            .demo("azure-front-door", "AZ-FD-DATA", "0.083"),
        ],
    },
    ProviderSpec {
        id: "gcp",
        service_provider_name: "Google Cloud",
        legacy_provider_name: "Google Cloud",
        account_id: "GCP-ACCT-1000",
        account_name: "Mobile and ML",
        invoice_issuer: "Google Cloud EMEA Limited",
        publisher: "Google Cloud",
        host_provider: "Google Cloud Platform",
        region_id: "europe-west1",
        region_name: "Belgium",
        start_share_bps: 900,
        end_share_bps: 1_000,
        delivery_lag_hours: 6,
        commitments: true,
        services: &[
            product("Compute Engine", "Compute", "Instance", "Hours").demo(
                "gcp-compute",
                "GCE-N2",
                "0.0971",
            ),
            product("Cloud Run", "Compute", "Service", "vCPU-Seconds").demo(
                "gcp-cloud-run",
                "RUN-VCPU",
                "0.000024",
            ),
            product("BigQuery", "Analytics", "Dataset", "TiB").demo(
                "gcp-bigquery",
                "BQ-ANALYSIS",
                "6.25",
            ),
            product("Cloud Storage", "Storage", "Bucket", "GiB-Month")
                .consumed_as("GiB")
                .demo("gcp-storage", "GCS-STANDARD", "0.020"),
            product("Cloud CDN", "Networking", "Backend Service", "GiB").demo(
                "gcp-cdn",
                "GCP-CDN-DATA",
                "0.08",
            ),
        ],
    },
    ProviderSpec {
        id: "databricks",
        service_provider_name: "Databricks",
        legacy_provider_name: "Databricks",
        account_id: "DBX-ACCT-1000",
        account_name: "Data Platform",
        invoice_issuer: "Databricks",
        publisher: "Databricks",
        host_provider: "Amazon Web Services",
        region_id: "eu-west-1",
        region_name: "EU (Ireland)",
        start_share_bps: 600,
        end_share_bps: 800,
        delivery_lag_hours: 4,
        commitments: false,
        services: &[
            product("JOBS", "Analytics", "Pipeline", "DBU").demo(
                "databricks-jobs",
                "DBX-JOBS",
                "0.15",
            ),
            products::DATABRICKS_SQL.demo("databricks-sql", "DBX-SQL", "0.22"),
            product(
                "MODEL_SERVING",
                "AI and Machine Learning",
                "Model Endpoint",
                "DBU",
            )
            .demo("databricks-model-serving", "DBX-MODEL", "0.30"),
            product("SHARED_SERVERLESS_COMPUTE", "Compute", "Compute", "DBU").demo(
                "databricks-serverless",
                "DBX-SERVERLESS",
                "0.18",
            ),
        ],
    },
    ProviderSpec {
        id: "vercel",
        service_provider_name: "Vercel",
        legacy_provider_name: "Vercel",
        account_id: "VERCEL-ACCT-1000",
        account_name: "Consumer Web",
        invoice_issuer: "Vercel Inc.",
        publisher: "Vercel",
        host_provider: "Vercel",
        region_id: "fra1",
        region_name: "Europe (Frankfurt)",
        start_share_bps: 300,
        end_share_bps: 350,
        delivery_lag_hours: 2,
        commitments: false,
        services: &[
            product("Vercel Functions", "Compute", "Function", "GB-Hours").demo(
                "vercel-functions",
                "VERCEL-FUNCTIONS",
                "0.18",
            ),
            products::VERCEL_EDGE.demo("vercel-edge", "VERCEL-EDGE", "0.15"),
            products::VERCEL_BLOB.demo("vercel-blob", "VERCEL-BLOB", "0.023"),
            products::VERCEL_BUILD.demo("vercel-build", "VERCEL-BUILD", "0.014"),
            products::VERCEL_AI_GATEWAY.demo("vercel-ai-gateway", "VERCEL-AI", "0.00003"),
        ],
    },
    ProviderSpec {
        id: "snowflake",
        service_provider_name: "Snowflake",
        legacy_provider_name: "Snowflake",
        account_id: "SNW-ACCT-1000",
        account_name: "Enterprise Data Warehouse",
        invoice_issuer: "Snowflake Inc.",
        publisher: "Snowflake",
        host_provider: "Amazon Web Services",
        region_id: "AWS_US_WEST_2",
        region_name: "AWS US West (Oregon)",
        start_share_bps: 500,
        end_share_bps: 700,
        delivery_lag_hours: 5,
        commitments: false,
        services: &[
            product("WAREHOUSE_METERING", "Analytics", "Warehouse", "Credits").demo(
                "snowflake-warehouses",
                "SNW-WAREHOUSE-XS",
                "3.00",
            ),
            products::SNOWFLAKE_STORAGE.demo("snowflake-storage", "SNW-STORAGE", "40.00"),
        ],
    },
    ProviderSpec {
        id: "mongodb",
        service_provider_name: "MongoDB Atlas",
        legacy_provider_name: "MongoDB",
        account_id: "MDB-ACCT-1000",
        account_name: "Customer Profile Store",
        invoice_issuer: "MongoDB, Inc.",
        publisher: "MongoDB",
        host_provider: "Amazon Web Services",
        region_id: "us-east-1",
        region_name: "N. Virginia",
        start_share_bps: 300,
        end_share_bps: 400,
        delivery_lag_hours: 6,
        commitments: false,
        services: &[
            products::MONGODB_ATLAS.demo("mongodb-atlas", "ATLAS-M30", "0.36"),
            products::MONGODB_ATLAS_SEARCH.demo("mongodb-atlas-search", "ATLAS-SEARCH", "0.10"),
        ],
    },
    ProviderSpec {
        id: "redis",
        service_provider_name: "Redis",
        legacy_provider_name: "Redis",
        account_id: "RED-ACCT-1000",
        account_name: "Session Caching",
        invoice_issuer: "Redis Ltd.",
        publisher: "Redis",
        host_provider: "Redis",
        region_id: "us-east-1-1",
        region_name: "US East (Virginia)",
        start_share_bps: 200,
        end_share_bps: 300,
        delivery_lag_hours: 4,
        commitments: false,
        services: &[products::REDIS_PRO.demo("redis-pro", "REDIS-PRO", "0.36")],
    },
    ProviderSpec {
        id: "cloudflare",
        service_provider_name: "Cloudflare",
        legacy_provider_name: "Cloudflare",
        account_id: "CF-ACCT-1000",
        account_name: "Edge Security",
        invoice_issuer: "Cloudflare, Inc.",
        publisher: "Cloudflare",
        host_provider: "Cloudflare",
        region_id: "GLOBAL",
        region_name: "Global (Anycast)",
        start_share_bps: 300,
        end_share_bps: 350,
        delivery_lag_hours: 2,
        commitments: false,
        services: &[
            products::CLOUDFLARE_CDN.demo("cloudflare-cdn", "CF-CDN", "0.045"),
            products::CLOUDFLARE_WORKERS.demo("cloudflare-workers", "CF-WORKERS", "0.00003"),
            products::CLOUDFLARE_DDOS.demo("cloudflare-ddos", "CF-DDOS", "0.09"),
        ],
    },
    ProviderSpec {
        id: "grafana",
        service_provider_name: "Grafana Cloud",
        legacy_provider_name: "Grafana Cloud",
        account_id: "GRAF-ACCT-1000",
        account_name: "Observability",
        invoice_issuer: "Grafana Labs, Inc.",
        publisher: "Grafana Labs",
        host_provider: "Grafana Cloud",
        region_id: "eu-west-1",
        region_name: "EU (Ireland)",
        start_share_bps: 150,
        end_share_bps: 200,
        delivery_lag_hours: 3,
        commitments: false,
        services: &[
            products::GRAFANA_METRICS.demo("grafana-metrics", "GRAF-METRICS", "0.000006"),
            products::GRAFANA_LOKI.demo("grafana-loki", "GRAF-LOKI", "0.45"),
        ],
    },
    ProviderSpec {
        id: "oracle",
        service_provider_name: "Oracle Cloud",
        legacy_provider_name: "Oracle",
        account_id: "OCI-ACCT-1000",
        account_name: "Enterprise Resource Planning",
        invoice_issuer: "Oracle America, Inc.",
        publisher: "Oracle",
        host_provider: "Oracle Cloud",
        region_id: "us-ashburn-1",
        region_name: "Ashburn",
        start_share_bps: 200,
        end_share_bps: 250,
        delivery_lag_hours: 9,
        commitments: true,
        services: &[
            products::ORACLE_COMPUTE.demo("oracle-compute", "OCI-VM-STANDARD", "0.085"),
            products::ORACLE_AUTONOMOUS.demo("oracle-autonomous", "OCI-ADB", "0.33"),
        ],
    },
    ProviderSpec {
        id: "ibm",
        service_provider_name: "IBM Cloud",
        legacy_provider_name: "IBM Cloud",
        account_id: "IBM-ACCT-1000",
        account_name: "Legacy Enterprise Billing",
        invoice_issuer: "IBM Corporation",
        publisher: "IBM",
        host_provider: "IBM Cloud",
        region_id: "us-south",
        region_name: "Dallas",
        start_share_bps: 200,
        end_share_bps: 200,
        delivery_lag_hours: 11,
        commitments: true,
        services: &[
            products::IBM_VSI.demo("ibm-vsi", "IBM-VSI-2X4", "0.13"),
            products::IBM_COS.demo("ibm-cos", "IBM-COS-STANDARD", "0.021"),
        ],
    },
    ProviderSpec {
        id: "alibaba",
        service_provider_name: "Alibaba Cloud",
        legacy_provider_name: "Alibaba Cloud",
        account_id: "ALI-ACCT-1000",
        account_name: "China Marketplace",
        invoice_issuer: "Alibaba Cloud (Singapore) Private Limited",
        publisher: "Alibaba Cloud",
        host_provider: "Alibaba Cloud",
        region_id: "cn-hangzhou",
        region_name: "China (Hangzhou)",
        start_share_bps: 300,
        end_share_bps: 400,
        delivery_lag_hours: 12,
        commitments: true,
        services: &[
            products::ALIBABA_ECS.demo("alibaba-ecs", "ALI-ECS-GENERAL", "0.072"),
            products::ALIBABA_OSS.demo("alibaba-oss", "ALI-OSS-STANDARD", "0.018"),
            products::ALIBABA_RDS.demo("alibaba-rds", "ALI-RDS-MYSQL", "0.22"),
        ],
    },
    ProviderSpec {
        id: "tencent",
        service_provider_name: "Tencent Cloud",
        legacy_provider_name: "Tencent Cloud",
        account_id: "TEN-ACCT-1000",
        account_name: "APAC Marketplace",
        invoice_issuer: "Tencent Cloud International Pte. Ltd.",
        publisher: "Tencent Cloud",
        host_provider: "Tencent Cloud",
        region_id: "ap-singapore",
        region_name: "Singapore",
        start_share_bps: 150,
        end_share_bps: 250,
        delivery_lag_hours: 12,
        commitments: true,
        services: &[
            products::TENCENT_CVM.demo("tencent-cvm", "TENCENT-CVM", "0.055"),
            products::TENCENT_COS.demo("tencent-cos", "TENCENT-COS", "0.015"),
        ],
    },
    ProviderSpec {
        id: "huawei",
        service_provider_name: "Huawei Cloud",
        legacy_provider_name: "Huawei Cloud",
        account_id: "HWC-ACCT-1000",
        account_name: "APAC Media Delivery",
        invoice_issuer: "Huawei Technologies Co., Ltd.",
        publisher: "Huawei Cloud",
        host_provider: "Huawei Cloud",
        region_id: "ap-southeast-1",
        region_name: "Singapore",
        start_share_bps: 100,
        end_share_bps: 200,
        delivery_lag_hours: 12,
        commitments: true,
        services: &[
            products::HUAWEI_ECS.demo("huawei-ecs", "HWC-ECS-GENERAL", "0.068"),
            products::HUAWEI_OBS.demo("huawei-obs", "HWC-OBS-STANDARD", "0.017"),
        ],
    },
    ProviderSpec {
        id: "ovhcloud",
        service_provider_name: "OVHcloud",
        legacy_provider_name: "OVHcloud",
        account_id: "OVH-ACCT-1000",
        account_name: "EU Sovereign Hosting",
        invoice_issuer: "OVHcloud SAS",
        publisher: "OVHcloud",
        host_provider: "OVHcloud",
        region_id: "GRA",
        region_name: "Gravelines",
        start_share_bps: 150,
        end_share_bps: 250,
        delivery_lag_hours: 10,
        commitments: true,
        services: &[
            products::OVH_INSTANCE.demo("ovh-instance", "OVH-INSTANCE-S", "0.08"),
            products::OVH_OBJECT_STORAGE.demo("ovh-object-storage", "OVH-S3-STANDARD", "0.012"),
        ],
    },
    ProviderSpec {
        id: "stackit",
        service_provider_name: "STACKIT",
        legacy_provider_name: "STACKIT",
        account_id: "STK-ACCT-1000",
        account_name: "German Data Residency",
        invoice_issuer: "STACKIT GmbH",
        publisher: "STACKIT",
        host_provider: "STACKIT",
        region_id: "eu01",
        region_name: "Germany",
        start_share_bps: 100,
        end_share_bps: 150,
        delivery_lag_hours: 10,
        commitments: true,
        services: &[
            products::STACKIT_COMPUTE.demo("stackit-compute", "STACKIT-COMPUTE-S", "0.062"),
            products::STACKIT_SKE.demo("stackit-ske", "STACKIT-SKE", "0.085"),
        ],
    },
    ProviderSpec {
        id: "nebius",
        service_provider_name: "Nebius",
        legacy_provider_name: "Nebius",
        account_id: "NEB-ACCT-1000",
        account_name: "EU GPU Inference",
        invoice_issuer: "Nebius B.V.",
        publisher: "Nebius",
        host_provider: "Nebius",
        region_id: "eu-north1",
        region_name: "Finland",
        start_share_bps: 200,
        end_share_bps: 300,
        delivery_lag_hours: 7,
        commitments: true,
        services: &[
            products::NEBIUS_GPU.demo("nebius-gpu", "NEB-GPU-H100", "2.45"),
            products::NEBIUS_STORAGE.demo("nebius-storage", "NEB-S3-STANDARD", "0.014"),
        ],
    },
    ProviderSpec {
        id: "coreweave",
        service_provider_name: "CoreWeave",
        legacy_provider_name: "CoreWeave",
        account_id: "CW-ACCT-1000",
        account_name: "GPU Model Training",
        invoice_issuer: "CoreWeave, Inc.",
        publisher: "CoreWeave",
        host_provider: "CoreWeave",
        region_id: "US-EAST-01",
        region_name: "US East 01",
        start_share_bps: 300,
        end_share_bps: 400,
        delivery_lag_hours: 8,
        commitments: true,
        services: &[
            products::COREWEAVE_CKS.demo("coreweave-cks", "CW-CKS-H100", "2.98"),
            products::COREWEAVE_STORAGE.demo("coreweave-storage", "CW-S3-STANDARD", "0.00006"),
        ],
    },
];

/// Number of providers in the B2C story.
pub const PROVIDER_COUNT: usize = PROVIDERS.len();

/// Billing account identifiers of every provider in the story.
///
/// These are the only monthly demo scopes; the separate daily-billed workload
/// uses prefixed copies that history queries must exclude.
#[must_use]
pub fn billing_account_ids() -> Vec<&'static str> {
    PROVIDERS
        .iter()
        .map(|provider| provider.account_id)
        .collect()
}

/// Map a stored `provider_name` back to its catalog slug.
///
/// Accepts every spelling the story has emitted across generation versions so
/// history snapshots remain usable after a rename.
#[must_use]
pub fn provider_id_for_name(provider_name: &str) -> Option<&'static str> {
    match provider_name {
        "Microsoft Azure" | "Azure" => Some("azure"),
        "Google Cloud Platform" | "GCP" => Some("gcp"),
        _ => PROVIDERS.iter().find_map(|provider| {
            (provider.service_provider_name == provider_name
                || provider.legacy_provider_name == provider_name)
                .then_some(provider.id)
        }),
    }
}

/// Parse and validate untrusted model output.
///
/// # Errors
///
/// Returns an error when the JSON shape or a value is outside the closed
/// enrichment contract.
pub fn validate_enrichment_json(input: &str) -> Result<EnrichmentPlan, DemoError> {
    let plan: EnrichmentPlan = serde_json::from_str(input)
        .map_err(|error| DemoError::InvalidEnrichment(error.to_string()))?;
    validate_enrichment(&plan)?;
    Ok(plan)
}

/// Validate a deserialized enrichment plan against the closed service catalog.
///
/// # Errors
///
/// Returns an error for unknown services, unsafe names, unsupported tags,
/// duplicate workloads, or invalid cardinality.
pub fn validate_enrichment(plan: &EnrichmentPlan) -> Result<(), DemoError> {
    if plan.workloads.is_empty() || plan.workloads.len() > MAX_ENRICHED_WORKLOADS {
        return Err(DemoError::InvalidEnrichment(format!(
            "workloads must contain 1..={MAX_ENRICHED_WORKLOADS} entries"
        )));
    }

    let service_ids: BTreeSet<&str> = PROVIDERS
        .iter()
        .flat_map(|provider| provider.services.iter().map(|service| service.id))
        .collect();
    let mut workload_ids = BTreeSet::new();

    for workload in &plan.workloads {
        if !workload_ids.insert(workload.workload_id.as_str()) {
            return Err(DemoError::InvalidEnrichment(format!(
                "duplicate workload_id '{}'",
                workload.workload_id
            )));
        }
        for (field, value) in [
            ("workload_id", workload.workload_id.as_str()),
            ("project_name", workload.project_name.as_str()),
            ("resource_prefix", workload.resource_prefix.as_str()),
            ("team", workload.team.as_str()),
            ("owner_alias", workload.owner_alias.as_str()),
        ] {
            if !is_slug(value, 64) {
                return Err(DemoError::InvalidEnrichment(format!(
                    "{field} must be a lowercase slug up to 64 characters"
                )));
            }
        }
        if !matches!(
            workload.environment.as_str(),
            "production" | "staging" | "development"
        ) {
            return Err(DemoError::InvalidEnrichment(format!(
                "invalid environment '{}'",
                workload.environment
            )));
        }
        if !valid_cost_center(&workload.cost_center) {
            return Err(DemoError::InvalidEnrichment(format!(
                "invalid cost center '{}'",
                workload.cost_center
            )));
        }
        if !service_ids.contains(workload.service_catalog_id.as_str()) {
            return Err(DemoError::InvalidEnrichment(format!(
                "unknown service_catalog_id '{}'",
                workload.service_catalog_id
            )));
        }
        for (key, value) in &workload.tags {
            if !ALLOWED_TAG_KEYS.contains(&key.as_str()) || value.is_empty() || value.len() > 80 {
                return Err(DemoError::InvalidEnrichment(format!(
                    "invalid enrichment tag '{key}'"
                )));
            }
        }
    }

    if let Some(label) = &plan.event_label
        && !is_slug(label, 80)
    {
        return Err(DemoError::InvalidEnrichment(
            "event_label must be a lowercase slug up to 80 characters".to_string(),
        ));
    }
    Ok(())
}

/// Closed catalog context safe to send to an enrichment model.
pub fn enrichment_catalog_context() -> serde_json::Value {
    serde_json::Value::Array(
        PROVIDERS
            .iter()
            .flat_map(|provider| {
                provider.services.iter().map(|service| {
                    serde_json::json!({
                        "service_catalog_id": service.id,
                        "provider": provider.service_provider_name,
                        "service_name": service.product.name,
                        "service_category": service.product.category,
                    })
                })
            })
            .collect(),
    )
}

/// Strict response schema documented in the model prompt and enforced by serde.
pub fn enrichment_json_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["workloads", "event_label"],
        "properties": {
            "workloads": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_ENRICHED_WORKLOADS,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": [
                        "workload_id", "project_name", "resource_prefix", "team",
                        "owner_alias", "environment", "cost_center",
                        "service_catalog_id", "tags"
                    ],
                    "properties": {
                        "workload_id": {"type": "string"},
                        "project_name": {"type": "string"},
                        "resource_prefix": {"type": "string"},
                        "team": {"type": "string"},
                        "owner_alias": {"type": "string"},
                        "environment": {"enum": ["production", "staging", "development"]},
                        "cost_center": {"type": "string", "pattern": "^CC-[0-9]{3}$"},
                        "service_catalog_id": {"type": "string"},
                        "tags": {
                            "type": "object",
                            "additionalProperties": {"type": "string"}
                        }
                    }
                }
            },
            "event_label": {"type": ["string", "null"]}
        }
    })
}

/// Produce the initial rolling story, ending at the month containing `as_of`.
///
/// # Errors
///
/// Returns an error when configuration, enrichment, or calendar bounds are
/// invalid.
pub fn build_initial_plans(
    config: &DemoConfig,
    enrichment: &EnrichmentPlan,
) -> Result<Vec<MonthPlan>, DemoError> {
    let annual_run_rate = validate_config(config)?;
    validate_enrichment(enrichment)?;

    let current = config
        .as_of
        .date_naive()
        .with_day(1)
        .ok_or_else(|| DemoError::InvalidConfig("invalid current month".to_string()))?;
    let months_back = u32::try_from(config.months - 1)
        .map_err(|_| DemoError::InvalidConfig("month count is too large".to_string()))?;
    let start = current
        .checked_sub_months(Months::new(months_back))
        .ok_or_else(|| DemoError::InvalidConfig("month range underflow".to_string()))?;
    let normalized_monthly = &annual_run_rate.0 / BigDecimal::from(12);
    let divisor = config.months.saturating_sub(1).max(1);

    (0..config.months)
        .map(|index| {
            let offset = u32::try_from(index)
                .map_err(|_| DemoError::InvalidConfig("month offset overflow".to_string()))?;
            let period = start
                .checked_add_months(Months::new(offset))
                .ok_or_else(|| DemoError::InvalidConfig("month range overflow".to_string()))?;
            let growth_bps = 6_200 + (3_800 * index / divisor);
            let seasonality_bps = if index == config.months - 1 {
                10_000
            } else {
                seasonal_bps(period.month())
            };
            let event_bps = story_event(index, config.months).map_or(10_000, |(_, bps)| bps);
            let month_total = (&normalized_monthly
                * BigDecimal::from(i64::try_from(growth_bps).unwrap_or(i64::MAX))
                * BigDecimal::from(i64::try_from(seasonality_bps).unwrap_or(i64::MAX))
                * BigDecimal::from(i64::try_from(event_bps).unwrap_or(i64::MAX))
                / BigDecimal::from(1_000_000_000_000_i64))
            .with_scale(6);
            let narrative_event = story_event(index, config.months)
                .map(|(label, _)| label.to_string())
                .or_else(|| {
                    if index == config.months - 1 {
                        enrichment.event_label.clone()
                    } else {
                        None
                    }
                });

            build_month_plan(
                period,
                &month_total,
                index,
                divisor,
                enrichment.clone(),
                narrative_event,
            )
        })
        .collect()
}

/// Continue from observed provider totals rather than re-rolling the company.
///
/// # Errors
///
/// Returns an error for invalid configuration, enrichment, or empty history.
pub fn build_next_plan(
    config: &DemoConfig,
    period: NaiveDate,
    history: &HistorySnapshot,
    enrichment: &EnrichmentPlan,
) -> Result<MonthPlan, DemoError> {
    let annual_run_rate = validate_config(config)?;
    validate_enrichment(enrichment)?;
    if history.months.is_empty() {
        return Err(DemoError::InvalidConfig(
            "history is required when continuing a demo".to_string(),
        ));
    }

    let recent: Vec<&HistoricalMonth> = history.months.iter().rev().take(3).collect();
    let weights = [6_000_i64, 2_500, 1_500];
    let latest = recent[0];
    let normalized_target = &annual_run_rate.0 / BigDecimal::from(12);
    let mut raw = Vec::with_capacity(PROVIDERS.len());

    for provider in PROVIDERS {
        let mut weighted = BigDecimal::zero();
        let mut applied_weight = 0_i64;
        for (month, weight) in recent.iter().zip(weights) {
            if let Some(cost) = month.provider_costs.get(provider.id) {
                // Observed net costs can include credits; they aren't positive budgets.
                check_planning_precision(cost)?;
                // A zero partial month or a net credit cannot anchor a
                // positive forecast. Use earlier charges or the configured share.
                if cost <= &BigDecimal::zero() {
                    continue;
                }
                weighted += cost * BigDecimal::from(weight);
                applied_weight += weight;
            }
        }
        let last = latest
            .provider_costs
            .get(provider.id)
            .filter(|cost| **cost > 0)
            .cloned()
            .unwrap_or_else(|| {
                &normalized_target * BigDecimal::from(provider.end_share_bps)
                    / BigDecimal::from(10_000)
            });
        let forecast = if applied_weight == 0 {
            last.clone()
        } else {
            weighted / BigDecimal::from(applied_weight)
        };
        let lower = &last * BigDecimal::from(8_800) / BigDecimal::from(10_000);
        let upper = &last * BigDecimal::from(11_200) / BigDecimal::from(10_000);
        raw.push(clamp_decimal(forecast, lower, upper));
    }

    let raw_total: BigDecimal = raw.iter().cloned().sum();
    let desired_total = (&raw_total * BigDecimal::from(8_500)
        + &normalized_target * BigDecimal::from(1_500))
        / BigDecimal::from(10_000);
    let scale = if raw_total.is_zero() {
        BigDecimal::from(1)
    } else {
        desired_total / raw_total
    };
    // A continued plan follows the mature end of the configured rolling story;
    // the history snapshot may intentionally contain only the recent forecast window.
    let maturity_index = config.months.saturating_sub(1);
    let mut provider_targets = Vec::with_capacity(PROVIDERS.len());
    for (provider, cost) in PROVIDERS.iter().zip(raw) {
        let last_cost = latest
            .provider_costs
            .get(provider.id)
            .filter(|cost| **cost > 0)
            .cloned()
            .unwrap_or_else(|| cost.clone());
        let lower = &last_cost * BigDecimal::from(8_800) / BigDecimal::from(10_000);
        let upper = &last_cost * BigDecimal::from(11_200) / BigDecimal::from(10_000);
        let target = clamp_decimal(cost * &scale, lower, upper).with_scale(6);
        provider_targets.push(provider_month_plan(
            provider,
            PlanningAmount::try_from(target)?,
            maturity_index,
            config.months.saturating_sub(1).max(1),
        ));
    }

    Ok(MonthPlan {
        billing_period_start: period,
        providers: provider_targets,
        enrichment: enrichment.clone(),
        narrative_event: enrichment.event_label.clone(),
        tag_coverage_bps: 9_800,
        allocation_coverage_bps: 8_500,
    })
}

fn build_month_plan(
    period: NaiveDate,
    month_total: &BigDecimal,
    index: usize,
    divisor: usize,
    enrichment: EnrichmentPlan,
    narrative_event: Option<String>,
) -> Result<MonthPlan, DemoError> {
    let mut providers = Vec::with_capacity(PROVIDERS.len());
    let mut assigned = BigDecimal::zero();
    for (provider_index, provider) in PROVIDERS.iter().enumerate() {
        let share_bps = provider.start_share_bps
            + (provider.end_share_bps - provider.start_share_bps)
                * i64::try_from(index).unwrap_or(i64::MAX)
                / i64::try_from(divisor).unwrap_or(1);
        let target = if provider_index == PROVIDERS.len() - 1 {
            month_total - &assigned
        } else {
            (month_total * BigDecimal::from(share_bps) / BigDecimal::from(10_000)).with_scale(6)
        };
        assigned += &target;
        // Six-place allocation can round a tiny positive budget down to zero.
        // Never persist a target that cannot be replayed.
        providers.push(provider_month_plan(
            provider,
            PlanningAmount::try_from(target)?,
            index,
            divisor,
        ));
    }

    let tag_coverage_bps = u32::try_from(6_200 + (3_600 * index / divisor)).unwrap_or(9_800);
    let allocation_coverage_bps = u32::try_from(2_000 + (6_500 * index / divisor)).unwrap_or(8_500);
    Ok(MonthPlan {
        billing_period_start: period,
        providers,
        enrichment,
        narrative_event,
        tag_coverage_bps,
        allocation_coverage_bps,
    })
}

fn provider_month_plan(
    provider: &ProviderSpec,
    target_cost: PlanningAmount,
    index: usize,
    divisor: usize,
) -> ProviderMonthPlan {
    let rows =
        (MONTHLY_ROWS * usize::try_from(provider.end_share_bps).unwrap_or(0) / 10_000).max(120);
    let optimization_progress = index.saturating_mul(10_000) / divisor;
    let unit_discount_bps = if optimization_progress < 6_000 {
        0
    } else {
        let ceiling = if provider.commitments { 1_200 } else { 800 };
        u32::try_from(
            (optimization_progress - 6_000) * usize::try_from(ceiling).unwrap_or(0) / 4_000,
        )
        .unwrap_or(ceiling)
    };
    let commitment_coverage_bps = if provider.commitments && optimization_progress >= 6_200 {
        u32::try_from((optimization_progress - 6_200) * 5_500 / 3_800).unwrap_or(5_500)
    } else {
        0
    };
    ProviderMonthPlan {
        provider_id: provider.id.to_string(),
        target_cost: target_cost.into(),
        rows,
        unit_discount_bps,
        commitment_coverage_bps,
    }
}

/// Materialize accepted plans as four mutually consistent FOCUS CSV datasets.
///
/// # Errors
///
/// Returns an error when a plan is invalid, a calendar value overflows, or CSV
/// serialization fails.
pub fn materialize_plans(
    config: &DemoConfig,
    plans: &[MonthPlan],
) -> Result<DemoDatasets, DemoError> {
    let _ = validate_config(config)?;
    if plans.is_empty() {
        return Err(DemoError::InvalidConfig(
            "at least one month plan is required".to_string(),
        ));
    }

    let mut cost_writer = csv::Writer::from_writer(Vec::new());
    let mut billing_writer = csv::Writer::from_writer(Vec::new());
    let mut invoice_writer = csv::Writer::from_writer(Vec::new());
    let mut commitment_writer = csv::Writer::from_writer(Vec::new());

    for plan in plans {
        validate_enrichment(&plan.enrichment)?;
        let period_end = plan
            .billing_period_start
            .checked_add_months(Months::new(1))
            .ok_or_else(|| DemoError::InvalidConfig("billing period overflow".to_string()))?;
        let start = format!("{} 00:00:00", plan.billing_period_start);
        let end = format!("{period_end} 00:00:00");
        let midnight = period_end.and_time(chrono::NaiveTime::MIN).and_utc();
        for provider_plan in &plan.providers {
            // Public plans can also be constructed directly, bypassing deserialization.
            let target = PlanningAmount::try_from(provider_plan.target_cost.clone())?;
            let provider = provider_by_id(&provider_plan.provider_id)?;
            let close_time = midnight + TimeDelta::hours(provider.delivery_lag_hours);
            let closed = config.as_of >= close_time;
            let due_rows = due_rows(config.as_of, plan, provider, provider_plan.rows)?;
            let workloads = provider_workloads(&plan.enrichment, provider);
            // Keep the legacy distribution as the pricing-quantity basis so
            // existing managed rows retain their fingerprints on rollout.
            let quantity_costs = distribute_cost(&target.0, provider_plan.rows);
            let costs = distribute_profiled_cost(
                &target.0,
                plan.billing_period_start,
                period_end,
                provider_plan.rows,
                &workloads,
            )?;
            let mut usage_total = BigDecimal::zero();
            let mut credit_total = BigDecimal::zero();
            let provider_code = provider.id.to_uppercase();
            let scope = format!(
                "{provider_code}-{}",
                plan.billing_period_start.format("%Y%m")
            );
            let usage_invoice_detail_id = format!("DET-{scope}-USAGE");
            let credit_invoice_detail_id = format!("DET-{scope}-CREDIT");
            let invoice_id = format!("INV-{scope}");
            let commitment_id = format!("COMMIT-{provider_code}-001");

            for (ordinal, effective_cost) in costs.into_iter().enumerate().take(due_rows) {
                let workload = &workloads[ordinal % workloads.len()];
                let profile = usage_profile(workload, ordinal);
                let service = service_by_id(&workload.service_catalog_id)?;
                let credit = effective_cost < BigDecimal::zero();
                let (charge_start, charge_end) = charge_window(
                    plan.billing_period_start,
                    period_end,
                    ordinal,
                    provider_plan.rows,
                )?;
                let list_unit_price =
                    BigDecimal::from_str(service.list_unit_price).map_err(|error| {
                        DemoError::InvalidConfig(format!("invalid catalog price: {error}"))
                    })?;
                let detail_id = if credit {
                    credit_total += &effective_cost;
                    &credit_invoice_detail_id
                } else {
                    usage_total += &effective_cost;
                    &usage_invoice_detail_id
                };
                let quantity = (!credit).then(|| {
                    let discount_factor =
                        BigDecimal::from(10_000 - provider_plan.unit_discount_bps)
                            / BigDecimal::from(10_000);
                    let unit_price = (&list_unit_price * discount_factor).with_scale(10);
                    (&quantity_costs[ordinal] / unit_price).with_scale(8)
                });
                let effective_unit_price = quantity
                    .as_ref()
                    .filter(|value| !value.is_zero())
                    .map(|value| (&effective_cost / value).with_scale(10).to_string());
                let list_cost = quantity
                    .as_ref()
                    .map(|value| (value * &list_unit_price).with_scale(6).to_string());
                let quantity = quantity.map(|value| value.to_string());
                let contracted_price = (!credit).then(|| {
                    (&list_unit_price * BigDecimal::from(9_500) / BigDecimal::from(10_000))
                        .with_scale(10)
                        .to_string()
                });
                let list_price = (!credit).then(|| list_unit_price.to_string());
                let usage_cost = |bps: u32| {
                    (!credit).then(|| {
                        (&effective_cost * BigDecimal::from(bps) / BigDecimal::from(10_000))
                            .with_scale(6)
                            .to_string()
                    })
                };
                let billed_cost = effective_cost.with_scale(6).to_string();
                let position_bps = ordinal * 10_000 / provider_plan.rows;
                let allocated =
                    position_bps < usize::try_from(plan.allocation_coverage_bps).unwrap_or(0);
                let commitment_applied = !credit
                    && service.product.category == "Compute"
                    && position_bps
                        < usize::try_from(provider_plan.commitment_coverage_bps).unwrap_or(0);
                let resource_number = ordinal % 24;
                let resource_name = format!("{}-{resource_number:02}", workload.resource_prefix);
                let resource_id = resource_id(provider, workload, &resource_name);
                let tags = build_tags(plan, workload, profile, ordinal, config.seed);
                let focus_id = format!("FOCUS-{scope}-{ordinal:05}");

                cost_writer.serialize(CostRow {
                    service_provider_name: provider.service_provider_name,
                    provider_name: provider.legacy_provider_name,
                    billing_account_id: provider.account_id,
                    billing_account_name: provider.account_name,
                    billing_account_type: "Enterprise",
                    billing_currency: "USD",
                    billing_period_start: start.clone(),
                    billing_period_end: end.clone(),
                    billing_period_type: "Calendar",
                    service_name: service.product.name,
                    service_category: service.product.category,
                    sku_id: service.sku,
                    sku_price_id: format!("{}.V1", service.sku),
                    resource_id,
                    resource_name,
                    resource_type: service.product.resource_type,
                    region_id: provider.region_id,
                    region_name: provider.region_name,
                    charge_category: if credit { "Credit" } else { "Usage" },
                    charge_class: None,
                    charge_description: if credit {
                        format!("{} service credit", service.product.name)
                    } else {
                        format!("{} usage", service.product.name)
                    },
                    charge_frequency: "Usage-Based",
                    charge_period_start: charge_start.format("%Y-%m-%d %H:%M:%S").to_string(),
                    charge_period_end: charge_end.format("%Y-%m-%d %H:%M:%S").to_string(),
                    pricing_category: if commitment_applied {
                        "Committed"
                    } else {
                        "Standard"
                    },
                    pricing_quantity: quantity.clone(),
                    pricing_unit: (!credit).then_some(service.product.pricing_unit),
                    pricing_currency: "USD",
                    pricing_currency_effective_cost: billed_cost.clone(),
                    pricing_currency_contracted_unit_price: contracted_price.clone(),
                    pricing_currency_list_unit_price: list_price.clone(),
                    contracted_cost: usage_cost(10_300),
                    contracted_unit_price: contracted_price,
                    effective_cost: billed_cost.clone(),
                    effective_unit_price,
                    list_cost,
                    list_unit_price: list_price.clone(),
                    billed_cost,
                    public_on_demand_cost: usage_cost(11_500),
                    public_on_demand_unit_price: list_price,
                    consumed_quantity: quantity,
                    consumed_unit: (!credit).then_some(service.product.consumed_unit),
                    commitment_discount_id: commitment_applied.then_some(commitment_id.as_str()),
                    commitment_discount_name: commitment_applied.then_some("Compute commitment"),
                    commitment_discount_type: commitment_applied.then_some("Savings Plan"),
                    commitment_discount_category: commitment_applied.then_some("Committed"),
                    commitment_discount_status: commitment_applied.then_some("Used"),
                    invoice_issuer_name: provider.invoice_issuer,
                    publisher_name: provider.publisher,
                    host_provider_name: provider.host_provider,
                    invoice_id: closed.then_some(invoice_id.as_str()),
                    sub_account_id: format!("{}-prod", provider.account_id),
                    sub_account_name: "Production Workloads",
                    sub_account_type: "Project",
                    allocated_resource_id: allocated
                        .then(|| format!("workload/{}", workload.workload_id)),
                    allocated_resource_name: allocated.then_some(workload.project_name.as_str()),
                    allocated_method_id: allocated.then_some("proportional-usage-v1"),
                    invoice_detail_id: closed.then_some(detail_id.as_str()),
                    focus_id,
                    tags,
                })?;
            }

            billing_writer.serialize(BillingRow {
                billing_period_start: start.clone(),
                billing_period_end: end.clone(),
                billing_period_status: if closed { "Closed" } else { "Open" },
                billing_period_created: start.clone(),
                billing_period_last_updated: if closed {
                    close_time
                } else {
                    floor_delivery_slot(config.as_of)
                }
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
                invoice_issuer_name: provider.invoice_issuer,
            })?;

            if closed {
                let issue_date = period_end
                    .checked_add_days(chrono::Days::new(3))
                    .ok_or_else(|| DemoError::InvalidConfig("invoice date overflow".to_string()))?;
                let due_date = issue_date
                    .checked_add_days(chrono::Days::new(30))
                    .ok_or_else(|| DemoError::InvalidConfig("due date overflow".to_string()))?;
                let issued = format!("{issue_date} 09:00:00");
                for (detail_id, category, amount) in [
                    (usage_invoice_detail_id, "Usage", usage_total),
                    (credit_invoice_detail_id, "Credit", credit_total),
                ] {
                    let amount = amount.with_scale(6).to_string();
                    invoice_writer.serialize(InvoiceRow {
                        invoice_detail_id: detail_id,
                        invoice_id: invoice_id.clone(),
                        invoice_issuer_name: provider.invoice_issuer,
                        billing_account_id: provider.account_id,
                        billing_currency: "USD",
                        billed_cost: amount.clone(),
                        charge_category: category,
                        invoice_detail_created: issued.clone(),
                        invoice_detail_description: format!(
                            "{} {category} charges for {}",
                            provider.account_name,
                            plan.billing_period_start.format("%B %Y")
                        ),
                        invoice_detail_grain: "Summary",
                        invoice_detail_last_updated: issued.clone(),
                        invoice_issue_date: issued.clone(),
                        invoice_issue_status: "Issued",
                        payment_due_date: format!("{due_date} 09:00:00"),
                        payment_terms: "Net 30",
                        billing_period_start: start.clone(),
                        billing_period_end: end.clone(),
                        payment_currency: "USD",
                        payment_currency_billed_cost: amount,
                        purchase_order_number: format!("PO-{provider_code}-CLOUD"),
                    })?;
                }
            }

            if provider_plan.commitment_coverage_bps > 0 {
                let contract_start =
                    NaiveDate::from_ymd_opt(plan.billing_period_start.year(), 1, 1).ok_or_else(
                        || DemoError::InvalidConfig("invalid contract year".to_string()),
                    )?;
                let contract_end = contract_start
                    .checked_add_months(Months::new(12))
                    .ok_or_else(|| DemoError::InvalidConfig("contract end overflow".to_string()))?;
                let commitment_cost = (&target.0
                    * BigDecimal::from(provider_plan.commitment_coverage_bps)
                    / BigDecimal::from(120_000))
                .with_scale(6)
                .to_string();
                // Existing usage references identify the recurring commitment.
                // Each exported amount is a monthly fulfillment slice, not an
                // annual total; billing columns remain for managed-demo cleanup.
                commitment_writer.serialize(ContractRow {
                    contract_id: format!("CONTRACT-DEMO-{}-{}", provider.id, contract_start.year()),
                    contract_period_start: format!("{contract_start} 00:00:00"),
                    contract_period_end: format!("{contract_end} 00:00:00"),
                    contract_commitment_period_start: start.clone(),
                    contract_commitment_period_end: end.clone(),
                    contract_commitment_description: "Monthly spend commitment slice under an annual contract",
                    contract_commitment_type: "Savings Plan",
                    contract_commitment_id: commitment_id,
                    billing_account_id: provider.account_id,
                    billing_period_start: start.clone(),
                    billing_period_end: end.clone(),
                    charge_category: "Purchase",
                    charge_description: "Compute savings commitment",
                    charge_frequency: "Recurring",
                    charge_period_start: start.clone(),
                    charge_period_end: end.clone(),
                    contract_commitment_cost: commitment_cost.clone(),
                    contract_commitment_quantity: None,
                    contract_commitment_unit: None,
                    contract_commitment_category: "Spend",
                    billing_currency: "USD",
                    provider_name: provider.legacy_provider_name,
                    publisher_name: provider.publisher,
                    contract_commitment_applicability: serde_json::json!({
                        "ServiceCategory": "Compute",
                        "RegionId": provider.region_id,
                    })
                    .to_string(),
                    contract_commitment_benefit_category: "Compute",
                    contract_commitment_created: start.clone(),
                    contract_commitment_discount_percentage: (provider_plan.unit_discount_bps
                        / 100)
                        .to_string(),
                    contract_commitment_duration_type: "1 Year",
                    contract_commitment_fulfillment_interval: "Monthly",
                    contract_commitment_last_updated: start.clone(),
                    contract_commitment_lifecycle_status: "Active",
                    contract_commitment_model: "Savings Plan",
                    contract_commitment_offer_category: "Compute",
                    contract_commitment_payment_interval: "Monthly",
                    contract_commitment_payment_model: "No Upfront",
                    contract_commitment_payment_upfront_percentage: "0",
                    pricing_currency: "USD",
                    pricing_currency_contract_commitment_cost: commitment_cost,
                    service_provider_name: provider.service_provider_name,
                    invoice_issuer_name: provider.invoice_issuer,
                })?;
            }
        }
    }

    Ok(DemoDatasets {
        cost_and_usage: writer_to_string(cost_writer)?,
        billing_periods: writer_to_string(billing_writer)?,
        invoice_details: writer_to_string(invoice_writer)?,
        contract_commitments: writer_to_string(commitment_writer)?,
    })
}

fn validate_config(config: &DemoConfig) -> Result<PlanningAmount, DemoError> {
    if config.months == 0 || config.months > 120 {
        return Err(DemoError::InvalidConfig(
            "months must be between 1 and 120".to_string(),
        ));
    }
    let annual_run_rate =
        PlanningAmount::try_from(config.annual_run_rate.clone()).map_err(|error| {
            if matches!(error, PlanningAmountError::Range) && config.annual_run_rate <= 0 {
                DemoError::InvalidConfig("annual_run_rate must be positive".to_string())
            } else {
                DemoError::from(error)
            }
        })?;
    if config.generation_version.trim().is_empty() {
        return Err(DemoError::InvalidConfig(
            "generation_version cannot be empty".to_string(),
        ));
    }
    Ok(annual_run_rate)
}

fn provider_by_id(id: &str) -> Result<&'static ProviderSpec, DemoError> {
    PROVIDERS
        .iter()
        .find(|provider| provider.id == id)
        .ok_or_else(|| DemoError::InvalidConfig(format!("unknown provider '{id}'")))
}

fn service_by_id(id: &str) -> Result<&'static ServiceSpec, DemoError> {
    PROVIDERS
        .iter()
        .flat_map(|provider| provider.services)
        .find(|service| service.id == id)
        .ok_or_else(|| DemoError::InvalidEnrichment(format!("unknown service '{id}'")))
}

fn provider_workloads(
    enrichment: &EnrichmentPlan,
    provider: &ProviderSpec,
) -> Vec<WorkloadEnrichment> {
    let provider_service_ids: BTreeSet<&str> =
        provider.services.iter().map(|service| service.id).collect();
    let selected: Vec<WorkloadEnrichment> = enrichment
        .workloads
        .iter()
        .filter(|workload| provider_service_ids.contains(workload.service_catalog_id.as_str()))
        .cloned()
        .collect();
    if selected.is_empty() {
        EnrichmentPlan::fallback()
            .workloads
            .into_iter()
            .filter(|workload| provider_service_ids.contains(workload.service_catalog_id.as_str()))
            .collect()
    } else {
        selected
    }
}

fn due_rows(
    as_of: DateTime<Utc>,
    plan: &MonthPlan,
    provider: &ProviderSpec,
    rows: usize,
) -> Result<usize, DemoError> {
    let start = plan
        .billing_period_start
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| DemoError::InvalidConfig("invalid period start".to_string()))?
        .and_utc();
    let end = plan
        .billing_period_start
        .checked_add_months(Months::new(1))
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .ok_or_else(|| DemoError::InvalidConfig("invalid period end".to_string()))?
        .and_utc();
    let watermark = as_of - TimeDelta::hours(provider.delivery_lag_hours);
    if watermark <= start {
        return Ok(0);
    }
    if watermark >= end {
        return Ok(rows);
    }
    let elapsed = usize::try_from((watermark - start).num_seconds()).unwrap_or(0);
    let total = usize::try_from((end - start).num_seconds()).unwrap_or(1);
    Ok((rows * elapsed / total).min(rows))
}

fn charge_window(
    period_start: NaiveDate,
    period_end: NaiveDate,
    ordinal: usize,
    rows: usize,
) -> Result<(DateTime<Utc>, DateTime<Utc>), DemoError> {
    let start = period_start
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| DemoError::InvalidConfig("invalid charge start".to_string()))?
        .and_utc();
    let end = period_end
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| DemoError::InvalidConfig("invalid charge end".to_string()))?
        .and_utc();
    let hours = (end - start).num_hours();
    let ordinal_i64 = i64::try_from(ordinal)
        .map_err(|_| DemoError::InvalidConfig("row ordinal overflow".to_string()))?;
    let rows_i64 = i64::try_from(rows)
        .map_err(|_| DemoError::InvalidConfig("row count overflow".to_string()))?;
    let charge_start = start + TimeDelta::hours(hours * ordinal_i64 / rows_i64);
    let charge_end = (charge_start + TimeDelta::hours(1)).min(end);
    Ok((charge_start, charge_end))
}

fn distribute_cost(target: &BigDecimal, rows: usize) -> Vec<BigDecimal> {
    let weights: Vec<i64> = (0..rows).map(base_cost_weight).collect();
    normalize_cost_weights(target, &weights)
}

fn distribute_profiled_cost(
    target: &BigDecimal,
    period_start: NaiveDate,
    period_end: NaiveDate,
    rows: usize,
    workloads: &[WorkloadEnrichment],
) -> Result<Vec<BigDecimal>, DemoError> {
    let mut weights = Vec::with_capacity(rows);
    for ordinal in 0..rows {
        let workload = &workloads[ordinal % workloads.len()];
        let profile = usage_profile(workload, ordinal);
        let (charge_start, _) = charge_window(period_start, period_end, ordinal, rows)?;
        weights.push(base_cost_weight(ordinal) * usage_profile_bps(profile, charge_start));
    }
    Ok(normalize_cost_weights(target, &weights))
}

fn base_cost_weight(ordinal: usize) -> i64 {
    if (ordinal + 1).is_multiple_of(211) {
        -(1_000_000 + i64::try_from(ordinal).unwrap_or(i64::MAX))
    } else {
        // Pseudo-randomize cost density without mutable RNG state. Including
        // the ordinal keeps every pricing quantity distinct for fingerprinting.
        let bucket = 900 + (ordinal.saturating_mul(7_919) % 201);
        i64::try_from(bucket.saturating_mul(10_000) + ordinal).unwrap_or(i64::MAX)
    }
}

fn normalize_cost_weights(target: &BigDecimal, weights: &[i64]) -> Vec<BigDecimal> {
    let weight_total: i64 = weights.iter().sum();
    let mut costs: Vec<BigDecimal> = weights
        .iter()
        .map(|weight| {
            (target * BigDecimal::from(*weight) / BigDecimal::from(weight_total)).with_scale(6)
        })
        .collect();
    let assigned: BigDecimal = costs.iter().cloned().sum();
    if let Some(last) = costs.last_mut() {
        *last += target - assigned;
    }
    costs
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageProfile {
    Production,
    Staging,
    Development,
    Ci,
}

fn usage_profile(workload: &WorkloadEnrichment, ordinal: usize) -> UsageProfile {
    if workload.workload_id == "preview"
        || workload.resource_prefix.contains("build")
        || workload
            .tags
            .get("TechStack")
            .is_some_and(|value| value.contains("ci"))
    {
        UsageProfile::Ci
    } else if workload.environment == "staging" || ordinal % 24 >= 20 {
        UsageProfile::Staging
    } else if workload.environment == "development" {
        UsageProfile::Development
    } else {
        UsageProfile::Production
    }
}

fn usage_profile_bps(profile: UsageProfile, charge_start: DateTime<Utc>) -> i64 {
    let weekend = charge_start.weekday().number_from_monday() >= 6;
    let hour = charge_start.hour();
    let business_hours = (8..19).contains(&hour);
    match profile {
        UsageProfile::Ci | UsageProfile::Development if weekend => 500,
        UsageProfile::Ci if matches!(hour, 9 | 13 | 17) => 30_000,
        UsageProfile::Ci if business_hours => 6_500,
        UsageProfile::Ci => 1_500,
        UsageProfile::Staging if weekend => 1_000,
        UsageProfile::Staging if business_hours => 10_000,
        UsageProfile::Staging => 2_500,
        UsageProfile::Development if business_hours => 8_000,
        UsageProfile::Development => 1_000,
        UsageProfile::Production if weekend => 8_500,
        UsageProfile::Production if business_hours => 11_000,
        UsageProfile::Production => 8_000,
    }
}

fn build_tags(
    plan: &MonthPlan,
    workload: &WorkloadEnrichment,
    profile: UsageProfile,
    ordinal: usize,
    seed: u64,
) -> String {
    let coverage_bucket = deterministic_bucket(seed, plan.billing_period_start, ordinal);
    let mut tags = serde_json::Map::new();
    let _ = tags.insert("Workload".to_string(), workload.workload_id.clone().into());
    let _ = tags.insert("Project".to_string(), workload.project_name.clone().into());
    let _ = tags.insert(
        "Environment".to_string(),
        match profile {
            UsageProfile::Staging => "staging".into(),
            UsageProfile::Ci | UsageProfile::Development => "development".into(),
            UsageProfile::Production => "production".into(),
        },
    );
    if coverage_bucket < plan.tag_coverage_bps {
        let _ = tags.insert("Team".to_string(), workload.team.clone().into());
        let _ = tags.insert("Owner".to_string(), workload.owner_alias.clone().into());
        let _ = tags.insert(
            "CostCenter".to_string(),
            workload.cost_center.clone().into(),
        );
    }
    for (key, value) in &workload.tags {
        let _ = tags.insert(key.clone(), value.clone().into());
    }
    if let Some(event) = &plan.narrative_event {
        let key = if event.contains("optimization") || event.contains("rightsizing") {
            "Optimization"
        } else if event.contains("campaign") || event.contains("holiday") {
            "Campaign"
        } else {
            "Initiative"
        };
        let _ = tags.insert(key.to_string(), event.clone().into());
    }
    serde_json::Value::Object(tags).to_string()
}

fn deterministic_bucket(seed: u64, period: NaiveDate, ordinal: usize) -> u32 {
    let year = u64::try_from(period.year()).unwrap_or(0);
    let ordinal = u64::try_from(ordinal).unwrap_or(0);
    let mixed = seed
        ^ year.wrapping_mul(1_099_511_628_211)
        ^ u64::from(period.month()).wrapping_mul(16_777_619)
        ^ ordinal.wrapping_mul(2_654_435_761);
    u32::try_from(mixed % 10_000).unwrap_or(0)
}

fn resource_id(
    provider: &ProviderSpec,
    workload: &WorkloadEnrichment,
    resource_name: &str,
) -> String {
    match provider.id {
        "aws" => format!(
            "arn:aws:owncost:{}:{}:resource/{resource_name}",
            provider.region_id, provider.account_id
        ),
        "azure" => format!(
            "/subscriptions/{}/resourceGroups/rg-{}/providers/OwnCost/{resource_name}",
            provider.account_id, workload.workload_id
        ),
        "gcp" => format!(
            "projects/{}/locations/{}/resources/{resource_name}",
            provider.account_id, provider.region_id
        ),
        "databricks" => format!(
            "/workspaces/{}/resources/{resource_name}",
            provider.account_id
        ),
        "oracle" => format!(
            "ocid1.instance.oc1.{}.{}.{}",
            provider.region_id.split('-').next().unwrap_or("iad"),
            provider.account_id.to_lowercase(),
            resource_name
        ),
        "alibaba" => format!(
            "acs:ecs:{}:{}:instance/{resource_name}",
            provider.region_id, provider.account_id
        ),
        "tencent" => format!(
            "qcs::cvm:{}:uin/{}:instance/{resource_name}",
            provider.region_id, provider.account_id
        ),
        "ibm" => format!(
            "crn:v1:bluemix:public:is.instance:{}:a/{}::{resource_name}::",
            provider.region_id, provider.account_id
        ),
        "ovhcloud" | "stackit" | "nebius" | "coreweave" | "huawei" | "snowflake" | "mongodb"
        | "cloudflare" | "grafana" => format!(
            "{}://{}/{}/{resource_name}",
            provider.id, provider.account_id, provider.region_id
        ),
        _ => format!("prj_{}/resources/{resource_name}", workload.workload_id),
    }
}

const fn seasonal_bps(month: u32) -> usize {
    match month {
        11 => 11_200,
        12 => 11_800,
        1 => 9_000,
        6..=8 => 10_300,
        _ => 10_000,
    }
}

const fn story_event(index: usize, months: usize) -> Option<(&'static str, usize)> {
    let campaign = months / 2;
    let incident = months.saturating_mul(2) / 3;
    let optimization = months.saturating_mul(3) / 4;
    if index == campaign {
        Some(("holiday-acquisition-campaign", 12_000))
    } else if index == incident {
        Some(("streaming-capacity-incident", 11_500))
    } else if index == optimization {
        Some(("commitment-and-rightsizing-optimization", 9_200))
    } else if index == optimization + 2 {
        Some(("storage-tiering-optimization", 9_600))
    } else {
        None
    }
}

fn floor_delivery_slot(as_of: DateTime<Utc>) -> DateTime<Utc> {
    let floored_hour = as_of.hour() / 4 * 4;
    as_of
        .with_hour(floored_hour)
        .and_then(|value| value.with_minute(0))
        .and_then(|value| value.with_second(0))
        .and_then(|value| value.with_nanosecond(0))
        .unwrap_or(as_of)
}

fn clamp_decimal(value: BigDecimal, lower: BigDecimal, upper: BigDecimal) -> BigDecimal {
    if value < lower {
        lower
    } else if value > upper {
        upper
    } else {
        value
    }
}

fn is_slug(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !value.starts_with('-')
        && !value.ends_with('-')
}

fn valid_cost_center(value: &str) -> bool {
    value.len() == 6
        && value.starts_with("CC-")
        && value[3..].bytes().all(|byte| byte.is_ascii_digit())
}

fn writer_to_string(writer: csv::Writer<Vec<u8>>) -> Result<String, DemoError> {
    let bytes = writer
        .into_inner()
        .map_err(|error| DemoError::Io(error.into_error()))?;
    Ok(String::from_utf8(bytes)?)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct CostRow<'a> {
    service_provider_name: &'a str,
    provider_name: &'a str,
    billing_account_id: &'a str,
    billing_account_name: &'a str,
    billing_account_type: &'a str,
    billing_currency: &'a str,
    billing_period_start: String,
    billing_period_end: String,
    billing_period_type: &'a str,
    service_name: &'a str,
    service_category: &'a str,
    sku_id: &'a str,
    sku_price_id: String,
    resource_id: String,
    resource_name: String,
    resource_type: &'a str,
    region_id: &'a str,
    region_name: &'a str,
    charge_category: &'a str,
    charge_class: Option<&'a str>,
    charge_description: String,
    charge_frequency: &'a str,
    charge_period_start: String,
    charge_period_end: String,
    pricing_category: &'a str,
    pricing_quantity: Option<String>,
    pricing_unit: Option<&'a str>,
    pricing_currency: &'a str,
    pricing_currency_effective_cost: String,
    pricing_currency_contracted_unit_price: Option<String>,
    pricing_currency_list_unit_price: Option<String>,
    contracted_cost: Option<String>,
    contracted_unit_price: Option<String>,
    effective_cost: String,
    effective_unit_price: Option<String>,
    list_cost: Option<String>,
    list_unit_price: Option<String>,
    billed_cost: String,
    public_on_demand_cost: Option<String>,
    public_on_demand_unit_price: Option<String>,
    consumed_quantity: Option<String>,
    consumed_unit: Option<&'a str>,
    commitment_discount_id: Option<&'a str>,
    commitment_discount_name: Option<&'a str>,
    commitment_discount_type: Option<&'a str>,
    commitment_discount_category: Option<&'a str>,
    commitment_discount_status: Option<&'a str>,
    invoice_issuer_name: &'a str,
    publisher_name: &'a str,
    host_provider_name: &'a str,
    invoice_id: Option<&'a str>,
    sub_account_id: String,
    sub_account_name: &'a str,
    sub_account_type: &'a str,
    allocated_resource_id: Option<String>,
    allocated_resource_name: Option<&'a str>,
    allocated_method_id: Option<&'a str>,
    invoice_detail_id: Option<&'a str>,
    #[serde(rename = "Id")]
    focus_id: String,
    tags: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct BillingRow<'a> {
    billing_period_start: String,
    billing_period_end: String,
    billing_period_status: &'a str,
    billing_period_created: String,
    billing_period_last_updated: String,
    invoice_issuer_name: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct InvoiceRow<'a> {
    invoice_detail_id: String,
    invoice_id: String,
    invoice_issuer_name: &'a str,
    billing_account_id: &'a str,
    billing_currency: &'a str,
    billed_cost: String,
    charge_category: &'a str,
    invoice_detail_created: String,
    invoice_detail_description: String,
    invoice_detail_grain: &'a str,
    invoice_detail_last_updated: String,
    invoice_issue_date: String,
    invoice_issue_status: &'a str,
    payment_due_date: String,
    payment_terms: &'a str,
    billing_period_start: String,
    billing_period_end: String,
    payment_currency: &'a str,
    payment_currency_billed_cost: String,
    purchase_order_number: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct ContractRow<'a> {
    contract_id: String,
    contract_period_start: String,
    contract_period_end: String,
    contract_commitment_period_start: String,
    contract_commitment_period_end: String,
    contract_commitment_description: &'a str,
    contract_commitment_type: &'a str,
    contract_commitment_id: String,
    billing_account_id: &'a str,
    billing_period_start: String,
    billing_period_end: String,
    charge_category: &'a str,
    charge_description: &'a str,
    charge_frequency: &'a str,
    charge_period_start: String,
    charge_period_end: String,
    contract_commitment_cost: String,
    contract_commitment_quantity: Option<String>,
    contract_commitment_unit: Option<&'a str>,
    contract_commitment_category: &'a str,
    billing_currency: &'a str,
    provider_name: &'a str,
    publisher_name: &'a str,
    contract_commitment_applicability: String,
    contract_commitment_benefit_category: &'a str,
    contract_commitment_created: String,
    contract_commitment_discount_percentage: String,
    contract_commitment_duration_type: &'a str,
    contract_commitment_fulfillment_interval: &'a str,
    contract_commitment_last_updated: String,
    contract_commitment_lifecycle_status: &'a str,
    contract_commitment_model: &'a str,
    contract_commitment_offer_category: &'a str,
    contract_commitment_payment_interval: &'a str,
    contract_commitment_payment_model: &'a str,
    contract_commitment_payment_upfront_percentage: &'a str,
    pricing_currency: &'a str,
    pricing_currency_contract_commitment_cost: String,
    service_provider_name: &'a str,
    invoice_issuer_name: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn canonical_seed_has_stable_monthly_csv_hashes() {
        let config = DemoConfig {
            months: 2,
            annual_run_rate: BigDecimal::from(2_000_000),
            as_of: "2026-07-11T12:00:00Z".parse().expect("timestamp"),
            seed: 42,
            generation_version: DEFAULT_GENERATION_VERSION.to_string(),
        };
        let fallback = EnrichmentPlan::fallback();
        let plans = build_initial_plans(&config, &fallback).expect("plans");
        let data = materialize_plans(&config, &plans).expect("datasets");

        let hash = |csv: &str| hex::encode(Sha256::digest(csv));
        assert_eq!(
            hash(&data.cost_and_usage),
            "7caec804cd7ecf67099739184f6633b383dacba0a01cb32bba9ca0d4409ebc67"
        );
        assert_eq!(
            hash(&data.billing_periods),
            "57059c428a2be40715f08ed23ea20a10556eb13bab324b46a6147d95ec512999"
        );
        assert_eq!(
            hash(&data.invoice_details),
            "33707427c7eb4a2be84c6a0f73b4c7026a9a516534e643e67bd33ca0c959b1f8"
        );
        assert_eq!(
            hash(&data.contract_commitments),
            "690c3dd78aa3e4fc81efa6816c8c777bf9285518f14449855953642e093f39dd"
        );
    }
}

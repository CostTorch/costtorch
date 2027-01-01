//! Reference catalog for synthetic FOCUS data generation.
//!
//! Defines plausible cloud services, regions, pricing, and account structures
//! for every data generator listed in the
//! [FOCUS provider directory](https://focus.finops.org/docs/implementation/get-started/get-started-with-focus-datasets/).
//! Each provider has realistic services with appropriate pricing models,
//! units, and regions. The catalog is authored test and demo input: it mirrors
//! public documentation in shape only and does not reproduce any provider's
//! prices, SKUs, or export semantics.

pub(crate) mod products;

use anyhow::{Context, Result};
use bigdecimal::{BigDecimal, RoundingMode, ToPrimitive};
use chrono::NaiveDate;
use products::{Product, gb_month, product};
use rand::{Rng, RngExt as _};

/// Identifier convention used to synthesize provider-flavored resource IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceIdStyle {
    /// Amazon Resource Names scoped by region and account.
    AwsArn,
    /// Azure Resource Manager paths scoped by a subscription.
    AzureArm,
    /// Google Cloud API URIs scoped by project and zone.
    GoogleApi,
    /// Oracle Cloud OCIDs scoped by region key.
    OracleOcid,
    /// IBM Cloud CRNs scoped by region.
    IbmCrn,
    /// Alibaba Cloud `acs:` ARNs scoped by region and account.
    AlibabaAcs,
    /// Tencent Cloud `qcs::` identifiers scoped by region and account.
    TencentQcs,
    /// Opaque identifiers: the template prefix followed by a hex suffix.
    Plain,
}

/// A cloud provider with its account structure and metadata.
#[derive(Debug, Clone)]
pub struct Provider {
    /// Stable lowercase slug used by `--provider` filters and tests.
    pub id: &'static str,
    pub service_provider_name: &'static str,
    /// Fallback provider name for older FOCUS versions
    pub name: &'static str,
    pub billing_account_prefix: &'static str,
    pub invoice_issuer: &'static str,
    pub publisher_name: &'static str,
    pub currency: &'static str,
    pub resource_id_style: ResourceIdStyle,
    pub services: Vec<ServiceDef>,
    pub regions: Vec<RegionDef>,
}

/// A cloud service with pricing information.
#[derive(Debug, Clone)]
pub struct ServiceDef {
    pub service_name: &'static str,
    pub service_category: &'static str,
    pub sku_prefix: &'static str,
    pub resource_type: &'static str,
    pub pricing_unit: &'static str,
    pub consumed_unit: &'static str,
    /// (`resource_prefix`, `list_hourly_price`) — used to generate resources
    pub resource_templates: Vec<ResourceTemplate>,
    pub charge_frequency: &'static str,
    pub pricing_category: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ResourceTemplate {
    pub resource_prefix: &'static str,
    /// Exact decimal hourly list price per unit.
    pub list_unit_price: &'static str,
    /// Exact decimal typical consumption per hour.
    pub consumption_per_hour: &'static str,
}

#[derive(Debug, Clone)]
pub struct RegionDef {
    pub region_id: &'static str,
    pub region_name: &'static str,
    pub zones: Vec<&'static str>,
    /// Price multiplier relative to base, expressed in basis points.
    pub price_multiplier_bps: u32,
}

/// A generated billing account.
#[derive(Debug, Clone)]
pub struct Account {
    pub billing_account_id: String,
    pub billing_account_name: String,
    pub sub_accounts: Vec<SubAccount>,
    /// Common tags applied to most resources in this account
    pub common_tags: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone)]
pub struct SubAccount {
    pub sub_account_id: String,
    pub sub_account_name: String,
}

/// A billing period.
#[derive(Debug, Clone, Copy)]
pub struct BillingPeriod {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub status: &'static str,
}

/// A workload is a coherent bundle of services+tags that models a real-world
/// application, pipeline, or team. Workloads generate correlated cost lines.
/// The metadata fields (`workload_type`, `team`, `environment`, `monthly_budget`)
/// power workload-aware cost allocation and budget-aware scaling.
#[derive(Debug, Clone)]
pub struct Workload {
    pub name: String,
    pub wl_type: String,
    pub team: String,
    pub environment: String,
    pub monthly_budget: BigDecimal,
    pub utilization_bps: u32,
    /// Indexes into the provider's `services` vec
    pub service_indices: Vec<usize>,
    /// Tags applied to every cost line for this workload
    pub tags: Vec<(&'static str, String)>,
}

/// Generate workloads for a provider — each bundles multiple services with
/// shared tags and correlated utilization. The number of workloads is
/// proportional to account count, so data density scales naturally.
pub fn generate_workloads(provider: &Provider, count: usize, rng: &mut impl Rng) -> Vec<Workload> {
    const WORKLOAD_TEMPLATES: &[(&str, &str, &[&str], u64, u32)] = &[
        // (name_prefix, workload_type, service_categories, base_budget, utilization)
        (
            "web-api",
            "Application",
            &["Compute", "Database", "Storage"],
            8_000,
            7_500,
        ),
        (
            "ml-pipeline",
            "Application",
            &["Compute", "Database", "Analytics"],
            15_000,
            8_500,
        ),
        (
            "data-warehouse",
            "Application",
            &["Analytics", "Storage", "Database"],
            22_000,
            6_500,
        ),
        (
            "batch-processing",
            "Application",
            &["Compute", "Storage"],
            10_000,
            5_000,
        ),
        (
            "auth-service",
            "Application",
            &["Compute", "Database"],
            5_000,
            8_000,
        ),
        (
            "payments-api",
            "Application",
            &["Compute", "Database", "Storage"],
            9_000,
            9_000,
        ),
        (
            "analytics-dashboard",
            "Application",
            &["Analytics", "Compute"],
            12_000,
            6_000,
        ),
        (
            "infra-monitoring",
            "Platform",
            &["Management", "Storage"],
            3_000,
            9_500,
        ),
        (
            "shared-services",
            "Platform",
            &["Compute", "Storage", "Management"],
            6_000,
            7_000,
        ),
        (
            "dev-sandbox",
            "Platform",
            &["Compute", "Database", "Storage"],
            1_500,
            3_000,
        ),
    ];

    const TEAMS: &[&str] = &[
        "platform", "backend", "frontend", "data", "ml", "devops", "security", "sre", "payments",
    ];
    const ENVS: &[&str] = &["production", "staging", "development", "sandbox"];

    // Map service categories to indexes in this provider's service list
    let category_map: std::collections::HashMap<&str, Vec<usize>> = {
        let mut map: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
        for (i, svc) in provider.services.iter().enumerate() {
            map.entry(svc.service_category).or_default().push(i);
        }
        map
    };

    WORKLOAD_TEMPLATES
        .iter()
        .take(count.min(WORKLOAD_TEMPLATES.len()))
        .map(|(prefix, wl_type, categories, base_budget, util)| {
            // Collect service indexes matching the workload's categories
            let mut service_indices = Vec::new();
            for cat in *categories {
                // Historical workload templates use the singular category.
                let indexes = category_map.get(*cat).or_else(|| {
                    if *cat == "Database" {
                        category_map.get("Databases")
                    } else {
                        None
                    }
                });
                if let Some(indexes) = indexes {
                    // Pick one service per category for this provider
                    let pick = indexes[rng.random_range(0..indexes.len())];
                    if !service_indices.contains(&pick) {
                        service_indices.push(pick);
                    }
                }
            }
            // Fallback: if no matches, use first N services
            if service_indices.is_empty() {
                service_indices = (0..provider.services.len().min(3)).collect();
            }

            let team = TEAMS[rng.random_range(0..TEAMS.len())];
            let env = ENVS[rng.random_range(0..ENVS.len())];
            let budget_jitter_bps = rng.random_range(7_000_u32..14_000);
            let utilization_jitter_bps = rng.random_range(8_500_u32..11_500);
            let monthly_budget = BigDecimal::from(*base_budget)
                * BigDecimal::from(budget_jitter_bps)
                / BigDecimal::from(10_000_u32);
            let utilization_bps = ((*util * utilization_jitter_bps) / 10_000).clamp(500, 10_000);

            Workload {
                name: format!("{prefix}-{team}-{env}"),
                wl_type: (*wl_type).to_string(),
                team: team.to_string(),
                environment: env.to_string(),
                monthly_budget,
                utilization_bps,
                service_indices,
                tags: vec![
                    ("Workload", prefix.to_string()),
                    ("Team", team.to_string()),
                    ("Environment", env.to_string()),
                    ("CostCenter", format!("CC-{}", rng.random_range(100..999))),
                ],
            }
        })
        .collect()
}

/// Load workloads from a JSON catalog file.
///
/// The JSON schema is:
/// ```json
/// {
///   "workloads": [
///     {
///       "name_prefix": "payments-gateway",
///       "team": "payments",
///       "environment": "production",
///       "workload_type": "Application",
///       "service_categories": ["Compute", "Database", "Storage"],
///       "monthly_budget": 18000,
///       "utilization": 0.92,
///       "tech_stack": ["Go", "PostgreSQL"],
///       "cost_center": "CC-201"
///     }
///   ]
/// }
/// ```
///
/// Service categories are mapped to the provider's available services.
/// If a category has no match in the provider, it is skipped.
pub fn load_workloads_from_json(
    path: &std::path::Path,
    provider: &Provider,
    count: usize,
    rng: &mut impl Rng,
) -> Result<Vec<Workload>> {
    #[derive(serde::Deserialize)]
    struct Catalog {
        workloads: Vec<JsonWorkload>,
    }

    #[derive(serde::Deserialize)]
    struct JsonWorkload {
        name_prefix: String,
        #[serde(default)]
        team: String,
        #[serde(default)]
        environment: String,
        #[serde(default)]
        workload_type: String,
        #[serde(default)]
        service_categories: Vec<String>,
        #[serde(
            default = "default_monthly_budget",
            with = "bigdecimal::serde::json_num"
        )]
        monthly_budget: BigDecimal,
        #[serde(default = "default_utilization", with = "bigdecimal::serde::json_num")]
        utilization: BigDecimal,
        #[serde(default)]
        tech_stack: Vec<String>,
        #[serde(default)]
        cost_center: String,
    }

    fn default_monthly_budget() -> BigDecimal {
        BigDecimal::from(100_u32)
    }

    fn default_utilization() -> BigDecimal {
        BigDecimal::from(7_u32) / BigDecimal::from(10_u32)
    }

    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read catalog file {}", path.display()))?;

    let catalog: Catalog = serde_json::from_str(&content)
        .with_context(|| format!("failed to parse catalog JSON from {}", path.display()))?;

    // Build category → service index map for this provider
    let mut category_map: std::collections::HashMap<&str, Vec<usize>> =
        std::collections::HashMap::new();
    for (i, svc) in provider.services.iter().enumerate() {
        category_map
            .entry(svc.service_category)
            .or_default()
            .push(i);
    }

    let workloads = catalog
        .workloads
        .into_iter()
        .take(count)
        .map(|jw| {
            let mut service_indices = Vec::new();
            for cat in &jw.service_categories {
                if let Some(indexes) = category_map.get(cat.as_str()) {
                    let pick = indexes[rng.random_range(0..indexes.len())];
                    if !service_indices.contains(&pick) {
                        service_indices.push(pick);
                    }
                }
            }
            if service_indices.is_empty() {
                service_indices = (0..provider.services.len().min(2)).collect();
            }

            let team = jw.team;
            let environment = jw.environment;
            let wl_type = if jw.workload_type.is_empty() {
                "Application".to_string()
            } else {
                jw.workload_type
            };
            let minimum_budget = BigDecimal::from(100_u32);
            let monthly_budget = jw.monthly_budget.max(minimum_budget);
            let utilization_bps = (jw.utilization * BigDecimal::from(10_000_u32))
                .with_scale_round(0, RoundingMode::HalfUp)
                .to_u32()
                .context("catalog utilization must fit in an unsigned basis-point value")?
                .clamp(500, 10_000);

            Ok(Workload {
                name: jw.name_prefix.clone(),
                wl_type,
                team: team.clone(),
                environment: environment.clone(),
                monthly_budget,
                utilization_bps,
                service_indices,
                tags: vec![
                    ("Workload", jw.name_prefix),
                    ("Team", team),
                    ("Environment", environment),
                    ("CostCenter", jw.cost_center),
                    (
                        "TechStack",
                        if jw.tech_stack.is_empty() {
                            "unknown".to_string()
                        } else {
                            jw.tech_stack.join(",")
                        },
                    ),
                ],
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(workloads)
}

impl Product {
    const fn with_templates(
        self,
        sku_prefix: &'static str,
        resource_templates: Vec<ResourceTemplate>,
    ) -> ServiceDef {
        ServiceDef {
            service_name: self.name,
            service_category: self.category,
            sku_prefix,
            resource_type: self.resource_type,
            pricing_unit: self.pricing_unit,
            consumed_unit: self.consumed_unit,
            resource_templates,
            charge_frequency: "Usage-Based",
            pricing_category: "Standard",
        }
    }

    fn metered(
        self,
        sku_prefix: &'static str,
        resource_prefix: &'static str,
        list_unit_price: &'static str,
        consumption_per_hour: &'static str,
    ) -> ServiceDef {
        self.with_templates(
            sku_prefix,
            vec![resource(
                resource_prefix,
                list_unit_price,
                consumption_per_hour,
            )],
        )
    }

    /// Each tier consumes one unit per hour. Order matters for seeded sampling.
    fn tiers(
        self,
        sku_prefix: &'static str,
        resource_prefix: &'static str,
        prices: &[&'static str],
    ) -> ServiceDef {
        let templates = prices
            .iter()
            .map(|price| resource(resource_prefix, price, "1.0"))
            .collect();
        self.with_templates(sku_prefix, templates)
    }
}

const fn resource(
    resource_prefix: &'static str,
    list_unit_price: &'static str,
    consumption_per_hour: &'static str,
) -> ResourceTemplate {
    ResourceTemplate {
        resource_prefix,
        list_unit_price,
        consumption_per_hour,
    }
}

const fn region(
    region_id: &'static str,
    region_name: &'static str,
    price_multiplier_bps: u32,
    zones: Vec<&'static str>,
) -> RegionDef {
    RegionDef {
        region_id,
        region_name,
        zones,
        price_multiplier_bps,
    }
}

/// All selectable scenario providers, with opt-in additions after the seeded defaults.
pub fn providers() -> Vec<Provider> {
    let mut providers = default_providers();
    providers.extend([pinecone_provider(), magalu_provider()]);
    providers
}

// Both membership and order are part of the unfiltered generator's replay contract.
fn default_providers() -> Vec<Provider> {
    vec![
        aws_provider(),
        azure_provider(),
        gcp_provider(),
        snowflake_provider(),
        mongodb_provider(),
        databricks_provider(),
        vercel_provider(),
        ovhcloud_provider(),
        oracle_provider(),
        nebius_provider(),
        grafana_provider(),
        ibm_provider(),
        redis_provider(),
        stackit_provider(),
        alibaba_provider(),
        tencent_provider(),
        huawei_provider(),
        cloudflare_provider(),
        coreweave_provider(),
    ]
}

fn aws_provider() -> Provider {
    Provider {
        id: "aws",
        service_provider_name: "Amazon Web Services",
        name: "AWS",
        billing_account_prefix: "AWS-ACCT",
        invoice_issuer: "Amazon Web Services, Inc.",
        publisher_name: "Amazon Web Services, Inc.",
        currency: "USD",
        resource_id_style: ResourceIdStyle::AwsArn,
        services: vec![
            products::AWS_EC2.tiers(
                "EC2",
                "i-",
                &["0.0084", "0.0336", "0.096", "0.204", "0.453"],
            ),
            products::AWS_RDS.tiers("RDS", "db-", &["0.022", "0.082", "0.195"]),
            products::AWS_S3.metered("S3", "arn:aws:s3:::", "0.023", "0.5"),
            products::AWS_LAMBDA.consumed_as("Invocations").metered(
                "LMB",
                "arn:aws:lambda:",
                "0.00001667",
                "100.0",
            ),
            product("Amazon EKS", "Compute", "Cluster", "Hours").metered(
                "EKS",
                "arn:aws:eks:",
                "0.10",
                "1.0",
            ),
            product("Amazon CloudWatch", "Management", "Metric", "Metrics").metered(
                "CW",
                "arn:aws:cloudwatch:",
                "0.30",
                "0.1",
            ),
            product("Amazon DynamoDB", "Database", "Table", "WCU").metered(
                "DDB",
                "arn:aws:dynamodb:",
                "0.00065",
                "50.0",
            ),
            product("AWS Transfer Family", "Storage", "Server", "Hours").metered(
                "TXF",
                "arn:aws:transfer:",
                "0.30",
                "1.0",
            ),
        ],
        regions: vec![
            region(
                "us-east-1",
                "US East (N. Virginia)",
                10_000,
                vec!["us-east-1a", "us-east-1b", "us-east-1c"],
            ),
            region(
                "us-west-2",
                "US West (Oregon)",
                10_000,
                vec!["us-west-2a", "us-west-2b"],
            ),
            region(
                "eu-west-1",
                "EU (Ireland)",
                10_500,
                vec!["eu-west-1a", "eu-west-1b", "eu-west-1c"],
            ),
            region(
                "eu-central-1",
                "EU (Frankfurt)",
                10_600,
                vec!["eu-central-1a", "eu-central-1b"],
            ),
            region(
                "ap-southeast-1",
                "Asia Pacific (Singapore)",
                10_800,
                vec!["ap-southeast-1a", "ap-southeast-1b"],
            ),
            region(
                "ap-northeast-1",
                "Asia Pacific (Tokyo)",
                11_000,
                vec!["ap-northeast-1a", "ap-northeast-1c"],
            ),
        ],
    }
}

fn azure_provider() -> Provider {
    Provider {
        id: "azure",
        service_provider_name: "Microsoft",
        name: "Microsoft",
        billing_account_prefix: "AZ-ACCT",
        invoice_issuer: "Microsoft Corporation",
        publisher_name: "Microsoft",
        currency: "USD",
        resource_id_style: ResourceIdStyle::AzureArm,
        services: vec![
            products::AZURE_VM.tiers(
                "VM",
                "/subscriptions/",
                &["0.0096", "0.038", "0.104", "0.228"],
            ),
            product(
                "Azure SQL Database",
                "Database",
                "Microsoft.Sql/servers/databases",
                "DTU-Hours",
            )
            .tiers("SQL", "/subscriptions/", &["0.0208", "0.0834"]),
            products::AZURE_BLOB.metered("STR", "/subscriptions/", "0.018", "0.3"),
            products::AZURE_FUNCTIONS
                .consumed_as("Invocations")
                .metered("FN", "/subscriptions/", "0.000016", "80.0"),
            product(
                "Azure Kubernetes Service",
                "Compute",
                "Microsoft.ContainerService/managedClusters",
                "Hours",
            )
            .metered("AKS", "/subscriptions/", "0.10", "1.0"),
            product(
                "Azure Monitor",
                "Management",
                "Microsoft.OperationalInsights/workspaces",
                "GB",
            )
            .metered("MON", "/subscriptions/", "2.76", "0.02"),
            product(
                "Azure Cosmos DB",
                "Database",
                "Microsoft.DocumentDB/databaseAccounts",
                "RU/s",
            )
            .metered("CDB", "/subscriptions/", "0.008", "100.0"),
            product(
                "Azure App Service",
                "Compute",
                "Microsoft.Web/sites",
                "Hours",
            )
            .tiers("APP", "/subscriptions/", &["0.05", "0.10"]),
        ],
        regions: vec![
            region("eastus", "East US", 10_000, vec!["1", "2", "3"]),
            region("westus2", "West US 2", 10_000, vec!["1", "2"]),
            region("westeurope", "West Europe", 10_500, vec!["1", "2", "3"]),
            region("northeurope", "North Europe", 10_400, vec!["1", "2"]),
            region("southeastasia", "Southeast Asia", 10_800, vec!["1", "2"]),
            region("japaneast", "Japan East", 11_000, vec!["1", "2", "3"]),
        ],
    }
}

fn gcp_provider() -> Provider {
    Provider {
        id: "gcp",
        service_provider_name: "Google Cloud",
        name: "Google Cloud",
        billing_account_prefix: "GCP-ACCT",
        invoice_issuer: "Google LLC",
        publisher_name: "Google LLC",
        currency: "USD",
        resource_id_style: ResourceIdStyle::GoogleApi,
        services: vec![
            product("Compute Engine", "Compute", "instance", "Hours").tiers(
                "GCE",
                "projects/",
                &["0.0072", "0.0288", "0.095", "0.2184"],
            ),
            product("Cloud SQL", "Database", "instance", "Hours").tiers(
                "SQL",
                "projects/",
                &["0.025", "0.090"],
            ),
            gb_month("Cloud Storage", "bucket").metered("GCS", "projects/", "0.020", "0.4"),
            product("Cloud Functions", "Compute", "function", "GHz-Seconds")
                .consumed_as("Invocations")
                .metered("GCF", "projects/", "0.0000025", "200.0"),
            product("Google Kubernetes Engine", "Compute", "cluster", "Hours").metered(
                "GKE",
                "projects/",
                "0.10",
                "1.0",
            ),
            product("Cloud Monitoring", "Management", "metric", "Metrics").metered(
                "CMN",
                "projects/",
                "0.25",
                "0.1",
            ),
            product("Cloud Firestore", "Database", "database", "Documents").metered(
                "FST",
                "projects/",
                "0.000018",
                "500.0",
            ),
            product("BigQuery", "Analytics", "dataset", "TB").metered(
                "BQ",
                "projects/",
                "5.00",
                "0.001",
            ),
        ],
        regions: vec![
            region(
                "us-central1",
                "us-central1 (Iowa)",
                10_000,
                vec!["us-central1-a", "us-central1-b", "us-central1-c"],
            ),
            region(
                "us-east1",
                "us-east1 (South Carolina)",
                10_000,
                vec!["us-east1-b", "us-east1-c"],
            ),
            region(
                "europe-west1",
                "europe-west1 (Belgium)",
                10_500,
                vec!["europe-west1-b", "europe-west1-c", "europe-west1-d"],
            ),
            region(
                "europe-west4",
                "europe-west4 (Netherlands)",
                10_500,
                vec!["europe-west4-a", "europe-west4-b"],
            ),
            region(
                "asia-southeast1",
                "asia-southeast1 (Singapore)",
                10_800,
                vec!["asia-southeast1-a", "asia-southeast1-b"],
            ),
            region(
                "asia-northeast1",
                "asia-northeast1 (Tokyo)",
                11_000,
                vec![
                    "asia-northeast1-a",
                    "asia-northeast1-b",
                    "asia-northeast1-c",
                ],
            ),
        ],
    }
}

fn snowflake_provider() -> Provider {
    Provider {
        id: "snowflake",
        service_provider_name: "Snowflake",
        name: "Snowflake",
        billing_account_prefix: "SNW-ACCT",
        invoice_issuer: "Snowflake Inc.",
        publisher_name: "Snowflake Inc.",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            product("WAREHOUSE_METERING", "Compute", "Warehouse", "Credits").with_templates(
                "WH",
                vec![
                    resource("wh-xs-", "1.00", "2.0"),
                    resource("wh-m-", "3.00", "4.0"),
                    resource("wh-l-", "6.00", "6.0"),
                ],
            ),
            products::SNOWFLAKE_STORAGE.metered("STG", "db-", "40.00", "0.01"),
            product("SNOWPIPE", "Analytics", "Pipe", "Files")
                .metered("PIPE", "pipe-", "0.00006", "1000.0"),
            product("SEARCH_OPTIMIZATION", "Database", "Table", "TB")
                .metered("SRC", "tbl-", "2.50", "0.02"),
        ],
        regions: vec![
            region("AWS_US_WEST_2", "AWS US West (Oregon)", 10_000, vec![]),
            region("AWS_US_EAST_1", "AWS US East (N. Virginia)", 10_000, vec![]),
            region("AWS_EU_WEST_1", "AWS EU (Ireland)", 10_500, vec![]),
            region("AZURE_EASTUS2", "Azure East US 2", 10_300, vec![]),
        ],
    }
}

fn mongodb_provider() -> Provider {
    Provider {
        id: "mongodb",
        service_provider_name: "MongoDB Atlas",
        name: "MongoDB",
        billing_account_prefix: "MDB-ACCT",
        invoice_issuer: "MongoDB, Inc.",
        publisher_name: "MongoDB, Inc.",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            products::MONGODB_ATLAS.with_templates(
                "ATLAS",
                vec![
                    resource("cluster-m30-", "0.36", "1.0"),
                    resource("cluster-m50-", "0.96", "1.0"),
                    resource("cluster-m80-", "2.40", "1.0"),
                ],
            ),
            product("Atlas Data Lake", "Analytics", "Data Lake", "TB").metered(
                "ADL",
                "datalake-",
                "45.00",
                "0.005",
            ),
            products::MONGODB_ATLAS_SEARCH.metered("SRCH", "index-", "0.10", "1.0"),
        ],
        regions: vec![
            region("us-east-1", "N. Virginia", 10_000, vec![]),
            region("eu-west-1", "Ireland", 10_500, vec![]),
            region("ap-southeast-1", "Singapore", 10_800, vec![]),
            region("us-west-2", "Oregon", 10_000, vec![]),
        ],
    }
}

fn databricks_provider() -> Provider {
    Provider {
        id: "databricks",
        service_provider_name: "Databricks",
        name: "Databricks",
        billing_account_prefix: "DBX-ACCT",
        invoice_issuer: "Databricks, Inc.",
        publisher_name: "Databricks, Inc.",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            product("JOBS", "Analytics", "Job", "DBU").metered("DBX-JOBS", "job-", "0.15", "50.0"),
            products::DATABRICKS_SQL.metered("DBX-SQL", "sql-", "0.22", "40.0"),
            product("ALL_PURPOSE", "Compute", "Cluster", "DBU").metered(
                "DBX-COMPUTE",
                "cluster-",
                "0.40",
                "30.0",
            ),
            product(
                "MODEL_SERVING",
                "AI and Machine Learning",
                "Endpoint",
                "DBU",
            )
            .metered("DBX-MODEL", "endpoint-", "0.30", "20.0"),
        ],
        regions: vec![
            region("us-east-1", "US East (N. Virginia)", 10_000, vec![]),
            region("eu-west-1", "EU (Ireland)", 10_500, vec![]),
            region("ap-southeast-1", "Asia Pacific (Singapore)", 10_800, vec![]),
        ],
    }
}

fn vercel_provider() -> Provider {
    Provider {
        id: "vercel",
        service_provider_name: "Vercel",
        name: "Vercel",
        billing_account_prefix: "VER-ACCT",
        invoice_issuer: "Vercel Inc.",
        publisher_name: "Vercel Inc.",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            product("Vercel Functions", "Compute", "Function", "GB-Seconds")
                .metered("FN", "fn-", "0.000018", "5000.0"),
            products::VERCEL_EDGE.metered("EDGE", "edge-", "0.15", "5.0"),
            products::VERCEL_BLOB.metered("BLOB", "blob-", "0.023", "0.3"),
            products::VERCEL_BUILD.metered("BUILD", "build-", "0.014", "10.0"),
            products::VERCEL_AI_GATEWAY.metered("AI", "gateway-", "0.00003", "2000.0"),
        ],
        regions: vec![
            region("iad1", "US East (Washington DC)", 10_000, vec![]),
            region("sfo1", "US West (San Francisco)", 10_000, vec![]),
            region("fra1", "Europe (Frankfurt)", 10_500, vec![]),
            region("hnd1", "Asia (Tokyo)", 11_000, vec![]),
            region("gru1", "South America (São Paulo)", 11_200, vec![]),
        ],
    }
}

fn ovhcloud_provider() -> Provider {
    Provider {
        id: "ovhcloud",
        service_provider_name: "OVHcloud",
        name: "OVHcloud",
        billing_account_prefix: "OVH-ACCT",
        invoice_issuer: "OVHcloud SAS",
        publisher_name: "OVHcloud",
        currency: "EUR",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            products::OVH_INSTANCE.tiers("PCI", "i-", &["0.04", "0.08", "0.16"]),
            product("Managed Kubernetes Service", "Compute", "Cluster", "Hours")
                .metered("MKS", "cluster-", "0.09", "1.0"),
            products::OVH_OBJECT_STORAGE.metered("S3", "bucket-", "0.012", "0.5"),
            product("Managed PostgreSQL", "Database", "DB Instance", "Hours")
                .metered("SQL", "pg-", "0.12", "1.0"),
        ],
        regions: vec![
            region("GRA", "Gravelines", 10_000, vec!["GRA1", "GRA2"]),
            region("SBG", "Strasbourg", 10_000, vec!["SBG1", "SBG2"]),
            region("BHS", "Beauharnois", 10_400, vec!["BHS1", "BHS2"]),
            region("DE", "Frankfurt", 10_300, vec!["DE1"]),
        ],
    }
}

fn oracle_provider() -> Provider {
    Provider {
        id: "oracle",
        service_provider_name: "Oracle Cloud",
        name: "Oracle",
        billing_account_prefix: "OCI-ACCT",
        invoice_issuer: "Oracle America, Inc.",
        publisher_name: "Oracle",
        currency: "USD",
        resource_id_style: ResourceIdStyle::OracleOcid,
        services: vec![
            products::ORACLE_COMPUTE.tiers("OCI-COMPUTE", "instance/", &["0.085", "0.17", "0.34"]),
            gb_month("Block Volume", "volume").metered("OCI-BV", "volume/", "0.0255", "1.0"),
            gb_month("Object Storage", "bucket").metered("OCI-OSS", "bucket/", "0.0255", "0.5"),
            products::ORACLE_AUTONOMOUS.metered("OCI-ADB", "adb/", "0.33", "2.0"),
            product(
                "Container Engine for Kubernetes",
                "Compute",
                "cluster",
                "Hours",
            )
            .metered("OKE", "cluster/", "0.10", "1.0"),
        ],
        regions: vec![
            region("us-ashburn-1", "Ashburn", 10_000, vec!["AD-1", "AD-2"]),
            region("us-phoenix-1", "Phoenix", 10_000, vec!["AD-1", "AD-2"]),
            region("eu-frankfurt-1", "Frankfurt", 10_500, vec!["AD-1", "AD-2"]),
            region("uk-london-1", "London", 10_500, vec!["AD-1", "AD-2"]),
            region("ap-sydney-1", "Sydney", 11_000, vec!["AD-1"]),
        ],
    }
}

fn nebius_provider() -> Provider {
    Provider {
        id: "nebius",
        service_provider_name: "Nebius",
        name: "Nebius",
        billing_account_prefix: "NEB-ACCT",
        invoice_issuer: "Nebius B.V.",
        publisher_name: "Nebius",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            product("Virtual Machines", "Compute", "instance", "Hours").tiers(
                "VM",
                "vm-",
                &["0.05", "0.10", "0.20"],
            ),
            products::NEBIUS_GPU.metered("GPU", "gpu-", "2.45", "1.0"),
            products::NEBIUS_STORAGE.metered("S3", "bucket-", "0.014", "0.5"),
            product("Managed Kubernetes", "Compute", "cluster", "Hours")
                .metered("MK8S", "cluster-", "0.07", "1.0"),
        ],
        regions: vec![
            region(
                "eu-north1",
                "Finland",
                10_000,
                vec!["eu-north1-a", "eu-north1-b"],
            ),
            region("eu-west1", "Netherlands", 10_300, vec!["eu-west1-a"]),
        ],
    }
}

fn grafana_provider() -> Provider {
    Provider {
        id: "grafana",
        service_provider_name: "Grafana Cloud",
        name: "Grafana Cloud",
        billing_account_prefix: "GRAF-ACCT",
        invoice_issuer: "Grafana Labs, Inc.",
        publisher_name: "Grafana Labs",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            products::GRAFANA_METRICS.metered("METRICS", "stack-", "0.000006", "2000.0"),
            products::GRAFANA_LOKI.metered("LOKI", "logs-", "0.45", "0.5"),
            product("Grafana Cloud Alerts", "Management", "Stack", "Checks").metered(
                "ALERTS",
                "alert-",
                "0.0000015",
                "100000.0",
            ),
            product("Grafana Cloud Profiles", "Management", "Stack", "GB").metered(
                "PROFILES",
                "profiles-",
                "0.40",
                "0.2",
            ),
        ],
        regions: vec![
            region("us-east-1", "US East (N. Virginia)", 10_000, vec![]),
            region("eu-west-1", "EU (Ireland)", 10_500, vec![]),
            region("ap-southeast-2", "AP (Sydney)", 11_000, vec![]),
        ],
    }
}

fn ibm_provider() -> Provider {
    Provider {
        id: "ibm",
        service_provider_name: "IBM Cloud",
        name: "IBM Cloud",
        billing_account_prefix: "IBM-ACCT",
        invoice_issuer: "IBM Corporation",
        publisher_name: "IBM",
        currency: "USD",
        resource_id_style: ResourceIdStyle::IbmCrn,
        services: vec![
            products::IBM_VSI.tiers("VSI", "server/", &["0.13", "0.26", "0.52"]),
            product("Code Engine", "Compute", "project", "vCPU-Hours")
                .metered("CE", "project/", "0.0225", "10.0"),
            products::IBM_COS.metered("COS", "bucket/", "0.021", "0.4"),
            product("Databases for PostgreSQL", "Database", "database", "Hours").metered(
                "PG",
                "database/",
                "0.38",
                "1.0",
            ),
            product("Cloud Internet Services", "Networking", "zone", "Hours")
                .metered("CIS", "zone/", "0.05", "1.0"),
        ],
        regions: vec![
            region(
                "us-south",
                "Dallas",
                10_000,
                vec!["us-south-1", "us-south-2"],
            ),
            region("eu-de", "Frankfurt", 10_500, vec!["eu-de-1", "eu-de-2"]),
            region("eu-gb", "London", 10_500, vec!["eu-gb-1"]),
            region("jp-tok", "Tokyo", 11_000, vec!["jp-tok-1", "jp-tok-2"]),
        ],
    }
}

fn redis_provider() -> Provider {
    Provider {
        id: "redis",
        service_provider_name: "Redis",
        name: "Redis",
        billing_account_prefix: "RED-ACCT",
        invoice_issuer: "Redis Ltd.",
        publisher_name: "Redis",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            products::REDIS_PRO.tiers("PRO", "db-pro-", &["0.36", "0.72", "1.44"]),
            product("Redis Cloud Essentials", "Database", "database", "GB-Hours")
                .metered("ESS", "db-ess-", "0.00042", "10.0"),
        ],
        regions: vec![
            region("us-east-1-1", "US East (Virginia)", 10_000, vec![]),
            region("eu-west-1-1", "EU (Ireland)", 10_500, vec![]),
            region("ap-southeast-1-1", "AP (Singapore)", 11_000, vec![]),
        ],
    }
}

fn stackit_provider() -> Provider {
    Provider {
        id: "stackit",
        service_provider_name: "STACKIT",
        name: "STACKIT",
        billing_account_prefix: "STK-ACCT",
        invoice_issuer: "STACKIT GmbH",
        publisher_name: "STACKIT",
        currency: "EUR",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            products::STACKIT_COMPUTE.tiers("COMPUTE", "server-", &["0.062", "0.124"]),
            products::STACKIT_SKE.metered("SKE", "cluster-", "0.085", "1.0"),
            gb_month("STACKIT Object Storage", "bucket").metered("SOS", "bucket-", "0.0145", "0.5"),
            product("STACKIT PostgreSQL", "Database", "instance", "Hours")
                .metered("SQL", "pg-", "0.25", "1.0"),
        ],
        regions: vec![region(
            "eu01",
            "Germany",
            10_000,
            vec!["eu01-1", "eu01-2", "eu01-3"],
        )],
    }
}

fn alibaba_provider() -> Provider {
    Provider {
        id: "alibaba",
        service_provider_name: "Alibaba Cloud",
        name: "Alibaba Cloud",
        billing_account_prefix: "ALI-ACCT",
        invoice_issuer: "Alibaba Cloud (Singapore) Private Limited",
        publisher_name: "Alibaba Cloud",
        currency: "USD",
        resource_id_style: ResourceIdStyle::AlibabaAcs,
        services: vec![
            products::ALIBABA_ECS.tiers("ECS", "instance/", &["0.072", "0.144", "0.288"]),
            products::ALIBABA_RDS.metered("RDS", "dbinstance/", "0.22", "1.0"),
            products::ALIBABA_OSS.metered("OSS", "bucket/", "0.018", "0.5"),
            product("Function Compute", "Compute", "function", "GB-Seconds").metered(
                "FC",
                "function/",
                "0.0000167",
                "200.0",
            ),
            product("MaxCompute", "Analytics", "project", "TB")
                .metered("ODPS", "project/", "4.50", "0.002"),
        ],
        regions: vec![
            region(
                "cn-hangzhou",
                "China (Hangzhou)",
                10_000,
                vec!["cn-hangzhou-a", "cn-hangzhou-b"],
            ),
            region(
                "ap-southeast-1",
                "Singapore",
                10_200,
                vec!["ap-southeast-1a", "ap-southeast-1b"],
            ),
            region(
                "eu-central-1",
                "Germany (Frankfurt)",
                10_600,
                vec!["eu-central-1a"],
            ),
            region(
                "us-west-1",
                "US (Silicon Valley)",
                10_500,
                vec!["us-west-1a", "us-west-1b"],
            ),
        ],
    }
}

fn tencent_provider() -> Provider {
    Provider {
        id: "tencent",
        service_provider_name: "Tencent Cloud",
        name: "Tencent Cloud",
        billing_account_prefix: "TEN-ACCT",
        invoice_issuer: "Tencent Cloud International Pte. Ltd.",
        publisher_name: "Tencent Cloud",
        currency: "USD",
        resource_id_style: ResourceIdStyle::TencentQcs,
        services: vec![
            products::TENCENT_CVM.tiers("CVM", "instance/", &["0.055", "0.11", "0.22"]),
            product("TencentDB for MySQL", "Database", "dbinstance", "Hours").metered(
                "CDB",
                "dbinstance/",
                "0.18",
                "1.0",
            ),
            products::TENCENT_COS.metered("COS", "bucket/", "0.015", "0.5"),
            product("Cloud Load Balancer", "Networking", "loadbalancer", "Hours").metered(
                "CLB",
                "loadbalancer/",
                "0.02",
                "1.0",
            ),
            product("Elastic Kubernetes Service", "Compute", "cluster", "Hours")
                .metered("EKS", "cluster/", "0.09", "1.0"),
        ],
        regions: vec![
            region(
                "ap-singapore",
                "Singapore",
                10_000,
                vec!["ap-singapore-1", "ap-singapore-2"],
            ),
            region(
                "ap-hongkong",
                "Hong Kong (China)",
                10_100,
                vec!["ap-hongkong-1"],
            ),
            region(
                "ap-tokyo",
                "Tokyo",
                10_800,
                vec!["ap-tokyo-1", "ap-tokyo-2"],
            ),
            region("eu-frankfurt", "Frankfurt", 10_600, vec!["eu-frankfurt-1"]),
            region(
                "na-siliconvalley",
                "Silicon Valley",
                10_400,
                vec!["na-siliconvalley-1"],
            ),
        ],
    }
}

fn huawei_provider() -> Provider {
    Provider {
        id: "huawei",
        service_provider_name: "Huawei Cloud",
        name: "Huawei Cloud",
        billing_account_prefix: "HWC-ACCT",
        invoice_issuer: "Huawei Technologies Co., Ltd.",
        publisher_name: "Huawei Cloud",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            products::HUAWEI_ECS.tiers("ECS", "server-", &["0.068", "0.136", "0.272"]),
            product("RDS", "Database", "instance", "Hours").metered("RDS", "rds-", "0.21", "1.0"),
            products::HUAWEI_OBS.metered("OBS", "bucket-", "0.017", "0.5"),
            product("CCE", "Compute", "cluster", "Hours")
                .metered("CCE", "cluster-", "0.095", "1.0"),
            product("ModelArts", "AI and Machine Learning", "pool", "Hours")
                .metered("MA", "pool-", "2.50", "1.0"),
        ],
        regions: vec![
            region(
                "cn-north-4",
                "Beijing 4",
                10_000,
                vec!["cn-north-4a", "cn-north-4b"],
            ),
            region(
                "ap-southeast-1",
                "Singapore",
                10_300,
                vec!["ap-southeast-1a"],
            ),
            region("af-south-1", "Johannesburg", 11_000, vec!["af-south-1a"]),
        ],
    }
}

fn cloudflare_provider() -> Provider {
    Provider {
        id: "cloudflare",
        service_provider_name: "Cloudflare",
        name: "Cloudflare",
        billing_account_prefix: "CF-ACCT",
        invoice_issuer: "Cloudflare, Inc.",
        publisher_name: "Cloudflare",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            products::CLOUDFLARE_WORKERS.metered("WORKERS", "script-", "0.0000003", "500000.0"),
            products::CLOUDFLARE_CDN.metered("CDN", "zone-", "0.045", "2.0"),
            gb_month("R2", "Bucket").metered("R2", "bucket-", "0.015", "0.5"),
            products::CLOUDFLARE_DDOS.metered("DDOS", "zone-", "0.09", "1.0"),
            product("Zero Trust", "Security", "Account", "Users")
                .metered("ZT", "account-", "0.06", "20.0"),
        ],
        regions: vec![region("GLOBAL", "Global (Anycast)", 10_000, vec![])],
    }
}

fn coreweave_provider() -> Provider {
    Provider {
        id: "coreweave",
        service_provider_name: "CoreWeave",
        name: "CoreWeave",
        billing_account_prefix: "CW-ACCT",
        invoice_issuer: "CoreWeave, Inc.",
        publisher_name: "CoreWeave",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            products::COREWEAVE_CKS.with_templates(
                "CKS",
                vec![
                    resource("node-", "2.98", "4.0"),
                    resource("node-", "1.98", "4.0"),
                ],
            ),
            products::COREWEAVE_STORAGE.metered("S3", "bucket-", "0.00006", "1000.0"),
            product(
                "Managed Networking",
                "Networking",
                "Load Balancer",
                "IP-Hours",
            )
            .metered("NET", "lb-", "0.005", "50.0"),
        ],
        regions: vec![
            region(
                "US-EAST-01",
                "US East 01",
                10_000,
                vec!["US-EAST-01A", "US-EAST-02A"],
            ),
            region("EU-WEST-01", "EU West 01", 10_600, vec!["EU-WEST-01A"]),
        ],
    }
}

fn pinecone_provider() -> Provider {
    Provider {
        id: "pinecone",
        service_provider_name: "Pinecone",
        name: "Pinecone",
        billing_account_prefix: "PC-ACCT",
        invoice_issuer: "Pinecone",
        publisher_name: "Pinecone",
        currency: "USD",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            product("Pinecone Vector Search", "Databases", "Index", "Read Units")
                .metered("PC-READ", "index-", "0.000013", "8500.0"),
            product("Pinecone Index Storage", "Storage", "Index", "GB-Hours")
                .metered("PC-STORE", "index-", "0.00041", "64.0"),
        ],
        regions: vec![
            region("us-east-1", "US East", 10_000, vec![]),
            region("eu-west-1", "Europe West", 10_500, vec![]),
        ],
    }
}

fn magalu_provider() -> Provider {
    Provider {
        id: "magalu",
        service_provider_name: "Magalu Cloud",
        name: "Magalu Cloud",
        billing_account_prefix: "MGC-ACCT",
        invoice_issuer: "Magalu Cloud",
        publisher_name: "Magalu Cloud",
        currency: "BRL",
        resource_id_style: ResourceIdStyle::Plain,
        services: vec![
            product("Magalu Virtual Machines", "Compute", "Instance", "Hours").tiers(
                "MGC-VM",
                "vm-",
                &["0.184", "0.368"],
            ),
            product("Magalu Block Storage", "Storage", "Volume", "GB-Hours")
                .metered("MGC-VOL", "volume-", "0.00053", "128.0"),
        ],
        regions: vec![
            region(
                "br-se1",
                "Brazil Southeast",
                10_000,
                vec!["br-se1-a", "br-se1-b"],
            ),
            region("br-ne1", "Brazil Northeast", 10_250, vec!["br-ne1-a"]),
        ],
    }
}

/// Historical seeded order followed by opt-in providers.
pub fn provider_ids() -> Vec<&'static str> {
    providers()
        .into_iter()
        .map(|provider| provider.id)
        .collect()
}

/// Look one provider up by its `--provider` slug.
#[must_use]
pub fn provider_by_id(id: &str) -> Option<Provider> {
    providers().into_iter().find(|provider| provider.id == id)
}

/// Select providers in request order, ignoring repeated slugs.
/// An empty selection keeps the original seeded scenario, excluding opt-in providers.
///
/// # Errors
///
/// Returns an error naming the unknown slug and the known slugs.
pub fn providers_filtered(ids: &[String]) -> Result<Vec<Provider>> {
    if ids.is_empty() {
        return Ok(default_providers());
    }
    let all = providers();
    let mut selected = Vec::with_capacity(ids.len());
    for id in ids {
        let provider = all
            .iter()
            .find(|provider| provider.id == id.as_str())
            .with_context(|| {
                format!(
                    "unknown provider '{id}'; choose from {}",
                    all.iter()
                        .map(|provider| provider.id)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?
            .clone();
        if !selected
            .iter()
            .any(|chosen: &Provider| chosen.id == provider.id)
        {
            selected.push(provider);
        }
    }
    Ok(selected)
}

/// Generate billing accounts for a provider.
pub fn generate_accounts(provider: &Provider, count: usize, _rng: &mut impl Rng) -> Vec<Account> {
    let account_names = [
        "Production",
        "Staging",
        "Development",
        "Sandbox",
        "QA",
        "Data Platform",
        "ML Pipeline",
        "Shared Services",
        "Security",
        "Networking",
    ];
    let envs = ["production", "staging", "development", "sandbox"];
    let teams = [
        "platform", "backend", "frontend", "data", "ml", "devops", "security", "sre",
    ];

    (0..count)
        .map(|i| {
            let idx = i % account_names.len();
            let billing_account_id = format!("{}-{:04}", provider.billing_account_prefix, 1000 + i);
            let billing_account_name = format!("{} Account", account_names[idx]);

            let sub_accounts = if i > 0 {
                vec![SubAccount {
                    sub_account_id: format!("{billing_account_id}-sub"),
                    sub_account_name: format!("{} Workloads", account_names[idx]),
                }]
            } else {
                vec![]
            };

            let common_tags = vec![
                ("Environment", envs[i % envs.len()].to_string()),
                ("Team", teams[i % teams.len()].to_string()),
            ];

            Account {
                billing_account_id,
                billing_account_name,
                sub_accounts,
                common_tags,
            }
        })
        .collect()
}

/// Generate billing periods for a given month range.
pub fn generate_billing_periods(start: NaiveDate, months: usize) -> Vec<BillingPeriod> {
    (0..months)
        .map(|i| {
            let period_start =
                start + chrono::Months::new(u32::try_from(i).expect("months overflow"));
            let period_end =
                start + chrono::Months::new(u32::try_from(i).expect("months overflow") + 1);
            // All months before the last are "Closed", last one is "Open"
            let status = if i < months - 1 { "Closed" } else { "Open" };
            BillingPeriod {
                start: period_start,
                end: period_end,
                status,
            }
        })
        .collect()
}

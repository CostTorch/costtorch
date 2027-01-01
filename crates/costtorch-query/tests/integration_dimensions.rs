//! Comprehensive dimension integration tests.
//!
//! Tests real-world custom dimension patterns that demonstrate CostTorch's
//! dynamic grouping capabilities:
//!
//! - **Account-to-team mapping**: Rules-based grouping of billing accounts into
//!   business units, such as cost center and department
//! - **Cross-cloud normalization**: Multi-condition rules that normalize across
//!   cloud providers, map tags to teams, detect shared/untagged infrastructure
//! - **Tag-derived dimensions**: Turn any tag key into a first-class grouping
//! - **Substring / prefix / pattern matching**: Catch resources by naming convention
//! - **Exclusion rules**: Neq / `NotIn` for "everything except X" groupings
//! - **Multi-condition cost centers**: AND-conditions combining tags, providers,
//!   service categories for precise allocation
//!
//! All tests use `#[ignore]`. Run with:
//!
//! ```sh
//! DATABASE_URL=postgres://costtorch:costtorch@localhost:5433/costtorch_dev \
//!   cargo test -p costtorch-query --test integration_dimensions -- --ignored
//! ```

pub mod support;

use bigdecimal::BigDecimal;
use costtorch_core::dimension::{Dimension, DimensionRule, RuleOp};
use costtorch_core::filter::{FilterOp, FilterTree};
use costtorch_test_utils::fixtures::{CostLineRecord, rich_multi_cloud};
use costtorch_test_utils::helpers::*;
use serde_json::json;
use support::*;

// Test infrastructure

/// Run a single grouping on the standard cross-cloud fixture.
async fn cloud_costs(dimension: Dimension) -> Vec<Row> {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;
    costs_by(&mut tx, &[dimension], None).await
}

/// Each input → label pair remains a separate rule, in first-match order.
fn mapping_rules(column: &str, op: RuleOp, pairs: &[(&str, &str)]) -> Vec<DimensionRule> {
    pairs
        .iter()
        .map(|&(input, label)| when(label, column, op, input))
        .collect()
}

fn team_dimension() -> Dimension {
    custom_dim(
        "team",
        mapping_rules(
            "tag:team",
            RuleOp::Eq,
            &[
                ("platform", "Platform"),
                ("backend", "Backend"),
                ("data", "Data"),
                ("infra", "Infrastructure"),
            ],
        ),
        "Shared Infrastructure",
    )
}

fn environment_dimension() -> Dimension {
    custom_dim(
        "environment",
        mapping_rules(
            "tag:env",
            RuleOp::Eq,
            &[
                ("prod", "Production"),
                ("staging", "Staging"),
                ("dev", "Development"),
            ],
        ),
        "Unknown",
    )
}

fn passthrough(column: &str) -> DimensionRule {
    rule_from(column, vec![rc(column, RuleOp::IsNotNull, json!(null))])
}

fn service_capture(name: &str, pattern: &str) -> Dimension {
    let capture = rule_extract(
        extract_spec("service_name", pattern, 1),
        vec![rc("service_name", RuleOp::IsNotNull, json!(null))],
    );
    custom_dim(name, vec![capture], "none")
}

// Account-to-business-unit mapping

//  Map billing accounts to business units. A common pattern when you
//  want to see cost by department and each team uses its own cloud
//  account.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_aws_cost_category_by_account() {
    // Map billing accounts to a single business unit
    let rows = cloud_costs(custom_dim(
        "business_unit",
        mapping_rules(
            "billing_account_id",
            RuleOp::Eq,
            &[
                ("aws-prod", "Cloud Operations"),
                ("az-prod", "Cloud Operations"),
                ("gcp-prod", "Cloud Operations"),
            ],
        ),
        "Unassigned",
    ))
    .await;

    // All three accounts map to "Cloud Operations" → one group, total = $2600
    assert_eq!(rows.len(), 1);
    assert_cost(&rows, "business_unit", "Cloud Operations", "2600");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_aws_cost_category_multi_account_departments() {
    // Different accounts mapped to different departments
    let rows = cloud_costs(custom_dim(
        "department",
        mapping_rules(
            "billing_account_id",
            RuleOp::Eq,
            &[
                ("aws-prod", "Engineering"),
                ("az-prod", "Data Science"),
                ("gcp-prod", "Infrastructure"),
            ],
        ),
        "Shared Services",
    ))
    .await;

    assert_eq!(rows.len(), 3);
    // AWS: 500+300+200+80+40 = $1120
    assert_cost(&rows, "department", "Engineering", "1120");
    // Azure: 400+150+60+250 = $860
    assert_cost(&rows, "department", "Data Science", "860");
    // GCP: 350+180+90 = $620
    assert_cost(&rows, "department", "Infrastructure", "620");
}

// Cross-Cloud Service Normalization

//  Different cloud providers name their services differently.
//  This pattern normalizes "Amazon EC2" / "Virtual Machines" /
//  "Compute Engine" → "Compute", "Amazon RDS" / "Azure SQL Database" /
//  "Cloud SQL" → "Database", etc.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_cross_cloud_normalized_service() {
    // Normalize service names across providers into common categories
    let rows = cloud_costs(custom_dim(
        "normalized_service",
        vec![
            // Compute services across all clouds
            when("Compute", "service_name", RuleOp::StartsWith, "Amazon EC2"),
            when("Compute", "service_name", RuleOp::Eq, "Virtual Machines"),
            when("Compute", "service_name", RuleOp::Eq, "Compute Engine"),
            when("Compute", "service_name", RuleOp::Eq, "AWS Lambda"),
            when("Compute", "service_name", RuleOp::Eq, "Azure Kubernetes"),
            // Database services
            when("Database", "service_name", RuleOp::Eq, "Amazon RDS"),
            when("Database", "service_name", RuleOp::Eq, "Azure SQL Database"),
            when("Database", "service_name", RuleOp::Eq, "Cloud SQL"),
            // Storage services
            when("Storage", "service_name", RuleOp::Eq, "Amazon S3"),
            when("Storage", "service_name", RuleOp::Eq, "Blob Storage"),
            when("Storage", "service_name", RuleOp::Eq, "Cloud Storage"),
        ],
        "Other",
    ))
    .await;

    assert_eq!(
        dim_values(&rows, "normalized_service"),
        vec!["Compute", "Database", "Storage"]
    );

    // Compute: EC2(500) + EC2(300) + Lambda(40) + VM(400) + AKS(250) + CE(350) = $1840
    assert_cost(&rows, "normalized_service", "Compute", "1840");
    // Database: RDS(200) + AzureSQL(150) + CloudSQL(180) = $530
    assert_cost(&rows, "normalized_service", "Database", "530");
    // Storage: S3(80) + Blob(60) + GCS(90) = $230
    assert_cost(&rows, "normalized_service", "Storage", "230");

    assert_eq!(total_cost(&rows), BigDecimal::from(2600));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_cross_cloud_by_service_category_builtin() {
    // Simpler: just use service_category which is already normalized in FOCUS
    let rows = cloud_costs(builtin("category", "service_category")).await;

    assert_eq!(
        dim_values(&rows, "category"),
        vec!["Compute", "Database", "Storage"]
    );
    // Compute: 500+300+40+400+250+350 = $1840
    assert_cost(&rows, "category", "Compute", "1840");
}

// Team Allocation — tag-based grouping

//  Map tag:team to a dimension. Resources without a team tag
//  get classified as "Shared Infrastructure" — a fallback for
//  untagged or untaggable resources.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_team_allocation_from_tags() {
    // Tag-based team allocation, fallback = Shared Infrastructure
    let rows = cloud_costs(team_dimension()).await;

    assert_eq!(
        dim_values(&rows, "team"),
        vec![
            "Backend",
            "Data",
            "Infrastructure",
            "Platform",
            "Shared Infrastructure",
        ]
    );

    // Platform: EC2(500) + RDS(200) + AzureSQL(150) + CloudSQL(180) = $1030
    assert_cost(&rows, "team", "Platform", "1030");
    // Backend: EC2(300) + VM(400) = $700
    assert_cost(&rows, "team", "Backend", "700");
    // Data: S3(80) + Blob(60) + GCS(90) = $230
    assert_cost(&rows, "team", "Data", "230");
    // Infrastructure: CE(350) = $350
    assert_cost(&rows, "team", "Infrastructure", "350");
    // Shared: Lambda(40) + AKS(250) = $290  (no team tag)
    assert_cost(&rows, "team", "Shared Infrastructure", "290");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_team_allocation_with_cross_cloud_filter() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    let dims = [team_dimension(), builtin("provider", "provider_name")];

    // Filter: only AWS resources
    let aws_filter = cond("provider_name", FilterOp::Eq, json!("AWS"));

    let rows = costs_by(&mut tx, &dims, Some(aws_filter)).await;

    // Platform+AWS: EC2(500) + RDS(200) = $700
    assert_cost(&rows, "team", "Platform", "700");
    // Backend+AWS: EC2(300) = $300
    assert_cost(&rows, "team", "Backend", "300");
    // Data+AWS: S3(80) = $80
    assert_cost(&rows, "team", "Data", "80");
    // Shared+AWS: Lambda(40) = $40
    assert_cost(&rows, "team", "Shared Infrastructure", "40");
}

// Geography / Region mapping

//  Map provider-specific region IDs to business-friendly geographies
//  for a "Cost per Region" view.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_geography_from_region() {
    // Map regions to continents/geographies
    let rows = cloud_costs(custom_dim(
        "geography",
        vec![
            when(
                "North America",
                "region_id",
                RuleOp::In,
                json!(["us-east-1", "us-west-2", "us-central1", "eastus"]),
            ),
            when(
                "Europe",
                "region_id",
                RuleOp::In,
                json!(["eu-west-1", "westeurope", "europe-west1"]),
            ),
        ],
        "Other",
    ))
    .await;

    assert_eq!(
        dim_values(&rows, "geography"),
        vec!["Europe", "North America"]
    );

    // North America: us-east-1 rows (500+200+40) + us-west-2 (80) + us-central1 (350+180) + eastus (400+150)
    // = 740 + 80 + 530 + 550 = $1900
    assert_cost(&rows, "geography", "North America", "1900");
    // Europe: eu-west-1 (300) + westeurope (60+250) + europe-west1 (90) = $700
    assert_cost(&rows, "geography", "Europe", "700");
}

// Multi-condition rules (AND conditions)

//  Allocation rules can match on multiple conditions simultaneously.
//  E.g., provider=AWS AND service_category=Compute → "AWS Compute"
//  This tests that AND-condition rules work correctly.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_multi_condition_cost_center() {
    // Cost center based on provider + category combination
    let rows = cloud_costs(custom_dim(
        "cost_center",
        vec![
            // Platform team's compute: provider + team tag
            rule(
                "Platform Compute",
                vec![
                    rc("tag:team", RuleOp::Eq, json!("platform")),
                    rc("service_category", RuleOp::Eq, json!("Compute")),
                ],
            ),
            // Platform team's databases
            rule(
                "Platform Data",
                vec![
                    rc("tag:team", RuleOp::Eq, json!("platform")),
                    rc("service_category", RuleOp::Eq, json!("Database")),
                ],
            ),
            // Any compute on Azure
            rule(
                "Azure Compute",
                vec![
                    rc("provider_name", RuleOp::Eq, json!("Azure")),
                    rc("service_category", RuleOp::Eq, json!("Compute")),
                ],
            ),
            // Any compute on GCP
            rule(
                "GCP Compute",
                vec![
                    rc("provider_name", RuleOp::Eq, json!("GCP")),
                    rc("service_category", RuleOp::Eq, json!("Compute")),
                ],
            ),
        ],
        "Other",
    ))
    .await;

    // Platform Compute: EC2(500) — only the platform-tagged EC2 row (row 1)
    // Row 1 is platform + compute. Row 5 (Lambda) is compute but no team tag.
    assert_cost(&rows, "cost_center", "Platform Compute", "500");
    // Platform Data: RDS(200) + AzureSQL(150) + CloudSQL(180) = $530
    assert_cost(&rows, "cost_center", "Platform Data", "530");
    // Azure Compute: VM(400) + AKS(250) = $650
    // (backend VM matches "Azure Compute" because Platform Compute didn't match — backend != platform)
    assert_cost(&rows, "cost_center", "Azure Compute", "650");
    // GCP Compute: CE(350)
    assert_cost(&rows, "cost_center", "GCP Compute", "350");
    // Other: everything not matched above
    // = EC2-backend(300) + S3(80) + Lambda(40) + Blob(60) + GCS(90) = $570
    assert_cost(&rows, "cost_center", "Other", "570");
}

// Rule ordering — first match wins

//  Dimension rules evaluate top-to-bottom. If a resource matches
//  the first rule, evaluation stops. These tests verify that
//  rule ordering behaves correctly.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_first_match_wins_ordering() {
    // Broad rule first, then specific — broad should capture everything
    let rows = cloud_costs(custom_dim(
        "priority_test",
        vec![
            // This catches ALL compute rows first
            when("All Compute", "service_category", RuleOp::Eq, "Compute"),
            // This would catch EC2 specifically, but it never fires
            when("EC2 Only", "service_name", RuleOp::StartsWith, "Amazon EC2"),
        ],
        "Non-Compute",
    ))
    .await;

    // All compute rows are "All Compute", EC2-specific rule never fires
    assert_eq!(
        dim_values(&rows, "priority_test"),
        vec!["All Compute", "Non-Compute"]
    );
    // Compute total: $1840
    assert_cost(&rows, "priority_test", "All Compute", "1840");
    // Non-compute: Database + Storage = 530 + 230 = $760
    assert_cost(&rows, "priority_test", "Non-Compute", "760");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_specific_rule_first() {
    // Specific rule first — EC2 gets its own bucket
    let rows = cloud_costs(custom_dim(
        "priority_test",
        vec![
            // EC2 specifically → its own bucket
            when("EC2", "service_name", RuleOp::StartsWith, "Amazon EC2"),
            // All other compute
            when("Other Compute", "service_category", RuleOp::Eq, "Compute"),
        ],
        "Non-Compute",
    ))
    .await;

    assert_eq!(
        dim_values(&rows, "priority_test"),
        vec!["EC2", "Non-Compute", "Other Compute"]
    );
    // EC2: rows 1+2 = 500+300 = $800
    assert_cost(&rows, "priority_test", "EC2", "800");
    // Other Compute: Lambda(40) + VM(400) + AKS(250) + CE(350) = $1040
    assert_cost(&rows, "priority_test", "Other Compute", "1040");
    // Non-Compute: Database+Storage = 530+230 = $760
    assert_cost(&rows, "priority_test", "Non-Compute", "760");
}

// Environment dimension with tag:env

//  Group by environment using the env tag. Tests the common pattern
//  of viewing cost by prod/staging/dev across all providers.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_environment_from_tag() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    // Use tag:env directly as a dimension (shorthand)
    let spec = monthly_spec(SEPTEMBER_2024, &["tag:env"], &["effective_cost"]);
    let rows = execute_query(&mut tx, &spec, &[]).await;

    assert_eq!(dim_values(&rows, "tag:env"), vec!["dev", "prod", "staging"]);

    // prod: EC2(500) + EC2(300) + RDS(200) + Lambda(40) + VM(400) + AzureSQL(150) + AKS(250) + CE(350) + CloudSQL(180) = $2370
    assert_cost(&rows, "tag:env", "prod", "2370");
    // staging: S3(80) + GCS(90) = $170
    assert_cost(&rows, "tag:env", "staging", "170");
    // dev: Blob(60) = $60
    assert_cost(&rows, "tag:env", "dev", "60");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_environment_custom_with_fallback() {
    // A custom environment dimension normalizes tag values.
    let rows = cloud_costs(environment_dimension()).await;

    assert_eq!(
        dim_values(&rows, "environment"),
        vec!["Development", "Production", "Staging"]
    );
    assert_cost(&rows, "environment", "Production", "2370");
}

// Contains / wildcard matching — provider-specific service detection

//  Use RuleOp::Contains to match services by substring. Useful when
//  you want to group "all database-like services" without knowing
//  every provider's naming convention.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_contains_substring_matching() {
    // Match any service with "SQL" in the name → databases
    let rows = cloud_costs(custom_dim(
        "service_type",
        mapping_rules(
            "service_name",
            RuleOp::Contains,
            &[
                ("SQL", "Database"),
                ("RDS", "Database"),
                ("Storage", "Object Storage"),
                ("Kubernetes", "Kubernetes"),
            ],
        ),
        "Other",
    ))
    .await;

    assert_eq!(
        dim_values(&rows, "service_type"),
        vec!["Database", "Kubernetes", "Object Storage", "Other"]
    );

    // Database: RDS(200) + AzureSQL(150) + CloudSQL(180) = $530
    // (RDS matches the "RDS" rule, AzureSQL and CloudSQL match "SQL")
    assert_cost(&rows, "service_type", "Database", "530");
    // Object Storage: S3(80) doesn't match "Storage", but Blob Storage(60) and Cloud Storage(90) do
    // Actually: "Amazon S3" doesn't contain "Storage", but "Blob Storage" and "Cloud Storage" do
    assert_cost(&rows, "service_type", "Object Storage", "150"); // Blob(60) + GCS(90)
    // Kubernetes: AKS(250)
    assert_cost(&rows, "service_type", "Kubernetes", "250");
}

// EndsWith / StartsWith — provider-specific resource ID patterns

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_starts_with_service_prefix() {
    // Group services by provider prefix (Amazon*, Azure*, Cloud*)
    let rows = cloud_costs(custom_dim(
        "provider_service_family",
        mapping_rules(
            "service_name",
            RuleOp::StartsWith,
            &[
                ("Amazon", "AWS Services"),
                ("AWS", "AWS Services"),
                ("Azure", "Azure Services"),
                ("Cloud", "GCP Services"),
                ("Compute Engine", "GCP Services"),
            ],
        ),
        "Other",
    ))
    .await;

    assert_eq!(
        dim_values(&rows, "provider_service_family"),
        vec!["AWS Services", "Azure Services", "GCP Services", "Other"]
    );

    // AWS: EC2(500+300) + RDS(200) + S3(80) + Lambda(40) = $1120
    assert_cost(&rows, "provider_service_family", "AWS Services", "1120");
    // Azure: AzureSQL(150) + AKS(250) = $400  ("Virtual Machines" and "Blob Storage" don't start with "Azure")
    assert_cost(&rows, "provider_service_family", "Azure Services", "400");
    // GCP: CE(350) + CloudSQL(180) + GCS(90) = $620
    assert_cost(&rows, "provider_service_family", "GCP Services", "620");
    // Other: VM(400) + Blob(60) = $460 ("Virtual Machines" and "Blob Storage" don't match any prefix)
    assert_cost(&rows, "provider_service_family", "Other", "460");
}

// Combined: custom dimension + builtin + tag (three-way group-by)

//  A real dashboard would show cost by environment × team × provider.
//  This verifies that mixing custom, builtin, and tag dimensions works.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_mixed_types_three_way_groupby() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    let dims = [
        builtin("provider", "provider_name"),
        environment_dimension(),
    ];

    let rows = costs_by(&mut tx, &dims, None).await;

    // 3 providers × 3 envs (but not all combinations exist)
    // Total is still $2600 across all rows
    assert_eq!(total_cost(&rows), BigDecimal::from(2600));

    // Find AWS + Production
    assert_cost_at(
        &rows,
        &[("provider", "AWS"), ("environment", "Production")],
        "1040",
    );
}

// Dynamic definitions — same query, different dimension definitions

//  The user can pass different dimension definitions at query time
//  without storing them in the database. This tests that the same
//  data produces different groupings depending on the definitions
//  passed to compile_query.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_dynamic_different_definitions_same_data() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    // Definition A: team-based allocation
    let dims_team = vec![custom_dim(
        "grouping",
        vec![
            when(
                "Engineering",
                "tag:team",
                RuleOp::In,
                json!(["platform", "backend", "infra"]),
            ),
            when("Data Team", "tag:team", RuleOp::Eq, "data"),
        ],
        "Shared",
    )];

    // Definition B: environment-based allocation
    let dims_env = vec![custom_dim(
        "grouping",
        vec![
            when("Production", "tag:env", RuleOp::Eq, "prod"),
            when(
                "Non-Production",
                "tag:env",
                RuleOp::In,
                json!(["staging", "dev"]),
            ),
        ],
        "Unclassified",
    )];

    let rows_team = costs_by(&mut tx, &dims_team, None).await;
    let rows_env = costs_by(&mut tx, &dims_env, None).await;

    // Team grouping: Eng + Data + Shared
    assert_eq!(
        dim_values(&rows_team, "grouping"),
        vec!["Data Team", "Engineering", "Shared"]
    );
    // Engineering: platform(500+200+150+180) + backend(300+400) + infra(350) = $2080
    assert_cost(&rows_team, "grouping", "Engineering", "2080");
    // Data Team: data(80+60+90) = $230
    assert_cost(&rows_team, "grouping", "Data Team", "230");
    // Shared: Lambda(40) + AKS(250) = $290
    assert_cost(&rows_team, "grouping", "Shared", "290");

    // Env grouping: Prod + Non-Prod + Unclassified
    assert_eq!(
        dim_values(&rows_env, "grouping"),
        vec!["Non-Production", "Production"]
    );
    // No "Unclassified" — all rows have env tags
    assert_cost(&rows_env, "grouping", "Production", "2370");
    assert_cost(&rows_env, "grouping", "Non-Production", "230"); // staging(80+90) + dev(60)

    // Both should sum to the same total
    assert_eq!(total_cost(&rows_team), total_cost(&rows_env));
}

// Neq / NotIn — exclusion rules

//  Use Neq and NotIn to create "everything except X" groupings.
//  E.g., "Non-Compute" cost center.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_neq_and_not_in_exclusion() {
    let rows = cloud_costs(custom_dim(
        "compute_type",
        vec![
            // All compute that is NOT AWS
            rule(
                "Non-AWS Compute",
                vec![
                    rc("service_category", RuleOp::Eq, json!("Compute")),
                    rc("provider_name", RuleOp::Neq, json!("AWS")),
                ],
            ),
            // AWS compute that is not in us-east-1
            rule(
                "AWS Non-US-East Compute",
                vec![
                    rc("service_category", RuleOp::Eq, json!("Compute")),
                    rc("provider_name", RuleOp::Eq, json!("AWS")),
                    rc("region_id", RuleOp::NotIn, json!(["us-east-1"])),
                ],
            ),
        ],
        "Everything Else",
    ))
    .await;

    // Non-AWS Compute: VM(400) + AKS(250) + CE(350) = $1000
    assert_cost(&rows, "compute_type", "Non-AWS Compute", "1000");
    // AWS Non-US-East Compute: EC2-eu-west-1(300)
    assert_cost(&rows, "compute_type", "AWS Non-US-East Compute", "300");
    // Everything Else: EC2-us-east(500) + RDS(200) + S3(80) + Lambda(40) + AzureSQL(150)
    //                  + Blob(60) + CloudSQL(180) + GCS(90) = $1300
    assert_cost(&rows, "compute_type", "Everything Else", "1300");
}

// Like pattern — flexible matching for service name patterns

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_like_pattern_matching() {
    // Use Like to catch "Amazon %" pattern
    let rows = cloud_costs(custom_dim(
        "vendor_service",
        vec![
            when("Amazon Services", "service_name", RuleOp::Like, "Amazon %"),
            when("Azure Services", "service_name", RuleOp::Like, "Azure %"),
        ],
        "Other",
    ))
    .await;

    // Amazon Services: EC2(500+300) + RDS(200) + S3(80) = $1080
    assert_cost(&rows, "vendor_service", "Amazon Services", "1080");
    // Azure Services: AzureSQL(150) + AKS(250) = $400
    assert_cost(&rows, "vendor_service", "Azure Services", "400");
    // Other: Lambda(40) + VM(400) + Blob(60) + CE(350) + CloudSQL(180) + GCS(90) = $1120
    assert_cost(&rows, "vendor_service", "Other", "1120");
}

// Empty rules — fallback only

//  A dimension with no rules should assign everything to the fallback.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_empty_rules_uses_fallback() {
    let rows = cloud_costs(custom_dim("everything", vec![], "Total")).await;

    assert_eq!(rows.len(), 1);
    assert_cost(&rows, "everything", "Total", "2600");
}

// Environment Dimension — inconsistent tagging

//  In practice, resources use different tag values for the same concept.
//  Some use env=prod, others env=production, others prd. The `In` operator
//  lets a single rule accept multiple aliases, normalizing them to one
//  canonical value.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_environment_with_inconsistent_tags() {
    // Normalize inconsistent tag values to canonical environment names:
    // Rule 1: tag:env equals any of (prod, production, prd) → Production
    // Rule 2: tag:env equals any of (staging, stage, stg) → Staging
    // Rule 3: tag:env equals any of (dev, development, devel) → Development
    // Default: Untagged
    let rows = cloud_costs(custom_dim(
        "environment",
        vec![
            when(
                "Production",
                "tag:env",
                RuleOp::In,
                json!(["prod", "production", "prd"]),
            ),
            when(
                "Staging",
                "tag:env",
                RuleOp::In,
                json!(["staging", "stage", "stg"]),
            ),
            when(
                "Development",
                "tag:env",
                RuleOp::In,
                json!(["dev", "development", "devel"]),
            ),
        ],
        "Untagged",
    ))
    .await;

    // All rows have env tags in our data, so no Untagged group
    assert_eq!(
        dim_values(&rows, "environment"),
        vec!["Development", "Production", "Staging"]
    );

    // Production: rows with env=prod: 500+300+200+40+400+150+250+350+180 = $2370
    assert_cost(&rows, "environment", "Production", "2370");
    // Staging: rows with env=staging: 80+90 = $170
    assert_cost(&rows, "environment", "Staging", "170");
    // Development: rows with env=dev: 60 = $60
    assert_cost(&rows, "environment", "Development", "60");
    // Verify total
    assert_eq!(total_cost(&rows), BigDecimal::from(2600));
}

// Taggable vs Untaggable classification

//  Classifies resources as "Taggable" or "Untaggable" based on whether
//  they carry a known team tag. Resources without supported tags use the
//  fallback value.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_taggable_vs_untaggable() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    let dims = [custom_dim(
        "taggability",
        vec![when("Taggable", "tag:team", RuleOp::Neq, "__none__")],
        "Untaggable",
    )];

    let rows = costs_by(&mut tx, &dims, None).await;

    // Missing team tags yield SQL NULL, so != '__none__' falls through
    // to the fallback for Lambda and AKS just like explicit membership.
    assert_cost(&rows, "taggability", "Taggable", "2310");
    assert_cost(&rows, "taggability", "Untaggable", "290");

    // Alternative: use a custom dim that checks for known team values
    let dims2 = vec![custom_dim(
        "taggability",
        vec![when(
            "Taggable",
            "tag:team",
            RuleOp::In,
            json!(["platform", "backend", "data", "infra"]),
        )],
        "Untaggable",
    )];

    let rows2 = costs_by(&mut tx, &dims2, None).await;

    assert_eq!(
        dim_values(&rows2, "taggability"),
        vec!["Taggable", "Untaggable"]
    );

    // Taggable: all rows with a team tag
    // platform(500+200+150+180) + backend(300+400) + data(80+60+90) + infra(350) = $2310
    assert_cost(&rows2, "taggability", "Taggable", "2310");
    // Untaggable: Lambda(40) + AKS(250) = $290
    assert_cost(&rows2, "taggability", "Untaggable", "290");
}

// Shared Cost Identification

//  Identify shared/infrastructure costs that need allocation.
//  Combine a custom dimension with a filter to isolate the shared
//  cost pool — resources that aren't tagged to a specific team
//  but still need to be allocated.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_shared_cost_identification() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    // Identify "shared database infrastructure" — databases without a team tag
    // Identify shared costs that need allocation
    let dims = [custom_dim(
        "cost_owner",
        vec![
            // Platform-owned: databases tagged to platform team
            rule(
                "Platform",
                vec![
                    rc("service_category", RuleOp::Eq, json!("Database")),
                    rc("tag:team", RuleOp::Eq, json!("platform")),
                ],
            ),
            // Shared: databases with no team tag (no matching rule)
        ],
        "Shared Infrastructure",
    )];

    // Filter to only database costs
    let db_filter = cond("service_category", FilterOp::Eq, json!("Database"));

    let rows = costs_by(&mut tx, &dims, Some(db_filter)).await;

    // Platform databases: RDS(200) + AzureSQL(150) + CloudSQL(180) = $530
    assert_cost(&rows, "cost_owner", "Platform", "530");

    // Shared Infrastructure: databases not tagged to platform
    // (none in our data — all DBs have team=platform)
    // Total should be just the platform amount
    assert_eq!(total_cost(&rows), BigDecimal::from(530));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_shared_untagged_infrastructure() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    // Identify untaggable shared infrastructure
    // Compute resources without a team tag → "Shared Infra"
    let dims = [custom_dim(
        "ownership",
        vec![
            // Tagged compute → keep team name
            when("Team: Platform", "tag:team", RuleOp::Eq, "platform"),
            when("Team: Backend", "tag:team", RuleOp::Eq, "backend"),
            when("Team: Infra", "tag:team", RuleOp::Eq, "infra"),
            when("Team: Data", "tag:team", RuleOp::Eq, "data"),
        ],
        "Shared Infrastructure",
    )];

    // Only compute resources
    let compute_filter = cond("service_category", FilterOp::Eq, json!("Compute"));

    let rows = costs_by(&mut tx, &dims, Some(compute_filter)).await;

    assert_eq!(
        dim_values(&rows, "ownership"),
        vec![
            "Shared Infrastructure",
            "Team: Backend",
            "Team: Infra",
            "Team: Platform",
        ]
    );

    // Platform compute: EC2(500)
    assert_cost(&rows, "ownership", "Team: Platform", "500");
    // Backend compute: EC2-eu(300) + VM(400) = $700
    assert_cost(&rows, "ownership", "Team: Backend", "700");
    // Infra compute: CE(350)
    assert_cost(&rows, "ownership", "Team: Infra", "350");
    // Shared: Lambda(40) + AKS(250) = $290 (no team tag)
    assert_cost(&rows, "ownership", "Shared Infrastructure", "290");

    // Total compute: 1840
    assert_eq!(total_cost(&rows), BigDecimal::from(1840));
}

// Cost Elasticity classification

//  Map service categories to business-relevant elasticity classes.
//  Storage → Fixed, Compute → Variable, everything else → Other.
//  Demonstrates how FOCUS columns can be remapped into higher-level
//  business groupings.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_elasticity_classification() {
    let rows = cloud_costs(custom_dim(
        "elasticity",
        vec![
            when("Fixed", "service_category", RuleOp::Eq, "Storage"),
            when("Variable", "service_category", RuleOp::Eq, "Compute"),
        ],
        "Other",
    ))
    .await;

    assert_eq!(
        dim_values(&rows, "elasticity"),
        vec!["Fixed", "Other", "Variable"]
    );

    // Fixed (Storage): 80+60+90 = $230
    assert_cost(&rows, "elasticity", "Fixed", "230");
    // Variable (Compute): 500+300+40+400+250+350 = $1840
    assert_cost(&rows, "elasticity", "Variable", "1840");
    // Other (Database): 200+150+180 = $530
    assert_cost(&rows, "elasticity", "Other", "530");
}

// Dimension + filter combination — scoped allocation views

//  Apply a dimension within a filtered scope: filter to a specific
//  provider AND group by a custom dimension, answering questions like
//  "show me environment allocation for AWS only".

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_filtered_scope_per_provider() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    let dims = [
        builtin("provider", "provider_name"),
        custom_dim(
            "environment",
            vec![
                when("Production", "tag:env", RuleOp::Eq, "prod"),
                when("Staging", "tag:env", RuleOp::In, json!(["staging", "dev"])),
            ],
            "Untagged",
        ),
    ];

    // Filter: only AWS
    let rows = costs_by(
        &mut tx,
        &dims,
        Some(cond("provider_name", FilterOp::Eq, json!("AWS"))),
    )
    .await;

    // All rows should be AWS
    assert!(rows.iter().all(|r| str_val(r, "provider") == Some("AWS")));

    // AWS Production: EC2(500) + EC2-eu(300) + RDS(200) + Lambda(40) = $1040
    assert_cost_at(
        &rows,
        &[("provider", "AWS"), ("environment", "Production")],
        "1040",
    );

    // AWS Staging: S3(80)
    assert_cost(&rows, "environment", "Staging", "80");

    // Total AWS: $1120
    assert_eq!(total_cost(&rows), BigDecimal::from(1120));
}

// Multi-level group-by — hierarchy drill-down

//  Simulate an Environment and Service hierarchy.
//  by grouping on two dimensions at once: the parent first, then
//  the child. Enables drill-down views like "Production → EC2".

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_hierarchy_env_then_service() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;

    let dims = [
        custom_dim(
            "environment",
            vec![
                when("Production", "tag:env", RuleOp::Eq, "prod"),
                when(
                    "Non-Production",
                    "tag:env",
                    RuleOp::In,
                    json!(["staging", "dev"]),
                ),
            ],
            "Untagged",
        ),
        builtin("service", "service_name"),
    ];

    let rows = costs_by(&mut tx, &dims, None).await;

    // Production services: EC2, RDS, Lambda, VM, AzureSQL, AKS, CE, CloudSQL
    assert_eq!(
        rows.iter()
            .filter(|r| str_val(r, "environment") == Some("Production"))
            .count(),
        8
    );

    // Production EC2: 500+300 = $800
    assert_cost_at(
        &rows,
        &[("environment", "Production"), ("service", "Amazon EC2")],
        "800",
    );

    // Non-Production services: S3, Blob, GCS
    assert_eq!(
        rows.iter()
            .filter(|r| str_val(r, "environment") == Some("Non-Production"))
            .count(),
        3
    );

    // Non-Production S3: $80
    assert_cost_at(
        &rows,
        &[("environment", "Non-Production"), ("service", "Amazon S3")],
        "80",
    );
}

// Custom rule outputs and operators

//  These tests cover output precedence, rule operators, and parameterized
//  regular expressions against live data.

/// The two services without a team (Lambda and AKS) are both tagged `env=prod`.
#[track_caller]
fn assert_team_costs(rows: &[Row], dimension: &str, without_team: &str) {
    assert_eq!(rows.len(), 5, "{dimension}: {rows:?}");
    for (label, cost) in [
        ("platform", "1030"),
        ("backend", "700"),
        ("data", "230"),
        ("infra", "350"),
        (without_team, "290"),
    ] {
        assert_cost(rows, dimension, label, cost);
    }
    assert_eq!(total_cost(rows), BigDecimal::from(2600));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_value_from_coalesce_precedence() {
    // Prefer team over environment, even on rows carrying both tags.
    let rows = cloud_costs(custom_dim(
        "owner",
        vec![passthrough("tag:team"), passthrough("tag:env")],
        "unknown",
    ))
    .await;
    assert_team_costs(&rows, "owner", "prod");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_regex_condition_groups_by_pattern() {
    // RuleOp::Regex uses a bound PostgreSQL regular expression.
    let rows = cloud_costs(custom_dim(
        "vendor",
        vec![
            when("AWS", "service_name", RuleOp::Regex, "^(Amazon|AWS) "),
            when("Azure", "service_name", RuleOp::Regex, "^Azure "),
        ],
        "Other",
    ))
    .await;

    assert_eq!(dim_values(&rows, "vendor"), vec!["AWS", "Azure", "Other"]);
    // AWS-family: Amazon EC2(500+300) + Amazon RDS(200) + Amazon S3(80) + AWS Lambda(40) = $1120
    assert_cost(&rows, "vendor", "AWS", "1120");
    // Azure-family: Azure SQL(150) + Azure Kubernetes(250) = $400
    assert_cost(&rows, "vendor", "Azure", "400");
    // Other: VM(400) + Blob(60) + CE(350) + CloudSQL(180) + GCS(90) = $1080
    assert_cost(&rows, "vendor", "Other", "1080");
    assert_eq!(total_cost(&rows), BigDecimal::from(2600));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dim_extract_first_word_from_service_name() {
    // Extract the first word of service_name via capture group 1. The pattern
    // is bind-parameterized; the column expression is resolved + validated.
    let rows = cloud_costs(service_capture("brand", "^([A-Za-z]+)")).await;

    assert_eq!(
        dim_values(&rows, "brand"),
        vec![
            "AWS", "Amazon", "Azure", "Blob", "Cloud", "Compute", "Virtual"
        ]
    );
    // Amazon: EC2(500+300) + RDS(200) + S3(80) = $1080
    assert_cost(&rows, "brand", "Amazon", "1080");
    // AWS: Lambda(40)
    assert_cost(&rows, "brand", "AWS", "40");
    // Virtual: VM(400)
    assert_cost(&rows, "brand", "Virtual", "400");
    // Azure: AzureSQL(150) + AKS(250) = $400
    assert_cost(&rows, "brand", "Azure", "400");
    // Blob: 60
    assert_cost(&rows, "brand", "Blob", "60");
    // Compute: CE(350)
    assert_cost(&rows, "brand", "Compute", "350");
    // Cloud: CloudSQL(180) + GCS(90) = $270
    assert_cost(&rows, "brand", "Cloud", "270");
    assert_eq!(total_cost(&rows), BigDecimal::from(2600));
}

// Compare grouped spend against an independent, ungrouped query over the
// same transaction. Bucket checks also catch offsetting allocation errors.
async fn grand_total(tx: &mut sqlx::PgConnection, filters: Option<FilterTree>) -> BigDecimal {
    let rows = costs_by(tx, &[], filters).await;
    total_cost(&rows)
}

async fn reconciled_cloud_costs(dimensions: &[Dimension]) -> Vec<Row> {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;
    let total = grand_total(&mut tx, None).await;
    assert_eq!(total, BigDecimal::from(2600), "seed grand total");
    let rows = costs_by(&mut tx, dimensions, None).await;
    assert_eq!(
        total_cost(&rows),
        total,
        "grouped by {dimensions:?}: {rows:?}"
    );
    rows
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_reconcile_value_from_no_leak_no_double_count() {
    let dim = custom_dim("team", vec![passthrough("tag:team")], "Unallocated");
    let rows = reconciled_cloud_costs(&[dim]).await;
    assert_team_costs(&rows, "team", "Unallocated");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_reconcile_static_rules_with_fallback() {
    // Static value rules must preserve the original buckets, including
    // storage spend that reaches the fallback.
    let name = "category_bucket";
    let dim = custom_dim(
        name,
        vec![
            when("Compute", "service_category", RuleOp::Eq, "Compute"),
            when("Database", "service_category", RuleOp::Eq, "Database"),
        ],
        "Other",
    );
    let rows = reconciled_cloud_costs(&[dim]).await;
    assert_eq!(rows.len(), 3, "{name}: {rows:?}");
    assert_cost(&rows, name, "Compute", "1840");
    assert_cost(&rows, name, "Database", "530");
    assert_cost(&rows, name, "Other", "230");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_reconcile_multi_dimension_matrix_no_double_count() {
    // Each cost line must appear in exactly one (team, env) cell.
    let team = custom_dim("team", vec![passthrough("tag:team")], "Unallocated");
    let env = custom_dim("env", vec![passthrough("tag:env")], "Unknown");
    let rows = reconciled_cloud_costs(&[team, env]).await;

    assert_eq!(rows.len(), 6, "{rows:?}");
    for (team, env, expected) in [
        ("platform", "prod", "1030"),
        ("backend", "prod", "700"),
        ("data", "staging", "170"),
        ("data", "dev", "60"),
        ("infra", "prod", "350"),
        ("Unallocated", "prod", "290"),
    ] {
        assert_cost_at(&rows, &[("team", team), ("env", env)], expected);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_reconcile_overlapping_rules_first_match_wins() {
    // AWS production rows match the first two rules; only the first may win.
    let dim = custom_dim(
        "tier",
        vec![
            rule(
                "AWS-Prod",
                vec![
                    rc("provider_name", RuleOp::Eq, json!("AWS")),
                    rc("tag:env", RuleOp::Eq, json!("prod")),
                ],
            ),
            // Overlaps: also matches every AWS row (incl. the AWS-Prod ones above).
            when("AWS-Other", "provider_name", RuleOp::Eq, "AWS"),
            when("Non-AWS", "provider_name", RuleOp::Neq, "AWS"),
        ],
        "Unspecified",
    );
    let rows = reconciled_cloud_costs(&[dim]).await;
    // First-match-wins is observable: AWS-prod rows are in AWS-Prod, NOT AWS-Other.
    assert_cost(&rows, "tier", "AWS-Prod", "1040");
    // AWS-Other = the AWS row that ISN'T env=prod → S3 staging ($80).
    assert_cost(&rows, "tier", "AWS-Other", "80");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_reconcile_negative_costs_credits_net_correctly() {
    // Custom seed: rich_multi_cloud PLUS a platform-team credit (-$40). Real
    // cloud bills carry credits/refunds as negative line items; a team's net
    // cost is usage minus credits.
    let mut records = rich_multi_cloud();
    records.push(
        CostLineRecord::new()
            .provider("AWS")
            .account("aws-prod")
            .period("2024-09-01 00:00:00", "2024-10-01 00:00:00")
            .service("Amazon EC2")
            .service_category("Compute")
            .region("us-east-1")
            .resource_id("credit-001")
            .charge_category("Credit")
            .charge_class("Correction")
            .effective_cost("-40.00")
            .billed_cost("-40.00")
            .tag("env", "prod")
            .tag("team", "platform")
            .build(),
    );
    let mut tx = seeded_tx(&records).await;

    let total = grand_total(&mut tx, None).await;
    assert_eq!(
        total,
        BigDecimal::from(2560),
        "credit should reduce grand total to 2560"
    );

    let dim = custom_dim("team", vec![passthrough("tag:team")], "Unallocated");
    let rows = costs_by(&mut tx, &[dim], None).await;

    assert_eq!(
        total_cost(&rows),
        total,
        "reconciliation must hold with negative line items present"
    );
    // The credit reduces platform spend from 1030 to 990.
    assert_cost(&rows, "team", "platform", "990");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_reconcile_value_from_with_filter() {
    let mut tx = seeded_tx(&rich_multi_cloud()).await;
    let global = grand_total(&mut tx, None).await;

    // A filtered dimension must reconcile to the filtered total.
    let compute_filter = cond("service_category", FilterOp::Eq, json!("Compute"));
    let filtered_total = grand_total(&mut tx, Some(compute_filter.clone())).await;
    assert_eq!(filtered_total, BigDecimal::from(1840));
    assert!(filtered_total < global, "sanity: filtered < global");

    let dim = custom_dim("team", vec![passthrough("tag:team")], "Unallocated");
    let rows = costs_by(&mut tx, &[dim], Some(compute_filter)).await;

    assert_eq!(
        total_cost(&rows),
        filtered_total,
        "value_from + filter must reconcile to the FILTERED total"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_reconcile_extract_no_match_via_null_bucket() {
    // A non-null service name satisfies the rule even when capture fails.
    // Unmatched spend must group under SQL NULL, not the "none" fallback.
    for (name, pattern, label, captured, unmatched) in [
        ("az_prefix", r"^(Azure\w*)", "Azure", "400", 2200),
        ("brand", r"^(Amazon)\w*", "Amazon", "1080", 1520),
    ] {
        let rows = reconciled_cloud_costs(&[service_capture(name, pattern)]).await;
        assert_eq!(rows.len(), 2, "{pattern}: {rows:?}");
        assert_cost(&rows, name, label, captured);
        let null_bucket = rows
            .iter()
            .find(|row| row[name].is_null())
            .unwrap_or_else(|| panic!("missing NULL bucket for {pattern}: {rows:?}"));
        assert_eq!(
            json_cost(null_bucket, "effective_cost"),
            BigDecimal::from(unmatched),
            "{pattern}"
        );
    }
}

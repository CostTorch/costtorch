//! Integration tests for allocation and multi-currency features.
//!
//! Tests two FOCUS 1.3 capabilities:
//!
//! - **Cost allocation**: `AllocatedResourceId`, `AllocatedResourceName`,
//!   `AllocatedMethodId` — tracking how shared costs are distributed
//! - **Multi-currency**: `PricingCurrency`, `PricingCurrencyEffectiveCost` —
//!   handling costs across currencies, such as AWS in USD and Alibaba in CNY
//!
//! All tests use `#[ignore]`. Run with:
//!
//! ```sh
//! DATABASE_URL=postgres://costtorch:costtorch@localhost:5433/costtorch_test \
//!   cargo test -p costtorch-query --test integration_allocation -- --ignored
//! ```

pub mod support;

use bigdecimal::BigDecimal;
use costtorch_core::dimension::{Dimension, QuerySpec, RuleOp};
use costtorch_core::filter::{FilterOp, FilterTree};
use costtorch_test_utils::fixtures::multicurrency_allocation_data;
use costtorch_test_utils::helpers::*;
use serde_json::json;
use support::*;

// ═══════════════════════════════════════════════════════════════════════
// Test infrastructure
// ═══════════════════════════════════════════════════════════════════════

async fn allocation_costs(dims: &[Dimension], filters: Option<FilterTree>) -> Vec<Row> {
    let mut tx = seeded_tx(&multicurrency_allocation_data()).await;
    costs_by(&mut tx, dims, filters).await
}

// ═══════════════════════════════════════════════════════════════════════
//
//  PART 1: Multi-currency queries
//
//  AWS costs in USD, Alibaba Cloud costs in CNY. The pricing_currency
//  column lets you separate costs by currency. The pricing_currency
//  effective_cost gives the original cost in the pricing currency.
//
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_multicurrency_group_by_pricing_currency() {
    let dims = [builtin("pricing_currency", "pricing_currency")];

    let rows = allocation_costs(&dims, None).await;

    assert_eq!(rows.len(), 2);

    // USD: AWS 500+300+200+80+40 = $1120
    assert_cost(&rows, "pricing_currency", "USD", "1120");

    // CNY: Alibaba 2000+1500+800+300+1800+600+400 = ¥7400
    assert_cost(&rows, "pricing_currency", "CNY", "7400");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_multicurrency_filter_by_currency() {
    let dims = [builtin("provider", "provider_name")];

    // Only show CNY costs (Alibaba Cloud)
    let cny_filter = cond("pricing_currency", FilterOp::Eq, json!("CNY"));

    let rows = allocation_costs(&dims, Some(cny_filter)).await;

    // Only Alibaba rows (all CNY)
    assert_eq!(rows.len(), 1);
    assert_cost(&rows, "provider", "Alibaba", "7400");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_multicurrency_provider_and_currency_cross_breakdown() {
    let dims = [
        builtin("provider", "provider_name"),
        builtin("pricing_currency", "pricing_currency"),
    ];

    let rows = allocation_costs(&dims, None).await;

    // AWS→USD, Alibaba→CNY (each provider uses one currency in this dataset)
    assert_eq!(rows.len(), 2);

    assert_cost(&rows, "provider", "AWS", "1120");

    assert_cost(&rows, "provider", "Alibaba", "7400");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_multicurrency_service_category_by_currency() {
    let dims = [
        builtin("pricing_currency", "pricing_currency"),
        builtin("category", "service_category"),
    ];

    let rows = allocation_costs(&dims, None).await;

    // USD+Compute, USD+Database, USD+Storage, CNY+Compute, CNY+Database, CNY+Storage
    assert_eq!(rows.len(), 6);

    // CNY Compute: ECS(2000+1500+600) + ACK(1800) + SLB(400) = ¥6300
    assert_cost_at(
        &rows,
        &[("pricing_currency", "CNY"), ("category", "Compute")],
        "6300",
    );

    // USD Compute: EC2(500+300) + Lambda(40) = $840
    assert_cost_at(
        &rows,
        &[("pricing_currency", "USD"), ("category", "Compute")],
        "840",
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_multicurrency_distinct_pricing_currency() {
    let mut tx = seeded_tx(&multicurrency_allocation_data()).await;
    let dims = vec![builtin("pricing_currency", "pricing_currency")];

    let rows = execute_query(
        &mut tx,
        &QuerySpec {
            distinct: true,
            ..monthly_spec(SEPTEMBER_2024, &["pricing_currency"], &[])
        },
        &dims,
    )
    .await;

    // Only 2 distinct currencies: CNY, USD
    assert_eq!(dim_values(&rows, "pricing_currency"), vec!["CNY", "USD"]);
    assert_eq!(rows.len(), 2);
}

// ═══════════════════════════════════════════════════════════════════════
//
//  PART 2: Cost allocation queries
//
//  Shared infrastructure costs on Alibaba Cloud (ACK cluster, SLB,
//  shared ECS) have allocated_resource_id and allocated_method_id
//  set, indicating how the cost was distributed. Direct costs (AWS)
//  have no allocation fields.
//
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_allocation_group_by_allocated_resource() {
    let dims = [builtin("allocated_resource", "allocated_resource_id")];

    // Filter to only Alibaba CNY costs with allocation data
    let filter = cond("pricing_currency", FilterOp::Eq, json!("CNY"));

    let rows = allocation_costs(&dims, Some(filter)).await;

    // Allocated resources: ecs-web-01, ecs-api-01, rds-main, ack-prod, ecs-shared, slb-prod
    // Plus unallocated OSS (no allocated_resource_id → NULL group)
    assert_eq!(rows.len(), 7);

    // ecs-web-01: ¥2000
    assert_cost(&rows, "allocated_resource", "ecs-web-01", "2000");

    // ack-prod: ¥1800
    assert_cost(&rows, "allocated_resource", "ack-prod", "1800");

    // rds-main: ¥800
    assert_cost(&rows, "allocated_resource", "rds-main", "800");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_allocation_group_by_method() {
    let dims = [builtin("method", "allocated_method_id")];

    // Only Alibaba costs
    let filter = cond("provider_name", FilterOp::Eq, json!("Alibaba"));

    let rows = allocation_costs(&dims, Some(filter)).await;

    // Three groups: "proportional", "even", NULL (OSS has no allocation)
    assert_eq!(rows.len(), 3);

    // proportional: ecs-web-01(2000) + ecs-api-01(1500) + rds-main(800) = ¥4300
    assert_cost(&rows, "method", "proportional", "4300");

    // even: ack-prod(1800) + ecs-shared(600) + slb-prod(400) = ¥2800
    assert_cost(&rows, "method", "even", "2800");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_allocation_filter_allocated_only() {
    let dims = [
        builtin("allocated_resource", "allocated_resource_id"),
        builtin("method", "allocated_method_id"),
    ];

    // Only rows that HAVE an allocation method (not NULL)
    let filter = cond("allocated_method_id", FilterOp::IsNotNull, json!(null));

    let rows = allocation_costs(&dims, Some(filter)).await;

    // 6 allocated resources (all Alibaba), each with their method
    assert_eq!(rows.len(), 6);

    // Total of allocated costs: ¥4300 (proportional) + ¥2800 (even) = ¥7100
    let total = total_cost(&rows);
    assert_eq!(total, BigDecimal::from(7100));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_allocation_filter_unallocated_only() {
    let dims = [builtin("provider", "provider_name")];

    // Only rows with NO allocated_resource_id (direct / unallocated costs)
    let filter = cond("allocated_resource_id", FilterOp::IsNull, json!(null));

    let rows = allocation_costs(&dims, Some(filter)).await;

    // AWS (5 rows, all unallocated) + Alibaba OSS (1 row, unallocated)
    assert_eq!(rows.len(), 2);

    assert_cost(&rows, "provider", "AWS", "1120");

    assert_cost(&rows, "provider", "Alibaba", "300"); // OSS only
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_allocation_custom_dimension_by_method_type() {
    // Custom dimension: classify costs as "Direct", "Proportional Allocation",
    // or "Even Split" based on allocated_method_id
    let dims = [custom_dim(
        "allocation_type",
        vec![
            when(
                "Proportional",
                "allocated_method_id",
                RuleOp::Eq,
                "proportional",
            ),
            when("Even Split", "allocated_method_id", RuleOp::Eq, "even"),
        ],
        "Direct",
    )];

    let rows = allocation_costs(&dims, None).await;

    assert_eq!(
        dim_values(&rows, "allocation_type"),
        vec!["Direct", "Even Split", "Proportional"]
    );

    // Direct: all AWS ($1120) + Alibaba OSS (¥300) = 1120 + 300 = 1420
    assert_cost(&rows, "allocation_type", "Direct", "1420");

    // Proportional: ¥4300
    assert_cost(&rows, "allocation_type", "Proportional", "4300");

    // Even Split: ¥2800
    assert_cost(&rows, "allocation_type", "Even Split", "2800");

    // Total: 1420 + 4300 + 2800 = 8520
    assert_eq!(total_cost(&rows), BigDecimal::from(8520));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_allocation_team_breakdown_with_method() {
    let dims = [
        builtin("allocated_method", "allocated_method_id"),
        builtin("provider", "provider_name"),
    ];

    // Filter to only allocated resources (has a method)
    let filter = cond("allocated_method_id", FilterOp::IsNotNull, json!(null));

    let rows = allocation_costs(&dims, Some(filter)).await;

    // All allocated resources are Alibaba, so provider=Alibaba
    // Two methods: proportional, even
    assert_eq!(rows.len(), 2);

    assert_cost_at(
        &rows,
        &[
            ("allocated_method", "proportional"),
            ("provider", "Alibaba"),
        ],
        "4300",
    );

    assert_cost_at(
        &rows,
        &[("allocated_method", "even"), ("provider", "Alibaba")],
        "2800",
    );
}

// ═══════════════════════════════════════════════════════════════════════
//
//  PART 3: Combined multi-currency + allocation
//
//  Real-world queries that combine both features: understanding
//  allocated costs across currencies.
//
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_combined_currency_with_allocation_type() {
    let dims = [
        builtin("pricing_currency", "pricing_currency"),
        builtin("method", "allocated_method_id"),
    ];

    let filter = cond("allocated_method_id", FilterOp::IsNotNull, json!(null));

    let rows = allocation_costs(&dims, Some(filter)).await;

    // All allocated resources are CNY (Alibaba), with two methods
    assert_eq!(rows.len(), 2);

    // CNY + proportional = ¥4300
    assert_cost_at(
        &rows,
        &[("pricing_currency", "CNY"), ("method", "proportional")],
        "4300",
    );

    // CNY + even = ¥2800
    assert_cost_at(
        &rows,
        &[("pricing_currency", "CNY"), ("method", "even")],
        "2800",
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_combined_allocated_resource_detail_with_currency() {
    let dims = [
        builtin("allocated_resource", "allocated_resource_id"),
        builtin("allocated_resource_name", "allocated_resource_name"),
    ];

    let filter = cond("pricing_currency", FilterOp::Eq, json!("CNY"));

    let rows = allocation_costs(&dims, Some(filter)).await;

    // 6 allocated + 1 NULL (OSS) = 7 rows
    assert_eq!(rows.len(), 7);

    // Verify human-readable names are preserved
    let web = find_row_unwrap(&rows, "allocated_resource", "ecs-web-01");
    assert_eq!(str_val(web, "allocated_resource_name"), Some("Web Server"));
    assert_eq!(json_cost(web, "effective_cost"), BigDecimal::from(2000));

    let ack = find_row_unwrap(&rows, "allocated_resource", "ack-prod");
    assert_eq!(
        str_val(ack, "allocated_resource_name"),
        Some("Kubernetes Cluster")
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_combined_count_by_provider_and_currency() {
    let mut tx = seeded_tx(&multicurrency_allocation_data()).await;

    let dims = vec![
        builtin("provider", "provider_name"),
        builtin("pricing_currency", "pricing_currency"),
    ];

    let rows = execute_query(
        &mut tx,
        &monthly_spec(
            SEPTEMBER_2024,
            &["provider", "pricing_currency"],
            &["count"],
        ),
        &dims,
    )
    .await;

    // AWS+USD = 5 rows, Alibaba+CNY = 7 rows
    assert_eq!(rows.len(), 2);

    let aws = find_row_unwrap(&rows, "provider", "AWS");
    assert_eq!(json_cost(aws, "count"), BigDecimal::from(5));

    let ali = find_row_unwrap(&rows, "provider", "Alibaba");
    assert_eq!(json_cost(ali, "count"), BigDecimal::from(7));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_combined_total_allocation_vs_direct() {
    // Custom dimension that splits everything into Allocated vs Direct
    let dims = [custom_dim(
        "cost_origin",
        vec![
            // Allocated: has an allocated resource ID
            when(
                "Allocated",
                "allocated_method_id",
                RuleOp::Eq,
                "proportional",
            ),
            when("Allocated", "allocated_method_id", RuleOp::Eq, "even"),
        ],
        "Direct",
    )];

    let rows = allocation_costs(&dims, None).await;

    assert_eq!(
        dim_values(&rows, "cost_origin"),
        vec!["Allocated", "Direct"]
    );

    // Direct: AWS (1120) + Alibaba OSS (300) = 1420
    assert_cost(&rows, "cost_origin", "Direct", "1420");

    // Allocated: ¥4300 (proportional) + ¥2800 (even) = ¥7100
    assert_cost(&rows, "cost_origin", "Allocated", "7100");
}

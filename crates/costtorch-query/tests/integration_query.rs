//! Integration tests for the query builder against real `PostgreSQL`.
//!
//! These tests compile a `QuerySpec` into SQL via `compile_query`, execute
//! it against the shared test database with known data, and verify the results.
//!
//! All tests are `#[ignore]`d. Run with:
//!
//! ```sh
//! DATABASE_URL=postgres://costtorch:costtorch@localhost:5433/costtorch_test \
//!   cargo test -p costtorch-query --test integration_query -- --ignored
//! ```

pub mod support;

use bigdecimal::BigDecimal;
use costtorch_core::dimension::{Granularity, QuerySpec, RuleOp, TimeRange};
use costtorch_core::filter::FilterOp;
use costtorch_test_utils::fixtures::simple_multi_cloud;
use costtorch_test_utils::helpers::*;
use serde_json::json;
use support::*;

// Test infrastructure

fn cost_spec(dimensions: &[&str]) -> QuerySpec {
    monthly_spec(SEPTEMBER_2024, dimensions, &["effective_cost"])
}

// Integration tests

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_group_by_provider() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let dims = vec![builtin("provider", "provider_name")];

    let spec = QuerySpec {
        sort: vec![],
        ..cost_spec(&["provider"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 3); // AWS, Azure, GCP

    // Find AWS row and check cost
    assert_cost(&rows, "provider", "AWS", "150"); // 100 + 50
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_hourly_uses_charge_period_for_filtering_and_buckets() {
    let records: Vec<_> = simple_multi_cloud()
        .into_iter()
        .map(|record| match record.resource_id.as_deref() {
            Some("i-aaa") => record.charge_period("2024-09-15 10:00:00", "2024-09-15 11:00:00"),
            Some("s3-b1") => record.charge_period("2024-09-15 11:00:00", "2024-09-15 12:00:00"),
            _ => record,
        })
        .collect();
    let mut tx = seeded_tx(&records).await;

    let spec = QuerySpec {
        time_range: TimeRange {
            start: "2024-09-15".to_string(),
            end: "2024-09-16".to_string(),
            granularity: Granularity::Hourly,
        },
        include_time_series: true,
        sort: vec![],
        ..cost_spec(&[])
    };

    let rows = execute_query(&mut tx, &spec, &[]).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(sum_cost(&rows, "effective_cost"), BigDecimal::from(150));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_group_by_service_category() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let dims = vec![builtin("category", "service_category")];

    let spec = cost_spec(&["category"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2); // Compute, Storage

    // Compute should be first (sorted desc): 100+200+150 = 450
    let compute_cost = json_cost(&rows[0], "effective_cost");
    assert_eq!(compute_cost, BigDecimal::from(450));

    // Storage: 50+30 = 80
    let storage_cost = json_cost(&rows[1], "effective_cost");
    assert_eq!(storage_cost, BigDecimal::from(80));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_with_filter() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let dims = vec![builtin("provider", "provider_name")];

    let spec = QuerySpec {
        filters: Some(cond("service_category", FilterOp::Eq, json!("Compute"))),
        sort: vec![],
        ..cost_spec(&["provider"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 3); // AWS, Azure, GCP all have Compute rows

    let total = sum_cost(&rows, "effective_cost");
    assert_eq!(total, BigDecimal::from(450));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_tag_dimension() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let dims = vec![];

    let spec = cost_spec(&["tag:env"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 3); // prod, staging, dev

    // prod: 100 + 200 + 150 = 450
    assert_cost(&rows, "tag:env", "prod", "450");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_custom_dimension() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let dims = vec![custom_dim(
        "team_bucket",
        vec![
            when("engineering", "tag:team", RuleOp::Eq, "platform"),
            when("engineering", "tag:team", RuleOp::Eq, "data"),
        ],
        "other",
    )];

    let spec = QuerySpec {
        sort: vec![],
        ..cost_spec(&["team_bucket"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2); // "engineering" (platform+data), "other" (everyone else)

    // engineering: platform ($100) + data ($50) = $150
    assert_cost(&rows, "team_bucket", "engineering", "150");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_limit() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let dims = vec![builtin("provider", "provider_name")];

    let spec = QuerySpec {
        limit: 2,
        ..cost_spec(&["provider"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2); // Only top 2 providers

    // Azure leads at $230; AWS and GCP tie at $150.
    let first_cost = json_cost(&rows[0], "effective_cost");
    assert_eq!(first_cost, BigDecimal::from(230)); // Azure: 200+30
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_multiple_metrics() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let dims = vec![builtin("provider", "provider_name")];

    let spec = QuerySpec {
        sort: vec![],
        ..monthly_spec(
            SEPTEMBER_2024,
            &["provider"],
            &["effective_cost", "billed_cost"],
        )
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    let aws = find_row_unwrap(&rows, "provider", "AWS");

    assert_eq!(json_cost(aws, "effective_cost"), BigDecimal::from(150));
    assert_eq!(json_cost(aws, "billed_cost"), BigDecimal::from(150));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_two_dimensions() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let dims = vec![
        builtin("provider", "provider_name"),
        builtin("category", "service_category"),
    ];

    let spec = QuerySpec {
        sort: vec![],
        ..cost_spec(&["provider", "category"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 5); // AWS+Compute, AWS+Storage, Azure+Compute, Azure+Storage, GCP+Compute

    assert_cost_at(
        &rows,
        &[("provider", "AWS"), ("category", "Compute")],
        "100",
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_qbt_filter_with_dimension_aliases() {
    let mut tx = seeded_tx(&simple_multi_cloud()).await;
    let provider = builtin("provider", "provider_name");
    let service = builtin("service", "service_name");

    // Exercise both a grouped alias and an alias used only in the filter.
    for (alias, value, dimensions, expected) in [
        ("provider", "AWS", vec![provider.clone()], 150),
        ("service", "Amazon EC2", vec![provider, service], 100),
    ] {
        let spec = QuerySpec {
            filters: Some(cond(alias, FilterOp::Eq, json!(value))),
            sort: vec![],
            ..cost_spec(&["provider"])
        };
        let rows = execute_query(&mut tx, &spec, &dimensions).await;
        assert_eq!(rows.len(), 1, "{alias}={value}: {rows:?}");
        assert_eq!(
            str_val(&rows[0], "provider"),
            Some("AWS"),
            "{alias}={value}"
        );
        assert_eq!(
            total_cost(&rows),
            BigDecimal::from(expected),
            "{alias}={value}"
        );
    }
}

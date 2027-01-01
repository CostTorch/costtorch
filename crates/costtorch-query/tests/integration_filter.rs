//! Integration tests for the filter compiler against real `PostgreSQL`.
//!
//! These tests compile a `FilterTree` into SQL, then execute that SQL
//! against an isolated test database with known data to verify the
//! compiled filter produces correct results.
//!
//! Requires a running `PostgreSQL` instance. All tests are `#[ignore]`d
//! by default. Run with:
//!
//! ```sh
//! DATABASE_URL=postgres://costtorch:costtorch@localhost:5433/costtorch_test cargo test -p costtorch-query -- --ignored
//! ```

pub mod support;
use bigdecimal::BigDecimal;
use costtorch_core::filter::{FilterOp, FilterTree};
use costtorch_query::{bind_query_params, compile_filter};
use costtorch_test_utils::fixtures::{extended_filter_data, records_to_csv};
use costtorch_test_utils::test_pool;
use serde_json::json;
use support::cond;

// Test infrastructure

async fn setup_with_data() -> sqlx::Transaction<'static, sqlx::Postgres> {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");
    let records = extended_filter_data();
    let csv = records_to_csv(&records);
    let result = costtorch_ingest::pipeline::IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .expect("Seeding test data should succeed");
    assert_eq!(result.records_ingested, 6, "extended filter fixture");
    tx
}

/// Execute a compiled filter as a WHERE clause and return the count.
async fn count_with_filter(conn: &mut sqlx::PgConnection, tree: &FilterTree) -> i64 {
    let compiled = compile_filter(tree).unwrap_or_else(|err| panic!("{tree:?}: {err}"));
    let sql = format!("SELECT COUNT(*) FROM cost_lines WHERE {}", compiled.sql);

    let query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.as_str()));
    bind_query_params(query, &compiled.params)
        .fetch_one(conn)
        .await
        .unwrap_or_else(|err| panic!("{tree:?}: {err}"))
}

/// Execute a compiled filter and return the sum of `effective_cost`.
async fn sum_cost_with_filter(conn: &mut sqlx::PgConnection, tree: &FilterTree) -> BigDecimal {
    let compiled = compile_filter(tree).unwrap();
    let sql = format!(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines WHERE {}",
        compiled.sql
    );

    let query = sqlx::query_scalar::<_, BigDecimal>(sqlx::AssertSqlSafe(sql.as_str()));
    bind_query_params(query, &compiled.params)
        .fetch_one(conn)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_int_column_conditions() {
    let mut tx = setup_with_data().await;
    for (column, op, value, expected) in [
        ("provider_name", FilterOp::Eq, json!("AWS"), 3),
        ("provider_name", FilterOp::In, json!(["AWS", "GCP"]), 4),
        ("provider_name", FilterOp::NotIn, json!(["AWS", "GCP"]), 2),
        ("resource_id", FilterOp::IsNotNull, json!(null), 5),
        ("service_name", FilterOp::Like, json!("Amazon%"), 3),
        ("effective_cost", FilterOp::Gt, json!(100), 2),
        // Both endpoints are included: $50, $75 and $100.
        ("effective_cost", FilterOp::Between, json!([50, 100]), 3),
    ] {
        let tree = cond(column, op, value);
        let count = count_with_filter(&mut tx, &tree).await;
        assert_eq!(count, expected, "{tree:?}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_int_tag_conditions() {
    let mut tx = setup_with_data().await;
    for (column, op, value, expected) in [
        ("tag:team", FilterOp::Eq, json!("platform"), 2),
        ("tag:nonexistent", FilterOp::IsNull, json!(null), 6),
        ("tag:env", FilterOp::In, json!(["prod", "staging"]), 5),
    ] {
        let tree = cond(column, op, value);
        let count = count_with_filter(&mut tx, &tree).await;
        assert_eq!(count, expected, "{tree:?}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_int_and_filter() {
    let mut tx = setup_with_data().await;
    let tree = FilterTree::And {
        filters: vec![
            cond("provider_name", FilterOp::Eq, json!("AWS")),
            cond("service_category", FilterOp::Eq, json!("Compute")),
        ],
    };
    let count = count_with_filter(&mut tx, &tree).await;
    assert_eq!(count, 2); // AWS + Compute: rows 1 (EC2), 5 (EC2)

    let total = sum_cost_with_filter(&mut tx, &tree).await;
    assert_eq!(total, BigDecimal::from(175)); // $100 + $75
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_int_or_filter() {
    let mut tx = setup_with_data().await;
    let tree = FilterTree::Or {
        filters: vec![
            cond("provider_name", FilterOp::Eq, json!("Azure")),
            cond("provider_name", FilterOp::Eq, json!("GCP")),
        ],
    };
    let count = count_with_filter(&mut tx, &tree).await;
    assert_eq!(count, 3); // Azure: 2, GCP: 1
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_int_not_filter() {
    let mut tx = setup_with_data().await;
    let tree = FilterTree::Not {
        filter: Box::new(cond("provider_name", FilterOp::Eq, json!("AWS"))),
    };
    let count = count_with_filter(&mut tx, &tree).await;
    assert_eq!(count, 3); // Azure: 2 + GCP: 1
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_int_complex_nested_filter() {
    let mut tx = setup_with_data().await;
    let tree = FilterTree::And {
        filters: vec![
            cond("provider_name", FilterOp::In, json!(["AWS", "GCP"])),
            cond("tag:env", FilterOp::Eq, json!("prod")),
            cond("effective_cost", FilterOp::Gte, json!(75)),
        ],
    };
    let count = count_with_filter(&mut tx, &tree).await;
    assert_eq!(count, 3); // AWS prod >= $75: row 1 ($100), row 5 ($75); GCP prod $150: row 6

    let total = sum_cost_with_filter(&mut tx, &tree).await;
    assert_eq!(total, BigDecimal::from(325)); // $100 + $75 + $150
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_int_deserialized_json_filter() {
    let mut tx = setup_with_data().await;

    let json_str = r#"{
        "type": "and",
        "filters": [
            {
                "type": "condition",
                "column": "service_category",
                "op": "eq",
                "value": "Compute"
            },
            {
                "type": "not",
                "filter": {
                    "type": "condition",
                    "column": "region_id",
                    "op": "eq",
                    "value": "us-east-1"
                }
            }
        ]
    }"#;

    let tree: FilterTree = serde_json::from_str(json_str).unwrap();
    let count = count_with_filter(&mut tx, &tree).await;
    // Compute: rows 1, 3, 5, 6 = 4. NOT us-east-1: excludes row 1. = 3
    assert_eq!(count, 3);
}

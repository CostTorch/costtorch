//! Shared setup for query integration tests.
use bigdecimal::BigDecimal;
use costtorch_core::dimension::{
    Dimension, DimensionRule, Granularity, QuerySpec, RuleOp, SortDirection, SortSpec, TimeRange,
};
use costtorch_core::filter::{Condition, FilterOp, FilterTree};
use costtorch_test_utils::fixtures::{CostLineRecord, records_to_csv, seed_csv};
use costtorch_test_utils::helpers::{execute_query, rc, rule, str_val, sum_cost};
use serde_json::{Map, Value};

pub type Row = Map<String, Value>;

pub const SEPTEMBER_2024: (&str, &str) = ("2024-09-01", "2024-10-01");
/// Time range covering the April 2026 query fixtures.
pub const APRIL_2026: (&str, &str) = ("2026-04-01", "2026-05-01");

/// Begin a transaction on the shared test database and seed it with data.
/// The transaction rolls back when dropped, leaving the database clean.
///
/// # Panics
/// Panics if the transaction cannot start or fixture ingestion fails.
pub async fn seeded_tx(records: &[CostLineRecord]) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let pool = costtorch_test_utils::test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");
    seed_csv(&mut tx, &records_to_csv(records)).await;
    tx
}

/// Monthly breakdown, largest first by the first metric.
pub fn monthly_spec(
    (start, end): (&str, &str),
    dimensions: &[&str],
    metrics: &[&str],
) -> QuerySpec {
    QuerySpec {
        dimensions: dimensions.iter().map(ToString::to_string).collect(),
        metrics: metrics.iter().map(ToString::to_string).collect(),
        filters: None,
        time_range: TimeRange {
            start: start.to_string(),
            end: end.to_string(),
            granularity: Granularity::Monthly,
        },
        sort: metrics
            .first()
            .map(|column| SortSpec {
                column: column.to_string(),
                direction: SortDirection::Desc,
            })
            .into_iter()
            .collect(),
        limit: 100,
        include_time_series: false,
        distinct: false,
        comparison: None,
    }
}

/// Group September spend by the supplied definitions, in declaration order.
pub async fn costs_by(
    conn: &mut sqlx::PgConnection,
    dimensions: &[Dimension],
    filters: Option<FilterTree>,
) -> Vec<Row> {
    let names: Vec<_> = dimensions.iter().map(|dim| dim.name.as_str()).collect();
    let mut spec = monthly_spec(SEPTEMBER_2024, &names, &["effective_cost"]);
    spec.filters = filters;
    execute_query(conn, &spec, dimensions).await
}

/// Sum all effective costs across the returned buckets.
pub fn total_cost(rows: &[Row]) -> BigDecimal {
    sum_cost(rows, "effective_cost")
}

pub fn cond(column: &str, op: FilterOp, value: Value) -> FilterTree {
    FilterTree::Condition(Condition {
        column: column.to_string(),
        op,
        value,
    })
}

/// One rule per call: preserve first-match order even when outputs repeat.
pub fn when(label: &str, column: &str, op: RuleOp, value: impl Into<Value>) -> DimensionRule {
    rule(label, vec![rc(column, op, value.into())])
}

/// Assert an exact effective cost for a labeled bucket.
///
/// # Panics
/// Panics for a missing bucket, an invalid expected decimal, or a mismatched cost.
#[track_caller]
pub fn assert_cost(rows: &[Row], dimension: &str, label: &str, expected: &str) {
    assert_cost_at(rows, &[(dimension, label)], expected);
}

/// Assert exact spend for a bucket identified by one or more labels.
///
/// # Panics
/// Panics for a missing bucket, invalid decimal, or mismatched cost.
#[track_caller]
pub fn assert_cost_at(rows: &[Row], labels: &[(&str, &str)], expected: &str) {
    let row = rows
        .iter()
        .find(|row| {
            labels
                .iter()
                .all(|&(key, value)| str_val(row, key) == Some(value))
        })
        .unwrap_or_else(|| panic!("Missing bucket {labels:?} in {rows:?}"));
    let cost = match &row["effective_cost"] {
        Value::Number(n) => n.as_str(),
        other => panic!("Invalid effective cost {other} for {labels:?}"),
    };
    assert_eq!(
        cost.parse::<BigDecimal>().unwrap(),
        expected.parse::<BigDecimal>().unwrap(),
        "{labels:?}"
    );
}

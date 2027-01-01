//! Official FOCUS 1.3 Contract Commitment ingestion and exact query coverage.

use bigdecimal::BigDecimal;
use costtorch_core::dimension::{Granularity, QuerySpec, TimeRange};
use costtorch_ingest::pipeline::IngestionPipeline;
use costtorch_test_utils::helpers::{builtin, execute_query_on_table, json_cost};
use costtorch_test_utils::test_pool;

const CONTRACT_CSV: &str =
    include_str!("../../costtorch-test-utils/fixtures/focus_v13_contract_commitment.csv");

fn contract_spec(metrics: &[&str], start: &str, end: &str) -> QuerySpec {
    QuerySpec {
        dimensions: vec!["contract".to_string()],
        metrics: metrics.iter().map(ToString::to_string).collect(),
        filters: None,
        time_range: TimeRange {
            start: start.to_string(),
            end: end.to_string(),
            granularity: Granularity::Monthly,
        },
        sort: vec![],
        limit: 100,
        include_time_series: false,
        distinct: false,
        comparison: None,
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn contract_v13_round_trip_and_query_use_official_fields_and_periods() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.unwrap();
    let result = IngestionPipeline::ingest_csv_on(&mut tx, CONTRACT_CSV)
        .await
        .unwrap();
    assert_eq!(result.records_ingested, 3);
    assert_eq!(result.records_rejected, 0);

    let row: (String, String, String, String, String, BigDecimal, bool, bool) = sqlx::query_as(
        "SELECT contract_id, contract_commitment_category, contract_commitment_type, \
         contract_commitment_description, contract_commitment_period_start::text, \
         contract_commitment_cost, billing_period_start IS NULL, billing_period_end IS NULL \
         FROM contract_commitments WHERE contract_id = 'contract-2026' AND contract_commitment_category = 'Spend'",
    ).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(row.0, "contract-2026");
    assert_eq!(row.1, "Spend");
    assert_eq!(row.2, "Annual spend");
    assert_eq!(row.3, "Annual spend commitment");
    assert!(row.4.starts_with("2026-01-01"));
    assert_eq!(
        row.5,
        "9007199254740993.1234567890123456789"
            .parse::<BigDecimal>()
            .unwrap()
    );
    assert!(row.6 && row.7, "billing periods must not be invented");

    let usage: (Option<BigDecimal>, BigDecimal, String, Option<String>) = sqlx::query_as(
        "SELECT contract_commitment_cost, contract_commitment_quantity, contract_commitment_unit, billing_currency \
         FROM contract_commitments WHERE contract_commitment_id = 'commit-usage'",
    ).fetch_one(&mut *tx).await.unwrap();
    assert!(usage.0.is_none());
    assert_eq!(
        usage.1,
        "123.4567890123456789".parse::<BigDecimal>().unwrap()
    );
    assert_eq!(usage.2, "Hours");
    assert!(usage.3.is_none());

    let replay = IngestionPipeline::ingest_csv_on(&mut tx, CONTRACT_CSV)
        .await
        .unwrap();
    assert_eq!(replay.records_ingested, 0);
    assert_eq!(replay.records_deduped, 3);

    let dimensions = vec![builtin("contract", "contract_id")];
    let spend = contract_spec(&["contract_commitment_cost"], "2026-01-01", "2026-02-01");
    let rows = execute_query_on_table(&mut tx, &spend, &dimensions, "contract_commitments").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["contract"], "contract-2026");
    assert_eq!(json_cost(&rows[0], "contract_commitment_cost"), row.5);

    let quantity = contract_spec(
        &["contract_commitment_quantity"],
        "2026-04-01",
        "2026-05-01",
    );
    let rows =
        execute_query_on_table(&mut tx, &quantity, &dimensions, "contract_commitments").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(json_cost(&rows[0], "contract_commitment_quantity"), usage.1);

    let future = contract_spec(&["contract_commitment_cost"], "2027-01-01", "2027-02-01");
    let rows = execute_query_on_table(&mut tx, &future, &dimensions, "contract_commitments").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["contract"], "contract-2027");
    assert_eq!(
        json_cost(&rows[0], "contract_commitment_cost"),
        "25.0000000000000000001".parse::<BigDecimal>().unwrap()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn contract_v13_dedup_preserves_distinct_contracts_with_same_commitment_id() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.unwrap();
    let csv = CONTRACT_CSV.replace("contract-2026", "contract-other");
    let original = IngestionPipeline::ingest_csv_on(&mut tx, CONTRACT_CSV)
        .await
        .unwrap();
    let other = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .unwrap();
    assert_eq!(original.records_ingested, 3);
    assert_eq!(other.records_ingested, 2);
    assert_eq!(other.records_deduped, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn contract_v13_replay_ignores_unstored_columns_and_equivalent_value_encodings() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.unwrap();
    let original = IngestionPipeline::ingest_csv_on(&mut tx, CONTRACT_CSV)
        .await
        .unwrap();
    assert_eq!(original.records_ingested, 3);

    // A provider adding an empty extension must not turn the same commitment
    // into another financial row just because temporary staging has a new field.
    let with_empty_extension = CONTRACT_CSV
        .lines()
        .enumerate()
        .map(|(index, line)| {
            if index == 0 {
                format!("{line},x_note\n")
            } else {
                format!("{line},\n")
            }
        })
        .collect::<String>();
    let extension_replay = IngestionPipeline::ingest_csv_on(&mut tx, &with_empty_extension)
        .await
        .unwrap();
    assert_eq!(extension_replay.records_ingested, 0);
    assert_eq!(extension_replay.records_deduped, 3);

    let equivalent = with_empty_extension
        .replace("T00:00:00Z", "T00:00:00+00:00")
        .replace(
            "9007199254740993.1234567890123456789",
            "9007199254740993.123456789012345678900",
        );
    let value_replay = IngestionPipeline::ingest_csv_on(&mut tx, &equivalent)
        .await
        .unwrap();
    assert_eq!(value_replay.records_ingested, 0);
    assert_eq!(value_replay.records_deduped, 3);

    let _ = sqlx::query("SET LOCAL TIME ZONE 'Pacific/Auckland'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let timezone_replay = IngestionPipeline::ingest_csv_on(&mut tx, CONTRACT_CSV)
        .await
        .unwrap();
    assert_eq!(timezone_replay.records_ingested, 0);
    assert_eq!(timezone_replay.records_deduped, 3);

    // Stored descriptive semantics still distinguish records, even when their
    // financial amounts and contract IDs happen to match.
    let changed = CONTRACT_CSV.replace("Annual spend commitment", "Updated spend commitment");
    let changed_result = IngestionPipeline::ingest_csv_on(&mut tx, &changed)
        .await
        .unwrap();
    assert_eq!(changed_result.records_ingested, 1);
    assert_eq!(changed_result.records_deduped, 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn contract_v13_migration_preserves_legacy_rows_without_inventing_metadata() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.unwrap();
    let _ = sqlx::raw_sql("CREATE SCHEMA contract_upgrade_test; SET LOCAL search_path = contract_upgrade_test, public; \
        CREATE TABLE dimensions (name TEXT PRIMARY KEY, label TEXT, type TEXT, expression TEXT);")
        .execute(&mut *tx).await.unwrap();
    let _ = sqlx::raw_sql(include_str!(
        "../../../migrations/015_create_contract_commitments.sql"
    ))
    .execute(&mut *tx)
    .await
    .unwrap();
    let _ = sqlx::query("INSERT INTO contract_commitments (fingerprint, contract_commitment_id, billing_period_start, billing_period_end, commitment_cost) \
        VALUES (decode('01', 'hex'), 'legacy-commit', '2026-01-01', '2026-02-01', 123.45)")
        .execute(&mut *tx).await.unwrap();
    let _ = sqlx::raw_sql(include_str!(
        "../../../migrations/021_focus_v13_contract_commitments.sql"
    ))
    .execute(&mut *tx)
    .await
    .unwrap();
    let row: (String, BigDecimal, bool, bool, bool) = sqlx::query_as(
        "SELECT contract_commitment_id, commitment_cost, contract_id IS NULL, contract_commitment_period_start IS NULL, \
         billing_period_start IS NOT NULL FROM contract_commitments",
    ).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(row.0, "legacy-commit");
    assert_eq!(row.1, "123.45".parse::<BigDecimal>().unwrap());
    assert!(row.2 && row.3 && row.4);
}

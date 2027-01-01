//! Integration tests for provider-extended (unknown) CSV column capture.
//!
//! Real FOCUS exports (AWS/Azure/GCP) carry provider-specific columns that
//! are not in the FOCUS spec. These must not hard-error the ingest; they
//! land in `cost_lines.extended_attributes`.
//!
//! Requires a running `PostgreSQL` instance (see `costtorch_test_utils`).

use costtorch_ingest::pipeline::IngestionPipeline;
use costtorch_test_utils::test_pool;

/// Seed the DB with raw FOCUS CSV via the real COPY → staging → production pipeline.
async fn seed(conn: &mut sqlx::PgConnection, csv: &str) -> costtorch_ingest::IngestResult {
    IngestionPipeline::ingest_csv_on(conn, csv)
        .await
        .expect("seed failed")
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_unknown_column_lands_in_extended_attributes() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");

    let csv = "ProviderName,BillingAccountId,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ResourceId,x_custom_team,BillingCurrency\n\
               TestProbe,acct-1,2026-03-01 00:00:00,2026-04-01 00:00:00,Usage,1.23,res-1,platform,USD\n";

    let result = seed(&mut tx, csv).await;
    assert_eq!(result.records_ingested, 1);

    let ext: (serde_json::Value,) =
        sqlx::query_as("SELECT extended_attributes FROM cost_lines WHERE resource_id = 'res-1'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(ext.0["x_custom_team"], "platform");
    // Known FOCUS columns must NOT leak into extended_attributes.
    assert!(ext.0.get("ResourceId").is_none());
    assert_eq!(ext.0.as_object().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_unknown_column_null_value_is_stripped() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");

    // `x_env` is NULL (empty) → jsonb_strip_nulls removes it.
    let csv = "ProviderName,BillingAccountId,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ResourceId,x_custom_team,x_env,BillingCurrency\n\
               TestProbe,acct-2,2026-03-01 00:00:00,2026-04-01 00:00:00,Usage,2.34,res-2,billing,,USD\n";

    let result = seed(&mut tx, csv).await;
    assert_eq!(result.records_ingested, 1);

    let ext: (serde_json::Value,) =
        sqlx::query_as("SELECT extended_attributes FROM cost_lines WHERE resource_id = 'res-2'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(ext.0["x_custom_team"], "billing");
    assert!(ext.0.get("x_env").is_none());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_known_only_columns_empty_extended_attributes() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");

    let csv = "ProviderName,BillingAccountId,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ResourceId,BillingCurrency\n\
               TestProbe,acct-3,2026-03-01 00:00:00,2026-04-01 00:00:00,Usage,3.45,res-3,USD\n";

    let result = seed(&mut tx, csv).await;
    assert_eq!(result.records_ingested, 1);

    let ext: (serde_json::Value,) =
        sqlx::query_as("SELECT extended_attributes FROM cost_lines WHERE resource_id = 'res-3'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(ext.0, serde_json::json!({}));
}

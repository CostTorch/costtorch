//! Official `ServiceSubcategory` spelling and historical alias compatibility.

use costtorch_ingest::focus_csv::parse_focus_csv_from_string;
use costtorch_ingest::pipeline::IngestionPipeline;
use costtorch_test_utils::test_pool;

const CSV: &str = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ServiceSubCategory,ServiceSubcategory\nAWS,account,USD,2026-01-01T00:00:00Z,2026-02-01T00:00:00Z,Usage,1,Legacy,Canonical\nAWS,account,USD,2026-01-01T00:00:00Z,2026-02-01T00:00:00Z,Usage,2,Legacy,NULL\n";

#[test]
fn parser_prefers_official_subcategory_with_legacy_null_fallback() {
    let parsed = parse_focus_csv_from_string(CSV).unwrap();
    assert_eq!(parsed.records.len(), 2);
    assert_eq!(
        parsed.records[0].service_sub_category.as_deref(),
        Some("Canonical")
    );
    assert_eq!(
        parsed.records[1].service_sub_category.as_deref(),
        Some("Legacy")
    );
    assert!(
        parsed
            .records
            .iter()
            .all(|row| row.extended_attributes.get("ServiceSubcategory").is_none())
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn official_subcategory_survives_copy_and_original_delivery_is_preserved() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.unwrap();
    let outcome = IngestionPipeline::ingest_csv_on(&mut tx, CSV)
        .await
        .unwrap();
    assert_eq!(outcome.records_ingested, 2);
    let values: Vec<String> =
        sqlx::query_scalar("SELECT service_sub_category FROM cost_lines ORDER BY effective_cost")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(values, ["Canonical", "Legacy"]);
    let archived: (String, String, String) = sqlx::query_as(
        "SELECT raw_csv, validation_version, normalization_version FROM ingestion_deliveries",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(archived.0, CSV);
    assert_eq!(archived.1, "5");
    assert_eq!(archived.2, "5");
}

use bigdecimal::BigDecimal;
use std::str::FromStr;

use costtorch_ingest::{ConformancePolicy, DeliveryOptions, IngestError, IngestionPipeline};
use costtorch_test_utils::setup_pool;
use serde_json::{Value, json};

const CSV: &str = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,EffectiveCost,BilledCost\nAWS,account,USD,2024-09-01,2024-10-01,9007199254740993.125,0.1\nAWS,account,USD,2024-09-01,2024-10-01,-9007199254740993,0.2\nAWS,account,EUR,2024-09-01,2024-10-01,2,\n";

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn evidence_is_exact_per_currency_immutable_and_replayed() {
    let pool = setup_pool("trust_evidence_exact").await;
    let options = DeliveryOptions::default();
    let result =
        IngestionPipeline::ingest_csv_with_delivery(&pool, CSV, ConformancePolicy::Warn, &options)
            .await
            .unwrap();
    let wire = serde_json::to_value(&result).unwrap();
    let trust = &wire["trust"];
    assert_eq!(trust["version"], "1");
    assert_eq!(trust["provider_semantics_verified"], false);
    assert_eq!(trust["inferred_dataset"], "cost_and_usage");
    let proof = trust["monetary_reconciliation"]
        .as_array()
        .expect("normalization evidence");
    let usd = proof
        .iter()
        .find(|entry| entry["metric"] == "effective_cost" && entry["currency"] == "USD")
        .unwrap();
    assert_eq!(usd["accepted_source_sum"], "0.125");
    assert_eq!(usd["normalized_sum"], "0.125");
    assert_eq!(usd["observed_rows"], "2");
    let eur = proof
        .iter()
        .find(|entry| entry["metric"] == "billed_cost" && entry["currency"] == "EUR")
        .unwrap();
    assert_eq!(eur["observed_rows"], "0");
    assert_eq!(eur["accepted_source_sum"], Value::Null);
    let id = result.delivery.unwrap().id;
    let archived: Value =
        sqlx::query_scalar("SELECT result->'trust' FROM ingestion_deliveries WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(&archived, trust);
    assert!(sqlx::query("UPDATE ingestion_deliveries SET result=jsonb_set(result,'{trust,version}','\"changed\"') WHERE id=$1").bind(id).execute(&pool).await.is_err());
    let replay =
        IngestionPipeline::ingest_csv_with_delivery(&pool, CSV, ConformancePolicy::Warn, &options)
            .await
            .unwrap();
    assert_eq!(serde_json::to_value(replay).unwrap()["trust"], *trust);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn declarations_and_schema_drift_are_evidence_not_certification() {
    let pool = setup_pool("trust_evidence_profile").await;
    let options: DeliveryOptions = serde_json::from_value(json!({"source":"profile-test","key":"first","mode":{"type":"append"},"profile":{"id":"aws_focus","version":"1","dataset":"cost_and_usage","focus_version":"1.0"}})).unwrap();
    let first =
        IngestionPipeline::ingest_csv_with_delivery(&pool, CSV, ConformancePolicy::Warn, &options)
            .await
            .unwrap();
    let second_csv = CSV.replace("EffectiveCost,BilledCost", "EffectiveCost,ListCost");
    let second_options: DeliveryOptions = serde_json::from_value(json!({"source":"profile-test","key":"second","mode":{"type":"append"},"profile":{"id":"azure_focus","version":"1","dataset":"cost_and_usage","focus_version":"1.0"}})).unwrap();
    let second = IngestionPipeline::ingest_csv_with_delivery(
        &pool,
        &second_csv,
        ConformancePolicy::Warn,
        &second_options,
    )
    .await
    .unwrap();
    let trust = &serde_json::to_value(second).unwrap()["trust"];
    assert_eq!(trust["previous_delivery_id"], first.delivery.unwrap().id);
    assert_eq!(trust["schema_added"], json!(["ListCost"]));
    assert_eq!(trust["schema_removed"], json!(["BilledCost"]));
    assert!(
        trust["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding == "provider_profile_mismatch")
    );
    assert!(
        trust["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding == "export_contract_changed")
    );
    assert_eq!(trust["provider_semantics_verified"], false);
    assert!(matches!(
        IngestionPipeline::ingest_csv_with_delivery(
            &pool,
            CSV,
            ConformancePolicy::Warn,
            &DeliveryOptions {
                source: "profile-test".into(),
                key: Some("first".into()),
                ..Default::default()
            }
        )
        .await,
        Err(IngestError::IdentityConflict(_))
    ));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn rejected_rows_are_disclosed_and_never_included_in_accepted_tie_out() {
    let pool = setup_pool("trust_evidence_partial").await;
    // The malformed row has a valid cost, but fails only after its amounts are parsed.
    let csv = format!("{CSV}AWS,account,USD,2024-09-01,2024-08-01,99,10\n")
        .replace(",0.2\n", ",\u{a0}0.2\n");
    let result = IngestionPipeline::ingest_csv(&pool, &csv).await.unwrap();
    assert_eq!((result.records_ingested, result.records_rejected), (3, 1));
    let wire = serde_json::to_value(result).unwrap();
    assert_eq!(wire["trust"]["excluded_rejected_rows"], "1");
    let proof = wire["trust"]["monetary_reconciliation"].as_array().unwrap();
    assert_eq!(proof.len(), 8);
    assert_eq!(proof[4]["currency"], "USD");
    assert_eq!(proof[4]["metric"], "billed_cost");
    assert_eq!(proof[4]["accepted_source_sum"], "0.3");
    assert_eq!(proof[4]["input_rows"], "2");
    assert_eq!(
        wire["trust"]["reconciliation_basis"],
        "accepted_source_rows_by_billing_currency"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn representable_rows_reconcile_even_when_postgres_sum_would_overflow() {
    let pool = setup_pool("trust_evidence_aggregate_bound").await;
    let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,EffectiveCost\nAWS,account,USD,2024-09-01,2024-10-01,9e131071\nAWS,account,USD,2024-09-01,2024-10-01,9e131071\n";
    let result = IngestionPipeline::ingest_csv(&pool, csv).await.unwrap();
    assert_eq!(result.records_ingested, 2);
    let wire = serde_json::to_value(result).unwrap();
    let proof = wire["trust"]["monetary_reconciliation"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["metric"] == "effective_cost")
        .unwrap();
    assert_eq!(proof["accepted_source_sum"], proof["normalized_sum"]);
    assert_eq!(
        BigDecimal::from_str(proof["accepted_source_sum"].as_str().unwrap()).unwrap(),
        BigDecimal::from_str("18e131071").unwrap()
    );
}

//! `PostgreSQL` coverage for reference-only FOCUS 1.5 SKU Price snapshots.

use bigdecimal::BigDecimal;
use costtorch_core::{FocusDataset, FocusVersion};
use costtorch_ingest::pipeline::IngestionPipeline;
use costtorch_test_utils::test_pool;

const PRICE: &str = "0.000000000000000000123456789";
const MINIMUM: &str = "9007199254740993.000000000000000001";
const MAXIMUM: &str = "9007199254740993.000000000000000002";

const REQUIRED: &[(&str, &str)] = &[
    ("ChargeCategory", "Usage"),
    ("ContractId", ""),
    ("PricingCurrency", "USD"),
    ("PricingCurrencyCategory", "Payable"),
    ("PricingServiceName", "Compute"),
    ("PricingUnit", "Hour"),
    ("ServiceProviderName", "Provider A"),
    ("SkuId", "sku-1"),
    ("SkuPriceCreated", "2026-01-01T00:00:00Z"),
    ("SkuPriceDescription", "Compute, hourly"),
    ("SkuPriceEffectiveEnd", ""),
    ("SkuPriceEffectiveStart", ""),
    ("SkuPriceEligibility", r#"{"IsGlobalScope":true}"#),
    ("SkuPriceId", "price-1"),
    ("SkuPriceLastUpdated", "2026-01-02T00:00:00Z"),
    ("UnitPrice", PRICE),
    ("UnitPriceType", "List"),
];

const CONDITIONAL: &[(&str, &str)] = &[
    ("CommitmentDiscountCategory", ""),
    ("PricingRegionId", "region-1"),
    ("PurchaseDurationType", ""),
    ("PurchasePaymentModel", ""),
    ("QuantityTierMaximum", MAXIMUM),
    ("QuantityTierMinimum", MINIMUM),
];

fn snapshot(extra: &[(&str, &str)], changes: &[(&str, &str)]) -> String {
    let columns = REQUIRED.iter().chain(extra);
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer
        .write_record(columns.clone().map(|&(name, _)| name))
        .unwrap();
    writer
        .write_record(columns.map(|&(name, value)| {
            changes
                .iter()
                .find(|&&(field, _)| field == name)
                .map_or(value, |&(_, replacement)| replacement)
        }))
        .unwrap();
    String::from_utf8(writer.into_inner().unwrap()).unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn catalog_snapshots_preserve_exact_rates_without_creating_spend() {
    let mut tx = test_pool().await.begin().await.unwrap();
    let csv = snapshot(CONDITIONAL, &[]);
    let first = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .unwrap();
    assert_eq!(first.records_ingested, 1);
    assert_eq!(
        first.conformance.version_detected,
        FocusVersion::V1_5.to_string()
    );
    assert!(first.delivery.is_none());

    let stored: (BigDecimal, BigDecimal, BigDecimal, serde_json::Value) = sqlx::query_as(
        "SELECT unit_price, quantity_tier_minimum, quantity_tier_maximum, sku_price_eligibility \
         FROM sku_prices WHERE sku_price_id = $1 AND contract_id IS NULL \
         AND sku_price_effective_start IS NULL AND sku_price_effective_end IS NULL",
    )
    .bind("price-1")
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(stored.0, PRICE.parse::<BigDecimal>().unwrap());
    assert_eq!(stored.1, MINIMUM.parse::<BigDecimal>().unwrap());
    assert_eq!(stored.2, MAXIMUM.parse::<BigDecimal>().unwrap());
    assert_eq!(stored.3, serde_json::json!({"IsGlobalScope": true}));

    let _ = sqlx::query("SET LOCAL TIME ZONE 'America/New_York'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let equivalent = snapshot(
        CONDITIONAL,
        &[
            ("UnitPrice", "0.0000000000000000001234567890"),
            ("SkuPriceEligibility", r#"{ "IsGlobalScope": true }"#),
            ("SkuPriceEffectiveStart", "NULL"),
        ],
    );
    for replay in [&csv, &equivalent] {
        let result = IngestionPipeline::ingest_csv_on(&mut tx, replay)
            .await
            .unwrap();
        assert_eq!(result.records_ingested, 0);
        assert_eq!(result.records_deduped, 1);
    }

    // Successive snapshots can change a single field while retaining the ID.
    for change in [
        ("UnitPrice", "0.000000000000000000123456788"),
        ("QuantityTierMaximum", ""),
        ("ServiceProviderName", "Provider B"),
        ("SkuPriceEffectiveStart", "2026-02-01T00:00:00Z"),
    ] {
        let next = snapshot(CONDITIONAL, &[change]);
        let result = IngestionPipeline::ingest_csv_on(&mut tx, &next)
            .await
            .unwrap();
        assert_eq!(result.records_ingested, 1, "{change:?}");
    }
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM sku_prices), (SELECT count(*) FROM cost_lines), \
         (SELECT count(*) FROM ingestion_jobs WHERE dataset = $1)",
    )
    .bind(FocusDataset::SkuPrice.to_string())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(counts, (5, 0, 7));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn untiered_prices_allow_omitted_columns_but_reject_malformed_values() {
    let mut tx = test_pool().await.begin().await.unwrap();
    for change in [
        ("UnitPrice", "not-a-price"),
        ("UnitPrice", "-0.01"),
        ("SkuPriceLastUpdated", "2025-01-01T00:00:00Z"),
        ("SkuPriceCreated", "invalid-date"),
        ("SkuPriceEligibility", "[]"),
    ] {
        let csv = snapshot(&[], &[change]);
        let result = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
            .await
            .unwrap();
        assert_eq!(result.records_rejected, 1, "{change:?}");
        assert_eq!(result.records_ingested, 0);
    }
    let reversed = snapshot(CONDITIONAL, &[("QuantityTierMaximum", MINIMUM)]);
    let result = IngestionPipeline::ingest_csv_on(&mut tx, &reversed)
        .await
        .unwrap();
    assert_eq!(result.records_rejected, 1);
    let csv = snapshot(&[], &[("UnitPrice", "0")]);
    let result = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .unwrap();
    assert_eq!(result.records_ingested, 1);
    let untiered: bool = sqlx::query_scalar(
        "SELECT quantity_tier_minimum IS NULL AND quantity_tier_maximum IS NULL \
         FROM sku_prices WHERE unit_price = 0",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(untiered);
}

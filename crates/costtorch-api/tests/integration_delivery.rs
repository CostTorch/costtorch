//! Immutable Cost and Usage delivery API integration tests.

mod support;

use axum::http::StatusCode;
use costtorch_test_utils::setup_pool;
use serde_json::{Value, json};

async fn ingest(app: &axum::Router, body: Value, expected: StatusCode) -> Value {
    support::expect_status(app, "POST", "/api/v1/ingest", body, expected).await
}

fn api_delivery(cost: &str, key: &str, mode: &Value) -> Value {
    json!({
        "csv_content": cost_csv(cost, "09"),
        "delivery": delivery("api-test", key, mode),
    })
}

fn cost_csv(cost: &str, month: &str) -> String {
    let end = if month == "09" { "10" } else { "11" };
    format!(
        "ProviderName,BillingCurrency,BillingAccountId,ChargeCategory,ChargeFrequency,BillingPeriodStart,BillingPeriodEnd,BilledCost,EffectiveCost,ChargePeriodStart,ChargePeriodEnd\nAWS,USD,delivery-account,Usage,Usage-Based,2024-{month}-01 00:00:00,2024-{end}-01 00:00:00,{cost},{cost},2024-{month}-15 10:00:00,2024-{month}-15 11:00:00\n"
    )
}
fn billing_csv() -> String {
    "BillingPeriodStart,BillingPeriodEnd,BillingPeriodStatus,InvoiceIssuerName\n2024-09-01,2024-10-01,Open,AWS\n".to_string()
}
fn delivery(source: &str, key: &str, mode: &Value) -> Value {
    json!({"source":source,"key":key,"mode":mode})
}
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn delivery_lifecycle_and_conflicts() {
    let pool = setup_pool("api_delivery_modes").await;
    let router = support::trusted_app(pool);
    let reject = json!({"type":"reject_overlap"});
    let first = api_delivery("10.00", "original", &reject);
    let _ = ingest(&router, first.clone(), StatusCode::OK).await;
    let replay = ingest(&router, first, StatusCode::OK).await;
    assert_eq!(replay["data"]["delivery"]["replayed"], true);
    let _ = ingest(
        &router,
        api_delivery("11.00", "original", &reject),
        StatusCode::CONFLICT,
    )
    .await;
    let _ = ingest(
        &router,
        api_delivery("10.00", "overlap", &reject),
        StatusCode::CONFLICT,
    )
    .await;
    let append = ingest(
        &router,
        api_delivery("12.00", "append", &json!({"type":"append"})),
        StatusCode::OK,
    )
    .await;
    let id = append["data"]["delivery"]["id"].as_i64().unwrap();
    let replacement = ingest(
        &router,
        api_delivery(
            "13.00",
            "corrected",
            &json!({"type":"replace","delivery_id":id}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        replacement["data"]["delivery"]["supersedes_delivery_id"],
        id
    );
}
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn delivery_boundaries_are_read_only() {
    let pool = setup_pool("api_delivery_invalid").await;
    let router = support::trusted_app(pool.clone());
    let invalid = json!({"csv_content":billing_csv(),"delivery":{"source":"file-upload","mode":{"type":"reject_overlap"}}});
    let _ = ingest(&router, invalid, StatusCode::UNPROCESSABLE_ENTITY).await;
    let invalid = json!({"csv_content":cost_csv("10.00","09"),"validate_only":true,"delivery":delivery("file-upload","key",&json!({"type":"reject_overlap"}))});
    let _ = ingest(&router, invalid, StatusCode::UNPROCESSABLE_ENTITY).await;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ingestion_deliveries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn default_identity_accepts_distinct_periods_and_exact_duplicate() {
    let pool = setup_pool("api_delivery_default").await;
    let router = support::trusted_app(pool);
    let september = cost_csv("10.00", "09");
    let _ = ingest(
        &router,
        json!({"csv_content": september.clone()}),
        StatusCode::OK,
    )
    .await;
    let _ = ingest(
        &router,
        json!({"csv_content": cost_csv("10.00", "10")}),
        StatusCode::OK,
    )
    .await;
    let duplicate = ingest(&router, json!({"csv_content": september}), StatusCode::OK).await;
    assert_eq!(duplicate["data"]["records_ingested"], 0);
}

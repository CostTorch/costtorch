//! Currency safety for the other monetary FOCUS datasets.
mod support;

use axum::http::StatusCode;
use costtorch_test_utils::setup_pool;
use serde_json::json;

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn invoice_and_commitment_queries_check_the_metric_currency() {
    let pool = setup_pool("currency_datasets").await;
    let _ = sqlx::query("INSERT INTO invoice_details (fingerprint, billing_period_start, billing_period_end, billing_currency, billed_cost, payment_currency, payment_currency_billed_cost) VALUES (decode('01','hex'), '2024-09-01', '2024-10-01', 'USD', 10, 'GBP', 8), (decode('02','hex'), '2024-09-01', '2024-10-01', 'EUR', 20, 'GBP', 18)")
        .execute(&pool).await.unwrap();
    let _ = sqlx::query("INSERT INTO contract_commitments (fingerprint, billing_period_start, billing_period_end, billing_currency, commitment_cost, contract_commitment_id) VALUES (decode('01','hex'), '2024-09-01', '2024-10-01', 'USD', 10, 'commitment-1'), (decode('02','hex'), '2024-09-01', '2024-10-01', 'EUR', 20, 'commitment-2')")
        .execute(&pool).await.unwrap();
    let app = support::trusted_app(pool);
    for (dataset, metric, expected) in [
        (
            "invoice-details",
            "billed_cost",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "invoice-details",
            "payment_currency_billed_cost",
            StatusCode::OK,
        ),
        (
            "contract-commitments",
            "commitment_cost",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let request = json!({"spec":{"dimensions":[], "metrics":[metric], "time_range":{"start":"2024-09-01", "end":"2024-10-01", "granularity":"monthly"}}});
        let path = format!("/api/v1/{dataset}/query");
        let body = support::expect_status(&app, "POST", &path, request, expected).await;
        if expected == StatusCode::OK {
            assert_eq!(body["data"]["rows"][0]["payment_currency"], "GBP");
            assert_eq!(body["data"]["rows"][0][metric], "26");
        }
    }
}

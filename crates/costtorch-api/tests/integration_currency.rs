//! Currency safety through the HTTP boundary (requires `PostgreSQL`).
mod support;

use axum::http::StatusCode;
use costtorch_test_utils::setup_pool;
use serde_json::{Value, json};

use support::request as send;

async fn query_status(app: &axum::Router, payload: Value, expected: StatusCode) -> Value {
    support::expect_status(app, "POST", "/api/v1/query", payload, expected).await
}

fn spec() -> Value {
    json!({"spec": {"dimensions": [], "metrics": ["effective_cost"],
        "time_range": {"start": "2024-09-01", "end": "2024-10-01", "granularity": "monthly"}, "limit": 1}})
}

async fn setup(name: &str) -> (sqlx::PgPool, axum::Router) {
    let pool = setup_pool(name).await;
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, billing_period_start, billing_period_end, provider_name, service_name, billing_currency, effective_cost, billing_account_id) VALUES (decode('01','hex'), '2024-09-01', '2024-10-01', 'AWS', 'Compute', 'USD', 10, 'account'), (decode('02','hex'), '2024-09-01', '2024-10-01', 'Azure', 'Storage', 'EUR', 20, 'account')")
        .execute(&pool).await.unwrap();
    let app = support::trusted_app(pool.clone());
    (pool, app)
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn mixed_currency_queries_reject_before_limit_but_scoped_and_counts_work() {
    let (_pool, app) = setup("currency_queries").await;
    let mut request = spec();
    let _ = query_status(&app, request.clone(), StatusCode::UNPROCESSABLE_ENTITY).await;
    request["spec"]["dimensions"] = json!(["provider"]);
    let (status, body) = send(&app, "POST", "/api/v1/query", request.clone()).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "limit must not hide EUR: {body}"
    );
    request["spec"]["filters"] =
        json!({"type":"condition", "column":"billing_currency", "op":"eq", "value":"EUR"});
    let body = query_status(&app, request, StatusCode::OK).await;
    assert_eq!(body["data"]["rows"][0]["billing_currency"], "EUR");
    assert_eq!(body["data"]["rows"][0]["effective_cost"], "20");
    let mut count = spec();
    count["spec"]["metrics"] = json!(["count"]);
    let body = query_status(&app, count, StatusCode::OK).await;
    assert_eq!(body["data"]["rows"][0]["count"], 2);

    let mut disjunction = spec();
    disjunction["spec"]["filters"] = json!({"type":"or", "filters":[
        {"type":"condition", "column":"billing_currency", "op":"eq", "value":"USD"},
        {"type":"condition", "column":"provider_name", "op":"eq", "value":"Azure"}
    ]});
    let (status, body) = send(&app, "POST", "/api/v1/query", disjunction).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "OR is not a currency scope: {body}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn comparison_rejects_different_currencies_between_periods() {
    let (pool, app) = setup("currency_comparison").await;
    let _ = sqlx::query("UPDATE cost_lines SET billing_period_start = '2024-08-01', billing_period_end = '2024-09-01' WHERE billing_currency = 'EUR'").execute(&pool).await.unwrap();
    let mut request = spec();
    request["spec"]["comparison"] = json!({"period":"month"});
    let _ = query_status(&app, request, StatusCode::UNPROCESSABLE_ENTITY).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn summary_never_returns_a_mixed_currency_total() {
    let (_pool, app) = setup("currency_summary").await;
    let body =
        support::expect_status(&app, "GET", "/api/v1/summary", Value::Null, StatusCode::OK).await;
    assert!(body["data"]["total_effective_cost"].is_null(), "{body}");
    assert_eq!(
        body["data"]["cost_by_currency"].as_array().unwrap().len(),
        2
    );
    assert!(
        body["data"]["cost_by_provider"]
            .as_object()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn discovery_does_not_rank_incompatible_spend() {
    let (_pool, app) = setup("currency_discovery").await;
    let _ = support::expect_status(
        &app,
        "GET",
        "/api/v1/dimensions/provider/values?limit=1",
        Value::Null,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let body = support::expect_status(
        &app,
        "GET",
        "/api/v1/dimensions/billing_currency/values?sort=value",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    let values = body["data"]["values"].as_array().unwrap();
    assert_eq!(values.len(), 2);
    assert!(values.iter().all(|row| row["effective_cost"].is_null()));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn allocation_rejects_cross_currency_target_and_recipients() {
    let (_pool, app) = setup("currency_allocation").await;
    let dimension = json!({"dimension": {"name":"allocated", "label":"Allocated", "type":"allocation", "fallback":"Other", "allocation": {"base_dimension":"provider", "rules":[{"name":"shared", "spend_filter":{"type":"condition", "column":"provider_name", "op":"eq", "value":"Azure"}, "method":{"type":"even"}}]}}});
    let _ = support::expect_status(
        &app,
        "POST",
        "/api/v1/dimensions",
        dimension,
        StatusCode::OK,
    )
    .await;
    let mut request = spec();
    request["spec"]["dimensions"] = json!(["allocated"]);
    let _ = query_status(&app, request.clone(), StatusCode::UNPROCESSABLE_ENTITY).await;
    request["spec"]["filters"] =
        json!({"type":"condition", "column":"billing_currency", "op":"eq", "value":"USD"});
    let body = query_status(&app, request, StatusCode::OK).await;
    assert_eq!(body["data"]["rows"][0]["billing_currency"], "USD");
    assert_eq!(body["data"]["rows"][0]["effective_cost"], "10");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn missing_currency_and_pricing_currency_are_not_assumed_to_be_usd() {
    let (pool, app) = setup("currency_missing_pricing").await;
    let _ =
        sqlx::query("UPDATE cost_lines SET billing_currency = NULL WHERE provider_name = 'Azure'")
            .execute(&pool)
            .await
            .unwrap();
    let _ = query_status(&app, spec(), StatusCode::UNPROCESSABLE_ENTITY).await;
    let _ = sqlx::query("UPDATE cost_lines SET billing_currency = 'USD', pricing_currency_effective_cost = effective_cost, pricing_currency = CASE WHEN provider_name = 'AWS' THEN 'GBP' ELSE 'EUR' END").execute(&pool).await.unwrap();
    let _ = query_status(&app, spec(), StatusCode::OK).await;
    let mut request = spec();
    request["spec"]["metrics"] = json!(["pricing_currency_effective_cost"]);
    let (status, body) = send(&app, "POST", "/api/v1/query", request.clone()).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "pricing scope differs: {body}"
    );
    request["spec"]["filters"] =
        json!({"type":"condition", "column":"pricing_currency", "op":"eq", "value":"GBP"});
    let body = query_status(&app, request, StatusCode::OK).await;
    assert_eq!(body["data"]["rows"][0]["pricing_currency"], "GBP");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn empty_scope_and_nonfinancial_discovery_remain_available() {
    let (pool, app) = setup("currency_empty").await;
    let mut request = spec();
    request["spec"]["dimensions"] = json!(["billing_currency"]);
    request["spec"]["distinct"] = json!(true);
    request["spec"]["limit"] = json!(10);
    let body = query_status(&app, request, StatusCode::OK).await;
    assert_eq!(body["data"]["rows"].as_array().unwrap().len(), 2);
    let _ = sqlx::query("DELETE FROM cost_lines")
        .execute(&pool)
        .await
        .unwrap();
    let body = query_status(&app, spec(), StatusCode::OK).await;
    assert!(body["data"]["rows"][0]["effective_cost"].is_null());
    assert!(body["data"]["rows"][0]["billing_currency"].is_null());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn monetary_json_and_summary_preserve_exact_decimals_and_unknown_currency() {
    let (pool, app) = setup("currency_decimal_summary").await;
    let _ = sqlx::query("DELETE FROM cost_lines WHERE billing_currency = 'EUR'")
        .execute(&pool)
        .await
        .unwrap();
    let _ = sqlx::query("UPDATE cost_lines SET effective_cost = 9007199254740993.125")
        .execute(&pool)
        .await
        .unwrap();
    let body = query_status(&app, spec(), StatusCode::OK).await;
    assert_eq!(
        body["data"]["rows"][0]["effective_cost"],
        "9007199254740993.125"
    );
    let body =
        support::expect_status(&app, "GET", "/api/v1/summary", Value::Null, StatusCode::OK).await;
    assert_eq!(body["data"]["total_effective_cost"], "9007199254740993.125");
    assert_eq!(body["data"]["billing_currency"], "USD");
    let _ = sqlx::query("UPDATE cost_lines SET billing_currency = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let body =
        support::expect_status(&app, "GET", "/api/v1/summary", Value::Null, StatusCode::OK).await;
    assert!(body["data"]["total_effective_cost"].is_null());
    assert!(body["data"]["cost_by_currency"][0]["effective_cost"].is_null());
    assert_eq!(body["data"]["cost_by_currency"][0]["records"], 1);
}

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use costtorch_api::AppState;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

fn app_without_database() -> axum::Router {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://costtorch:costtorch@127.0.0.1:1/costtorch")
        .expect("valid lazy database URL");
    costtorch_api::routes::api_router(AppState::for_trusted_embedding(pool))
}

async fn post(uri: &str, body: Value) -> StatusCode {
    let request = Request::builder()
        .uri(uri)
        .method("POST")
        .header("Content-Type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    app_without_database()
        .oneshot(request)
        .await
        .unwrap()
        .status()
}

fn query(start: &str, end: &str, limit: u64) -> Value {
    json!({
        "spec": {
            "dimensions": [],
            "metrics": ["effective_cost"],
            "time_range": {"start": start, "end": end, "granularity": "monthly"},
            "limit": limit
        }
    })
}

#[tokio::test]
async fn query_route_rejects_invalid_ranges_and_limits_before_database_work() {
    for request in [
        query("not-a-date", "2024-10-01", 100),
        query("2024-09-01", "also-not-a-date", 100),
        query("2024-10-01", "2024-09-01", 100),
        query("2024-09-01", "2024-09-01", 100),
        query("2024-09-01", "2024-10-01", 0),
        query("2024-09-01", "2024-10-01", 10_001),
    ] {
        assert_eq!(
            post("/api/v1/query", request).await,
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn query_route_rejects_timestamp_bounds_with_bad_request() {
    assert_eq!(
        post(
            "/api/v1/query",
            query("2024-09-01T00:00:00Z", "2024-10-01", 100),
        )
        .await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn every_table_query_route_validates_before_database_work() {
    for uri in [
        "/api/v1/billing-periods/query",
        "/api/v1/invoice-details/query",
        "/api/v1/contract-commitments/query",
    ] {
        assert_eq!(
            post(uri, query("malformed", "2024-10-01", 100)).await,
            StatusCode::BAD_REQUEST,
            "{uri}"
        );
    }
}

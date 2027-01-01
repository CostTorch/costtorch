//! Security checks must happen before database work or body processing.
#[path = "support/http.rs"]
mod http;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use costtorch_api::{AppState, routes::api_router};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::time::Duration;
use tower::ServiceExt;

fn unavailable_pool() -> PgPool {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(20))
        .connect_lazy("postgres://test:test@127.0.0.1:1/unavailable")
        .unwrap()
}

async fn send(app: axum::Router, method: &str, path: &str) -> (StatusCode, Value) {
    let response = http::send(&app, method, path, None, Some(json!({"csv_content":""}))).await;
    let (status, _, bytes) = http::read(response).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn default_demo_denies_all_mutations_before_database_access() {
    let app = api_router(AppState::new(unavailable_pool()));
    for (method, path) in [
        ("POST", "/api/v1/ingest"),
        ("POST", "/api/v1/dimensions"),
        ("POST", "/api/v1/dimensions/apply"),
        ("DELETE", "/api/v1/dimensions/team"),
        ("POST", "/api/v1/allocation-streams/test/records/sum"),
        ("POST", "/api/v1/allocation-streams/test/records/replace"),
        ("POST", "/api/v1/allocation-streams/test/records/delete"),
    ] {
        let (status, body) = send(app.clone(), method, path).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
    }
}

#[tokio::test]
async fn demo_does_not_expose_original_delivery_bytes() {
    let (status, body) = send(
        api_router(AppState::new(unavailable_pool())),
        "GET",
        "/api/v1/ingestion/deliveries/1/content",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn liveness_is_separate_from_bounded_database_readiness() {
    let app = api_router(AppState::new(unavailable_pool()));
    let (status, body) = send(app.clone(), "GET", "/api/v1/live").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(app.clone(), "GET", "/api/v1/ready").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let (status, body) = send(app, "GET", "/api/v1/health").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[tokio::test]
async fn cors_never_accepts_an_unconfigured_origin() {
    let response = api_router(AppState::new(unavailable_pool()))
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/v1/query")
                .header("origin", "https://untrusted.invalid")
                .header("access-control-request-method", "POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        !response
            .headers()
            .contains_key("access-control-allow-origin")
    );
}

const READER_KEY: &str = "test-reader-key-00000000000000000000000000000000";
const WRITER_KEY: &str = "test-writer-key-11111111111111111111111111111111";

#[tokio::test]
async fn unavailable_sso_returns_browser_navigations_to_a_clean_retry_url() {
    let policy =
        costtorch_api::security::AccessPolicy::authenticated(READER_KEY, WRITER_KEY).unwrap();
    let app = api_router(AppState::with_access_policy(unavailable_pool(), policy));
    for (method, path) in [
        ("GET", "/api/v1/auth/oidc/company/login"),
        (
            "GET",
            "/api/v1/auth/oidc/company/callback?code=redacted&state=redacted",
        ),
        ("GET", "/api/v1/auth/saml/company/login"),
        ("POST", "/api/v1/auth/saml/company/acs"),
    ] {
        for (accept, expected) in [
            (
                "text/html,application/xhtml+xml,*/*;q=0.8",
                StatusCode::SEE_OTHER,
            ),
            ("application/json", StatusCode::NOT_FOUND),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("accept", accept)
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from("SAMLResponse=redacted&RelayState=redacted"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert_eq!(response.headers()["referrer-policy"], "no-referrer");
            assert!(!response.headers().contains_key("set-cookie"));
            if expected == StatusCode::SEE_OTHER {
                assert_eq!(response.headers()["location"], "/explore#sso-failed");
            }
        }
    }
    let metadata = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/saml/company/metadata")
                .header("accept", "text/html")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(metadata.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn public_read_requires_credentials_for_mutation() {
    let policy =
        costtorch_api::security::AccessPolicy::public_read(READER_KEY, WRITER_KEY).unwrap();
    assert!(!format!("{policy:?}").contains(WRITER_KEY));
    let app = api_router(AppState::with_access_policy(unavailable_pool(), policy));
    expect_access(
        &app,
        "POST",
        "/api/v1/change-sets",
        None,
        json!({}),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect_get(
        &app,
        "/api/v1/ingestion/deliveries/1/content",
        None,
        StatusCode::FORBIDDEN,
    )
    .await;
    expect_get(&app, "/api/v1/live", None, StatusCode::OK).await;
    expect_empty_ingest(&app, WRITER_KEY, StatusCode::BAD_REQUEST).await;
}

async fn expect_access(
    app: &axum::Router,
    method: &str,
    path: &str,
    key: Option<&str>,
    body: Value,
    expected: StatusCode,
) {
    let status = http::send(app, method, path, key, Some(body))
        .await
        .status();
    assert_eq!(status, expected, "{method} {path}");
}

async fn expect_get(app: &axum::Router, path: &str, key: Option<&str>, expected: StatusCode) {
    expect_access(app, "GET", path, key, Value::Null, expected).await;
}

async fn expect_empty_ingest(app: &axum::Router, key: &str, expected: StatusCode) {
    expect_access(
        app,
        "POST",
        "/api/v1/ingest",
        Some(key),
        json!({"csv_content":""}),
        expected,
    )
    .await;
}

#[tokio::test]
async fn private_mode_enforces_reader_and_writer_roles() {
    let policy =
        costtorch_api::security::AccessPolicy::authenticated(READER_KEY, WRITER_KEY).unwrap();
    assert!(!format!("{policy:?}").contains(READER_KEY));
    let app = api_router(AppState::with_access_policy(unavailable_pool(), policy));
    for key in [None, Some("wrong")] {
        expect_get(&app, "/api/v1/summary", key, StatusCode::UNAUTHORIZED).await;
    }
    expect_empty_ingest(&app, READER_KEY, StatusCode::FORBIDDEN).await;
    for path in [
        "/api/v1/ingestion/deliveries/1/content",
        "/api/v1/ingestion/deliveries/1/rows",
    ] {
        expect_get(&app, path, Some(READER_KEY), StatusCode::FORBIDDEN).await;
    }
    expect_empty_ingest(&app, WRITER_KEY, StatusCode::BAD_REQUEST).await;
    let status = http::send(
        &app,
        "POST",
        "/api/v1/query",
        Some(READER_KEY),
        Some(json!({})),
    )
    .await
    .status();
    assert_ne!(status, StatusCode::UNAUTHORIZED);
    assert_ne!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn writer_cannot_ingest_into_an_unowned_source() {
    let policy = costtorch_api::security::AccessPolicy::authenticated(READER_KEY, WRITER_KEY)
        .unwrap()
        .restrict_writer_sources(vec!["owned".to_string()])
        .unwrap();
    let app = api_router(AppState::with_access_policy(unavailable_pool(), policy));
    expect_access(
        &app,
        "POST",
        "/api/v1/ingest",
        Some(WRITER_KEY),
        json!({"csv_content":"", "delivery":{"source":"unowned"}}),
        StatusCode::FORBIDDEN,
    )
    .await;
}

#[tokio::test]
async fn an_exhausted_admission_budget_rejects_without_database_work() {
    let mut state = (*AppState::new(unavailable_pool())).clone();
    state.read_admission = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let (status, _) = send(
        api_router(std::sync::Arc::new(state)),
        "GET",
        "/api/v1/summary",
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn cancellation_releases_admission_permits() {
    let state = AppState::with_query_timeout(unavailable_pool(), Duration::from_millis(10));
    let app = axum::Router::new()
        .route(
            "/api/v1/query",
            axum::routing::post(std::future::pending::<StatusCode>),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            costtorch_api::security::authorize,
        ));
    let request = send(app, "POST", "/api/v1/query");
    let (status, _) = tokio::time::timeout(Duration::from_secs(1), request)
        .await
        .expect("authorization middleware should cancel the pending handler");
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(state.read_admission.available_permits(), 4);
}

#[test]
fn private_credentials_cannot_be_short_or_identical() {
    assert!(costtorch_api::security::AccessPolicy::authenticated("short", WRITER_KEY).is_err());
    assert!(costtorch_api::security::AccessPolicy::authenticated(READER_KEY, READER_KEY).is_err());
}

#[tokio::test]
async fn assistant_uses_dedicated_admission_without_blocking_writes() {
    let policy =
        costtorch_api::security::AccessPolicy::authenticated(READER_KEY, WRITER_KEY).unwrap();
    let mut state = (*AppState::with_access_policy(unavailable_pool(), policy)).clone();
    state.assistant_admission = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let app = api_router(std::sync::Arc::new(state));
    // Assistant is rate-limited by its own budget.
    expect_access(
        &app,
        "POST",
        "/api/v1/assistant",
        Some(WRITER_KEY),
        json!({"message":"hello"}),
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await;
    // Regular writes remain unaffected when assistant admission is exhausted.
    expect_empty_ingest(&app, WRITER_KEY, StatusCode::BAD_REQUEST).await;
}

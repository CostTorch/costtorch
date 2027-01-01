//! JSON requests for suites that require a JSON response, including on errors.
mod http;

use axum::Router;
use axum::http::StatusCode;
use serde_json::Value;

pub fn trusted_app(pool: sqlx::PgPool) -> Router {
    costtorch_api::routes::api_router(costtorch_api::AppState::for_trusted_embedding(pool))
}

pub async fn request(app: &Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    request_as(app, method, uri, body, None).await
}

pub async fn request_as(
    app: &Router,
    method: &str,
    uri: &str,
    body: Value,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let response = http::send(app, method, uri, token, Some(body)).await;
    let (status, _, bytes) = http::read(response).await;
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|err| panic!("{method} {uri} returned {status}, expected JSON: {err}"));
    (status, json)
}

pub async fn expect_status(
    app: &Router,
    method: &str,
    uri: &str,
    body: Value,
    expected: StatusCode,
) -> Value {
    let (status, json) = request(app, method, uri, body).await;
    assert_eq!(status, expected, "{method} {uri}: {json}");
    json
}

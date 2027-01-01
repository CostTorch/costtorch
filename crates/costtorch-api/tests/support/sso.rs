//! Browser requests and session checks shared by the SAML and OIDC fixtures.
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, request::Builder},
    response::Response,
};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

pub const ORIGIN: &str = "https://costtorch.example.test";

pub async fn send(
    app: &Router,
    mut request: Builder,
    cookie: Option<&str>,
    body: Body,
) -> Response {
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

pub async fn get(app: &Router, path: &str, cookie: Option<&str>) -> Response {
    send(app, Request::get(path), cookie, Body::empty()).await
}

pub fn named_cookie(headers: &HeaderMap, name: &str) -> String {
    headers
        .get_all("set-cookie")
        .iter()
        .find_map(|value| {
            let text = value.to_str().unwrap();
            text.starts_with(&format!("{name}="))
                .then(|| text.split(';').next().unwrap().to_owned())
        })
        .unwrap()
}

pub async fn json_body(response: Response) -> Value {
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

pub async fn capabilities(app: &Router, session: Option<&str>) -> Value {
    let response = get(app, "/api/v1/capabilities", session).await;
    assert_eq!(response.status(), StatusCode::OK);
    json_body(response).await["data"].clone()
}

pub async fn count(pool: &sqlx::PgPool, table: &str) -> i64 {
    let sql = match table {
        "actors" => "SELECT count(*) FROM platform_actors",
        "identities" => "SELECT count(*) FROM sso_identities",
        "sessions" => "SELECT count(*) FROM sso_sessions",
        "requests" => "SELECT count(*) FROM sso_login_requests",
        "codes" => "SELECT count(*) FROM oidc_code_replays",
        "consumed" => "SELECT count(*) FROM oidc_login_requests WHERE consumed_at IS NOT NULL",
        _ => panic!("unknown fixture table: {table}"),
    };
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

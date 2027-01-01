//! HTTP regressions for immutable ingestion delivery provenance.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use costtorch_api::AppState;
use costtorch_test_utils::setup_pool;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn request(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, bytes.to_vec())
}

async fn get_json(app: &axum::Router, path: &str) -> (StatusCode, Value) {
    let (status, bytes) = request(app, "GET", path, None).await;
    let body = serde_json::from_slice(&bytes).unwrap();
    (status, body)
}

fn csv(amount: &str) -> String {
    format!(
        "ProviderName,BillingAccountId,BillingPeriodStart,BillingPeriodEnd,ChargePeriodStart,ChargePeriodEnd,BillingCurrency,BilledCost,EffectiveCost,ServiceName,ResourceId,Tags\n\
         AWS,provenance-account,2026-01-01T00:00:00Z,2026-02-01T00:00:00Z,2026-01-01T00:00:00Z,2026-01-01T01:00:00Z,USD,{amount},{amount},Compute,resource-1,\"{{\"\"team\"\":\"\"a\\nb\"\"}}\"\n\
         AWS,provenance-account,2026-01-01T00:00:00Z,2026-02-01T00:00:00Z,2026-01-01T01:00:00Z,2026-01-01T02:00:00Z,USD,invalid,invalid,Compute,resource-rejected,\n\
         AWS,provenance-account,2026-01-01T00:00:00Z,2026-02-01T00:00:00Z,2026-01-01T02:00:00Z,2026-01-01T03:00:00Z,USD,2,2,Compute,resource-3,\n"
    )
}

async fn ingest(app: &axum::Router, content: &str, delivery: Value) -> i64 {
    let (status, bytes) = request(
        app,
        "POST",
        "/api/v1/ingest",
        Some(json!({"csv_content": content, "delivery": delivery})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    body["data"]["delivery"]["id"].as_i64().unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn missing_delivery_is_not_a_ui_fallback() {
    let app = costtorch_api::routes::api_router(AppState::for_trusted_embedding(
        setup_pool("provenance_missing").await,
    ));
    for suffix in ["", "/rows", "/content"] {
        let (status, _) = request(
            &app,
            "GET",
            &format!("/api/v1/ingestion/deliveries/999{suffix}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{suffix}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn delivery_archive_preserves_bytes_ordinals_and_exact_normalization() {
    let pool = setup_pool("provenance_archive").await;
    let app = costtorch_api::routes::api_router(AppState::for_trusted_embedding(pool.clone()));
    let content = csv("12345678901234567890.123456789012345678");
    let id = ingest(
        &app,
        &content,
        json!({"source":"audit-fixture","key":"original"}),
    )
    .await;
    let base = format!("/api/v1/ingestion/deliveries/{id}");
    let (status, metadata) = get_json(&app, &base).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(metadata["data"]["id"], id);
    assert_eq!(metadata["data"]["source"], "audit-fixture");
    assert_eq!(metadata["data"]["key"], "original");
    assert_eq!(metadata["data"]["active"], true);
    assert!(metadata["data"].get("raw_csv").is_none());
    assert_eq!(
        metadata["data"]["content_sha256"].as_str().unwrap().len(),
        64
    );
    let (status, original) = request(&app, "GET", &format!("{base}/content"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(original, content.as_bytes());

    let (status, first) = get_json(&app, &format!("{base}/rows?limit=2")).await;
    assert_eq!(status, StatusCode::OK);
    let rows = first["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["row_ordinal"], 1);
    assert_eq!(rows[1]["row_ordinal"], 2);
    assert!(rows[1]["normalized_record"].is_null());
    assert!(!rows[1]["issues"].as_array().unwrap().is_empty());
    assert_eq!(first["data"]["next_after"], 2);
    let (status, last) = get_json(&app, &format!("{base}/rows?after=2&limit=2")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(last["data"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(last["data"]["rows"][0]["row_ordinal"], 3);
    assert!(last["data"]["next_after"].is_null());
    let source_row = rows[0]["id"].as_i64().unwrap();
    let expected: Value =
        sqlx::query_scalar("SELECT to_jsonb(c) FROM cost_lines c WHERE source_row_id = $1")
            .bind(source_row)
            .fetch_one(&pool)
            .await
            .unwrap();
    let archived: Value =
        sqlx::query_scalar("SELECT normalized_record FROM ingestion_source_rows WHERE id = $1")
            .bind(source_row)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        archived, expected,
        "immutable normalized snapshot matches the active row exactly"
    );
    let mut wire_expected = expected;
    for (name, value) in wire_expected.as_object_mut().unwrap() {
        if costtorch_core::metric::exact_decimal_result(name) && value.is_number() {
            *value = Value::String(value.to_string());
        }
    }
    assert_eq!(rows[0]["normalized_record"], wire_expected);
    assert_eq!(
        costtorch_test_utils::helpers::json_cost(
            rows[0]["normalized_record"].as_object().unwrap(),
            "billed_cost"
        ),
        "12345678901234567890.123456789012345678"
            .parse::<bigdecimal::BigDecimal>()
            .unwrap()
    );
    let (_, exact) = get_json(&app, &format!("{base}/rows?limit=3")).await;
    assert_eq!(exact["data"]["rows"].as_array().unwrap().len(), 3);
    assert!(exact["data"]["next_after"].is_null());
    let (_, exhausted) = get_json(&app, &format!("{base}/rows?after=3")).await;
    assert!(exhausted["data"]["rows"].as_array().unwrap().is_empty());
    assert!(exhausted["data"]["next_after"].is_null());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn replacement_keeps_old_provenance_readable() {
    let pool = setup_pool("provenance_replacement").await;
    let app = costtorch_api::routes::api_router(AppState::for_trusted_embedding(pool));
    let original = csv("10")
        .lines()
        .filter(|line| !line.contains(",invalid,"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let id = ingest(
        &app,
        &original,
        json!({"source":"revision-fixture","key":"original"}),
    )
    .await;
    let base = format!("/api/v1/ingestion/deliveries/{id}");
    let (_, before) = get_json(&app, &format!("{base}/rows")).await;
    let (_, first_page) = get_json(&app, &format!("{base}/rows?limit=1")).await;
    assert_eq!(first_page["data"]["next_after"], 1);
    let replacement = original.replace(",USD,10,10,", ",USD,20,20,");
    let next = ingest(&app, &replacement, json!({"source":"revision-fixture","key":"revision-1","mode":{"type":"replace","delivery_id":id}})).await;
    let (_, metadata) = get_json(&app, &base).await;
    assert_eq!(metadata["data"]["active"], false);
    let (_, after) = get_json(&app, &format!("{base}/rows")).await;
    assert_eq!(after, before);
    let (_, later_page) = get_json(&app, &format!("{base}/rows?after=1&limit=1")).await;
    assert_eq!(later_page["data"]["rows"][0], before["data"]["rows"][1]);
    let (_, raw) = request(&app, "GET", &format!("{base}/content"), None).await;
    assert_eq!(raw, original.as_bytes());
    let (_, newer) = get_json(&app, &format!("/api/v1/ingestion/deliveries/{next}")).await;
    assert_eq!(newer["data"]["supersedes_delivery_id"], id);
    assert_eq!(newer["data"]["active"], true);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn empty_delivery_has_evidence_but_no_active_financial_contribution() {
    let app = costtorch_api::routes::api_router(AppState::for_trusted_embedding(
        setup_pool("provenance_empty").await,
    ));
    let header = csv("1").lines().next().unwrap().to_owned() + "\n";
    let rejected = csv("invalid").replace(",USD,2,2,", ",USD,invalid,invalid,");
    for (key, content, rejected_rows) in [("header-only", header, 0), ("all-rejected", rejected, 3)]
    {
        let payload =
            json!({"csv_content":content,"delivery":{"source":"empty-fixture","key":key}});
        for replayed in [false, true] {
            let (status, bytes) =
                request(&app, "POST", "/api/v1/ingest", Some(payload.clone())).await;
            assert_eq!(
                status,
                StatusCode::OK,
                "{}",
                String::from_utf8_lossy(&bytes)
            );
            let response: Value = serde_json::from_slice(&bytes).unwrap();
            let receipt = &response["data"]["delivery"];
            assert_eq!(receipt["replayed"], replayed);
            assert_eq!(receipt["active"], false);
            assert_eq!(response["data"]["records_ingested"], 0);
            assert_eq!(response["data"]["records_deduped"], 0);
            assert_eq!(response["data"]["records_rejected"], rejected_rows);
            let id = receipt["id"].as_i64().unwrap();
            let base = format!("/api/v1/ingestion/deliveries/{id}");
            let (status, metadata) = get_json(&app, &base).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(metadata["data"]["active"], false);
            let (status, page) = get_json(&app, &format!("{base}/rows")).await;
            assert_eq!(status, StatusCode::OK);
            let rows = page["data"]["rows"].as_array().unwrap();
            assert_eq!(rows.len(), rejected_rows);
            assert!(rows.iter().all(|row| row["normalized_record"].is_null()));
            assert!(page["data"]["next_after"].is_null());
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn provenance_pagination_rejects_unbounded_or_negative_inputs() {
    let app = costtorch_api::routes::api_router(AppState::for_trusted_embedding(
        setup_pool("provenance_bounds").await,
    ));
    for query in ["limit=0", "limit=1001", "after=-1"] {
        let (status, _) = request(
            &app,
            "GET",
            &format!("/api/v1/ingestion/deliveries/1/rows?{query}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
}

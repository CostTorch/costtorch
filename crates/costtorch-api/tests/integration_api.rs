//! API integration tests.
//!
//! Tests the full HTTP stack: Axum router → handler → query compiler → database.
//! Each test gets its own isolated database with known seed data.
//!
//! Uses `tower::ServiceExt` for one-shot request/response without a real HTTP server.
//!
//! All tests use `#[ignore]`. Run with:
//!
//! ```sh
//! DATABASE_URL=postgres://costtorch:costtorch@localhost:5433/costtorch_test \
//!   cargo test -p costtorch-api --test integration_api -- --ignored
//! ```

#[path = "support/http.rs"]
mod http;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use bigdecimal::BigDecimal;
use costtorch_api::AppState;
use costtorch_test_utils::fixtures::{BILLING_PERIODS_CSV, INVOICE_DETAILS_CSV};
use costtorch_test_utils::helpers::json_cost;
use costtorch_test_utils::setup_pool;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::str::FromStr;
use std::time::Duration;
use tower::ServiceExt;

// Test infrastructure
/// Build the Axum app with the given pool, ready for `oneshot` testing.
fn build_app(pool: PgPool) -> axum::Router {
    let state = AppState::for_trusted_embedding(pool);
    costtorch_api::routes::api_router(state)
}

// Shared-cost allocation telemetry ingestion

fn checkout_record() -> Value {
    json!({
        "timestamp": "2026-08-01T00:00:00Z",
        "granularity": "daily",
        "element_name": "checkout",
        "filters": {"service_category": ["Networking"]}
    })
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_allocation_telemetry_sum_replace_delete() {
    let pool = setup_pool("allocation_telemetry_crud").await;
    let app = build_app(pool.clone());
    let mut record = checkout_record();
    record["value"] = serde_json::from_str("9007199254740993.000000000000000001").unwrap();

    let body = post_ok(
        &app,
        "/api/v1/allocation-streams/network-by-service/records/sum",
        json!({"records": [record, record]}),
    )
    .await;
    assert_eq!(body["data"]["processed"], 2);

    let body = get_ok(&app, "/api/v1/allocation-streams/network-by-service").await;
    assert_eq!(body["data"]["status"], "available");
    assert_eq!(body["data"]["record_count"], 1);
    assert_eq!(
        body["data"]["total_value"],
        "18014398509481986.000000000000000002"
    );

    record["value"] = json!("75.5");
    let _ = post_ok(
        &app,
        "/api/v1/allocation-streams/network-by-service/records/replace",
        json!({"records": [record]}),
    )
    .await;

    let body = get_ok(&app, "/api/v1/allocation-streams/network-by-service").await;
    assert_eq!(body["data"]["total_value"], "75.5");

    // An older producer could store a fractional timestamp. Its exact key remains deletable.
    let _ = sqlx::query("UPDATE allocation_telemetry_records SET recorded_at = recorded_at + interval '1 millisecond'")
        .execute(&pool).await.unwrap();
    let mut key = checkout_record();
    key["timestamp"] = json!("2026-08-01T00:00:00.001Z");
    let body = post_ok(
        &app,
        "/api/v1/allocation-streams/network-by-service/records/delete",
        json!({"records": [key]}),
    )
    .await;
    assert_eq!(body["data"]["processed"], 1);

    let body = get_ok(&app, "/api/v1/allocation-streams/network-by-service").await;
    assert_eq!(body["data"]["status"], "pending");
    assert_eq!(body["data"]["record_count"], 0);
    assert_eq!(body["data"]["total_value"], "0");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_allocation_telemetry_rejects_stream_shape_drift() {
    let app = cloud_app("allocation_telemetry_shape").await;
    let mut daily = checkout_record();
    daily["value"] = json!("1");
    let _ = post_ok(
        &app,
        "/api/v1/allocation-streams/network-shape/records/sum",
        json!({"records": [daily]}),
    )
    .await;

    for (field, changed) in [
        ("granularity", json!("monthly")),
        ("filters", json!({"provider_name": ["AWS"]})),
    ] {
        let mut record = daily.clone();
        record[field] = changed;
        let _ = expect_status(
            &app,
            "POST",
            "/api/v1/allocation-streams/network-shape/records/sum",
            Some(json!({"records": [record]})),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
}

fn storage_allocation(name: &str, label: &str, method: &Value) -> Value {
    json!({"dimension": {
        "name": name,
        "label": label,
        "type": "allocation",
        "fallback": "Unallocated",
        "allocation": {
            "base_dimension": "team_base",
            "rules": [{
                "name": "shared-storage",
                "spend_filter": equality("service_category", "Storage"),
                "method": method
            }]
        }
    }})
}

// The allocation API must serialize exact costs as decimal strings.
fn allocation_cost(row: &Value) -> BigDecimal {
    row["effective_cost"]
        .as_str()
        .expect("cost string")
        .parse()
        .expect("decimal")
}

fn allocation_total(rows: &[Value]) -> BigDecimal {
    rows.iter().map(allocation_cost).sum()
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_shared_cost_allocation_even_proportional_and_telemetry_reconcile() {
    let pool = seeded_pool("shared_cost_methods", CLOUD_COSTS_CSV).await;
    // Allocation must not acquire another connection while its read snapshot is held.
    let single_connection_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(2))
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("single-connection allocation pool");
    let app = build_app(single_connection_pool);

    let base = json!({"dimension": {
        "name": "team_base",
        "label": "Team",
        "type": "custom",
        "rules": [{
            "conditions": [{"column": "tag:team", "op": "is_not_null", "value": null}],
            "value_from": "tag:team"
        }],
        "fallback": "Unallocated"
    }});
    let _ = post_ok(&app, "/api/v1/dimensions", base).await;

    let stream_records = json!({"records": [
        {"timestamp": "2024-09-01T00:00:00Z", "granularity": "daily", "element_name": "platform", "value": "3"},
        {"timestamp": "2024-09-01T00:00:00Z", "granularity": "daily", "element_name": "backend", "value": "1"}
    ]});
    let _ = post_ok(
        &app,
        "/api/v1/allocation-streams/storage-usage/records/sum",
        stream_records,
    )
    .await;

    let telemetry = json!({"type": "telemetry", "stream": "storage-usage"});
    for (name, method) in [
        ("team_even", &json!({"type": "even"})),
        ("team_proportional", &json!({"type": "proportional"})),
        ("team_telemetry", &telemetry),
    ] {
        let dimension = storage_allocation(name, name, method);
        let _ = post_ok(&app, "/api/v1/dimensions", dimension).await;

        let query = sorted_cost_query(name, 20);
        let body = post_ok(&app, "/api/v1/query", query).await;
        let rows = body["data"]["rows"].as_array().expect("rows");
        assert_eq!(rows.len(), 2, "shared target should disappear: {body}");
        let total = allocation_total(rows);
        assert_eq!(total, BigDecimal::from(350), "must reconcile: {body}");
    }

    let query = cost_query(&["team_telemetry"], 20);
    let body = post_ok(&app, "/api/v1/query", query).await;
    let rows = body["data"]["rows"].as_array().expect("rows");
    for (team, expected) in [("platform", "137.5"), ("backend", "212.5")] {
        let row = row_by(rows, "team_telemetry", team);
        assert_eq!(
            allocation_cost(row),
            BigDecimal::from_str(expected).unwrap(),
            "{team}"
        );
    }

    let mut filtered = storage_allocation(
        "team_telemetry_filtered",
        "Filtered telemetry allocation",
        &telemetry,
    );
    filtered["dimension"]["allocation"]["rules"][0]["recipients"] = json!({"exclude": ["backend"]});
    let _ = post_ok(&app, "/api/v1/dimensions", filtered).await;
    let query = cost_query(&["team_telemetry_filtered"], 20);
    let body = post_ok(&app, "/api/v1/query", query).await;
    let rows = body["data"]["rows"].as_array().expect("filtered rows");
    let platform = row_by(rows, "team_telemetry_filtered", "platform");
    assert_eq!(allocation_cost(platform), BigDecimal::from(150));
}

async fn register_team_dimension(app: &axum::Router, name: &str) {
    let base = json!({"dimension": {
        "name": name,
        "label": "Team",
        "type": "custom",
        "rules": [{
            "conditions": [{"column": "tag:team", "op": "is_not_null", "value": null}],
            "value": "",
            "value_from": "tag:team"
        }],
        "fallback": "Unallocated"
    }});
    let _ = post_ok(app, "/api/v1/dimensions", base).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_allocation_null_tags_are_not_dropped() {
    let pool = seeded_pool("allocation_null_tags", CLOUD_COSTS_CSV).await;
    let app = build_app(pool.clone());
    let _ = sqlx::query(
        r#"INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_period_start, billing_period_end, service_name, service_category, effective_cost, billed_cost, tags) VALUES (decode(md5('shared-null-test'),'hex'), 'AWS', 'acct-null', '2024-09-01', '2024-10-01', 'Shared', 'Storage', 25, 25, NULL), (decode(md5('shared-empty-test'),'hex'), 'AWS', 'acct-empty', '2024-09-01', '2024-10-01', 'Shared', 'Storage', 15, 15, '{}'), (decode(md5('shared-tag-test'),'hex'), 'AWS', 'acct-tag', '2024-09-01', '2024-10-01', 'Shared', 'Storage', 75, 75, '{"shared": "yes", "team": "platform"}')"#,
    )
    .execute(&pool)
    .await
    .expect("insert allocation rows");

    register_team_dimension(&app, "null_tag_base").await;
    let allocation = json!({"dimension": {"name": "null_tag_allocation", "label": "Allocation", "type": "allocation", "fallback": "Unallocated", "allocation": {"base_dimension": "null_tag_base", "rules": [{"name": "shared", "spend_filter": {"type": "condition", "column": "tag:shared", "op": "eq", "value": "yes"}, "method": {"type": "even"}}]}}});
    let _ = post_ok(&app, "/api/v1/dimensions", allocation).await;
    let query = cost_query(&["null_tag_allocation"], 20);
    let body = post_ok(&app, "/api/v1/query", query).await;
    let rows = body["data"]["rows"].as_array().expect("rows");
    let total = allocation_total(rows);
    assert_eq!(total, BigDecimal::from(465));
    let unallocated = row_by(rows, "null_tag_allocation", "Unallocated");
    assert_eq!(unallocated["effective_cost"], "40");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_allocation_overlapping_rules_use_first_match() {
    let pool = setup_pool("allocation_rule_priority").await;
    let app = build_app(pool.clone());
    let _ = sqlx::query(
        r#"INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_period_start, billing_period_end, service_name, service_category, effective_cost, billed_cost, tags) VALUES (decode(md5('priority-early'),'hex'), 'AWS', 'acct-priority', '2024-09-01', '2024-10-01', 'Early', 'Storage', 10, 10, '{"first": "yes", "team": "platform"}'), (decode(md5('priority-later'),'hex'), 'AWS', 'acct-priority', '2024-09-01', '2024-10-01', 'Later', 'Storage', 20, 20, '{"team": "backend"}')"#,
    )
    .execute(&pool)
    .await
    .expect("insert priority rows");
    register_team_dimension(&app, "priority_base").await;
    let allocation = json!({"dimension": {"name": "priority_allocation", "label": "Allocation", "type": "allocation", "fallback": "Unallocated", "allocation": {"base_dimension": "priority_base", "rules": [{"name": "early", "spend_filter": {"type": "condition", "column": "tag:first", "op": "eq", "value": "yes"}, "method": {"type": "even"}, "recipients": {"include": ["platform"]}}, {"name": "later", "spend_filter": {"type": "condition", "column": "service_category", "op": "eq", "value": "Storage"}, "method": {"type": "even"}, "recipients": {"include": ["backend"]}}]}}});
    let _ = post_ok(&app, "/api/v1/dimensions", allocation).await;
    let query = cost_query(&["priority_allocation"], 20);
    let body = post_ok(&app, "/api/v1/query", query).await;
    let rows = body["data"]["rows"].as_array().expect("rows");
    let total = allocation_total(rows);
    assert_eq!(total, BigDecimal::from(30));
    let platform = row_by(rows, "priority_allocation", "platform");
    assert_eq!(platform["effective_cost"], "10");
    let backend = row_by(rows, "priority_allocation", "backend");
    assert_eq!(backend["effective_cost"], "20");
}

async fn seed_allocation_buckets(pool: &PgPool, count: i32) {
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_period_start, billing_period_end, charge_period_start, service_category, effective_cost, billed_cost, tags) SELECT decode(md5(i::text),'hex'), 'AWS', 'acct-buckets', '2024-09-01', '2024-10-01', '2024-09-01'::timestamptz + ((i - 1) / 20) * INTERVAL '1 hour', 'Storage', 1, 1, jsonb_build_object('team', 'team-' || ((i - 1) % 20)::text) FROM generate_series(1, $1) AS series(i)")
        .bind(count)
        .execute(pool)
        .await
        .expect("insert allocation buckets");
}

async fn run_bucket_limit_case(
    test_name: &str,
    count: i32,
    output_limit: u64,
) -> (StatusCode, Value) {
    let pool = setup_pool(test_name).await;
    seed_allocation_buckets(&pool, count).await;
    let app = build_app(pool);
    register_team_dimension(&app, "bucket_base").await;
    let allocation = json!({"dimension": {"name": "bucket_allocation", "label": "Allocation", "type": "allocation", "fallback": "Unallocated", "allocation": {"base_dimension": "bucket_base", "rules": [{"name": "none", "spend_filter": {"type": "condition", "column": "service_category", "op": "eq", "value": "DoesNotExist"}, "method": {"type": "even"}}]}}});
    let _ = post_ok(&app, "/api/v1/dimensions", allocation).await;
    let query = json!({"spec": {"dimensions": ["bucket_allocation"], "metrics": ["effective_cost"], "time_range": {"start": "2024-09-01", "end": "2024-10-01", "granularity": "hourly"}, "include_time_series": false, "limit": output_limit}});
    send(&app, "POST", "/api/v1/query", Some(query)).await
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_allocation_allows_exactly_10000_intermediate_buckets() {
    let (status, body) = run_bucket_limit_case("allocation_limit_boundary", 10_000, 100).await;
    assert_eq!(status, StatusCode::OK, "boundary query: {body}");
    let rows = body["data"]["rows"].as_array().expect("rows");
    assert_eq!(
        rows.len(),
        20,
        "hourly inputs must collapse to twenty recipients"
    );
    let total = allocation_total(rows);
    assert_eq!(total, BigDecimal::from(10_000));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_allocation_rejects_over_10000_intermediate_buckets_even_with_small_output_limit() {
    let (status, body) = run_bucket_limit_case("allocation_limit_over", 10_001, 1).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "over-limit query: {body}"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .expect("message")
            .contains("10,000-row")
    );
}

/// Send a request to the test app and return the status + parsed JSON body.
async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, _, bytes) = send_raw(app, method, uri, body).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn expect_status(
    app: &axum::Router,
    method: &str,
    uri: &str,
    payload: Option<Value>,
    expected: StatusCode,
) -> Value {
    let (status, body) = send(app, method, uri, payload).await;
    assert_eq!(status, expected, "{method} {uri}: {body}");
    body
}

async fn get_ok(app: &axum::Router, uri: &str) -> Value {
    expect_status(app, "GET", uri, None, StatusCode::OK).await
}

async fn get_missing(app: &axum::Router, uri: &str) -> Value {
    expect_status(app, "GET", uri, None, StatusCode::NOT_FOUND).await
}

async fn post_ok(app: &axum::Router, uri: &str, payload: Value) -> Value {
    expect_status(app, "POST", uri, Some(payload), StatusCode::OK).await
}

async fn ingest(app: &axum::Router, csv: &str) {
    let _ = post_ok(app, "/api/v1/ingest", json!({"csv_content": csv})).await;
}

/// Send a request and return status, headers, and raw body bytes.
/// Used for non-JSON response formats (CSV, NDJSON) where the body isn't JSON.
async fn send_raw(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, axum::body::Bytes) {
    let response = http::send(app, method, uri, None, body).await;
    http::read(response).await
}

async fn validate_only(app: &axum::Router, csv: &str) -> Value {
    post_ok(
        app,
        "/api/v1/ingest",
        json!({"csv_content": csv, "validate_only": true}),
    )
    .await
}

async fn cost_line_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(pool)
        .await
        .expect("count")
}

/// Minimal FOCUS CSV with 3 rows for seeding.
/// Row 1: AWS EC2, prod, platform team, $100
/// Row 2: Azure VM, prod, backend team, $200
/// Row 3: GCP Cloud Storage, staging, data team, $50
const CLOUD_COSTS_CSV: &str = include_str!("fixtures/cloud_costs.csv");

/// A FOCUS CSV row whose provider name contains a comma (RFC-4180 quoting).
const COMMA_PROVIDER_CSV: &str = include_str!("fixtures/comma_provider.csv");

async fn seeded_pool(name: &str, csv: &str) -> PgPool {
    let pool = setup_pool(name).await;
    let result = costtorch_ingest::IngestionPipeline::ingest_csv(&pool, csv)
        .await
        .expect("seed fixture");
    assert!(result.records_total > 0, "empty fixture: {name}");
    assert_eq!(result.records_ingested, result.records_total, "{name}");
    pool
}

async fn seeded_app(name: &str, csv: &str) -> axum::Router {
    build_app(seeded_pool(name, csv).await)
}

async fn cloud_app(name: &str) -> axum::Router {
    seeded_app(name, CLOUD_COSTS_CSV).await
}

#[track_caller]
fn row_by<'a>(rows: &'a [Value], field: &str, value: &str) -> &'a Value {
    rows.iter()
        .find(|row| row[field] == value)
        .unwrap_or_else(|| panic!("missing {field}={value}: {rows:?}"))
}

/// Read string and numeric costs without passing through floating point.
fn cost_value(row: &Value, field: &str) -> BigDecimal {
    let text = match &row[field] {
        Value::String(value) => value.as_str(),
        Value::Number(value) => value.as_str(),
        other => panic!("expected decimal {field}, got {other}"),
    };
    text.parse()
        .unwrap_or_else(|err| panic!("{field}={text}: {err}"))
}

fn within_cent(actual: &BigDecimal, expected: &str) -> bool {
    (actual - BigDecimal::from_str(expected).expect("decimal fixture")).abs()
        < BigDecimal::new(1.into(), 2)
}

fn september() -> Value {
    json!({"start": "2024-09-01", "end": "2024-10-01", "granularity": "monthly"})
}

fn equality(column: &str, value: &str) -> Value {
    json!({"type": "condition", "column": column, "op": "eq", "value": value})
}

fn descending(column: &str) -> Value {
    json!([{"column": column, "direction": "desc"}])
}

fn cost_query(dimensions: &[&str], limit: usize) -> Value {
    json!({"spec": {
        "dimensions": dimensions,
        "metrics": ["effective_cost"],
        "time_range": september(),
        "limit": limit
    }})
}

fn sorted_cost_query(dimension: &str, limit: usize) -> Value {
    let mut query = cost_query(&[dimension], limit);
    query["spec"]["sort"] = descending("effective_cost");
    query
}

fn filtered_cost_query(dimension: &str, column: &str, value: &str) -> Value {
    let mut query = cost_query(&[dimension], 10);
    query["spec"]["filters"] = equality(column, value);
    query
}

fn dataset_query(dimension: &str, metric: &str) -> Value {
    json!({"spec": {
        "dimensions": [dimension],
        "metrics": [metric],
        "time_range": {"start": "2026-01-01", "end": "2027-01-01", "granularity": "monthly"},
        "limit": 10
    }})
}

/// Extract `data` from a successful API response.
fn extract_data(body: &Value) -> &Value {
    assert!(
        body["success"].as_bool().unwrap(),
        "Response was not successful: {body}"
    );
    &body["data"]
}

// Health

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_health_returns_ok() {
    let app = build_app(setup_pool("health_ok").await);

    let body = get_ok(&app, "/api/v1/health").await;
    assert_eq!(body["success"], true);
    assert_eq!(body["data"]["status"], "ok");
}

// Schema discovery

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_schema_returns_columns_and_tags() {
    let app = cloud_app("schema_cols").await;

    let body = get_ok(&app, "/api/v1/schema").await;
    let data = extract_data(&body);

    // Should have columns from cost_lines.
    let columns = data["columns"].as_array().unwrap();
    assert!(!columns.is_empty(), "Should have at least some columns");

    let col_names: Vec<&str> = columns.iter().filter_map(|c| c["name"].as_str()).collect();
    assert!(col_names.contains(&"provider_name"));
    assert!(col_names.contains(&"service_name"));
    assert!(col_names.contains(&"allocated_service_name"));
    assert!(col_names.contains(&"principal_id"));
    assert!(col_names.contains(&"credential_id"));
    assert!(!col_names.contains(&"requester_details"));
    assert!(col_names.contains(&"effective_cost"));

    // Should have discovered tag keys.
    let tag_keys = data["tag_keys"].as_array().unwrap();
    let keys: Vec<&str> = tag_keys.iter().filter_map(|k| k.as_str()).collect();
    assert!(keys.contains(&"env"), "Should discover 'env' tag key");
    assert!(keys.contains(&"team"), "Should discover 'team' tag key");

    // Should have the seeded builtin dimensions.
    let dims = data["dimensions"].as_array().unwrap();
    let dim_names: Vec<&str> = dims.iter().filter_map(|d| d.as_str()).collect();
    assert!(
        dim_names.contains(&"provider"),
        "Should have 'provider' builtin dimension"
    );
    assert!(
        dim_names.contains(&"service"),
        "Should have 'service' builtin dimension"
    );
    for name in ["allocated_service", "principal_id", "credential_id"] {
        assert!(dim_names.contains(&name));
    }
    assert!(!dim_names.contains(&"requester_details"));
}

// Dimension CRUD

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_list_dimensions_returns_builtins() {
    let app = build_app(setup_pool("dims_list").await);

    let body = get_ok(&app, "/api/v1/dimensions").await;
    let data = extract_data(&body);
    let dims = data["dimensions"].as_array().unwrap();

    // Includes Contract Commitment (021) and Cost and Usage attribution (031).
    assert_eq!(data["count"], dims.len());
    assert_eq!(dims.len(), 52);

    let names: Vec<&str> = dims.iter().filter_map(|d| d["name"].as_str()).collect();
    assert!(names.contains(&"provider"));
    assert!(names.contains(&"service"));
    assert!(names.contains(&"region"));
    assert!(names.contains(&"cc_contract_id"));
    assert!(names.contains(&"cc_contract_commitment_type"));
    for (name, column) in [
        ("service", "service_name"),
        ("allocated_service", "allocated_service_name"),
        ("principal_id", "principal_id"),
        ("credential_id", "credential_id"),
    ] {
        let dimension = row_by(dims, "name", name);
        assert_eq!(dimension["type"], "builtin");
        assert_eq!(dimension["expression"], column);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn v15_price_lookup_is_scoped_exact_and_not_spend() {
    let csv = concat!(
        "ChargeCategory,ContractId,PricingCurrency,PricingCurrencyCategory,PricingServiceName,",
        "PricingUnit,ServiceProviderName,SkuId,SkuPriceCreated,SkuPriceDescription,SkuPriceEffectiveEnd,",
        "SkuPriceEffectiveStart,SkuPriceEligibility,SkuPriceId,SkuPriceLastUpdated,UnitPrice,UnitPriceType\n",
        "Usage,,USD,Payable,Compute,Hour,Cloud,vm,2026-01-01T00:00:00Z,Hourly,,,",
        r#""{""IsGlobalScope"":true}",rate-1,2026-01-01T00:00:00Z,0.000000000000000001,List"#,
        "\n"
    );
    let app = build_app(setup_pool("sku_price_lookup").await);
    ingest(&app, csv).await;
    ingest(&app, &csv.replace("Cloud", "Other")).await;
    let uri = "/api/v1/sku-prices?service_provider_name=Cloud&sku_price_id=rate-1";
    let result = get_ok(&app, uri).await;
    let rows = result["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let price = &rows[0];
    assert_eq!(price["unit_price"], "0.000000000000000001");
    assert_eq!(price["pricing_currency"], "USD");
    assert_eq!(price["sku_price_eligibility"]["IsGlobalScope"], true);
    assert!(price["quantity_tier_minimum"].is_null());
    let id = price["id"].as_str().unwrap();
    let next = get_ok(&app, &format!("{uri}&after_id={id}")).await;
    assert_eq!(next["data"], json!([]));
    let _ = expect_status(
        &app,
        "GET",
        "/api/v1/sku-prices?service_provider_name=Cloud&sku_price_id=%00",
        None,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let summary = get_ok(&app, "/api/v1/summary").await;
    assert_eq!(summary["data"]["dataset_counts"]["sku_prices"], 2);
    assert_eq!(summary["data"]["total_records"], 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn v15_consuming_service_is_an_alternate_grouping_of_the_same_euros() {
    let csv = concat!(
        "ServiceProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,",
        "ChargeCategory,EffectiveCost,BilledCost,ServiceName,AllocatedMethodId,AllocatedServiceName,",
        "PrincipalId,CredentialId,RequesterDetails\n",
        "Cloud,acct,EUR,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,Usage,60,60,Compute,m1,Search,",
        r#"0007,key-a,"[{""key"":""Principal"",""value"":{""Name"":""Team A""}},{""key"":""Credential"",""value"":{""Type"":""Session""}}]""#,
        "\n",
        "Cloud,acct,EUR,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,Usage,40,40,Compute,m1,Reports,",
        r#"0008,key-b,"[{""key"":""Principal"",""value"":{""Name"":""Team B""}},{""key"":""Credential"",""value"":{""Type"":""Session""}}]""#,
        "\n",
    );
    let app = seeded_app("v15_services", csv).await;
    for dimensions in [[].as_slice(), &["service"]] {
        let body = post_ok(&app, "/api/v1/query", cost_query(dimensions, 10)).await;
        let rows = body["data"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["billing_currency"], "EUR");
        assert_eq!(allocation_cost(&rows[0]), BigDecimal::from(100));
        if !dimensions.is_empty() {
            assert_eq!(rows[0]["service"], "Compute");
        }
    }

    let body = post_ok(
        &app,
        "/api/v1/query",
        cost_query(&["allocated_service"], 10),
    )
    .await;
    let rows = body["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(allocation_total(rows), BigDecimal::from(100));
    for (consumer, cost) in [("Search", 60), ("Reports", 40)] {
        let row = row_by(rows, "allocated_service", consumer);
        assert_eq!(allocation_cost(row), BigDecimal::from(cost));
    }

    let fields = ["allocated_service", "principal_id", "credential_id"];
    for (field, value) in fields.into_iter().zip(["Search", "0007", "key-a"]) {
        let mut query = cost_query(&fields, 10);
        query["spec"]["filters"] = equality(field, value);
        let body = post_ok(&app, "/api/v1/query", query).await;
        let rows = body["data"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["allocated_service"], "Search");
        assert_eq!(rows[0]["principal_id"], "0007");
        assert_eq!(rows[0]["credential_id"], "key-a");
        assert_eq!(allocation_cost(&rows[0]), BigDecimal::from(60));
    }

    let _ = expect_status(
        &app,
        "POST",
        "/api/v1/query",
        Some(cost_query(&["requester_details"], 10)),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let _ = expect_status(
        &app,
        "POST",
        "/api/v1/query",
        Some(filtered_cost_query(
            "service",
            "requester_details::text",
            "[]",
        )),
        StatusCode::BAD_REQUEST,
    )
    .await;

    // Earlier rows have no consuming service; do not substitute the original.
    ingest(
        &app,
        concat!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,",
            "ChargeCategory,EffectiveCost,BilledCost,ServiceName,InvoiceDetailId\n",
            "Cloud,legacy,EUR,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,Usage,5,5,Storage,detail-1\n",
        ),
    )
    .await;
    let mut query = cost_query(&fields, 10);
    query["spec"]["filters"] =
        json!({"type":"condition","column":"allocated_service","op":"is_null"});
    let body = post_ok(&app, "/api/v1/query", query).await;
    let rows = body["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(allocation_cost(&rows[0]), BigDecimal::from(5));
    for field in fields {
        assert_eq!(rows[0].get(field), Some(&Value::Null));
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_create_and_get_custom_dimension() {
    let app = build_app(setup_pool("dims_create").await);

    // Create a custom dimension.
    let dim_body = json!({
        "dimension": {
            "name": "team_allocation",
            "label": "Team Allocation",
            "type": "custom",
            "rules": [
                {
                    "conditions": [{"column": "tag:team", "op": "eq", "value": "platform"}],
                    "value": "Platform"
                },
                {
                    "conditions": [{"column": "tag:team", "op": "eq", "value": "backend"}],
                    "value": "Backend"
                }
            ],
            "fallback": "Other"
        }
    });

    let body = post_ok(&app, "/api/v1/dimensions", dim_body).await;
    assert_eq!(body["data"]["name"], "team_allocation");
    assert_eq!(body["data"]["rules"].as_array().unwrap().len(), 2);

    // Fetch it back by name.
    let body = get_ok(&app, "/api/v1/dimensions/team_allocation").await;
    assert_eq!(body["data"]["name"], "team_allocation");
    assert_eq!(body["data"]["fallback"], "Other");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_create_dimension_rejects_builtin() {
    let app = build_app(setup_pool("dims_reject").await);

    let dim_body = json!({
        "dimension": {
            "name": "my_fake_builtin",
            "label": "Fake",
            "type": "builtin",
            "expression": "provider_name"
        }
    });

    let body = expect_status(
        &app,
        "POST",
        "/api/v1/dimensions",
        Some(dim_body),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(body["success"], false);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_validate_dimension_returns_normalized_definition_without_persisting() {
    let app = build_app(setup_pool("dims_validate").await);

    let request = json!({
        "dimension": {
            "name": "workload_tier",
            "label": "Workload tier",
            "type": "custom",
            "rules": [{
                "when": [{"field": "service_name", "op": "contains", "value": "Compute"}],
                "then": "Compute"
            }],
            "default": "Other"
        }
    });

    let body = post_ok(&app, "/api/v1/dimensions/validate", request).await;
    assert_eq!(body["data"]["valid"], true);
    assert_eq!(body["data"]["dimension"]["name"], "workload_tier");
    assert_eq!(body["data"]["dimension"]["rules"][0]["value"], "Compute");

    let _ = get_missing(&app, "/api/v1/dimensions/workload_tier").await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_preview_dimension_executes_real_rules_without_persisting() {
    let app = cloud_app("dims_preview").await;
    let request = json!({
        "dimension": {
            "name": "workload_tier",
            "label": "Workload tier",
            "type": "custom",
            "rules": [
                {
                    "conditions": [{"column": "service_name", "op": "contains", "value": "EC2"}],
                    "value": "Compute"
                },
                {
                    "conditions": [{"column": "service_category", "op": "eq", "value": "Storage"}],
                    "value": "Storage"
                }
            ],
            "fallback": "Other"
        },
        "spec": {
            "dimensions": [],
            "metrics": ["effective_cost"],
            "time_range": september(),
            "sort": [],
            "limit": 1
        }
    });

    let body = post_ok(&app, "/api/v1/dimensions/preview", request).await;
    assert_eq!(body["data"]["summary"]["total_records"], 3);
    assert_eq!(body["data"]["summary"]["matched_records"], 2);
    assert_eq!(body["data"]["summary"]["fallback_records"], 1);
    assert_eq!(body["data"]["summary"]["buckets"], 3);

    let rows = body["data"]["rows"].as_array().unwrap();
    assert!(rows.iter().any(|row| {
        row["workload_tier"] == "Compute"
            && within_cent(&cost_value(row, "effective_cost"), "100.0")
    }));
    assert!(rows.iter().any(|row| row["workload_tier"] == "Other"));

    let _ = get_missing(&app, "/api/v1/dimensions/workload_tier").await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_apply_dimension_requires_tested_hash_and_current_revision() {
    let app = cloud_app("dims_plan_apply").await;
    let dimension = json!({
        "name": "planned_team",
        "label": "Planned team",
        "type": "custom",
        "rules": [{
            "conditions": [{"column": "tag:team", "op": "is_not_null", "value": null}],
            "value_from": "tag:team"
        }],
        "fallback": "Unallocated"
    });
    let spec = json!({
        "dimensions": [],
        "metrics": ["effective_cost"],
        "time_range": {
            "start": "2024-09-01",
            "end": "2024-10-01",
            "granularity": "monthly"
        },
        "sort": [],
        "limit": 10
    });

    let preview = post_ok(
        &app,
        "/api/v1/dimensions/preview",
        json!({"dimension": dimension.clone(), "spec": spec.clone()}),
    )
    .await;
    let tested_hash = preview["data"]["dimension"]["definition_hash"]
        .as_str()
        .expect("preview hash");

    let applied = post_ok(
        &app,
        "/api/v1/dimensions/apply",
        json!({"dimension": dimension.clone(), "tested_hash": tested_hash}),
    )
    .await;
    assert_eq!(applied["data"]["revision"], 1);

    let mut changed = dimension.clone();
    changed["label"] = json!("Changed after test");
    let _ = expect_status(
        &app,
        "POST",
        "/api/v1/dimensions/apply",
        Some(json!({
            "dimension": changed.clone(),
            "tested_hash": tested_hash,
            "expected_revision": 1
        })),
        StatusCode::CONFLICT,
    )
    .await;

    let preview = post_ok(
        &app,
        "/api/v1/dimensions/preview",
        json!({"dimension": changed.clone(), "spec": spec}),
    )
    .await;
    let changed_hash = preview["data"]["dimension"]["definition_hash"]
        .as_str()
        .expect("updated preview hash");
    let updated = post_ok(
        &app,
        "/api/v1/dimensions/apply",
        json!({
            "dimension": changed.clone(),
            "tested_hash": changed_hash,
            "expected_revision": 1
        }),
    )
    .await;
    assert_eq!(updated["data"]["revision"], 2);

    let _ = expect_status(
        &app,
        "POST",
        "/api/v1/dimensions/apply",
        Some(json!({
            "dimension": changed,
            "tested_hash": changed_hash,
            "expected_revision": 1
        })),
        StatusCode::CONFLICT,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_concurrent_dimension_creates_cannot_overwrite_each_other() {
    let pool = setup_pool("dims_concurrent_apply").await;
    let app = build_app(pool.clone());
    let dimension = json!({
        "name": "concurrent_team",
        "label": "Concurrent team",
        "type": "custom",
        "rules": [{
            "conditions": [{"column": "tag:team", "op": "is_not_null", "value": null}],
            "value_from": "tag:team"
        }],
        "fallback": "Unallocated"
    });
    let validated = post_ok(
        &app,
        "/api/v1/dimensions/validate",
        json!({"dimension": dimension.clone()}),
    )
    .await;
    let tested_hash = validated["data"]["dimension"]["definition_hash"]
        .as_str()
        .expect("validated hash")
        .to_string();
    let request = json!({"dimension": dimension, "tested_hash": tested_hash});
    // Separate states model independent replicas rather than sharing one write semaphore.
    let first_app = app;
    let second_app = build_app(pool);
    let (first, second) = tokio::join!(
        send(
            &first_app,
            "POST",
            "/api/v1/dimensions/apply",
            Some(request.clone())
        ),
        send(
            &second_app,
            "POST",
            "/api/v1/dimensions/apply",
            Some(request)
        )
    );
    let statuses = [first.0, second.0];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::OK)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::CONFLICT)
            .count(),
        1
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_get_dimension_404() {
    let app = build_app(setup_pool("dims_404").await);

    let body = get_missing(&app, "/api/v1/dimensions/nonexistent").await;
    assert_eq!(body["success"], false);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_delete_custom_dimension() {
    let app = build_app(setup_pool("dims_delete").await);

    // Create first.
    let dim_body = json!({
        "dimension": {
            "name": "to_delete",
            "label": "Will Be Deleted",
            "type": "custom",
            "rules": [],
            "fallback": "Unknown"
        }
    });
    let created = post_ok(&app, "/api/v1/dimensions", dim_body).await;

    // Delete the revision we actually observed.
    let path = format!(
        "/api/v1/dimensions/to_delete?expected_revision={}",
        created["data"]["revision"]
    );
    let body = expect_status(&app, "DELETE", &path, None, StatusCode::OK).await;
    assert_eq!(body["data"]["deleted"], "to_delete");

    // Confirm it's gone.
    let _ = get_missing(&app, "/api/v1/dimensions/to_delete").await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_delete_builtin_dimension_rejected() {
    let app = build_app(setup_pool("dims_del_builtin").await);

    let body = expect_status(
        &app,
        "DELETE",
        "/api/v1/dimensions/provider",
        None,
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(body["success"], false);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_upsert_dimension_on_conflict() {
    let app = build_app(setup_pool("dims_upsert").await);

    // Create v1.
    let dim_v1 = json!({
        "dimension": {
            "name": "env_dim",
            "label": "Environment v1",
            "type": "custom",
            "rules": [{"conditions": [{"column": "tag:env", "op": "eq", "value": "prod"}], "value": "Production"}],
            "fallback": "Unknown"
        }
    });
    let created = post_ok(&app, "/api/v1/dimensions", dim_v1).await;

    // Update (upsert) with v2 — new label and extra rule.
    let dim_v2 = json!({
        "expected_revision": created["data"]["revision"],
        "dimension": {
            "name": "env_dim",
            "label": "Environment v2",
            "type": "custom",
            "rules": [
                {"conditions": [{"column": "tag:env", "op": "eq", "value": "prod"}], "value": "Production"},
                {"conditions": [{"column": "tag:env", "op": "eq", "value": "staging"}], "value": "Staging"}
            ],
            "fallback": "Other"
        }
    });
    let body = post_ok(&app, "/api/v1/dimensions", dim_v2).await;
    assert_eq!(body["data"]["label"], "Environment v2");

    // Verify the update persisted.
    let body = get_ok(&app, "/api/v1/dimensions/env_dim").await;
    assert_eq!(body["data"]["label"], "Environment v2");
    assert_eq!(body["data"]["rules"].as_array().unwrap().len(), 2);
}

// Query — basic group-by

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_group_by_provider() {
    let app = cloud_app("query_provider").await;

    let body = post_ok(&app, "/api/v1/query", sorted_cost_query("provider", 10)).await;
    let rows = extract_data(&body)["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "Should have 3 providers");

    // Total should be 100 + 200 + 50 = 350
    let total: BigDecimal = rows.iter().map(|r| cost_value(r, "effective_cost")).sum();
    assert!(
        within_cent(&total, "350.0"),
        "Total should be ~350, got {total}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_group_by_service_category() {
    let app = cloud_app("query_category").await;

    let body = post_ok(
        &app,
        "/api/v1/query",
        sorted_cost_query("service_category", 10),
    )
    .await;
    let rows = extract_data(&body)["rows"].as_array().unwrap();
    // Compute: $300 (AWS+Azure), Storage: $50 (GCP)
    assert_eq!(rows.len(), 2);

    let compute = row_by(rows, "service_category", "Compute");
    assert_cost(compute, "effective_cost", "300.0", "Compute");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_filters_by_column_and_dimension_aliases() {
    let app = cloud_app("query_filter").await;
    for (dimension, column, value) in [
        ("provider", "provider_name", "AWS"),
        ("provider", "provider", "AWS"),
        ("service", "service", "Amazon EC2"),
    ] {
        let query = filtered_cost_query(dimension, column, value);
        let (status, body) = send(&app, "POST", "/api/v1/query", Some(query)).await;
        assert_eq!(status, StatusCode::OK, "{column}={value}: {body}");
        let rows = extract_data(&body)["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{column}={value}: {rows:?}");
        assert_eq!(rows[0][dimension], value, "{column}");
        assert_cost(&rows[0], "effective_cost", "100.0", column);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_with_tag_filter() {
    let app = cloud_app("query_tag_filter").await;

    let body = post_ok(
        &app,
        "/api/v1/query",
        filtered_cost_query("provider", "tag:env", "prod"),
    )
    .await;
    let rows = extract_data(&body)["rows"].as_array().unwrap();
    // Only AWS (env=prod) and Azure (env=prod). GCP is staging.
    assert_eq!(rows.len(), 2);

    let total: BigDecimal = rows.iter().map(|r| cost_value(r, "effective_cost")).sum();
    assert!(within_cent(&total, "300.0"), "Prod total should be $300");
}

// Query with inline custom dimensions

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_with_inline_custom_dimension() {
    let app = cloud_app("query_inline_dim").await;

    let mut query = sorted_cost_query("team", 10);
    query["dimensions_defs"] = json!([{
        "name": "team",
        "label": "Team",
        "type": "custom",
        "rules": [
            {"conditions": [{"column": "tag:team", "op": "eq", "value": "platform"}], "value": "Platform"},
            {"conditions": [{"column": "tag:team", "op": "eq", "value": "backend"}], "value": "Backend"},
            {"conditions": [{"column": "tag:team", "op": "eq", "value": "data"}], "value": "Data"}
        ],
        "fallback": "Unallocated"
    }]);

    let body = post_ok(&app, "/api/v1/query", query).await;
    let rows = extract_data(&body)["rows"].as_array().unwrap();
    // Platform($100), Backend($200), Data($50) — all rows have team tags
    assert_eq!(rows.len(), 3);

    let platform = row_by(rows, "team", "Platform");
    assert_cost(platform, "effective_cost", "100.0", "Platform");
}

// Query with stored custom dimension

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_with_stored_dimension() {
    let app = cloud_app("query_stored_dim").await;

    // Create a stored dimension first.
    let dim_body = json!({
        "dimension": {
            "name": "environment",
            "label": "Environment",
            "type": "custom",
            "rules": [
                {"conditions": [{"column": "tag:env", "op": "in", "value": ["prod", "production"]}], "value": "Production"},
                {"conditions": [{"column": "tag:env", "op": "in", "value": ["staging", "stage"]}], "value": "Staging"}
            ],
            "fallback": "Unknown"
        }
    });
    let _ = post_ok(&app, "/api/v1/dimensions", dim_body).await;

    // Query using the stored dimension (no inline defs needed).
    let body = post_ok(&app, "/api/v1/query", sorted_cost_query("environment", 10)).await;
    let rows = extract_data(&body)["rows"].as_array().unwrap();
    // Production: AWS($100) + Azure($200) = $300
    // Staging: GCP($50)
    assert_eq!(rows.len(), 2);

    let prod = row_by(rows, "environment", "Production");
    assert_cost(prod, "effective_cost", "300.0", "Production");
}

// Ingest via API

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_ingest_csv_via_api() {
    let app = build_app(setup_pool("ingest_api").await);

    // Replaying the same delivery must deduplicate all three rows.
    for (ingested, deduped) in [(3, 0), (0, 3)] {
        let body = post_ok(
            &app,
            "/api/v1/ingest",
            json!({"csv_content": CLOUD_COSTS_CSV}),
        )
        .await;
        let data = extract_data(&body);
        assert_eq!(data["records_total"], 3);
        assert_eq!(data["records_ingested"], ingested, "{data}");
        assert_eq!(data["records_deduped"], deduped, "{data}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_ingest_empty_csv_rejected() {
    let app = build_app(setup_pool("ingest_empty").await);

    let body = expect_status(
        &app,
        "POST",
        "/api/v1/ingest",
        Some(json!({"csv_content": ""})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(body["success"], false);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_ingest_then_query_roundtrip() {
    let app = build_app(setup_pool("ingest_query").await);

    // Ingest.
    ingest(&app, CLOUD_COSTS_CSV).await;

    // Query total.
    let query = cost_query(&[], 10);
    let body = post_ok(&app, "/api/v1/query", query).await;

    // Empty dimensions should give one row with the grand total.
    let rows = body["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let total: BigDecimal = cost_value(&rows[0], "effective_cost");
    assert!(within_cent(&total, "350.0"));
}

// FOCUS structural conformance integration cases.

/// Cost & Usage CSV detected as FOCUS 1.0, with all mandatory columns.
const CONFORMANT_USAGE_CSV: &str = include_str!("fixtures/conformant_usage.csv");

/// Same data, minus the mandatory `ChargePeriodEnd` column.
fn nonconformant_cu_csv() -> String {
    let mut csv = CONFORMANT_USAGE_CSV.replace(",ChargePeriodEnd", "");
    // Drop the trailing data value too (one fewer field per row).
    csv = csv.replace(",2024-09-15 11:00:00", "");
    csv
}

/// Scenario 14: existing happy-path ingest is unchanged except the added block.
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_ingest_conformant_csv_has_conformance_block() {
    let app = build_app(setup_pool("ingest_conf_clean").await);

    let body = post_ok(
        &app,
        "/api/v1/ingest",
        json!({"csv_content": CONFORMANT_USAGE_CSV}),
    )
    .await;

    let data = extract_data(&body);
    assert_eq!(data["records_ingested"], 1);
    assert_eq!(data["conformance"]["mandatory_missing"], json!([]));
    assert_eq!(data["conformance"]["deviations"], json!([]));
    assert_eq!(data["conformance"]["version_detected"], "1.0");
}

/// Scenario 12: warn-mode broken CSV → 200 + conformance block naming the column.
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_ingest_nonconformant_warn_returns_200_with_block() {
    let app = build_app(setup_pool("ingest_conf_warn").await);

    let body = post_ok(
        &app,
        "/api/v1/ingest",
        json!({"csv_content": nonconformant_cu_csv()}),
    )
    .await;

    let data = extract_data(&body);
    assert_eq!(data["records_ingested"], 1, "warn mode still loads rows");
    let missing = data["conformance"]["mandatory_missing"].as_array().unwrap();
    assert_eq!(missing, &vec![json!("ChargePeriodEnd")]);
    assert_eq!(data["conformance"]["level"], "warn");
}

/// Scenario 13: strict-mode broken CSV → 422 + reason + zero rows ingested.
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_ingest_nonconformant_strict_returns_422_zero_rows() {
    let pool = setup_pool("ingest_conf_strict").await;
    let app = build_app(pool.clone());

    let body = expect_status(
        &app,
        "POST",
        "/api/v1/ingest",
        Some(json!({"csv_content": nonconformant_cu_csv(), "strict_mode": true})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(body["success"], false);

    let msg = body["error"]["message"].as_str().unwrap().to_lowercase();
    assert!(
        msg.contains("conformance"),
        "reason must name conformance: {msg}"
    );
    assert!(
        msg.contains("chargeperiodend"),
        "reason must name the column: {msg}"
    );
    // Naming guardrail (scenario 16): never the trademarked mark.
    for forbidden in &["compliance", "certification", "certified"] {
        assert!(
            !msg.contains(forbidden),
            "must not say '{forbidden}': {msg}"
        );
    }

    // Zero rows ingested — strict rejection ran before COPY.
    assert_eq!(cost_line_count(&pool).await, 0);
}

// Validation-only end-to-end tests

// A negative cost is advisory. Dry runs must never write billing data.

/// A Cost & Usage refund with a negative `EffectiveCost` (valid but unusual).
const NEGATIVE_COST_CSV: &str = include_str!("fixtures/negative_cost.csv");

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_validate_only_surfaces_negative_cost_warning() {
    let pool = setup_pool("ingest_validate_only_warn").await;
    let app = build_app(pool.clone());

    let body = validate_only(&app, NEGATIVE_COST_CSV).await;

    let data = extract_data(&body);
    // Negative cost is advisory: valid stays true.
    assert_eq!(data["valid"], true);
    let warnings = data["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w["rule"] == "negative_cost" && w["message"].as_str().unwrap().contains("-5")),
        "must surface a negative_cost warning: {warnings:?}"
    );

    assert_eq!(
        cost_line_count(&pool).await,
        0,
        "validate_only must not ingest"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_validate_only_missing_mandatory_reports_not_valid() {
    let app = build_app(setup_pool("ingest_validate_only_missing").await);

    let body = validate_only(&app, &nonconformant_cu_csv()).await;

    let data = extract_data(&body);
    // Missing mandatory column → not valid (but still 200 — dry run never rejects).
    assert_eq!(data["valid"], false);
    let missing = data["conformance"]["mandatory_missing"].as_array().unwrap();
    assert_eq!(missing, &vec![json!("ChargePeriodEnd")]);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_validate_only_then_ingest_roundtrip() {
    let pool = setup_pool("ingest_validate_then_ingest").await;
    let app = build_app(pool.clone());

    // 1. Dry-run a conformant CSV — nothing ingested.
    let body = validate_only(&app, CONFORMANT_USAGE_CSV).await;
    let data = extract_data(&body);
    // Dry-run response shape: valid + focus_version + rows + conformance.
    assert_eq!(data["valid"], true);
    assert_eq!(data["focus_version"], "1.0");
    assert_eq!(data["rows_total"], 1);
    assert_eq!(data["rows_valid"], 1);
    assert_eq!(data["rows_skipped"], 0);
    assert_eq!(data["conformance"]["mandatory_missing"], json!([]));
    // validate_only ingests nothing.
    assert!(data.get("records_ingested").is_none());
    assert_eq!(cost_line_count(&pool).await, 0);

    // 2. Now ingest for real (default warn policy).
    let body = post_ok(
        &app,
        "/api/v1/ingest",
        json!({"csv_content": CONFORMANT_USAGE_CSV}),
    )
    .await;
    assert_eq!(extract_data(&body)["records_ingested"], 1);

    assert_eq!(
        cost_line_count(&pool).await,
        1,
        "real ingest loaded the row"
    );
}

// Error handling

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_invalid_json_returns_400() {
    let pool = setup_pool("err_bad_json").await;
    let app = build_app(pool);

    let request = Request::builder()
        .uri("/api/v1/query")
        .method("POST")
        .header("Content-Type", "application/json")
        .body(Body::from("{bad json"))
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    // Axum returns 400 for unparseable JSON (via Json extractor rejection).
    assert!(
        response.status() == StatusCode::BAD_REQUEST
            || response.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
}

// An unknown dimension returns 422. An invalid registered column returns 400.

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_unknown_dimension_returns_422() {
    let app = cloud_app("err_unknown_dim").await;

    let query = cost_query(&["totally_bogus_dimension"], 10);

    let (status, body) = send(&app, "POST", "/api/v1/query", Some(query)).await;
    // Compilation must identify the unknown dimension and return 422.
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "expected 422 for unknown dimension, got {status}: {body}"
    );
    assert_eq!(body["success"], false);
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("totally_bogus_dimension"),
        "error message must name the unknown dimension, got: {message}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_inline_dimension_rejects_raw_expression() {
    let app = cloud_app("err_bad_column").await;

    let query = json!({
        "spec": {
            "dimensions": ["broken"],
            "metrics": ["effective_cost"],
            "time_range": september(),
            "limit": 10
        },
        "dimensions_defs": [{
            "name": "broken",
            "label": "Broken",
            "type": "builtin",
            "expression": "this_column_does_not_exist"
        }]
    });

    let body = expect_status(
        &app,
        "POST",
        "/api/v1/query",
        Some(query),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(body["success"], false);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("raw SQL"),
        "raw expression rejection should be clear: {body}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_timeout_returns_gateway_timeout() {
    let pool = setup_pool("query_statement_timeout").await;
    let mut lock = pool.begin().await.expect("begin lock transaction");
    let _locked = sqlx::query("LOCK TABLE cost_lines IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .expect("lock cost_lines");

    let state = AppState::with_query_timeout(pool, Duration::from_millis(10));
    let app = costtorch_api::routes::api_router(state);
    let request = cost_query(&[], 10);

    let body = expect_status(
        &app,
        "POST",
        "/api/v1/query",
        Some(request),
        StatusCode::GATEWAY_TIMEOUT,
    )
    .await;
    assert_eq!(body["success"], false);
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("timeout") || message.contains("deadline"))
    );

    lock.rollback().await.expect("release table lock");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_decimal_filter_binds_exact_postgres_numeric() {
    let pool = setup_pool("query_decimal_filter").await;
    let _ = costtorch_ingest::IngestionPipeline::ingest_csv(&pool, PROBE_CONTAMINATION_CSV)
        .await
        .expect("seed precision row");
    let app = build_app(pool);
    // Parse the original numeric token without a floating-point intermediate.
    let amount: serde_json::Number = "12345678901234.56789".parse().unwrap();
    let request = json!({
        "spec": {
            "dimensions": [],
            "metrics": ["effective_cost"],
            "filters": {
                "type": "condition",
                "column": "effective_cost",
                "op": "eq",
                "value": amount
            },
            "time_range": september(),
            "limit": 10
        }
    });

    let body = post_ok(&app, "/api/v1/query", request).await;
    assert_eq!(
        body["data"]["rows"][0]["effective_cost"],
        "12345678901234.56789"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_echoes_spec_in_response() {
    let app = cloud_app("query_echo").await;

    let body = post_ok(&app, "/api/v1/query", sorted_cost_query("provider", 5)).await;

    // The response should echo back the query spec.
    let echoed = &body["data"]["query"];
    assert_eq!(echoed["dimensions"], json!(["provider"]));
    assert_eq!(echoed["limit"], 5);
    assert_eq!(echoed["time_range"]["granularity"], "monthly");
}

// Full client workflow: schema, dimension, ingestion, and query

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_full_agent_workflow() {
    let app = build_app(setup_pool("agent_workflow").await);

    // Step 1: The client discovers the schema.
    let body = get_ok(&app, "/api/v1/schema").await;
    let columns = body["data"]["columns"].as_array().unwrap();
    assert!(!columns.is_empty());

    // Step 2: The client creates a custom dimension.
    let dim = json!({
        "dimension": {
            "name": "cost_class",
            "label": "Cost Class",
            "type": "custom",
            "rules": [
                {"conditions": [{"column": "service_category", "op": "eq", "value": "Compute"}], "value": "Variable"},
                {"conditions": [{"column": "service_category", "op": "eq", "value": "Storage"}], "value": "Fixed"}
            ],
            "fallback": "Other"
        }
    });
    let _ = post_ok(&app, "/api/v1/dimensions", dim).await;

    // Step 3: Agent ingests data.
    let body = post_ok(
        &app,
        "/api/v1/ingest",
        json!({"csv_content": CLOUD_COSTS_CSV}),
    )
    .await;
    assert_eq!(body["data"]["records_ingested"], 3);

    // Step 4: Agent queries using the stored dimension.
    let query = sorted_cost_query("cost_class", 10);
    let body = post_ok(&app, "/api/v1/query", query).await;

    let rows = body["data"]["rows"].as_array().unwrap();
    // Variable (Compute): $300, Fixed (Storage): $50
    assert_eq!(rows.len(), 2);

    let variable_row = rows
        .iter()
        .find(|r| r["cost_class"].as_str() == Some("Variable"))
        .unwrap();
    let var_cost: BigDecimal = cost_value(variable_row, "effective_cost");
    assert!(within_cent(&var_cost, "300.0"));

    let fixed_row = rows
        .iter()
        .find(|r| r["cost_class"].as_str() == Some("Fixed"))
        .unwrap();
    let fix_cost: BigDecimal = cost_value(fixed_row, "effective_cost");
    assert!(within_cent(&fix_cost, "50.0"));
}

// FOCUS 1.4 — Billing Periods query

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_billing_periods_query_group_by_status() {
    let app = build_app(setup_pool("bp_query_status").await);

    // Ingest billing periods
    ingest(&app, BILLING_PERIODS_CSV).await;

    // Query: group by status
    let query = dataset_query("billing_period_status", "count");
    let body = post_ok(&app, "/api/v1/billing-periods/query", query).await;

    let rows = extract_data(&body)["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2); // Open + Closed

    for (status, count) in [("Open", 1), ("Closed", 2)] {
        let row = row_by(rows, "billing_period_status", status);
        assert_eq!(row["count"].as_i64().unwrap(), count, "{status}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_billing_periods_query_filter_by_status() {
    let app = build_app(setup_pool("bp_query_filter").await);

    ingest(&app, BILLING_PERIODS_CSV).await;

    let mut query = dataset_query("bp_invoice_issuer_name", "count");
    query["spec"]["filters"] = equality("billing_period_status", "Closed");
    let body = post_ok(&app, "/api/v1/billing-periods/query", query).await;

    let rows = body["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2); // AWS + Azure, both closed
}

// FOCUS 1.4 — Invoice Details query

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_invoice_details_query_group_by_issuer() {
    let app = build_app(setup_pool("inv_query_issuer").await);

    ingest(&app, INVOICE_DETAILS_CSV).await;

    let mut query = dataset_query("id_invoice_issuer_name", "billed_cost");
    query["spec"]["sort"] = descending("billed_cost");
    let body = post_ok(&app, "/api/v1/invoice-details/query", query).await;

    let rows = extract_data(&body)["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);

    // AWS = $1250, Azure = $890.50
    let total: BigDecimal = rows.iter().map(|r| cost_value(r, "billed_cost")).sum();
    assert!(
        within_cent(&total, "2140.5"),
        "Total should be ~2140.50, got {total}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_invoice_details_query_filter_by_invoice_id() {
    let app = build_app(setup_pool("inv_query_filter").await);

    ingest(&app, INVOICE_DETAILS_CSV).await;

    let mut query = dataset_query("id_invoice_id", "billed_cost");
    query["spec"]["filters"] = equality("invoice_issuer_name", "Amazon Web Services");
    let body = post_ok(&app, "/api/v1/invoice-details/query", query).await;

    let rows = body["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1); // Only AWS
    let cost: BigDecimal = cost_value(&rows[0], "billed_cost");
    assert!(within_cent(&cost, "1250.0"));
}

// FOCUS 1.4 — Contract Commitments query

const CONTRACT_COMMITMENTS_CSV: &str = include_str!("fixtures/contract_commitments.csv");

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_official_v13_commitments_ingest_and_query_exact_cost() {
    let app = build_app(setup_pool("official_cc_v13").await);
    let csv = include_str!("../../costtorch-test-utils/fixtures/focus_v13_contract_commitment.csv");
    let body = post_ok(
        &app,
        "/api/v1/ingest",
        json!({"csv_content": csv, "strict_mode": true}),
    )
    .await;
    assert_eq!(body["data"]["records_ingested"], 3);
    assert_eq!(body["data"]["records_rejected"], 0);
    assert_eq!(body["data"]["conformance"]["version_detected"], "1.3");

    let query = json!({"spec": {
        "dimensions": ["cc_contract_id"],
        "metrics": ["contract_commitment_cost"],
        "time_range": {"start": "2026-01-01", "end": "2026-02-01", "granularity": "monthly"},
        "limit": 10
    }});
    let body = post_ok(&app, "/api/v1/contract-commitments/query", query).await;
    let rows = body["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["cc_contract_id"], "contract-2026");
    assert_eq!(
        rows[0]["contract_commitment_cost"],
        "9007199254740993.1234567890123456789"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_contract_commitments_query_group_by_category() {
    let app = build_app(setup_pool("cc_query_category").await);

    ingest(&app, CONTRACT_COMMITMENTS_CSV).await;

    let mut query = dataset_query("cc_provider_name", "commitment_cost");
    query["spec"]["sort"] = descending("commitment_cost");
    let body = post_ok(&app, "/api/v1/contract-commitments/query", query).await;

    let rows = extract_data(&body)["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2); // AWS + Azure

    let total: BigDecimal = rows.iter().map(|r| cost_value(r, "commitment_cost")).sum();
    assert!(
        within_cent(&total, "950.0"),
        "Total should be ~950, got {total}"
    ); // 500 + 300 + 150 = 950
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_contract_commitments_query_filter_by_lifecycle() {
    let app = build_app(setup_pool("cc_query_lifecycle").await);

    ingest(&app, CONTRACT_COMMITMENTS_CSV).await;

    let mut query = dataset_query("cc_contract_commitment_id", "commitment_cost");
    query["spec"]["filters"] = equality("contract_commitment_lifecycle_status", "Active");
    let body = post_ok(&app, "/api/v1/contract-commitments/query", query).await;

    let rows = body["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2); // Only Active commitments (RI + SP)

    let total: BigDecimal = rows.iter().map(|r| cost_value(r, "commitment_cost")).sum();
    assert!(within_cent(&total, "800.0"), "Active total should be ~800");
}

// Schema & Summary updates for new tables

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_schema_includes_new_tables() {
    let app = build_app(setup_pool("schema_new_tables").await);

    let body = get_ok(&app, "/api/v1/schema").await;

    let data = extract_data(&body);
    let tables = data["tables"].as_array().unwrap();
    assert_eq!(tables.len(), 4);

    let table_names: Vec<&str> = tables.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(table_names.contains(&"billing_periods"));
    assert!(table_names.contains(&"invoice_details"));
    assert!(table_names.contains(&"contract_commitments"));
    assert!(table_names.contains(&costtorch_core::FocusDataset::SkuPrice.production_table()));

    // billing_periods should have its columns
    let bp = tables
        .iter()
        .find(|t| t["name"] == "billing_periods")
        .unwrap();
    let bp_cols: Vec<&str> = bp["columns"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert!(bp_cols.contains(&"billing_period_status"));
    assert!(bp_cols.contains(&"invoice_issuer_name"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_summary_includes_dataset_counts() {
    let app = build_app(setup_pool("summary_datasets").await);

    // Only cost lines and billing periods have data.
    ingest(&app, CLOUD_COSTS_CSV).await;
    ingest(&app, BILLING_PERIODS_CSV).await;

    let body = get_ok(&app, "/api/v1/summary").await;

    let data = extract_data(&body);
    let ds_counts = data["dataset_counts"].as_object().unwrap();
    assert_eq!(ds_counts["billing_periods"].as_i64().unwrap(), 3);
    assert_eq!(ds_counts["invoice_details"].as_i64().unwrap(), 0);
    assert_eq!(ds_counts["contract_commitments"].as_i64().unwrap(), 0);
    assert_eq!(ds_counts["sku_prices"], 0);
}

// Cross-dataset: ingest cost lines + invoice details, query both

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_cross_dataset_cost_lines_and_invoice_details() {
    let app = build_app(setup_pool("cross_dataset").await);

    // Ingest cost lines
    ingest(&app, CLOUD_COSTS_CSV).await;

    // Ingest invoice details
    ingest(&app, INVOICE_DETAILS_CSV).await;

    // Query cost lines
    let cost_query = cost_query(&["provider"], 10);
    let cost_body = post_ok(&app, "/api/v1/query", cost_query).await;
    let cost_rows = cost_body["data"]["rows"].as_array().unwrap();
    assert_eq!(cost_rows.len(), 3);

    // Query invoice details
    let inv_query = dataset_query("id_invoice_issuer_name", "billed_cost");
    let inv_body = post_ok(&app, "/api/v1/invoice-details/query", inv_query).await;
    let inv_rows = inv_body["data"]["rows"].as_array().unwrap();
    assert_eq!(inv_rows.len(), 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_summary_empty_database() {
    let app = build_app(setup_pool("summary_empty").await);

    let body = get_ok(&app, "/api/v1/summary").await;
    assert_eq!(body["success"], true);

    let data = &body["data"];
    assert_eq!(data["total_records"], 0);
    assert_eq!(data["total_effective_cost"], 0);
    assert!(data["time_range"].is_null());
    assert!(data["providers"].as_array().unwrap().is_empty());
    assert!(data["services"].as_array().unwrap().is_empty());
    assert!(data["regions"].as_array().unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_summary_with_data() {
    // Seed data
    let app = cloud_app("summary_data").await;

    let body = get_ok(&app, "/api/v1/summary").await;

    let data = extract_data(&body);

    // Record count and cost
    assert_eq!(data["total_records"], 3);
    assert_eq!(
        cost_value(data, "total_effective_cost"),
        BigDecimal::from(350)
    );

    // Time range
    let tr = &data["time_range"];
    let start = tr["start"].as_str().unwrap();
    assert!(start.starts_with("2024-09-01"));
    let end = tr["end"].as_str().unwrap();
    // MAX(billing_period_start) is also 2024-09-01 since all records are same month
    assert!(end.starts_with("2024-09"));

    for (field, expected) in [
        ("providers", ["AWS", "Azure", "GCP"]),
        (
            "services",
            ["Amazon EC2", "Virtual Machines", "Cloud Storage"],
        ),
        ("regions", ["us-east-1", "eastus", "us-central1"]),
    ] {
        let values = data[field].as_array().unwrap();
        for value in expected {
            assert!(
                values.contains(&json!(value)),
                "missing {field} entry {value}: {values:?}"
            );
        }
    }

    // Tag keys with sample values
    let tags = data["tag_keys"].as_object().unwrap();
    assert!(tags.contains_key("env"));
    assert!(tags.contains_key("team"));

    let dims = data["dimensions"].as_array().unwrap();
    for name in ["provider", "service"] {
        let _ = row_by(dims, "name", name);
    }

    let by_provider = data["cost_by_provider"].as_object().unwrap();

    // All amounts are explicitly in USD.
    assert_eq!(data["billing_currency"], "USD");
    assert_eq!(json_cost(by_provider, "AWS"), BigDecimal::from(100));
    assert_eq!(json_cost(by_provider, "Azure"), BigDecimal::from(200));
    assert_eq!(json_cost(by_provider, "GCP"), BigDecimal::from(50));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_summary_agent_workflow_discover_then_query() {
    // Simulate a client that uses the summary to build a query.
    // Ingest data
    let app = cloud_app("summary_agent").await;

    // Step 1: The client requests the summary.
    let body = get_ok(&app, "/api/v1/summary").await;
    let data = extract_data(&body);

    // The response identifies three providers and the September 2024 range.
    let providers = data["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 3);
    let tr = &data["time_range"];
    let start = tr["start"].as_str().unwrap();
    assert!(start.starts_with("2024-09"));

    // Query the same September range.
    let query = cost_query(&["provider"], 10);
    let body = post_ok(&app, "/api/v1/query", query).await;
    assert_eq!(body["data"]["rows"].as_array().unwrap().len(), 3);
}

// Export formats — csv / ndjson / json backward-compat

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_export_csv() {
    let pool = seeded_pool("export_csv", CLOUD_COSTS_CSV).await;
    let app = build_app(pool.clone());

    // Seed a provider whose name contains a comma to exercise RFC-4180 quoting.
    let _ = costtorch_ingest::IngestionPipeline::ingest_csv(&pool, COMMA_PROVIDER_CSV)
        .await
        .expect("comma seed");

    let mut query = cost_query(&["provider"], 50);
    query["format"] = json!("csv");

    let (status, headers, bytes) = send_raw(&app, "POST", "/api/v1/query", Some(query)).await;
    assert_eq!(status, StatusCode::OK);

    let ct = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("text/csv"), "content-type was: {ct}");

    let cd = headers
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        cd.contains("attachment") && cd.contains("costtorch-export.csv"),
        "content-disposition was: {cd}"
    );

    let body = std::str::from_utf8(&bytes).expect("csv body is utf8");
    let header = body.lines().next().unwrap_or("");
    assert!(
        header.contains("provider") && header.contains("effective_cost"),
        "csv header missing expected columns, was: {header}"
    );
    assert!(body.contains("AWS"), "AWS row missing: {body}");
    assert!(
        body.contains("\"Comma,Corp\""),
        "comma value should be RFC-4180 quoted: {body}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_export_ndjson() {
    let app = cloud_app("export_ndjson").await;

    let mut query = cost_query(&["provider"], 50);
    query["format"] = json!("ndjson");

    let (status, headers, bytes) = send_raw(&app, "POST", "/api/v1/query", Some(query)).await;
    assert_eq!(status, StatusCode::OK);

    let ct = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("ndjson"), "content-type was: {ct}");

    let body = std::str::from_utf8(&bytes).expect("ndjson body is utf8");
    let lines: Vec<&str> = body.lines().collect();
    assert!(lines.len() >= 3, "expected >=3 lines, body: {body}");
    for line in &lines {
        let parsed: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("invalid ndjson line ({e}): {line}"));
        assert!(
            parsed["provider"].is_string(),
            "row missing provider: {line}"
        );
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_query_export_json_backward_compat() {
    // format omitted → default JSON envelope must be unchanged.
    let app = cloud_app("export_json_compat").await;

    let query = cost_query(&["provider"], 50);

    let body = post_ok(&app, "/api/v1/query", query).await;
    assert_eq!(body["success"], true);
    assert_eq!(body["data"]["rows"].as_array().unwrap().len(), 3);
    // Envelope shape unchanged: echoed query spec is still present.
    assert!(
        body["data"]["query"].is_object(),
        "query spec should be echoed: {body}"
    );
}

// Custom output rules end-to-end

// Create a value_from dimension, then group a query by it. One tag rule
// aggregates AWS, Azure, and GCP costs into team buckets.

#[track_caller]
fn assert_bucket_costs(rows: &[Value], dimension: &str, expected: &[(&str, i32)]) {
    assert_eq!(rows.len(), expected.len(), "{dimension}: {rows:?}");
    for &(label, amount) in expected {
        let row = row_by(rows, dimension, label);
        assert_eq!(
            cost_value(row, "effective_cost"),
            BigDecimal::from(amount),
            "{dimension}={label}"
        );
    }
}

const TEAM_COSTS: &[(&str, i32)] = &[("platform", 100), ("backend", 200), ("data", 50)];

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_costformation_value_from_groups_across_providers() {
    let app = cloud_app("cf_value_from").await;

    // A single rule passes through the team tag across all providers.
    let dim = json!({
        "dimension": {
            "name": "team_cf",
            "label": "Team (CostFormation)",
            "type": "custom",
            "rules": [{
                "conditions": [{"column": "tag:team", "op": "is_not_null", "value": null}],
                "value": "",
                "value_from": "tag:team"
            }],
            "fallback": "Unallocated"
        }
    });
    let body = post_ok(&app, "/api/v1/dimensions", dim).await;
    // value_from round-trips through the API (serde on the way in AND out).
    assert_eq!(body["data"]["rules"][0]["value_from"], "tag:team");

    // Query grouped by the new dimension.
    let query = sorted_cost_query("team_cf", 20);
    let body = post_ok(&app, "/api/v1/query", query).await;

    let rows = body["data"]["rows"].as_array().unwrap();
    // All three teams are accounted for; none use the fallback.
    assert_bucket_costs(rows, "team_cf", TEAM_COSTS);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_costformation_coalesce_across_tags() {
    let app = cloud_app("cf_coalesce").await;

    // Coalesce: prefer tag:team, fall back to tag:env, then static. The seed
    // rows all have tag:team, so team wins — but the rule chain must compile
    // and execute without error through the full HTTP stack.
    let dim = json!({
        "dimension": {
            "name": "team_coalesce",
            "label": "Team coalesced",
            "type": "custom",
            "rules": [
                {"conditions": [{"column": "tag:team", "op": "is_not_null", "value": null}],
                 "value": "", "value_from": "tag:team"},
                {"conditions": [{"column": "tag:env", "op": "is_not_null", "value": null}],
                 "value": "", "value_from": "tag:env"},
                {"conditions": [{"column": "service_category", "op": "eq", "value": "Compute"}],
                 "value": "Compute-Pool"}
            ],
            "fallback": "Unallocated"
        }
    });
    let _ = post_ok(&app, "/api/v1/dimensions", dim).await;

    let query = cost_query(&["team_coalesce"], 20);
    let body = post_ok(&app, "/api/v1/query", query).await;

    let rows = body["data"]["rows"].as_array().unwrap();
    // tag:team present on every row → first rule wins → team values, not env.
    assert_bucket_costs(rows, "team_coalesce", TEAM_COSTS);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_costformation_regex_condition_bind_param() {
    let app = cloud_app("cf_regex").await;

    // Regex op: match resource_id by pattern. Exercises the bind-param'd regex
    // path through the full HTTP stack (serde → compile → execute).
    let dim = json!({
        "dimension": {
            "name": "res_kind",
            "label": "Resource kind",
            "type": "custom",
            "rules": [{
                "conditions": [{"column": "resource_id", "op": "regex", "value": "^i-"}],
                "value": "EC2-Instance"
            }],
            "fallback": "Other"
        }
    });
    let _ = post_ok(&app, "/api/v1/dimensions", dim).await;

    let query = cost_query(&["res_kind"], 20);
    let body = post_ok(&app, "/api/v1/query", query).await;

    let rows = body["data"]["rows"].as_array().unwrap();
    // Only AWS row has resource_id "i-001" → EC2-Instance $100; the other two → Other.
    assert_bucket_costs(rows, "res_kind", &[("EC2-Instance", 100), ("Other", 250)]);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn e2e_costformation_malformed_regex_rejected_before_persistence() {
    let app = cloud_app("cf_bad_regex").await;

    // Apply compiles the definition before writing it, so malformed regexes are
    // rejected at the persistence boundary — not stored for a later query to
    // discover, and never allowed to panic the service.
    let dim = json!({
        "dimension": {
            "name": "bad_regex",
            "label": "bad",
            "type": "custom",
            "rules": [{
                "conditions": [{"column": "resource_id", "op": "regex", "value": "[unclosed"}],
                "value": "X"
            }],
            "fallback": "Y"
        }
    });
    let (status, body) = send(&app, "POST", "/api/v1/dimensions", Some(dim)).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "malformed regex must be rejected before persistence: {body}"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("regex"),
        "error should mention regex: {body}"
    );

    let _ = get_missing(&app, "/api/v1/dimensions/bad_regex").await;
}

// The summary excludes known test providers by default.

/// AWS ($100) and a large fractional `F64Probe` charge ($12,345,678,901,234.56789).
const PROBE_CONTAMINATION_CSV: &str = include_str!("fixtures/probe_contamination.csv");

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_summary_includes_probe_only_when_requested() {
    // The default summary must exclude the large precision-test value.
    let app = seeded_app("summary_exclude_test", PROBE_CONTAMINATION_CSV).await;

    let body = get_ok(&app, "/api/v1/summary").await;
    let data = extract_data(&body);

    // Only the AWS row counts.
    assert_eq!(data["total_records"], 1, "body: {body}");
    assert_eq!(
        cost_value(data, "total_effective_cost"),
        BigDecimal::from(100),
        "default summary excludes F64Probe"
    );

    assert_eq!(data["providers"], json!(["AWS"]));

    // cost_by_provider must not contain F64Probe either.
    let by_provider = data["cost_by_provider"].as_object().unwrap();
    assert!(!by_provider.contains_key("F64Probe"));
    assert_eq!(json_cost(by_provider, "AWS"), BigDecimal::from(100));

    let body = get_ok(&app, "/api/v1/summary?include_test=true").await;
    let data = extract_data(&body);

    // Both rows count.
    assert_eq!(data["total_records"], 2, "body: {body}");
    assert_eq!(
        cost_value(data, "total_effective_cost"),
        BigDecimal::from_str("12345678901334.56789").unwrap(),
        "include_test=true preserves the exact F64Probe total"
    );

    // F64Probe appears in the provider list and the by-provider breakdown.
    assert!(
        data["providers"]
            .as_array()
            .unwrap()
            .contains(&json!("F64Probe"))
    );
    let by_provider = data["cost_by_provider"].as_object().unwrap();
    assert!(by_provider.contains_key("F64Probe"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_summary_default_excludes_all_known_test_provider_names() {
    // One $10 AWS row and a $1,000,000 row for each known test provider.
    let csv = include_str!("fixtures/known_test_providers.csv");
    let app = seeded_app("summary_all_test_names", csv).await;

    let body = get_ok(&app, "/api/v1/summary").await;
    let data = extract_data(&body);

    assert_eq!(
        data["total_records"], 1,
        "all test providers must be excluded"
    );
    assert_eq!(
        cost_value(data, "total_effective_cost"),
        BigDecimal::from(10)
    );
}

// Period-over-period comparison queries use a Rust-side result join.

/// Seed two months of FOCUS data: current (2024-09) + comparison (2024-08).
/// EC2 and S3 exist in both periods; RDS exists only in current (null deltas).
const TWO_PERIODS_CSV: &str = include_str!("fixtures/two_periods.csv");

/// Current range: 2024-11..2025-01. EC2 rows are the current top 2.
/// Shifted comparison range with `offset_periods=2`: 2024-09..2024-11.
const TIME_SERIES_RANKING_CSV: &str = include_str!("fixtures/time_series_ranking.csv");

fn service_query() -> Value {
    json!({"spec": {
        "dimensions": ["service"],
        "metrics": ["effective_cost"],
        "time_range": september()
    }})
}

fn ranking_query(include_time_series: bool) -> Value {
    json!({"spec": {
        "dimensions": ["service"],
        "metrics": ["effective_cost"],
        "comparison": {"offset_periods": 2},
        "include_time_series": include_time_series,
        "time_range": {"start": "2024-11-01", "end": "2025-01-01", "granularity": "monthly"},
        "sort": descending("effective_cost"),
        "limit": 2
    }})
}

fn row_by_service_and_period<'a>(rows: &'a [Value], service: &str, period: &str) -> &'a Value {
    rows.iter()
        .find(|r| {
            r["service"].as_str() == Some(service)
                && r["period"].as_str().is_some_and(|p| p.starts_with(period))
        })
        .unwrap_or_else(|| panic!("row for service {service} period {period} missing: {rows:?}"))
}

/// Compare decimal costs with the same sub-cent tolerance as query totals.
#[track_caller]
fn assert_cost(row: &Value, field: &str, expected: &str, ctx: &str) {
    let actual = cost_value(row, field);
    assert!(
        within_cent(&actual, expected),
        "{ctx}: expected {expected}, got {actual}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_comparison_returns_delta_fields() {
    // An empty comparison selects the previous month and all cost metrics.
    let app = seeded_app("comparison_deltas", TWO_PERIODS_CSV).await;

    let mut query = service_query();
    query["spec"]["comparison"] = json!({});
    query["spec"]["sort"] = descending("effective_cost");
    let body = post_ok(&app, "/api/v1/query", query).await;
    let rows = extract_data(&body)["rows"].as_array().unwrap();

    // EC2: 50000 vs 42000 → +8000, +19.05.
    let ec2 = row_by(rows, "service", "Amazon EC2");
    assert_cost(ec2, "effective_cost", "50000.0", "EC2 current");
    assert_cost(ec2, "effective_cost_previous", "42000.0", "EC2 previous");
    assert_cost(ec2, "effective_cost_delta", "8000.0", "EC2 delta");
    assert_cost(ec2, "effective_cost_delta_pct", "19.05", "EC2 delta_pct");

    // S3: 12500 vs 11800 → +700, +5.93.
    let s3 = row_by(rows, "service", "Amazon S3");
    assert_cost(s3, "effective_cost_delta", "700.0", "S3 delta");
    assert_cost(s3, "effective_cost_delta_pct", "5.93", "S3 delta_pct");

    // RDS: current only, no comparison → null fields (LEFT JOIN from current).
    let rds = row_by(rows, "service", "Amazon RDS");
    assert_eq!(rds["effective_cost_previous"], Value::Null);
    assert_eq!(rds["effective_cost_delta"], Value::Null);
    assert_eq!(rds["effective_cost_delta_pct"], Value::Null);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_comparison_time_series_aligns_periods_and_ignores_prior_ranking() {
    let app = seeded_app("comparison_time_series_align", TIME_SERIES_RANKING_CSV).await;

    let query = ranking_query(true);
    let body = post_ok(&app, "/api/v1/query", query).await;
    let rows = extract_data(&body)["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "current limit applies only to current rows");

    let nov = row_by_service_and_period(rows, "Amazon EC2", "2024-11-01");
    assert_cost(
        nov,
        "effective_cost_previous",
        "10.0",
        "November EC2 previous",
    );
    let dec = row_by_service_and_period(rows, "Amazon EC2", "2024-12-01");
    assert_cost(
        dec,
        "effective_cost_previous",
        "20.0",
        "December EC2 previous",
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_comparison_period_breakdown_aggregates_months_and_exports_totals() {
    let app = seeded_app("comparison_period_breakdown", TIME_SERIES_RANKING_CSV).await;

    let mut query = ranking_query(false);
    for granularity in ["monthly", "daily"] {
        query["spec"]["time_range"]["granularity"] = json!(granularity);
        let body = post_ok(&app, "/api/v1/query", query.clone()).await;
        let rows = extract_data(&body)["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "one aggregate row per service");
        assert!(rows.iter().all(|row| row.get("period").is_none()));
        assert_eq!(rows[0]["service"], "Amazon EC2");
        for (service, current, previous, delta, percentage) in [
            ("Amazon EC2", "190", "30", "160", "533.33"),
            ("Amazon S3", "3", "1900", "-1897", "-99.84"),
        ] {
            let row = row_by(rows, "service", service).as_object().unwrap();
            for (metric, expected) in [
                ("effective_cost", current),
                ("effective_cost_previous", previous),
                ("effective_cost_delta", delta),
                ("effective_cost_delta_pct", percentage),
            ] {
                assert_eq!(
                    json_cost(row, metric),
                    BigDecimal::from_str(expected).unwrap(),
                    "{service} {metric} at {granularity} granularity"
                );
            }
        }
    }

    query["format"] = json!("csv");
    let (status, _, bytes) = send_raw(&app, "POST", "/api/v1/query", Some(query)).await;
    assert_eq!(status, StatusCode::OK);
    let mut reader = csv::Reader::from_reader(bytes.as_ref());
    let headers = reader.headers().unwrap().clone();
    assert!(!headers.iter().any(|column| column == "period"));
    let records = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(records.len(), 2, "CSV also has one row per service");
    let service_column = headers
        .iter()
        .position(|column| column == "service")
        .unwrap();
    let ec2 = records
        .iter()
        .find(|record| &record[service_column] == "Amazon EC2")
        .unwrap();
    for (metric, expected) in [
        ("effective_cost", "190"),
        ("effective_cost_previous", "30"),
        ("effective_cost_delta", "160"),
        ("effective_cost_delta_pct", "533.33"),
    ] {
        let column = headers.iter().position(|header| header == metric).unwrap();
        assert_eq!(
            BigDecimal::from_str(&ec2[column]).unwrap(),
            BigDecimal::from_str(expected).unwrap(),
            "CSV {metric}"
        );
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_comparison_reconciliation_invariant() {
    let app = seeded_app("comparison_reconciliation", TWO_PERIODS_CSV).await;
    let mut query = service_query();
    let base = post_ok(&app, "/api/v1/query", query.clone()).await;
    let rows = extract_data(&base)["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for row in rows {
        for field in [
            "effective_cost_previous",
            "effective_cost_delta",
            "effective_cost_delta_pct",
        ] {
            assert!(
                !row.as_object().unwrap().contains_key(field),
                "unexpected {field}: {row}"
            );
        }
    }
    let sum_base: BigDecimal = rows.iter().map(|r| cost_value(r, "effective_cost")).sum();
    assert_eq!(sum_base, BigDecimal::from(71_400));

    // Adding comparison fields must not change current spend.
    query["spec"]["comparison"] = json!({});
    let compared = post_ok(&app, "/api/v1/query", query).await;
    let rows = extract_data(&compared)["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let sum_cmp: BigDecimal = rows.iter().map(|r| cost_value(r, "effective_cost")).sum();
    assert_eq!(sum_cmp, sum_base);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_comparison_invalid_options_return_400() {
    let app = build_app(setup_pool("comparison_invalid").await);
    for comparison in [
        json!({"offset_periods": 0}),
        json!({"metrics": ["not_a_real_metric"]}),
    ] {
        let mut query = service_query();
        query["spec"]["comparison"] = comparison.clone();
        let (status, body) = send(&app, "POST", "/api/v1/query", Some(query)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{comparison}: {body}");
    }
}

// Dimension value discovery

fn dimension_values(data: &Value) -> Vec<&str> {
    data["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["value"].as_str().unwrap())
        .collect()
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_builtin_provider_returns_spend_ranked_list() {
    let app = cloud_app("dimvals_provider").await;

    let body = get_ok(&app, "/api/v1/dimensions/provider/values").await;

    let data = extract_data(&body);
    assert_eq!(data["dimension"], "provider");
    let values = data["values"].as_array().expect("values is an array");
    assert_eq!(dimension_values(data), ["Azure", "AWS", "GCP"]);
    assert_eq!(data["total_values"], 3);
    assert_eq!(data["truncated"], false);

    assert_cost(&values[0], "effective_cost", "200.0", "top provider Azure");
    assert_eq!(values[0]["records"].as_i64(), Some(1));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_tag_returns_distinct_tag_values() {
    let app = cloud_app("dimvals_tag").await;

    let body = get_ok(&app, "/api/v1/dimensions/tag:team/values").await;

    let data = extract_data(&body);
    let mut names = dimension_values(data);
    names.sort_unstable();
    assert_eq!(names, ["backend", "data", "platform"]);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_custom_returns_computed_buckets() {
    // A custom (CASE) dimension returns the computed buckets,
    // not the raw tag values.
    let app = cloud_app("dimvals_custom").await;

    // Register a stored custom dimension that maps tags → computed buckets.
    let dim = json!({
        "dimension": {
            "name": "team_bucket",
            "label": "Team Bucket",
            "type": "custom",
            "rules": [
                {"conditions": [{"column": "tag:team", "op": "in", "value": ["platform", "backend"]}], "value": "Engineering"},
                {"conditions": [{"column": "tag:team", "op": "eq", "value": "data"}], "value": "Data"}
            ],
            "fallback": "Unallocated"
        }
    });
    let _ = post_ok(&app, "/api/v1/dimensions", dim).await;

    let body = get_ok(&app, "/api/v1/dimensions/team_bucket/values").await;

    let data = extract_data(&body);
    let values = data["values"].as_array().expect("values is an array");
    // Engineering = platform($100) + backend($200) = $300; Data = $50.
    assert_eq!(values.len(), 2);
    let eng = row_by(values, "value", "Engineering");
    assert_cost(eng, "effective_cost", "300.0", "Engineering");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_unknown_returns_422() {
    // An unknown dimension must return 422.
    let app = cloud_app("dimvals_unknown").await;

    let (status, body) = send(
        &app,
        "GET",
        "/api/v1/dimensions/totally_bogus_dimension/values",
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "expected 422, got {status}: {body}"
    );
    assert_eq!(body["success"], false);
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("totally_bogus_dimension"),
        "error must name the unknown dimension, got: {message}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_excludes_test_providers_by_default() {
    // builtin `provider` returns real providers; test providers
    // excluded by default, included with ?include_test=true.
    let pool = seeded_pool("dimvals_test_exclude", CLOUD_COSTS_CSV).await;
    let app = build_app(pool.clone());
    let csv = include_str!("fixtures/probe_provider.csv");
    let _ = costtorch_ingest::IngestionPipeline::ingest_csv(&pool, csv)
        .await
        .unwrap();

    let body = get_ok(&app, "/api/v1/dimensions/provider/values").await;
    assert_eq!(
        dimension_values(extract_data(&body)),
        ["Azure", "AWS", "GCP"]
    );

    // The large probe charge ranks first only when explicitly included.
    let body = get_ok(&app, "/api/v1/dimensions/provider/values?include_test=true").await;
    assert_eq!(
        dimension_values(extract_data(&body)),
        ["F64Probe", "Azure", "AWS", "GCP"]
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_limit_truncates_and_sets_flag() {
    // ?limit caps results and sets truncated=true.
    let app = cloud_app("dimvals_limit").await;

    let body = get_ok(&app, "/api/v1/dimensions/provider/values?limit=2").await;
    let data = extract_data(&body);
    let values = data["values"].as_array().unwrap();
    assert_eq!(values.len(), 2, "limit=2 caps the returned values");
    assert_eq!(data["total_values"], 3, "total_values is untruncated");
    assert_eq!(data["truncated"], true);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_search_filters_by_prefix() {
    // ?search filters by prefix (type-ahead).
    let app = cloud_app("dimvals_search").await;

    let body = get_ok(&app, "/api/v1/dimensions/provider/values?search=A").await;
    let data = extract_data(&body);
    assert_eq!(dimension_values(data), ["Azure", "AWS"]);
    assert_eq!(
        data["total_values"], 2,
        "total_values reflects the prefix filter"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_sort_value_is_alphabetical() {
    // ?sort=value → alphabetical by value (ascending).
    let app = cloud_app("dimvals_sort_value").await;

    let body = get_ok(&app, "/api/v1/dimensions/provider/values?sort=value").await;
    assert_eq!(
        dimension_values(extract_data(&body)),
        ["AWS", "Azure", "GCP"]
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_dimension_values_backward_compat_existing_routes_unchanged() {
    // Existing /dimensions (list) and
    // /dimensions/{name} (get def) still work alongside the new /values route.
    let app = cloud_app("dimvals_backcompat").await;

    // List still works.
    let body = get_ok(&app, "/api/v1/dimensions").await;
    assert!(body["data"]["dimensions"].is_array());

    // Get-one still works (the more specific /values route must not shadow it).
    let body = get_ok(&app, "/api/v1/dimensions/provider").await;
    assert_eq!(body["data"]["name"], "provider");
}

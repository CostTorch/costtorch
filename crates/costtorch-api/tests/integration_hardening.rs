//! Regression tests for cross-layer trust and correctness boundaries.

mod support;

use axum::http::StatusCode;
use costtorch_test_utils::setup_pool;
use serde_json::{Value, json};

use support::request;

fn csv(cost: &str, tags: &str) -> String {
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer
        .write_record([
            "ProviderName",
            "BillingAccountId",
            "BillingCurrency",
            "BillingPeriodStart",
            "BillingPeriodEnd",
            "EffectiveCost",
            "BilledCost",
            "ChargeCategory",
            "Tags",
        ])
        .unwrap();
    writer
        .write_record([
            "ReviewProvider",
            "account",
            "USD",
            "2024-09-01 00:00:00",
            "2024-10-01 00:00:00",
            cost,
            cost,
            "Usage",
            tags,
        ])
        .unwrap();
    String::from_utf8(writer.into_inner().unwrap()).unwrap()
}

async fn query_status(app: &axum::Router, payload: Value, expected: StatusCode) -> Value {
    support::expect_status(app, "POST", "/api/v1/query", payload, expected).await
}

fn spec() -> Value {
    json!({"dimensions": [], "metrics": ["effective_cost", "count"], "time_range": {"start":"2024-09-01", "end":"2024-10-01", "granularity":"monthly"}, "limit":10})
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn accepted_json_and_money_survive_normalization() {
    let pool = setup_pool("hardening_normalization").await;
    let app = support::trusted_app(pool.clone());
    let body = support::expect_status(
        &app,
        "POST",
        "/api/v1/ingest",
        json!({"csv_content":csv("9007199254740993.125", " {\"team\":\"platform\"} ")}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(body["data"]["records_ingested"], 1);
    let tags: Value = sqlx::query_scalar("SELECT tags FROM cost_lines")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tags, json!({"team":"platform"}));
    let (_, body) = request(&app, "POST", "/api/v1/query", json!({"spec":spec()})).await;
    assert_eq!(
        body["data"]["rows"][0]["effective_cost"],
        "9007199254740993.125"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn postgres_numeric_overflow_is_a_row_rejection() {
    let app = support::trusted_app(setup_pool("hardening_numeric_range").await);
    let body = support::expect_status(
        &app,
        "POST",
        "/api/v1/ingest",
        json!({"csv_content":csv("1e200000", "{}")}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(body["data"]["records_ingested"], 0);
    assert_eq!(body["data"]["records_rejected"], 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn nullable_tag_values_do_not_break_discovery() {
    let app = support::trusted_app(setup_pool("hardening_null_tags").await);
    let (_, body) = request(
        &app,
        "POST",
        "/api/v1/ingest",
        json!({"csv_content":csv("10", "{\"team\":null}")}),
    )
    .await;
    assert_eq!(body["data"]["records_ingested"], 1);
    let body =
        support::expect_status(&app, "GET", "/api/v1/summary", Value::Null, StatusCode::OK).await;
    assert_eq!(body["data"]["tag_keys"]["team"], json!([]));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn builtin_dimension_cannot_be_overwritten() {
    let app = support::trusted_app(setup_pool("hardening_builtin_protection").await);
    let body = support::expect_status(
        &app,
        "POST",
        "/api/v1/dimensions",
        json!({"dimension":{"name":"provider", "type":"custom", "rules":[], "fallback":"All"}}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("reserved")
    );
    let (_, body) = request(&app, "GET", "/api/v1/dimensions/provider", Value::Null).await;
    assert_eq!(body["data"]["type"], "builtin");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn custom_dimension_filter_uses_the_grouping_expression() {
    let app = support::trusted_app(setup_pool("hardening_custom_filter").await);
    let _ = request(
        &app,
        "POST",
        "/api/v1/ingest",
        json!({"csv_content":csv("10", "{}")}),
    )
    .await;
    let dimension = json!({"name":"review_team", "type":"custom", "rules":[{"conditions":[{"column":"provider_name", "op":"eq", "value":"ReviewProvider"}], "value":"Team A"}], "fallback":"Other"});
    let mut query = spec();
    query["dimensions"] = json!(["review_team"]);
    query["filters"] =
        json!({"type":"condition", "column":"review_team", "op":"eq", "value":"Team A"});
    let body = query_status(
        &app,
        json!({"spec":query, "dimensions_defs":[dimension]}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(body["data"]["rows"][0]["effective_cost"], "10");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn charge_time_query_keeps_long_billing_intervals() {
    let pool = setup_pool("hardening_charge_time").await;
    let app = support::trusted_app(pool.clone());
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_currency, billing_period_start, billing_period_end, charge_period_start, charge_period_end, effective_cost) VALUES (decode('01','hex'), 'ReviewProvider', 'account', 'USD', '2024-01-01', '2024-04-01', '2024-03-15', '2024-03-16', 10)").execute(&pool).await.unwrap();
    let mut query = spec();
    query["time_range"]["start"] = json!("2024-03-01");
    query["time_range"]["end"] = json!("2024-04-01");
    let body = query_status(&app, json!({"spec":query}), StatusCode::OK).await;
    assert_eq!(body["data"]["rows"][0]["count"], 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn reconciliation_rejects_unknown_denominations_and_bad_dates() {
    let pool = setup_pool("hardening_reconciliation").await;
    let _ = sqlx::query("INSERT INTO invoice_details (fingerprint, invoice_detail_id, invoice_id, invoice_issuer_name, billing_currency, billed_cost, billing_period_start, billing_period_end) VALUES (decode('01','hex'), 'detail', 'invoice', 'ReviewProvider', NULL, 10, '2024-09-01', '2024-10-01')").execute(&pool).await.unwrap();
    let app = support::trusted_app(pool);
    let _ = support::expect_status(
        &app,
        "POST",
        "/api/v1/reconciliation/invoice-tie-out",
        json!({"time_range":spec()["time_range"]}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let _ = support::expect_status(
        &app,
        "POST",
        "/api/v1/reconciliation/invoice-tie-out",
        json!({"time_range":{"start":"not-a-date","end":"2024-10-01","granularity":"monthly"}}),
        StatusCode::BAD_REQUEST,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn naive_input_is_utc_independent_of_database_timezone() {
    let pool = setup_pool("hardening_utc_input").await;
    let mut connection = pool.acquire().await.unwrap();
    let _ = sqlx::query("SET TIME ZONE 'America/New_York'")
        .execute(&mut *connection)
        .await
        .unwrap();
    let outcome =
        costtorch_ingest::IngestionPipeline::ingest_csv_on(&mut connection, &csv("10", "{}"))
            .await
            .unwrap();
    assert_eq!(outcome.records_ingested, 1);
    let timestamp: String = sqlx::query_scalar(
        "SELECT (billing_period_start AT TIME ZONE 'UTC')::text FROM cost_lines",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(timestamp, "2024-09-01 00:00:00");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn metric_case_cannot_change_decimal_serialization() {
    let app = support::trusted_app(setup_pool("hardening_metric_case").await);
    let _ = request(
        &app,
        "POST",
        "/api/v1/ingest",
        json!({"csv_content":csv("9007199254740993.125", "{}")}),
    )
    .await;
    let mut query = spec();
    query["metrics"] = json!(["EFFECTIVE_COST"]);
    let body = query_status(&app, json!({"spec":query}), StatusCode::OK).await;
    assert_eq!(
        body["data"]["rows"][0]["effective_cost"],
        "9007199254740993.125"
    );
    assert_eq!(body["data"]["query"]["metrics"], json!(["effective_cost"]));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn prices_and_incompatible_quantities_are_not_summed() {
    let app = support::trusted_app(setup_pool("hardening_metric_semantics").await);
    let with_quantity = |cost: &str, quantity: &str, unit: &str| {
        let mut writer = csv::Writer::from_writer(Vec::new());
        let content = csv(cost, "{}");
        let mut reader = csv::Reader::from_reader(content.as_bytes());
        writer
            .write_record(reader.headers().unwrap().iter().chain([
                "ListUnitPrice",
                "ConsumedQuantity",
                "ConsumedUnit",
            ]))
            .unwrap();
        for record in reader.records() {
            writer
                .write_record(record.unwrap().iter().chain(["0.1", quantity, unit]))
                .unwrap();
        }
        String::from_utf8(writer.into_inner().unwrap()).unwrap()
    };
    let _ = support::expect_status(
        &app,
        "POST",
        "/api/v1/ingest",
        json!({"csv_content":with_quantity("10", "2", "hours")}),
        StatusCode::OK,
    )
    .await;
    let mut query = spec();
    query["metrics"] = json!(["list_unit_price"]);
    let _ = query_status(
        &app,
        json!({"spec":query}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    query["metrics"] = json!(["consumed_quantity"]);
    let body = query_status(&app, json!({"spec":query}), StatusCode::OK).await;
    assert_eq!(body["data"]["rows"][0]["consumed_quantity"], "2");
    assert_eq!(body["data"]["rows"][0]["consumed_unit"], "hours");
    let request = json!({"csv_content":with_quantity("11", "3", "GB"), "delivery":{"mode":{"type":"append"},"key":"mixed-unit"}});
    let body =
        support::expect_status(&app, "POST", "/api/v1/ingest", request, StatusCode::OK).await;
    assert_eq!(body["data"]["records_ingested"], 1);
    let _ = query_status(
        &app,
        json!({"spec":query}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn legacy_dimension_mutations_require_current_revisions() {
    let app = support::trusted_app(setup_pool("hardening_dimension_revisions").await);
    let dimension = json!({"name":"governed","type":"custom","rules":[],"fallback":"Before"});
    let created = support::expect_status(
        &app,
        "POST",
        "/api/v1/dimensions",
        json!({"dimension":dimension}),
        StatusCode::OK,
    )
    .await;
    let revision = created["data"]["revision"].as_i64().unwrap();
    let updated = json!({"name":"governed","type":"custom","rules":[],"fallback":"After"});
    let _ = support::expect_status(
        &app,
        "POST",
        "/api/v1/dimensions",
        json!({"dimension":updated}),
        StatusCode::CONFLICT,
    )
    .await;
    let body = support::expect_status(
        &app,
        "POST",
        "/api/v1/dimensions",
        json!({"dimension":updated,"expected_revision":revision}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(body["data"]["revision"], revision + 1);
    for path in [
        "/api/v1/dimensions/governed".to_string(),
        format!("/api/v1/dimensions/governed?expected_revision={revision}"),
    ] {
        let (status, body) = request(&app, "DELETE", &path, Value::Null).await;
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "unguarded or stale delete: {body}"
        );
    }
    let _ = support::expect_status(
        &app,
        "DELETE",
        &format!(
            "/api/v1/dimensions/governed?expected_revision={}",
            revision + 1
        ),
        Value::Null,
        StatusCode::OK,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn storage_unrepresentable_values_are_rejected_per_row_before_casting() {
    let app = support::trusted_app(setup_pool("hardening_storage_representability").await);
    let cases = [
        csv("1", r#"{"nested":{"price":1e200000}}"#),
        csv("1_000.00", "{}"),
        csv("1", "{}").replace("2024-09-01 00:00:00", "2024-09-01T00:00:00.000000001Z"),
    ];
    for input in cases {
        let (status, body) =
            request(&app, "POST", "/api/v1/ingest", json!({"csv_content":input})).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "validation should reject a row, not fail its cast: {body}"
        );
        assert_eq!(body["data"]["records_rejected"], 1, "{body}");
        assert_eq!(body["data"]["records_ingested"], 0, "{body}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn malformed_stored_dimensions_fail_closed_without_exposing_definitions() {
    let pool = setup_pool("hardening_corrupt_dimensions").await;
    let app = support::trusted_app(pool.clone());
    for (kind, rules, allocation) in [
        ("custom", json!({"private_source_value":"secret"}), None),
        (
            "allocation",
            json!([]),
            Some(json!({"private_source_value":"secret"})),
        ),
        ("unknown_kind", json!([]), None),
    ] {
        let _ = sqlx::query("INSERT INTO dimensions (name, label, type, rules, allocation) VALUES ('corrupt', 'Corrupt', $1, $2, $3) ON CONFLICT (name) DO UPDATE SET type = EXCLUDED.type, rules = EXCLUDED.rules, allocation = EXCLUDED.allocation")
            .bind(kind).bind(rules).bind(allocation).execute(&pool).await.unwrap();
        for (method, path, input) in [
            ("GET", "/api/v1/dimensions", Value::Null),
            ("GET", "/api/v1/dimensions/corrupt", Value::Null),
            ("POST", "/api/v1/query", json!({"spec":spec()})),
        ] {
            let body = support::expect_status(
                &app,
                method,
                path,
                input,
                StatusCode::INTERNAL_SERVER_ERROR,
            )
            .await;
            assert!(!body.to_string().contains("secret"), "{body}");
            assert!(!body.to_string().contains("private_source_value"), "{body}");
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn legacy_non_finite_metrics_are_not_treated_as_missing_or_zero() {
    let pool = setup_pool("hardening_legacy_non_finite").await;
    let app = support::trusted_app(pool.clone());
    for value in ["NaN", "Infinity", "-Infinity"] {
        let _ = sqlx::query("DELETE FROM cost_lines")
            .execute(&pool)
            .await
            .unwrap();
        let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_currency, billing_period_start, billing_period_end, effective_cost) VALUES (decode('01','hex'), 'ReviewProvider', 'account', 'USD', '2024-09-01', '2024-10-01', $1::numeric)").bind(value).execute(&pool).await.unwrap();
        for comparison in [Value::Null, json!({"period":"month","offset_periods":1})] {
            let mut query = spec();
            query["comparison"] = comparison;
            let _ = query_status(
                &app,
                json!({"spec":query}),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await;
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn calculations_disclose_full_scope_metric_null_coverage_before_limits() {
    let pool = setup_pool("hardening_metric_coverage").await;
    let app = support::trusted_app(pool.clone());
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_currency, billing_period_start, billing_period_end, effective_cost) VALUES (decode('01','hex'), 'ReviewProvider', 'account', 'USD', '2024-09-01', '2024-10-01', 10), (decode('02','hex'), 'ReviewProvider', 'account', 'USD', '2024-09-01', '2024-10-01', NULL)").execute(&pool).await.unwrap();
    let body = query_status(&app, json!({"spec":spec()}), StatusCode::OK).await;
    assert_eq!(body["data"]["rows"][0]["effective_cost"], "10");
    let coverage = body["data"]["coverage"]
        .as_array()
        .expect("metric coverage must be disclosed");
    let monetary = coverage
        .iter()
        .find(|item| item["metric"] == "effective_cost")
        .unwrap();
    assert_eq!(monetary["input_rows"], "2");
    assert_eq!(monetary["observed_rows"], "1");
    assert_eq!(monetary["status"], "partial");
    assert_eq!(monetary["provider_semantics_verified"], false);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn dimension_loading_and_calculation_share_the_same_snapshot() {
    use std::time::Duration;
    let pool = setup_pool("hardening_dimension_snapshot").await;
    let _ = sqlx::query("INSERT INTO dimensions (name, label, type, rules, fallback) VALUES ('snapshot_group', 'Group', 'custom', '[]', 'Before')").execute(&pool).await.unwrap();
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_currency, billing_period_start, billing_period_end, effective_cost) VALUES (decode('01','hex'), 'ReviewProvider', 'account', 'USD', '2024-09-01', '2024-10-01', 10)").execute(&pool).await.unwrap();
    let mut session = costtorch_query::QuerySession::begin(&pool, Duration::from_secs(10))
        .await
        .unwrap();
    let dimensions = session.load_stored_dimensions().await.unwrap();
    let _ = sqlx::query("UPDATE dimensions SET fallback = 'After', revision = revision + 1 WHERE name = 'snapshot_group'").execute(&pool).await.unwrap();
    let mut input = spec();
    input["dimensions"] = json!(["snapshot_group"]);
    let query = serde_json::from_value(input).unwrap();
    let compiled = costtorch_query::compile_query(&query, &dimensions).unwrap();
    let rows = session.execute(&compiled, "cost_lines").await.unwrap();
    assert_eq!(rows[0]["snapshot_group"], "Before");
    assert_eq!(rows[0]["effective_cost"], "10");
    session.finish().await.unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn allocations_reject_partial_metric_inputs_instead_of_zero_filling() {
    let pool = setup_pool("hardening_allocation_missingness").await;
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_currency, billing_period_start, billing_period_end, effective_cost) VALUES (decode('01','hex'), 'ReviewProvider', 'account', 'USD', '2024-09-01', '2024-10-01', 10), (decode('02','hex'), 'ReviewProvider', 'account', 'USD', '2024-09-01', '2024-10-01', NULL)").execute(&pool).await.unwrap();
    let app = support::trusted_app(pool);
    let mut query = spec();
    query["dimensions"] = json!(["shared_review"]);
    let definition = json!({"name":"shared_review","type":"allocation","allocation":{"base_dimension":"provider","rules":[{"name":"shared","spend_filter":{"type":"condition","column":"provider_name","op":"eq","value":"ReviewProvider"},"method":{"type":"even"}}]}});
    let body = query_status(
        &app,
        json!({"spec":query,"dimensions_defs":[definition]}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("complete observed")
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn quantity_comparison_uses_registry_semantics_and_independent_coverage() {
    let pool = setup_pool("hardening_quantity_comparison").await;
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_currency, billing_period_start, billing_period_end, consumed_quantity, consumed_unit) VALUES (decode('01','hex'), 'ReviewProvider', 'account', 'USD', '2024-09-01', '2024-10-01', 3, 'hours'), (decode('02','hex'), 'ReviewProvider', 'account', 'USD', '2024-08-01', '2024-09-01', 2, 'hours')").execute(&pool).await.unwrap();
    let app = support::trusted_app(pool);
    let mut query = spec();
    query["metrics"] = json!(["consumed_quantity"]);
    query["comparison"] = json!({"period":"month","offset_periods":1});
    let body = query_status(&app, json!({"spec":query}), StatusCode::OK).await;
    assert_eq!(body["data"]["rows"][0]["consumed_quantity_delta"], "1");
    assert_eq!(body["data"]["rows"][0]["consumed_quantity_previous"], "2");
    assert_eq!(body["data"]["coverage"][0]["status"], "complete");
    assert_eq!(body["data"]["comparison_coverage"][0]["input_rows"], "1");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn comparison_cardinality_cannot_silently_truncate_previous_groups() {
    let pool = setup_pool("hardening_comparison_cardinality").await;
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_currency, billing_period_start, billing_period_end, service_name, effective_cost) SELECT digest('previous-' || n::text, 'sha256'), 'ReviewProvider', 'account', 'USD', '2024-08-01', '2024-09-01', 'service-' || n::text, 1 FROM generate_series(1, 10001) n").execute(&pool).await.unwrap();
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_currency, billing_period_start, billing_period_end, service_name, effective_cost) VALUES (decode('01','hex'), 'ReviewProvider', 'account', 'USD', '2024-09-01', '2024-10-01', 'service-1', 10)").execute(&pool).await.unwrap();
    let app = support::trusted_app(pool);
    let mut query = spec();
    query["dimensions"] = json!(["service"]);
    query["limit"] = json!(1);
    query["comparison"] = json!({"period":"month","offset_periods":1});
    let body = query_status(
        &app,
        json!({"spec":query}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("10,000-row")
    );
}

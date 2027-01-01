//! Database and HTTP integration tests for invoice reconciliation.
//!
//! Pure calculation tests are in `costtorch-query/src/reconciliation.rs`.
//! This file checks database aggregation and the HTTP response contract.
//!
//! The fixtures use direct inserts to control billed cost and invoice IDs.
//! All tests have `#[ignore]`. Run them with `cargo test -p costtorch-api --test
//! integration_reconciliation -- --ignored`.

#[path = "support/http.rs"]
mod http;

use bigdecimal::BigDecimal;
use costtorch_api::AppState;
use costtorch_core::dimension::{Granularity, TimeRange};
use costtorch_query::{TieOutRequest, invoice_tie_out};
use costtorch_test_utils::setup_pool;
use sqlx::PgPool;

// HTTP test helpers.
use axum::http::StatusCode;

// ── Helpers ───────────────────────────────────────────────────────────

const START: &str = "2026-01-01T00:00:00Z";
const END: &str = "2026-02-01T00:00:00Z";
const QUERY_START: &str = "2026-01-01";
const QUERY_END: &str = "2026-02-01";

fn req() -> TieOutRequest {
    TieOutRequest {
        time_range: TimeRange {
            start: START.to_string(),
            end: END.to_string(),
            granularity: Granularity::Monthly,
        },
        invoice_issuer_name: None,
        billing_currency: None,
    }
}

fn bd(s: &str) -> BigDecimal {
    s.parse().unwrap()
}

/// Insert one `invoice_details` line.
async fn insert_invoice_detail(
    pool: &PgPool,
    invoice_id: &str,
    issuer: &str,
    billed: &str,
    period_start: &str,
) {
    let fp = format!("{invoice_id}|{issuer}|{billed}|{period_start}");
    let _ = sqlx::query(
        "INSERT INTO invoice_details \
         (fingerprint, invoice_detail_id, invoice_id, invoice_issuer_name, \
          billing_currency, billed_cost, billing_period_start, billing_period_end) \
         VALUES (digest($1,'sha256'), $2, $3, $4, 'USD', $5::numeric, $6::timestamptz, $7::timestamptz) \
         ON CONFLICT (fingerprint, billing_period_start) DO NOTHING",
    )
    .bind(fp.as_bytes())
    .bind(invoice_id)
    .bind(invoice_id)
    .bind(issuer)
    .bind((!billed.is_empty()).then_some(billed))
    .bind(period_start)
    .bind(END)
    .execute(pool)
    .await
    .unwrap();
}

/// Insert one `cost_lines` row with the minimal non-null columns.
async fn insert_cost_line(
    pool: &PgPool,
    provider: &str,
    invoice_id: Option<&str>,
    billed: &str,
    period_start: &str,
) {
    insert_cost_line_cur(pool, provider, invoice_id, billed, period_start, "USD").await;
}

/// Insert one `cost_lines` row with an explicit billing currency.
async fn insert_cost_line_cur(
    pool: &PgPool,
    provider: &str,
    invoice_id: Option<&str>,
    billed: &str,
    period_start: &str,
    currency: &str,
) {
    let inv = invoice_id.unwrap_or("");
    let fp = format!("{provider}|{inv}|{billed}|{period_start}|{currency}");
    let _ = sqlx::query(
        "INSERT INTO cost_lines \
         (fingerprint, provider_name, invoice_issuer_name, billing_account_id, billing_period_start, \
          billing_period_end, billing_currency, billed_cost, invoice_id) \
         VALUES (digest($1,'sha256'), $2, $2, $3, $4::timestamptz, $5::timestamptz, $6, $7::numeric, NULLIF($8,'')) \
         ON CONFLICT (fingerprint, billing_period_start) DO NOTHING",
    )
    .bind(fp.as_bytes())
    .bind(provider)
    .bind("acct-1")
    .bind(period_start)
    .bind(END)
    .bind(currency)
    .bind((!billed.is_empty()).then_some(billed))
    .bind(inv)
    .execute(pool)
    .await
    .unwrap();
}

/// Parse a NUMERIC-string money field from a serialized row.
fn money(v: &serde_json::Value, field: &str) -> BigDecimal {
    match &v[field] {
        serde_json::Value::String(s) => s.parse().unwrap(),
        other => panic!("{field} not a string: {other:?}"),
    }
}

/// Serialize a row to a Value for field extraction.
fn row_value(row: &costtorch_query::IssuerTieOut) -> serde_json::Value {
    serde_json::to_value(row).unwrap()
}

// ── Layer 2: DB integration ──────────────────────────────────────────

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_tie_out_passes_when_datasets_agree() {
    // Equal billed totals produce zero variance and no variance percentage.
    let pool = setup_pool("recon_pass").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "1000000", START).await;
    insert_invoice_detail(&pool, "INV-2", "AWS", "1700000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "1000000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-2"), "1700000", START).await;

    let result = invoice_tie_out(&pool, &req()).await.unwrap();
    assert_eq!(result.rows.len(), 1);
    let row = &result.rows[0];
    assert_eq!(row.invoice_issuer_name, "AWS");
    assert_eq!(money(&row_value(row), "variance"), bd("0"));
    assert!(row.variance_pct.is_none());
    assert!(row.coverage_pct.is_some());
    assert_eq!(row.invoices_matched, 2);
    assert_eq!(row.invoices_in_invoice_side_only, 0);
    assert_eq!(row.invoices_in_cost_line_side_only, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_tie_out_reports_variance_not_hidden() {
    // A 15,000 gap remains visible in the result.
    let pool = setup_pool("recon_variance").await;
    insert_invoice_detail(&pool, "INV-7", "AWS", "2700000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-7"), "2685000", START).await;

    let result = invoice_tie_out(&pool, &req()).await.unwrap();
    let row = &result.rows[0];
    let v = row_value(row);
    assert_eq!(money(&v, "variance"), bd("15000"));
    assert!(row.variance_pct.is_some(), "variance_pct must be present");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_one_sided_invoices_enumerated() {
    // The result counts invoices that are present on only one side.
    let pool = setup_pool("recon_one_sided").await;
    insert_invoice_detail(&pool, "INV-9", "AWS", "500", START).await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "1000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "1000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-12"), "300", START).await;

    let result = invoice_tie_out(&pool, &req()).await.unwrap();
    let row = &result.rows[0];
    assert_eq!(row.invoices_matched, 1);
    assert_eq!(row.invoices_in_invoice_side_only, 1);
    assert_eq!(row.invoices_in_cost_line_side_only, 1);
    assert_eq!(row_value(row)["invoices_with_variance"], 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_no_double_count_each_line_summed_once() {
    // Multiple lines for one invoice are summed once on each side.
    let pool = setup_pool("recon_no_double").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "1500", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "1000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "500", START).await;

    let result = invoice_tie_out(&pool, &req()).await.unwrap();
    let row = &result.rows[0];
    let v = row_value(row);
    assert_eq!(money(&v, "cost_line_side_billed_total"), bd("1500"));
    assert_eq!(money(&v, "invoice_side_billed_total"), bd("1500"));
    assert_eq!(money(&v, "variance"), bd("0"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_same_invoice_id_different_issuers_stays_separate() {
    // Same invoice IDs are common enough; issuer is part of the match key.
    let pool = setup_pool("recon_same_invoice_id").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "100", START).await;
    insert_invoice_detail(&pool, "INV-1", "Azure", "200", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "100", START).await;
    insert_cost_line(&pool, "Azure", Some("INV-1"), "200", START).await;

    let result = invoice_tie_out(&pool, &req()).await.unwrap();
    assert_eq!(result.rows.len(), 2);
    let aws = result
        .rows
        .iter()
        .find(|r| r.invoice_issuer_name == "AWS")
        .unwrap();
    let azure = result
        .rows
        .iter()
        .find(|r| r.invoice_issuer_name == "Azure")
        .unwrap();
    assert_eq!(aws.invoices_matched, 1);
    assert_eq!(azure.invoices_matched, 1);
    assert_eq!(
        money(&row_value(aws), "cost_line_side_billed_total"),
        bd("100")
    );
    assert_eq!(
        money(&row_value(azure), "cost_line_side_billed_total"),
        bd("200")
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_currency_guard_rejects_cross_currency() {
    // The calculation rejects an unscoped multi-currency range.
    let pool = setup_pool("recon_currency").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "1000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "1000", START).await;
    insert_cost_line_cur(&pool, "AWS", Some("INV-X"), "999", START, "CNY").await;

    let err = invoice_tie_out(&pool, &req()).await.unwrap_err();
    assert!(
        matches!(err, costtorch_query::QueryError::CurrencyScopeRequired(_)),
        "expected CurrencyScopeRequired, got {err:?}"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_currency_scope_filter_succeeds() {
    // A single-currency scope makes the request valid.
    let pool = setup_pool("recon_currency_scope").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "1000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "1000", START).await;
    insert_cost_line_cur(&pool, "AWS", Some("INV-X"), "999", START, "CNY").await;

    let mut r = req();
    r.billing_currency = Some("USD".to_string());
    let result = invoice_tie_out(&pool, &r).await.unwrap();
    assert_eq!(result.rows.len(), 1);
    assert_eq!(money(&row_value(&result.rows[0]), "variance"), bd("0"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_currency_guard_binds_issuer_filter() {
    let pool = setup_pool("recon_currency_issuer").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "1000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "1000", START).await;
    insert_cost_line_cur(&pool, "Azure", Some("INV-X"), "999", START, "CNY").await;

    let mut r = req();
    r.invoice_issuer_name = Some("AWS".to_string());
    let result = invoice_tie_out(&pool, &r).await.unwrap();
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.rows[0].invoice_issuer_name, "AWS");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_low_coverage_is_flagged() {
    // Sparse coverage produces the low_coverage status.
    let pool = setup_pool("recon_low_cov").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "100", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "100", START).await;
    // Cost-line spend without an invoice ID lowers coverage.
    insert_cost_line(&pool, "AWS", None, "1000000", START).await;

    let result = invoice_tie_out(&pool, &req()).await.unwrap();
    let row = &result.rows[0];
    assert_eq!(row.status, costtorch_query::TieOutStatus::LowCoverage);
    assert!(row.coverage_pct.is_some());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_test_fixture_providers_excluded() {
    // Reconciliation excludes all known test providers.
    let pool = setup_pool("recon_exclude").await;
    insert_cost_line(&pool, "F64Probe", Some("INV-1"), "999999999999", START).await;
    insert_cost_line(&pool, "Test", Some("INV-1"), "999999999999", START).await;
    let result = invoice_tie_out(&pool, &req()).await.unwrap();
    assert!(result.rows.is_empty(), "fixture providers must be excluded");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn db_empty_range_returns_empty_not_error() {
    // An empty result is valid.
    let pool = setup_pool("recon_empty").await;
    let result = invoice_tie_out(&pool, &req()).await.unwrap();
    assert!(result.rows.is_empty());
}

// ── Layer 3: HTTP E2E ─────────────────────────────────────────────────

fn build_app(pool: PgPool) -> axum::Router {
    let state = AppState::for_trusted_embedding(pool);
    costtorch_api::routes::api_router(state)
}

async fn tie_out(app: &axum::Router, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
    let response = http::send(
        app,
        "POST",
        "/api/v1/reconciliation/invoice-tie-out",
        None,
        Some(body),
    )
    .await;
    let (status, _, bytes) = http::read(response).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn monthly_range() -> serde_json::Value {
    serde_json::json!({
        "time_range": { "start": START, "end": END, "granularity": "monthly" }
    })
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn http_missing_billed_cost_is_not_zero_or_partial_spend() {
    let pool = setup_pool("recon_missing_cost").await;
    for issuer in [
        "Complete",
        "MissingDetail",
        "MissingLine",
        "MissingUnlinked",
    ] {
        insert_invoice_detail(&pool, "INV", issuer, "100", START).await;
        insert_cost_line(&pool, issuer, Some("INV"), "100", START).await;
    }
    insert_invoice_detail(&pool, "INV", "MissingDetail", "", START).await;
    insert_cost_line(&pool, "MissingLine", Some("INV"), "", START).await;
    insert_cost_line(&pool, "MissingUnlinked", None, "", START).await;
    insert_cost_line(&pool, "Complete", Some("INV"), "0", START).await;
    insert_cost_line_cur(&pool, "Complete", None, "", START, "EUR").await;
    insert_cost_line(&pool, "Complete", None, "", "2025-12-01T00:00:00Z").await;
    insert_invoice_detail(&pool, "ZERO", "Zero", "0", START).await;
    insert_cost_line(&pool, "Zero", Some("ZERO"), "0", START).await;

    let app = build_app(pool);
    let mut request = monthly_range();
    request["billing_currency"] = "USD".into();
    request["invoice_issuer_name"] = "Complete".into();
    let (status, body) = tie_out(&app, request.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["rows"][0]["status"], "ok");
    request["invoice_issuer_name"] = "Zero".into();
    let (status, body) = tie_out(&app, request.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let zero = &body["data"]["rows"][0];
    assert_eq!(zero["status"], "low_coverage");
    assert_eq!(zero["invoices_with_variance"], 0);
    assert!(zero["coverage_pct"].is_null());
    for issuer in ["MissingDetail", "MissingLine", "MissingUnlinked"] {
        request["invoice_issuer_name"] = issuer.into();
        let (status, body) = tie_out(&app, request.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{issuer}: {body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("billed_cost")
        );
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn http_unlinked_costs_keep_issuers_visible_without_inventing_invoices() {
    let pool = setup_pool("recon_unlinked_only").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "100", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "100", START).await;
    insert_cost_line(&pool, "Unlinked", None, "25.50", START).await;
    insert_cost_line(&pool, "ZeroNet", None, "25.50", START).await;
    insert_cost_line(&pool, "ZeroNet", None, "-25.50", START).await;

    let app = build_app(pool);
    let (status, body) = tie_out(&app, monthly_range()).await;
    assert_eq!(status, StatusCode::OK);
    let rows = body["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{body}");
    assert_eq!(rows[0]["invoice_issuer_name"], "AWS");
    assert_eq!(rows[0]["status"], "ok");
    assert_eq!(rows[0]["invoices_matched"], 1);
    assert_eq!(money(&rows[0], "coverage_pct"), bd("100"));

    assert_eq!(rows[1]["invoice_issuer_name"], "Unlinked");
    assert_eq!(money(&rows[1], "coverage_pct"), bd("0"));
    assert_eq!(rows[2]["invoice_issuer_name"], "ZeroNet");
    assert!(rows[2]["coverage_pct"].is_null());
    for row in &rows[1..] {
        assert_eq!(row["status"], "low_coverage");
        assert_eq!(money(row, "invoice_side_billed_total"), bd("0"));
        assert_eq!(money(row, "cost_line_side_billed_total"), bd("0"));
        assert_eq!(money(row, "variance"), bd("0"));
        assert!(row["variance_pct"].is_null());
        assert_eq!(row["invoices_matched"], 0);
        assert_eq!(row["invoices_with_variance"], 0);
        assert_eq!(row["invoices_in_invoice_side_only"], 0);
        assert_eq!(row["invoices_in_cost_line_side_only"], 0);
    }

    let mut request = monthly_range();
    request["invoice_issuer_name"] = "Unlinked".into();
    let (status, filtered) = tie_out(&app, request).await;
    assert_eq!(status, StatusCode::OK);
    let filtered_rows = filtered["data"]["rows"].as_array().unwrap();
    assert_eq!(filtered_rows.len(), 1, "{filtered}");
    assert_eq!(filtered_rows[0], rows[1]);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn http_offsetting_invoice_errors_do_not_reconcile() {
    let pool = setup_pool("recon_offsetting").await;
    for (id, invoice, cost) in [
        ("charge", "100.000000000000000001", "100"),
        ("credit", "-10.000000000000000001", "-10"),
    ] {
        insert_invoice_detail(&pool, id, "Acme", invoice, START).await;
        insert_cost_line(&pool, "Acme", Some(id), cost, START).await;
    }
    let app = build_app(pool.clone());
    for expected in ["variance", "low_coverage"] {
        if expected == "low_coverage" {
            insert_cost_line(&pool, "Acme", None, "100", START).await;
        }
        let (status, body) = tie_out(&app, monthly_range()).await;
        assert_eq!(status, StatusCode::OK);
        let row = &body["data"]["rows"][0];
        assert_eq!(money(row, "variance"), bd("0"));
        assert_eq!(row["invoices_matched"], 2);
        assert_eq!(row["status"], expected, "{row}");
        assert_eq!(row["invoices_with_variance"], 2);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn http_returns_200_with_per_issuer_shape() {
    // A successful response contains the stable result fields.
    let pool = setup_pool("recon_http_shape").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "1000", START).await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "1000", START).await;
    let app = build_app(pool);

    let (status, body) = tie_out(&app, monthly_range()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["success"], true);
    let row = &body["data"]["rows"][0];
    for field in [
        "invoice_issuer_name",
        "invoice_side_billed_total",
        "cost_line_side_billed_total",
        "variance",
        "coverage_pct",
        "invoices_matched",
        "invoices_in_invoice_side_only",
        "invoices_in_cost_line_side_only",
        "status",
    ] {
        assert!(
            row.get(field).is_some(),
            "missing fixed field '{field}' in row: {row}"
        );
    }
    assert_eq!(row["invoice_issuer_name"], "AWS");
    assert_eq!(row["invoices_with_variance"], 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn http_empty_result_is_200_empty_array() {
    // An empty result returns HTTP 200 and an empty array.
    let pool = setup_pool("recon_http_empty").await;
    let app = build_app(pool);
    let (status, body) = tie_out(&app, monthly_range()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["data"]["rows"].is_array());
    assert_eq!(body["data"]["rows"].as_array().unwrap().len(), 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn http_missing_time_range_is_400() {
    // A missing time_range returns HTTP 400.
    let pool = setup_pool("recon_http_400").await;
    let app = build_app(pool);
    let (status, _body) = tie_out(&app, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn http_cross_currency_is_422() {
    // An unscoped multi-currency request returns HTTP 422.
    let pool = setup_pool("recon_http_422").await;
    insert_invoice_detail(&pool, "INV-1", "AWS", "1000", START).await;
    insert_cost_line_cur(&pool, "AWS", Some("INV-X"), "999", START, "CNY").await;
    let app = build_app(pool);
    let (status, body) = tie_out(&app, monthly_range()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("billing_currency"),
        "422 message should name the currency resolution: {body}"
    );
}

// ── Layer 4: backward-compat ──────────────────────────────────────────

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn backward_compat_query_endpoint_unchanged() {
    // Additive-only: the existing /query route must keep working.
    let pool = setup_pool("recon_bwc_query").await;
    insert_cost_line(&pool, "AWS", Some("INV-1"), "1000", START).await;
    let app = build_app(pool);

    let body = serde_json::json!({
        "spec": {
            "dimensions": ["provider"],
            "metrics": ["billed_cost"],
            "time_range": { "start": QUERY_START, "end": QUERY_END, "granularity": "monthly" }
        }
    });
    let response = http::send(&app, "POST", "/api/v1/query", None, Some(body)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let (_, _, bytes) = http::read(response).await;
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["success"], true);
    assert!(v["data"]["rows"].is_array());
}

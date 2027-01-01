//! Integration + E2E coverage for the Tier-1 FOCUS conformance check.
//!
//! Pure unit tests live in `src/conformance.rs`. These tests need the real
//! pipeline / HTTP stack:
//!
//! - `[INTEGRATION/DB]` conformance runs BEFORE COPY — strict rejection ingests zero rows.
//! - `[INTEGRATION/DB]` warn-and-ingest default — rows still load, verdict threaded.
//! - `[INTEGRATION/DB]` strict mode does NOT over-reject a conformant batch.
//! - `[CONSTRAINT]` reconciliation invariant unaffected.
//!
//! All DB tests are `#[ignore]` (no database in the sandbox). Run with
//! `cargo test -- --ignored`.

use costtorch_ingest::IngestError;
use costtorch_ingest::conformance::ConformancePolicy;
use costtorch_ingest::pipeline::IngestionPipeline;
use costtorch_test_utils::test_pool;

/// A clean Cost & Usage v1.2 CSV with all 7 mandatory columns.
fn clean_cu_csv() -> String {
    "ProviderName,BillingCurrency,BillingAccountId,ChargeCategory,ChargeFrequency,BillingPeriodStart,BillingPeriodEnd,BilledCost,EffectiveCost,ChargePeriodStart,ChargePeriodEnd\n\
     AWS,USD,123456789012,Usage,Usage-Based,2024-09-01 00:00:00,2024-10-01 00:00:00,10.50,10.50,2024-09-15 10:00:00,2024-09-15 11:00:00\n"
        .to_string()
}

/// `clean_cu_csv` with the mandatory `ChargePeriodEnd` column removed from
/// **both** header and data — a balanced 10-column CSV. Conformance flags the
/// missing mandatory field while the row still loads. (A naive header-only
/// `.replace` left an extra data field and broke COPY — hence the explicit form.)
fn cu_csv_missing_charge_period_end() -> String {
    "ProviderName,BillingCurrency,BillingAccountId,ChargeCategory,ChargeFrequency,BillingPeriodStart,BillingPeriodEnd,BilledCost,EffectiveCost,ChargePeriodStart\n\
     AWS,USD,123456789012,Usage,Usage-Based,2024-09-01 00:00:00,2024-10-01 00:00:00,10.50,10.50,2024-09-15 10:00:00\n"
        .to_string()
}

// ── Scenario 10: strict rejection runs before COPY → zero rows ────────
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn strict_rejection_runs_before_copy_zero_rows() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");

    // Count rows before.
    let before: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(&mut *tx)
        .await
        .expect("count before");

    let csv = cu_csv_missing_charge_period_end();
    let err =
        IngestionPipeline::ingest_csv_on_with_policy(&mut tx, &csv, ConformancePolicy::Strict)
            .await
            .expect_err("strict mode must reject a non-conformant batch");

    let IngestError::ConformanceViolation(reason, verdict) = err else {
        panic!("expected ConformanceViolation, got {err:?}");
    };
    assert!(reason.contains("ChargePeriodEnd"));
    assert_eq!(
        verdict.mandatory_missing,
        vec!["ChargePeriodEnd".to_string()]
    );

    // No COPY ran → row count unchanged.
    let after: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(&mut *tx)
        .await
        .expect("count after");
    assert_eq!(before.0, after.0, "strict rejection must ingest zero rows");
}

// ── Scenario 11: warn-and-ingest default — rows still load, verdict in result
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn warn_default_ingests_and_threads_verdict() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");

    let csv = cu_csv_missing_charge_period_end();
    let result = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .expect("warn mode must still ingest");

    assert_eq!(result.records_ingested, 1, "rows load in warn mode");
    assert_eq!(result.conformance.level, "warn");
    assert_eq!(
        result.conformance.mandatory_missing,
        vec!["ChargePeriodEnd".to_string()]
    );
}

// ── Scenario 6/strict-over-reject: a conformant batch under strict mode loads
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn strict_mode_does_not_over_reject_conformant_batch() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");

    let csv = clean_cu_csv();
    let result =
        IngestionPipeline::ingest_csv_on_with_policy(&mut tx, &csv, ConformancePolicy::Strict)
            .await
            .expect("a conformant batch must load even under strict mode");

    assert_eq!(result.records_ingested, 1);
    assert!(result.conformance.mandatory_missing.is_empty());
    assert_eq!(result.conformance.level, "strict");
}

// ── Scenario 15: reconciliation invariant unaffected ─────────────────
#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn reconciliation_invariant_unaffected_by_conformance_check() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");

    // Warn-ingest a non-conformant file (missing ChargePeriodEnd).
    let csv = cu_csv_missing_charge_period_end();
    let result = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .expect("warn ingest");
    assert!(!result.conformance.mandatory_missing.is_empty());

    // Aggregation still holds: Σ (provider buckets) == Σ (grand total).
    let total: (sqlx::types::BigDecimal,) =
        sqlx::query_as("SELECT SUM(effective_cost) FROM cost_lines")
            .fetch_one(&mut *tx)
            .await
            .expect("total");
    let by_provider: Vec<(String, sqlx::types::BigDecimal)> = sqlx::query_as(
        "SELECT provider_name, SUM(effective_cost) FROM cost_lines GROUP BY provider_name",
    )
    .fetch_all(&mut *tx)
    .await
    .expect("by provider");

    let bucket_sum: sqlx::types::BigDecimal = by_provider
        .iter()
        .fold(sqlx::types::BigDecimal::from(0), |acc, (_, v)| acc + v);
    assert_eq!(
        total.0, bucket_sum,
        "Σ buckets == Σ total (no aggregation drift)"
    );
}

// ── Column-count deviations in validation reports ─────────────────────
//
// A ragged row (field count ≠ header count) is not copied into staging. The
// dry-run report surfaces the structural deviation, and ingest rejects the bad
// row before `COPY` so valid siblings can still load.
#[test]
fn column_count_deviation_is_reported_in_validate_report() {
    // 7-column header; the data row has 6 fields (ragged).
    let csv = "BilledCost,EffectiveCost,BillingCurrency,BillingAccountId,ChargeCategory,ChargePeriodStart,ChargePeriodEnd\n\
               10.50,10.50,USD,123456789012,Usage,2024-09-15 10:00:00\n";
    let report = costtorch_ingest::validate_csv(csv).expect("header parses");
    assert!(
        !report.valid,
        "a ragged CSV is not structurally loadable as FOCUS"
    );
    assert!(
        report
            .conformance
            .deviations
            .iter()
            .any(|d| d.kind == "column_count"),
        "ragged row must surface a column_count deviation: {:?}",
        report.conformance.deviations
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn validation_acceptance_matches_ingestion() {
    let pool = test_pool().await;
    let cases = [
        (
            "malformed tags",
            "not-json",
            "2024-09-01",
            "2024-10-01",
            "2024-09-15",
            "2024-09-16",
            "plain",
            false,
        ),
        ("missing timestamps", "{}", "", "", "", "", "plain", false),
        (
            "quoted multiline",
            "{}",
            "2024-09-01",
            "2024-10-01",
            "2024-09-15",
            "2024-09-16",
            "first line\nsecond line",
            true,
        ),
        (
            "charge period does not replace explicit billing scope",
            "NULL",
            "",
            "",
            "2024-09-15",
            "2024-09-16",
            "plain",
            false,
        ),
    ];
    for (name, tags, billing_start, billing_end, charge_start, charge_end, description, accepted) in
        cases
    {
        let mut writer = csv::Writer::from_writer(Vec::new());
        writer
            .write_record([
                "ProviderName",
                "BillingCurrency",
                "BillingAccountId",
                "ChargeCategory",
                "BillingPeriodStart",
                "BillingPeriodEnd",
                "BilledCost",
                "EffectiveCost",
                "ChargePeriodStart",
                "ChargePeriodEnd",
                "Tags",
                "ChargeDescription",
            ])
            .expect("write header");
        writer
            .write_record([
                "AWS",
                "USD",
                "acceptance-account",
                "Usage",
                billing_start,
                billing_end,
                "10.50",
                "10.50",
                charge_start,
                charge_end,
                tags,
                description,
            ])
            .expect("write row");
        let csv = String::from_utf8(writer.into_inner().expect("finish CSV")).expect("UTF-8");
        let report = costtorch_ingest::validate_csv(&csv).expect("validate CSV");
        assert_eq!(report.valid, accepted, "{name}: {report:?}");
        assert_eq!(report.rows_total, 1, "{name}");
        assert_eq!(report.rows_valid, usize::from(accepted), "{name}");
        assert_eq!(report.rows_skipped, usize::from(!accepted), "{name}");

        let mut tx = pool.begin().await.expect("begin isolated case");
        let result = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
            .await
            .expect("ingest CSV");
        assert_eq!(result.records_total, 1, "{name}");
        assert_eq!(
            result.records_ingested,
            u64::from(accepted),
            "{name}: {result:?}"
        );
        assert_eq!(
            result.records_rejected,
            u64::from(!accepted),
            "{name}: {result:?}"
        );
        assert_eq!(result.records_deduped, 0, "{name}");
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM cost_lines WHERE billing_account_id = 'acceptance-account'",
        )
        .fetch_one(&mut *tx)
        .await
        .expect("count accepted records");
        assert_eq!(count, i64::from(accepted), "{name}");
        tx.rollback().await.expect("roll back case");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn ragged_csv_rejects_row_before_copy() {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");

    let before: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(&mut *tx)
        .await
        .expect("count before");

    let csv = "BilledCost,EffectiveCost,BillingCurrency,BillingAccountId,ChargeCategory,ChargePeriodStart,ChargePeriodEnd\n\
               10.50,10.50,USD,123456789012,Usage,2024-09-15 10:00:00\n";
    let result = IngestionPipeline::ingest_csv_on(&mut tx, csv)
        .await
        .expect("ragged row is rejected before COPY");

    assert_eq!(result.records_total, 1);
    assert_eq!(result.records_ingested, 0);
    assert_eq!(result.records_rejected, 1);
    assert_eq!(result.issues[0].row, 2);
    assert_eq!(
        result.issues[0].reason,
        "wrong number of columns (expected 7)"
    );

    let after: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(&mut *tx)
        .await
        .expect("count after");
    assert_eq!(before.0, after.0, "rejected row must not land");
}

// ── Validation-only reports without database access ───────────────────
#[test]
fn validate_csv_dry_run_pure_logic_no_db() {
    use costtorch_ingest::validate_csv;
    let csv = "ProviderName,BillingCurrency,BillingAccountId,ChargeCategory,ChargeFrequency,ChargePeriodStart,ChargePeriodEnd,BilledCost,EffectiveCost,BillingPeriodStart,BillingPeriodEnd\n\
               AWS,USD,123456789012,Refund,Usage-Based,2024-09-15 10:00:00,2024-09-15 11:00:00,-5.00,-5.00,2024-09-01 00:00:00,2024-10-01 00:00:00\n";
    let report = validate_csv(csv).expect("parses");
    assert!(report.valid, "negative cost is advisory");
    assert!(
        report.warnings.iter().any(|w| w.rule == "negative_cost"),
        "Tier-2 negative_cost warning surfaced"
    );
    assert!(report.conformance.is_clean(), "structurally clean");
}

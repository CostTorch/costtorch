use std::str::FromStr;

use bigdecimal::BigDecimal;
use chrono::{NaiveDate, TimeZone, Utc};
use costtorch_generate::daily::{DEFAULT_SCALE_BASIS_POINTS, generate};
use costtorch_generate::demo::{
    DemoConfig, EnrichmentPlan, MonthPlan, build_initial_plans, materialize_plans,
};

const fn date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, day).expect("date")
}

fn config() -> DemoConfig {
    DemoConfig {
        months: 1,
        annual_run_rate: BigDecimal::from(2_000_000),
        as_of: Utc
            .with_ymd_and_hms(2026, 11, 1, 12, 0, 0)
            .single()
            .expect("time"),
        seed: 1,
        generation_version: costtorch_generate::demo::DEFAULT_GENERATION_VERSION.to_string(),
    }
}

fn plan() -> MonthPlan {
    let mut config = config();
    config.as_of = Utc
        .with_ymd_and_hms(2026, 10, 12, 0, 0, 0)
        .single()
        .expect("time");
    build_initial_plans(&config, &EnrichmentPlan::fallback())
        .expect("plans")
        .remove(0)
}

#[test]
fn daily_export_passes_strict_conformance_without_skipping_rows() {
    let export = generate(
        &plan(),
        date(11),
        config().as_of,
        DEFAULT_SCALE_BASIS_POINTS,
    )
    .expect("export");
    let validation = costtorch_ingest::validate_csv(&export.csv).expect("validation");
    assert!(validation.valid, "{:?}", validation.conformance);
    let strict = costtorch_ingest::conformance::check(
        &export.csv,
        costtorch_ingest::ConformancePolicy::Strict,
    );
    assert!(strict.is_clean(), "{strict:?}");
    assert_eq!(validation.rows_skipped, 0);
    assert_eq!(
        u64::try_from(validation.rows_total).expect("count"),
        export.row_count
    );
}

fn effective_cost_total(csv: &str) -> BigDecimal {
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let cost = reader
        .headers()
        .expect("headers")
        .iter()
        .position(|header| header == "EffectiveCost")
        .expect("effective cost column");
    reader
        .records()
        .map(|row| BigDecimal::from_str(&row.expect("cost row")[cost]).expect("exact cost"))
        .sum()
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn daily_deliveries_coexist_with_monthly_seed_and_replay_without_extra_cost() {
    let pool = costtorch_test_utils::setup_pool("generator_daily_delivery").await;
    let plan = plan();
    let monthly = materialize_plans(&config(), std::slice::from_ref(&plan)).expect("monthly");
    let original = costtorch_ingest::IngestionPipeline::ingest_csv(&pool, &monthly.cost_and_usage)
        .await
        .expect("monthly ingest");
    assert_eq!(original.records_rejected, 0);
    let original_total: BigDecimal =
        sqlx::query_scalar("SELECT SUM(effective_cost) FROM cost_lines")
            .fetch_one(&pool)
            .await
            .expect("monthly total");
    let mut expected_daily = BigDecimal::from(0);
    let mut expected_rows = 0_u64;
    for day in [11, 12] {
        let export = generate(&plan, date(day), config().as_of, 137).expect("daily");
        expected_daily += effective_cost_total(&export.csv);
        let outcome = costtorch_ingest::IngestionPipeline::ingest_csv_with_policy(
            &pool,
            &export.csv,
            costtorch_ingest::ConformancePolicy::Strict,
        )
        .await
        .expect("daily ingest");
        assert_eq!(outcome.records_rejected, 0);
        assert_eq!(outcome.records_ingested, export.row_count);
        expected_rows += export.row_count;
        let replay = costtorch_ingest::IngestionPipeline::ingest_csv_with_policy(
            &pool,
            &export.csv,
            costtorch_ingest::ConformancePolicy::Strict,
        )
        .await
        .expect("replay");
        assert_eq!(replay.records_ingested, 0);
        assert_eq!(replay.records_deduped, export.row_count);
    }
    let daily_total: BigDecimal = sqlx::query_scalar(
        "SELECT SUM(effective_cost) FROM cost_lines WHERE billing_account_id LIKE 'OWNCOST-DAILY-%'",
    )
    .fetch_one(&pool)
    .await
    .expect("daily total");
    let retained_monthly: BigDecimal = sqlx::query_scalar("SELECT SUM(effective_cost) FROM cost_lines WHERE billing_account_id NOT LIKE 'OWNCOST-DAILY-%'")
        .fetch_one(&pool).await.expect("retained monthly");
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cost_lines WHERE billing_account_id LIKE 'OWNCOST-DAILY-%'",
    )
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(daily_total, expected_daily);
    assert_eq!(retained_monthly, original_total);
    assert_eq!(
        u64::try_from(count).expect("nonnegative count"),
        expected_rows
    );
}

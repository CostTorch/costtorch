//! CostTorch validates full-scale daily exports and ingests them without losing links or costs.

use bigdecimal::BigDecimal;
use chrono::{Months, NaiveDate, TimeZone, Utc};
use costtorch_core::FocusDataset;
use costtorch_generate::daily;
use costtorch_generate::demo::{
    DEFAULT_GENERATION_VERSION, DemoConfig, EnrichmentPlan, MonthPlan, build_initial_plans,
    materialize_plans,
};
use costtorch_generate::full_daily::{
    DailyFile, Dataset, generate, generate_portfolio_since, generate_since,
};
use costtorch_ingest::{ConformancePolicy, IngestionPipeline, conformance, validate_csv};

const CUTOVER: chrono::DateTime<Utc> = date(13).and_hms_opt(19, 0, 0).unwrap().and_utc();

const fn date(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, day).unwrap()
}

fn fixture() -> (DemoConfig, MonthPlan) {
    let config = DemoConfig {
        months: 38,
        annual_run_rate: BigDecimal::from(2_000_000),
        as_of: Utc
            .with_ymd_and_hms(2026, 10, 14, 0, 17, 0)
            .single()
            .unwrap(),
        seed: 1,
        generation_version: DEFAULT_GENERATION_VERSION.to_owned(),
    };
    let plan = build_initial_plans(&config, &EnrichmentPlan::fallback())
        .unwrap()
        .pop()
        .unwrap();
    (config, plan)
}

#[test]
fn full_and_portfolio_files_conform_for_complete_and_cutover_days() {
    let (config, plan) = fixture();
    let day = date(13);
    let month_start = date(1).and_time(chrono::NaiveTime::MIN).and_utc();

    // Lock bytes independently of the dependency's tests: CostTorch resolves
    // its own feature graph, and earlier publication receipts are immutable.
    for (files, hashes) in [
        (
            generate(&plan, day, config.as_of).unwrap(),
            [
                "d9ecd9dd9e4c96ece793e000b8d267d257b517ddfdb66850251a05a1d4685c2b",
                "9aa7d8d70b72cea6df1de6093b71b221979a3aa3b73e86014bcdd874878bf06b",
                "ac5644ca0fe5c13db951295707d4c10118de29aba088c6c2f0c9272d4d467402",
                "95e054bf016d21e97c4f4ee08c2621462816f64ef0f87a1fc37dd504348698cf",
            ],
        ),
        (
            generate_portfolio_since(&plan, day, config.as_of, month_start).unwrap(),
            [
                "d9ecd9dd9e4c96ece793e000b8d267d257b517ddfdb66850251a05a1d4685c2b",
                "dd72ec1714e626fd9e73ac1b1552c0b0e18a2f0c580e4afaefa8e572ff19c9c0",
                "a4bb6628ed32224b93cf1dfe417f6559bccedfe2f086817ebc0fd9e7470795cf",
                "3d432288907bb7ba2e196e4c2442ebaed0340cf2dd7e359a079608923b2633c7",
            ],
        ),
    ] {
        assert_conformance(&files);
        assert_eq!(
            files
                .iter()
                .map(|file| file.export.content_sha256.as_str())
                .collect::<Vec<_>>(),
            hashes
        );
    }
    assert_conformance(&generate_since(&plan, day, config.as_of, CUTOVER).unwrap());
    assert_conformance(&generate_portfolio_since(&plan, day, config.as_of, CUTOVER).unwrap());
}

#[test]
fn standalone_daily_command_emits_the_strict_portfolio_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("day");
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_costtorch-generate"))
        .args(["daily", "--date", "2026-10-13", "--output"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let (config, plan) = fixture();
    let start = date(13).and_time(chrono::NaiveTime::MIN).and_utc();
    let files = generate_portfolio_since(&plan, date(13), config.as_of, start).unwrap();
    for file in files {
        let bytes = std::fs::read(output.join(file.dataset.filename())).unwrap();
        assert_eq!(
            bytes,
            file.export.csv.as_bytes(),
            "{}",
            file.dataset.as_str()
        );
    }
}

fn assert_conformance(files: &[DailyFile]) {
    assert_eq!(files.len(), 4);
    for file in files {
        let csv = &file.export.csv;
        let validation = validate_csv(csv).unwrap();
        assert!(
            validation.valid,
            "{}: {validation:?}",
            file.dataset.as_str()
        );
        let strict = conformance::check(csv, ConformancePolicy::Strict);
        assert!(strict.is_clean(), "{}: {strict:?}", file.dataset.as_str());

        let expected = match file.dataset {
            Dataset::BillingPeriod => FocusDataset::BillingPeriod,
            Dataset::ContractCommitment => FocusDataset::ContractCommitment,
            Dataset::InvoiceDetail => FocusDataset::InvoiceDetail,
            Dataset::CostAndUsage => FocusDataset::CostAndUsage,
        };
        let mut reader = csv::Reader::from_reader(csv.as_bytes());
        let headers = reader.headers().unwrap().iter().collect::<Vec<_>>();
        assert_eq!(FocusDataset::detect_from_headers(&headers), expected);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn four_datasets_ingest_with_cross_scope_links_exact_reconciliation_and_replay() {
    let (config, plan) = fixture();
    let cutoff = plan
        .billing_period_start
        .checked_add_months(Months::new(1))
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc();
    let as_of = config.as_of;
    let month = materialize_plans(
        &DemoConfig {
            as_of: cutoff,
            ..config
        },
        std::slice::from_ref(&plan),
    )
    .unwrap();
    let small = daily::generate(&plan, date(13), as_of, 100).unwrap();
    let partial = generate_since(&plan, date(13), as_of, CUTOVER).unwrap();
    let next_day = generate(&plan, date(14), cutoff).unwrap();

    let pool = costtorch_test_utils::setup_pool("generator_full_daily").await;
    let _ = IngestionPipeline::ingest_csv(&pool, &month.cost_and_usage)
        .await
        .unwrap();
    let _ = IngestionPipeline::ingest_csv(&pool, &small.csv)
        .await
        .unwrap();
    let retained: (i64, BigDecimal) =
        sqlx::query_as("SELECT count(*), sum(billed_cost) FROM cost_lines")
            .fetch_one(&pool)
            .await
            .unwrap();
    for files in [partial.as_slice(), next_day.as_slice()] {
        for file in files {
            let result = IngestionPipeline::ingest_csv_with_policy(
                &pool,
                &file.export.csv,
                ConformancePolicy::Strict,
            )
            .await
            .unwrap();
            assert_eq!(result.records_rejected, 0);
            assert_eq!(
                result.records_ingested,
                file.export.row_count,
                "{}",
                file.dataset.as_str()
            );
        }
        for file in files {
            let replay = IngestionPipeline::ingest_csv_with_policy(
                &pool,
                &file.export.csv,
                ConformancePolicy::Strict,
            )
            .await
            .unwrap();
            assert_eq!(
                replay.records_ingested,
                0,
                "{} replay",
                file.dataset.as_str()
            );
        }
    }
    let unchanged: (i64, BigDecimal) = sqlx::query_as("SELECT count(*),sum(billed_cost) FROM cost_lines WHERE billing_account_id NOT LIKE 'OWNCOST-DAILY-V2-%'").fetch_one(&pool).await.unwrap();
    assert_eq!(unchanged, retained);
    let missing_links: i64 = sqlx::query_scalar("SELECT count(*) FROM cost_lines c LEFT JOIN invoice_details i ON i.invoice_detail_id=c.invoice_detail_id AND i.invoice_id=c.invoice_id AND i.billing_account_id=c.billing_account_id AND i.billing_period_start=c.billing_period_start WHERE c.billing_account_id LIKE 'OWNCOST-DAILY-V2-%' AND i.id IS NULL").fetch_one(&pool).await.unwrap();
    assert_eq!(missing_links, 0);
    let missing_commitments: i64 = sqlx::query_scalar("SELECT count(*) FROM cost_lines c LEFT JOIN contract_commitments k ON k.contract_commitment_id=c.commitment_discount_id AND k.billing_account_id=c.billing_account_id AND k.contract_commitment_period_start=c.billing_period_start WHERE c.billing_account_id LIKE 'OWNCOST-DAILY-V2-%' AND c.commitment_discount_id IS NOT NULL AND k.id IS NULL").fetch_one(&pool).await.unwrap();
    assert_eq!(missing_commitments, 0);
    let variance: BigDecimal = sqlx::query_scalar("SELECT sum(abs(i.billed_cost-c.billed)) FROM invoice_details i JOIN (SELECT invoice_detail_id,sum(billed_cost) AS billed FROM cost_lines WHERE billing_account_id LIKE 'OWNCOST-DAILY-V2-%' GROUP BY invoice_detail_id) c USING(invoice_detail_id)").fetch_one(&pool).await.unwrap();
    assert_eq!(variance, BigDecimal::from(0));
    let scopes: i64 = sqlx::query_scalar("SELECT count(DISTINCT billing_period_start) FROM cost_lines WHERE billing_account_id LIKE 'OWNCOST-DAILY-V2-%'").fetch_one(&pool).await.unwrap();
    assert_eq!(scopes, 2);
    pool.close().await;
}

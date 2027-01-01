//! Consumer checks: contract fields, exact amounts and strict replay in CostTorch.

use bigdecimal::BigDecimal;
use chrono::NaiveDate;
use costtorch_generate::generate::{Config, Scenario, generate_contract_commitments};

const fn canonical_config() -> Config {
    Config {
        accounts_per_provider: 1,
        months: 1,
        start_month: NaiveDate::from_ymd_opt(2025, 1, 1).expect("valid test date"),
        services_per_account: 2,
        rows_per_service_per_month: 5,
        seed: 1,
        scenario: Scenario::StartupGrowth,
        anomalies: Vec::new(),
        catalog_path: None,
        providers: Vec::new(),
    }
}

#[test]
fn generated_contracts_use_official_fields_and_valid_periods() {
    let output = tempfile::tempdir().expect("create test output directory");
    let path = output.path().join("contract_commitments.csv");
    generate_contract_commitments(&path, &canonical_config()).expect("generate contracts");
    let content = std::fs::read_to_string(&path).expect("read generated contracts");
    let report = costtorch_ingest::validate_csv(&content).expect("validate contracts");
    assert!(report.rows_total > 0);
    assert!(
        report.valid,
        "missing headers: {:?}; rejected rows: {}",
        report.conformance.mandatory_missing, report.rows_skipped
    );
    let mut reader = csv::Reader::from_reader(content.as_bytes());
    let headers = reader.headers().expect("headers");
    assert!(
        !headers
            .iter()
            .any(|column| matches!(column, "CommitmentCost" | "BillingPeriodStart"))
    );
    for row in reader.deserialize::<std::collections::HashMap<String, String>>() {
        let row = row.expect("contract row");
        assert!(matches!(
            row["ContractCommitmentCategory"].as_str(),
            "Spend" | "Usage"
        ));
        assert!(!row["ContractId"].is_empty());
        assert!(row["ContractPeriodStart"] <= row["ContractCommitmentPeriodStart"]);
        assert!(row["ContractCommitmentPeriodEnd"] <= row["ContractPeriodEnd"]);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn generated_contracts_round_trip_exactly_across_contract_renewal() {
    let output = tempfile::tempdir().expect("create test output directory");
    let path = output.path().join("contract_commitments.csv");
    let mut config = canonical_config();
    config.months = 13;
    generate_contract_commitments(&path, &config).expect("generate contracts");
    let content = std::fs::read_to_string(&path).expect("read generated contracts");
    let mut expected = std::collections::BTreeMap::<String, BigDecimal>::new();
    let mut identities = std::collections::BTreeSet::new();
    let mut reader = csv::Reader::from_reader(content.as_bytes());
    for row in reader.deserialize::<std::collections::HashMap<String, String>>() {
        let row = row.expect("contract row");
        let amount = row["ContractCommitmentCost"]
            .parse::<BigDecimal>()
            .expect("exact cost");
        *expected.entry(row["BillingCurrency"].clone()).or_default() += amount;
        assert!(
            identities.insert(row["ContractCommitmentId"].clone()),
            "monthly tranches need distinct IDs"
        );
    }
    let pool = costtorch_test_utils::test_pool().await;
    let mut tx = pool.begin().await.expect("begin transaction");
    let result = costtorch_ingest::pipeline::IngestionPipeline::ingest_csv_on_with_policy(
        &mut tx,
        &content,
        costtorch_ingest::ConformancePolicy::Strict,
    )
    .await
    .expect("ingest generated commitments");
    assert_eq!(
        result.records_ingested,
        u64::try_from(identities.len()).expect("row count")
    );
    assert_eq!(result.records_rejected, 0);
    let actual: Vec<(String, BigDecimal)> = sqlx::query_as(
            "SELECT billing_currency, SUM(contract_commitment_cost) FROM contract_commitments GROUP BY billing_currency ORDER BY billing_currency",
        ).fetch_all(&mut *tx).await.expect("query exact costs");
    assert_eq!(actual, expected.into_iter().collect::<Vec<_>>());
    let invalid: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM contract_commitments WHERE billing_period_start IS NOT NULL \
             OR contract_period_start > contract_commitment_period_start OR contract_period_end < contract_commitment_period_end",
        ).fetch_one(&mut *tx).await.expect("verify contract periods");
    assert_eq!(invalid, 0);
    let replay = costtorch_ingest::pipeline::IngestionPipeline::ingest_csv_on_with_policy(
        &mut tx,
        &content,
        costtorch_ingest::ConformancePolicy::Strict,
    )
    .await
    .expect("replay commitments");
    assert_eq!(replay.records_ingested, 0);
    assert_eq!(replay.records_deduped, result.records_ingested);
}

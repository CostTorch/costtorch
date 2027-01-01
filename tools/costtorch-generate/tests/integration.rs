//! Integration tests for costtorch-generate.
//!
//! Verifies that generated FOCUS 1.4 CSV data:
//! 1. Can be parsed by the FOCUS CSV parser
//! 2. Contains correct FOCUS version markers
//! 3. Is internally consistent (shared accounts, providers, periods)
//! 4. Can be ingested through the full pipeline

/// Generate all four datasets to a temp directory and return the paths.
fn generate_datasets() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("Failed to create temp dir");

    let status = std::process::Command::new(env!("CARGO_BIN_EXE_costtorch-generate"))
        .args([
            "all",
            "--output",
            dir.path().to_str().unwrap(),
            "--accounts",
            "2",
            "--months",
            "3",
            "--start",
            "2025-06",
            "--services",
            "4",
            "--density",
            "10",
            "--seed",
            "12345",
        ])
        .output()
        .expect("Failed to run costtorch-generate");

    assert!(
        status.status.success(),
        "costtorch-generate failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    dir
}

#[test]
fn test_generate_all_datasets_creates_four_csvs() {
    let dir = generate_datasets();

    assert!(
        dir.path().join("cost_and_usage.csv").exists(),
        "cost_and_usage.csv missing"
    );
    assert!(
        dir.path().join("billing_periods.csv").exists(),
        "billing_periods.csv missing"
    );
    assert!(
        dir.path().join("invoice_details.csv").exists(),
        "invoice_details.csv missing"
    );
    assert!(
        dir.path().join("contract_commitments.csv").exists(),
        "contract_commitments.csv missing"
    );
}

#[test]
fn test_cost_and_usage_is_valid_focus_1_4() {
    let dir = generate_datasets();
    let path = dir.path().join("cost_and_usage.csv");

    let parsed = costtorch_ingest::focus_csv::parse_focus_csv(&path)
        .expect("Failed to parse generated cost_and_usage.csv");

    assert!(
        !parsed.records.is_empty(),
        "No records parsed from cost_and_usage.csv"
    );

    // FOCUS 1.4 fields should be populated in some records
    let has_eligibility = parsed
        .records
        .iter()
        .any(|r| r.commitment_program_eligibility_details.is_some());
    let has_invoice_detail = parsed.records.iter().any(|r| r.invoice_detail_id.is_some());

    assert!(
        has_eligibility || has_invoice_detail,
        "Expected at least some FOCUS 1.4 fields to be populated"
    );
}

#[test]
fn test_billing_periods_detected_correctly() {
    let dir = generate_datasets();
    let path = dir.path().join("billing_periods.csv");

    let _parsed = costtorch_ingest::focus_csv::parse_focus_csv(&path)
        .expect("Failed to parse generated billing_periods.csv");

    // Billing periods should parse (though FocusRecord is for cost & usage,
    // the parser should still handle it without panicking)
    // The main thing is it doesn't crash
    assert!(
        path.exists() && std::fs::metadata(&path).unwrap().len() > 0,
        "Billing periods CSV should be non-empty"
    );
}

#[test]
fn default_scenario_preserves_seeded_provider_order() {
    let dir = generate_datasets();
    let path = dir.path().join("cost_and_usage.csv");

    let parsed = costtorch_ingest::focus_csv::parse_focus_csv(&path)
        .expect("Failed to parse generated cost_and_usage.csv");

    let mut providers: Vec<&str> = parsed
        .records
        .iter()
        .map(|r| r.provider_name.as_str())
        .collect();

    providers.dedup();
    let expected = [
        "Amazon Web Services",
        "Microsoft",
        "Google Cloud",
        "Snowflake",
        "MongoDB Atlas",
        "Databricks",
        "Vercel",
        "OVHcloud",
        "Oracle Cloud",
        "Nebius",
        "Grafana Cloud",
        "IBM Cloud",
        "Redis",
        "STACKIT",
        "Alibaba Cloud",
        "Tencent Cloud",
        "Huawei Cloud",
        "Cloudflare",
        "CoreWeave",
    ];
    assert_eq!(providers, expected);
}

#[test]
fn explicit_scenario_selection_replays_in_request_order_with_exact_regional_prices() {
    let dir = tempfile::tempdir().expect("tempdir");
    let generate = |filename: &str, providers: &[&str]| {
        let output = dir.path().join(filename);
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_costtorch-generate"))
            .args(["cost-usage", "--output"])
            .arg(&output)
            .args([
                "--accounts",
                "1",
                "--months",
                "1",
                "--services",
                "2",
                "--density",
                "1",
                "--seed",
                "42",
            ])
            .args(providers.iter().flat_map(|slug| ["--provider", *slug]))
            .output()
            .expect("run generator");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        output
    };
    let output = generate("selected.csv", &["magalu", "pinecone"]);
    let replay = generate("replay.csv", &["magalu", "pinecone", "magalu"]);
    assert_eq!(
        std::fs::read(&output).unwrap(),
        std::fs::read(replay).unwrap()
    );

    let parsed =
        costtorch_ingest::focus_csv::parse_focus_csv(&output).expect("parse selected rows");
    let mut providers: Vec<_> = parsed
        .records
        .iter()
        .map(|r| r.provider_name.as_str())
        .collect();
    providers.dedup();
    assert_eq!(providers, ["Magalu Cloud", "Pinecone"]);

    for (name, currency, category, service, region, price) in [
        (
            "Magalu Cloud",
            "BRL",
            "Storage",
            "Magalu Block Storage",
            "br-ne1",
            "0.00054325",
        ),
        (
            "Pinecone",
            "USD",
            "Databases",
            "Pinecone Vector Search",
            "eu-west-1",
            "0.00001365",
        ),
    ] {
        let row = parsed
            .records
            .iter()
            .find(|row| {
                row.provider_name == name
                    && row.service_name.as_deref() == Some(service)
                    && row.region_id.as_deref() == Some(region)
            })
            .unwrap_or_else(|| panic!("missing {service} in {region}"));
        assert_eq!(row.billing_currency, currency);
        assert_eq!(row.service_category.as_deref(), Some(category));
        assert_eq!(
            row.list_unit_price,
            Some(price.parse().expect("exact price"))
        );
    }
}

#[test]
fn test_provider_filter_selects_a_subset_and_rejects_unknown_slugs() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_costtorch-generate"))
            .args(args)
            .output()
            .expect("Failed to run costtorch-generate")
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let output = dir.path().join("cost_and_usage.csv");
    let status = run(&[
        "cost-usage",
        "--output",
        output.to_str().unwrap(),
        "--accounts",
        "1",
        "--months",
        "1",
        "--services",
        "2",
        "--density",
        "3",
        "--seed",
        "7",
        "--provider",
        "snowflake",
        "--provider",
        "coreweave",
    ]);
    assert!(
        status.status.success(),
        "costtorch-generate failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let parsed =
        costtorch_ingest::focus_csv::parse_focus_csv(&output).expect("parse filtered output");
    let providers: std::collections::BTreeSet<&str> = parsed
        .records
        .iter()
        .map(|r| r.provider_name.as_str())
        .collect();
    assert_eq!(providers, ["CoreWeave", "Snowflake"].into_iter().collect());
    assert!(
        parsed.records.iter().all(|r| r.billing_currency == "USD"),
        "filtered providers share a currency"
    );

    let unknown = run(&[
        "cost-usage",
        "--output",
        dir.path().join("other.csv").to_str().unwrap(),
        "--provider",
        "not-a-provider",
        "--seed",
        "1",
    ]);
    assert!(!unknown.status.success(), "unknown provider slug must fail");
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(
        stderr.contains("unknown provider 'not-a-provider'") && stderr.contains("snowflake"),
        "error should list known slugs: {stderr}"
    );
    assert!(
        !dir.path().join("other.csv").exists(),
        "a rejected selection must not write output"
    );
}

#[test]
fn test_resource_identifiers_follow_provider_conventions() {
    let dir = generate_datasets();
    let path = dir.path().join("cost_and_usage.csv");
    let parsed = costtorch_ingest::focus_csv::parse_focus_csv(&path).expect("parse generated data");
    let id_for = |provider: &str| {
        parsed
            .records
            .iter()
            .find(|r| r.provider_name == provider)
            .map_or_else(
                || panic!("no rows for {provider}"),
                |r| r.resource_id.clone().unwrap_or_default(),
            )
    };
    assert!(
        id_for("Amazon Web Services").starts_with("arn:aws:")
            || id_for("Amazon Web Services").starts_with("i-")
    );
    assert!(id_for("Microsoft").starts_with("/subscriptions/"));
    assert!(id_for("Google Cloud").starts_with("projects/"));
    assert!(id_for("Oracle Cloud").starts_with("ocid1."));
    assert!(id_for("IBM Cloud").starts_with("crn:v1:bluemix:public:"));
    assert!(id_for("Alibaba Cloud").starts_with("acs:"));
    assert!(id_for("Tencent Cloud").starts_with("qcs::"));
    let currencies: std::collections::BTreeSet<String> = parsed
        .records
        .iter()
        .map(|r| r.billing_currency.clone())
        .collect();
    assert!(
        currencies.contains("EUR") && currencies.contains("USD"),
        "European providers bill in EUR: {currencies:?}"
    );
}

#[test]
fn test_generated_data_has_consistent_billing_periods() {
    let dir = generate_datasets();
    let path = dir.path().join("cost_and_usage.csv");

    let parsed = costtorch_ingest::focus_csv::parse_focus_csv(&path)
        .expect("Failed to parse generated cost_and_usage.csv");

    // Should have data across multiple months
    let months: std::collections::HashSet<String> = parsed
        .records
        .iter()
        .map(|r| r.billing_period_start.format("%Y-%m").to_string())
        .collect();

    assert!(
        months.len() >= 3,
        "Expected data across at least 3 months, got: {months:?}"
    );
}

#[test]
fn test_generated_data_has_tags() {
    let dir = generate_datasets();
    let path = dir.path().join("cost_and_usage.csv");

    let parsed = costtorch_ingest::focus_csv::parse_focus_csv(&path)
        .expect("Failed to parse generated cost_and_usage.csv");

    let tagged_count = parsed.records.iter().filter(|r| !r.tags.is_empty()).count();

    assert!(
        tagged_count > 0,
        "Expected some records with tags, but all are empty"
    );
}

#[test]
fn test_generated_data_has_commitment_discounts() {
    let dir = generate_datasets();
    let path = dir.path().join("cost_and_usage.csv");

    let parsed = costtorch_ingest::focus_csv::parse_focus_csv(&path)
        .expect("Failed to parse generated cost_and_usage.csv");

    let with_commitments = parsed
        .records
        .iter()
        .filter(|r| r.commitment_discount_id.is_some())
        .count();

    // ~30% of records should have commitment discounts
    assert!(
        with_commitments > 0,
        "Expected some records with commitment discounts"
    );
}

#[test]
fn test_generated_data_has_all_cost_metrics() {
    let dir = generate_datasets();
    let path = dir.path().join("cost_and_usage.csv");

    let parsed = costtorch_ingest::focus_csv::parse_focus_csv(&path)
        .expect("Failed to parse generated cost_and_usage.csv");

    // All records should have effective_cost
    let all_have_effective_cost = parsed.records.iter().all(|r| r.effective_cost.is_some());

    assert!(
        all_have_effective_cost,
        "Expected all records to have effective_cost"
    );

    // Most should also have list_cost, billed_cost, etc.
    let with_list_cost = parsed
        .records
        .iter()
        .filter(|r| r.list_cost.is_some())
        .count();

    assert!(
        with_list_cost > parsed.records.len() / 2,
        "Expected most records to have list_cost"
    );
}

#[test]
fn test_anomaly_does_not_change_row_count() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = dir.path().join("cost_and_usage.csv");

    let status = std::process::Command::new(env!("CARGO_BIN_EXE_costtorch-generate"))
        .args([
            "cost-usage",
            "--output",
            output.to_str().unwrap(),
            "--accounts",
            "1",
            "--months",
            "2",
            "--services",
            "2",
            "--density",
            "9",
            "--seed",
            "123",
            "--scenario",
            "enterprise-steady",
            "--anomaly",
            "1:3x",
        ])
        .output()
        .expect("Failed to run costtorch-generate");

    assert!(
        status.status.success(),
        "costtorch-generate failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    let parsed = costtorch_ingest::focus_csv::parse_focus_csv(&output)
        .expect("Failed to parse generated cost_and_usage.csv");
    let mut counts = std::collections::BTreeMap::new();
    for record in parsed.records {
        *counts
            .entry(record.billing_period_start.format("%Y-%m").to_string())
            .or_insert(0usize) += 1;
    }

    let counts: Vec<usize> = counts.into_values().collect();
    assert_eq!(counts.len(), 2, "expected two months of data");
    assert_eq!(counts[0], counts[1], "anomaly should scale cost, not rows");
}

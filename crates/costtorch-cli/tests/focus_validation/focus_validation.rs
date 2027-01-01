//! Explicit specification validation must work without a database or ingestion.

use serde_json::Value;

fn validate(content: &str, dataset: &str) -> std::process::Output {
    validate_encoded(content.as_bytes(), dataset, ".csv")
}

fn validate_encoded(content: &[u8], dataset: &str, extension: &str) -> std::process::Output {
    let file = tempfile::Builder::new()
        .suffix(extension)
        .tempfile()
        .unwrap();
    std::fs::write(file.path(), content).unwrap();
    super::costtorch()
        .env_remove("DATABASE_URL")
        .args([
            "--config",
            "/no/costtorch/config",
            "validate",
            "--focus-version",
            "1.3",
            "--dataset",
            dataset,
        ])
        .arg(file.path())
        .output()
        .unwrap()
}

#[test]
fn reports_all_requirements_without_a_database() {
    let output = validate(
        "ContractId,ContractCommitmentId\ncontract,commitment\n",
        "contract-commitment",
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "missing JSON report: {error}: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert!(!output.status.success());
    assert_eq!(report["focus_version"], "1.3");
    assert_eq!(report["status"], "non_conformant");
    let results = report["results"].as_array().unwrap();
    assert!(results.len() >= 1079);
    assert!(
        results
            .iter()
            .any(|rule| rule["rule_id"].as_str().unwrap().starts_with("META-"))
    );
    assert!(results.iter().any(|rule| rule["status"] == "unknown"));
}

#[test]
fn raw_formats_are_checked_before_compatibility_normalization() {
    let output = validate(
        "BilledCost,ChargePeriodStart\n+1.00,2026-01-01\n",
        "cost-and-usage",
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let results = report["results"].as_array().unwrap();
    assert!(
        results.iter().any(|rule| {
            rule["rule_id"] == "CAU-BilledCost-C-002-M" && rule["status"] == "failed"
        })
    );
    assert!(!output.status.success());
}

#[test]
fn later_datasets_cannot_be_certified_as_focus13() {
    let output = validate("InvoiceDetailId\ninvoice\n", "invoice-detail");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid value"));
}

#[test]
fn json_lines_do_not_hide_numeric_spelling_or_scalar_types() {
    let output = validate_encoded(
        b"{\"BilledCost\":1E2,\"BillingAccountId\":true}\n{\"BilledCost\":1e+2,\"BillingAccountId\":\"valid\"}\n",
        "cost-and-usage", ".jsonl",
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let results = report["results"].as_array().unwrap();
    let numeric = results
        .iter()
        .find(|rule| rule["rule_id"] == "CAU-BilledCost-C-002-M")
        .unwrap();
    assert_eq!(numeric["status"], "failed");
    assert_eq!(numeric["rows"], serde_json::json!([2]));
    let account = results
        .iter()
        .find(|rule| rule["rule_id"] == "CAU-BillingAccountId-C-002-M")
        .unwrap();
    assert_eq!(account["status"], "failed");
    assert_eq!(account["rows"], serde_json::json!([1]));
}

#[test]
fn validator_reads_all_concatenated_gzip_members() {
    use std::io::Write;
    let mut bytes = Vec::new();
    for part in ["BilledCost\n1\n", "+2\n"] {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(part.as_bytes()).unwrap();
        bytes.extend(encoder.finish().unwrap());
    }
    let output = validate_encoded(&bytes, "cost-and-usage", ".csv.gz");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let results = report["results"].as_array().unwrap();
    let numeric = results
        .iter()
        .find(|rule| rule["rule_id"] == "CAU-BilledCost-C-002-M")
        .unwrap();
    assert_eq!(numeric["status"], "failed");
    assert_eq!(numeric["rows"], serde_json::json!([2]));
}

#[test]
fn bundled_contract_example_has_no_known_mandatory_violations() {
    let output = validate(
        include_str!("../../../costtorch-test-utils/fixtures/focus_v13_contract_commitment.csv"),
        "contract-commitment",
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let failed: Vec<_> = report["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|rule| rule["requirement"] == "must" && rule["status"] == "failed")
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(
        report["status"], "incomplete",
        "provider and metadata evidence are not supplied"
    );
}

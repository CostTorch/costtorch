//! Explicit period source sidecars are validated by the real CLI without a database.
use super::{report, status};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn fixture() -> (tempfile::TempDir, Value, Value) {
    let directory = tempfile::tempdir().unwrap();
    let scope = json!({"generator_id":"generator","scope_id":"availability"});
    let mut instances = Vec::new();
    let mut bindings = Vec::new();
    let mut periods = Vec::new();
    for (dataset, name, kinds, columns) in [
        (
            "cost-and-usage",
            "usage",
            ["billing", "charge"],
            ["BillingPeriod", "ChargePeriod"],
        ),
        (
            "contract-commitment",
            "contract",
            ["contract", "contract_commitment"],
            ["ContractPeriod", "ContractCommitmentPeriod"],
        ),
    ] {
        let raw = format!(
            "{}Start,{}End,{}Start,{}End\n2026-04-01T00:00:00Z,2026-05-01T00:00:00Z,2026-04-01T00:00:00Z,2026-05-01T00:00:00Z\n",
            columns[0], columns[0], columns[1], columns[1]
        );
        std::fs::write(directory.path().join(format!("{name}.csv")), &raw).unwrap();
        let hash = hex::encode(Sha256::digest(raw.as_bytes()));
        let identity = json!({"reference":format!("{name}.csv"),"sha256":hash});
        instances.push(json!({"dataset":dataset,"dataset_instance_id":name,"artifact":format!("{name}.csv"),"artifact_sha256":hash}));
        bindings.push(json!({"dataset_instance_id":name,"artifact":identity}));
        for kind in kinds {
            periods.push(json!({"location":{"artifact":identity,"row":1},"kind":kind,"period":{"inclusive_start":"2026-04-01T00:00:00Z","exclusive_end":"2026-05-01T00:00:00Z"},"source":{"reference":"periods.json","sha256":"a".repeat(64)}}));
        }
    }
    let collection = json!({"focus_version":"1.3","scope":scope,"completeness":"complete","contract_commitments_supported":true,"instances":instances,"period_evidence":"period-evidence.json"});
    let evidence = json!({"focus_version":"1.3","collection_scope":scope,"instances":bindings,"periods":periods});
    (directory, collection, evidence)
}
fn run(directory: &std::path::Path, collection: &Value, evidence: &str) -> std::process::Output {
    std::fs::write(directory.join("collection.json"), collection.to_string()).unwrap();
    std::fs::write(directory.join("period-evidence.json"), evidence).unwrap();
    super::run_collection(directory)
}
#[test]
fn real_cli_resolves_periods_for_both_datasets_without_claiming_full_conformance() {
    let (directory, collection, evidence) = fixture();
    let output = run(directory.path(), &collection, &evidence.to_string());
    assert!(!output.status.success());
    let report = report(&output);
    for (artifact, id) in [
        (0, "CAU-BillingPeriodStart-C-004-M"),
        (0, "CAU-ChargePeriodEnd-C-000-M"),
        (1, "CCT-ContractPeriodStart-C-004-M"),
        (1, "CCT-ContractCommitmentPeriodEnd-C-000-M"),
    ] {
        assert_eq!(status(&report, artifact, id), "passed");
    }
    assert_eq!(
        report["period_evidence"]["artifacts"][1]["artifact"]["reference"],
        "contract.csv"
    );
    assert!(
        report["period_evidence"]["evidence_boundary"]
            .as_str()
            .unwrap()
            .contains("not independently verified")
    );
}
#[test]
fn changed_period_hash_and_duplicate_json_keys_are_input_errors() {
    let (directory, collection, mut evidence) = fixture();
    evidence["instances"][1]["artifact"]["sha256"] = json!("0".repeat(64));
    let output = run(directory.path(), &collection, &evidence.to_string());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("verified original artifact"));
    let (directory, collection, evidence) = fixture();
    let duplicate = evidence.to_string().replace(
        "\"focus_version\":\"1.3\"",
        "\"focus_version\":\"1.3\",\"focus_version\":\"1.3\"",
    );
    let output = run(directory.path(), &collection, &duplicate);
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("duplicate"));
}
#[test]
fn wrong_scope_does_not_promote_period_rules() {
    let (directory, collection, mut evidence) = fixture();
    evidence["collection_scope"]["scope_id"] = json!("other-scope");
    let output = run(directory.path(), &collection, &evidence.to_string());
    let report = report(&output);
    assert_eq!(
        status(&report, 0, "CAU-ChargePeriodStart-C-004-M"),
        "unknown"
    );
    assert!(
        report["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |rule| rule["rule_id"] == "COSTTORCH-PeriodCollectionBinding"
                    && rule["status"] == "failed"
            )
    );
}
#[test]
fn shifted_source_bound_fails_its_parent_with_original_row_location() {
    let (directory, collection, mut evidence) = fixture();
    evidence["periods"][2]["period"]["inclusive_start"] = json!("2026-04-02T00:00:00Z");
    let output = run(directory.path(), &collection, &evidence.to_string());
    let report = report(&output);
    assert_eq!(
        status(&report, 1, "CCT-ContractPeriodStart-C-000-M"),
        "failed"
    );
    let result = report["period_evidence"]["artifacts"][1]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["rule_id"] == "CCT-ContractPeriodStart-C-004-M")
        .unwrap();
    assert_eq!(result["rows"], json!([1]));
}

#[test]
fn invoice_and_period_sidecars_share_verified_artifacts_across_both_datasets() {
    let (directory, mut collection, evidence) = fixture();
    let invoice = json!({"focus_version":"1.3","collection_scope":evidence["collection_scope"],
        "instances":[evidence["instances"][0]],"invoices":[],"coverage":[],"charges":[],"inventory":null});
    std::fs::write(
        directory.path().join("invoice-evidence.json"),
        invoice.to_string(),
    )
    .unwrap();
    collection["invoice_evidence"] = json!("invoice-evidence.json");
    let output = run(directory.path(), &collection, &evidence.to_string());
    let report = report(&output);
    for id in [
        "COSTTORCH-InvoiceCollectionBinding",
        "COSTTORCH-PeriodCollectionBinding",
    ] {
        assert!(
            report["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|rule| rule["rule_id"] == id && rule["status"] == "passed")
        );
    }
    assert_eq!(
        status(&report, 1, "CCT-ContractCommitmentPeriodEnd-C-004-M"),
        "passed"
    );
}

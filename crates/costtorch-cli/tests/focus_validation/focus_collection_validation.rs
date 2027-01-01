//! Collection validation loads bound local FOCUS instances without a database.

use serde_json::{Value, json};

fn run(manifest: &str, artifact: Option<&str>) -> std::process::Output {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("collection.json");
    std::fs::write(&path, manifest).unwrap();
    if let Some(artifact) = artifact {
        std::fs::write(directory.path().join("usage.csv"), artifact).unwrap();
    }
    run_path(&path)
}

fn run_path(path: &std::path::Path) -> std::process::Output {
    super::costtorch()
        .env("DATABASE_URL", "invalid database URL must not be used")
        .args(["--config", "/no/costtorch/config", "validate-collection"])
        .arg(path)
        .output()
        .unwrap()
}

#[test]
fn generated_reference_bundle_loads_with_all_metadata_and_preserves_unknowns() {
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    let output = report(&run_path(&directory.path().join("collection.json")));
    assert_eq!(output["status"], "incomplete");
    let collection_results = output["results"].as_array().unwrap();
    assert!(
        collection_results
            .iter()
            .all(|result| result["status"] != "failed")
    );
    for id in [
        "COSTTORCH-CollectionCompleteness",
        "SUP-Dataset-CostAndUsagePresence",
        "SUP-Dataset-ContractCommitmentPresence",
        "COSTTORCH-InvoiceCollectionBinding",
        "COSTTORCH-PeriodCollectionBinding",
        "COSTTORCH-CatalogCollectionBinding",
    ] {
        assert_eq!(
            collection_results
                .iter()
                .find(|result| result["rule_id"] == id)
                .unwrap()["status"],
            "passed",
            "{id}"
        );
    }
    // Loading complete source sidecars does not certify unmodeled invoice facts.
    assert!(
        collection_results
            .iter()
            .any(|result| result["rule_id"] == "InvoiceHandling-A-002-M"
                && result["status"] == "unknown")
    );
    let artifacts = output["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 2);
    for artifact in artifacts {
        let rules = artifact["report"]["results"].as_array().unwrap();
        let failed: Vec<_> = rules
            .iter()
            .filter(|result| result["status"] == "failed")
            .collect();
        assert!(failed.is_empty(), "{failed:#?}");
        assert!(rules.iter().any(|result| result["status"] == "unknown"));
        assert!(
            rules
                .iter()
                .any(|result| result["rule_id"] == "NumericFormat-A-012-M"
                    && result["status"] == "passed")
        );
    }
}

fn manifest() -> Value {
    json!({
        "focus_version":"1.3",
        "scope":{"generator_id":"CostTorch test","scope_id":"availability"},
        "completeness":"partial",
        "contract_commitments_supported":false,
        "instances":[]
    })
}

fn report(output: &std::process::Output) -> Value {
    assert!(!output.status.success());
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "missing report: {error}: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn partial_and_complete_absence_have_different_outcomes_without_database_access() {
    let mut input = manifest();
    let partial = report(&run(&input.to_string(), None));
    assert_eq!(partial["status"], "incomplete");
    input["completeness"] = json!("complete");
    let complete = report(&run(&input.to_string(), None));
    assert_eq!(complete["status"], "non_conformant");
    assert!(
        complete["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |result| result["rule_id"] == "SUP-Dataset-CostAndUsagePresence"
                    && result["status"] == "failed"
            )
    );
}

#[test]
fn relative_artifact_paths_are_loaded_and_content_hashes_are_verified() {
    // SHA256 of these exact bytes, deliberately independent of the loader.
    let artifact = "BilledCost\n1\n";
    let mut input = manifest();
    input["instances"] = json!([{
        "dataset":"cost-and-usage", "dataset_instance_id":"usage-1", "artifact":"usage.csv",
        "artifact_sha256":"91f09e735ff3df97df44350fd0fd402684efc035480160257d977b8ff178d0ee"
    }]);
    let output = report(&run(&input.to_string(), Some(artifact)));
    assert_eq!(output["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(output["artifacts"][0]["dataset_instance_id"], "usage-1");
    input["instances"][0]["artifact_sha256"] = json!("0".repeat(64));
    let mismatch = run(&input.to_string(), Some(artifact));
    assert!(!mismatch.status.success());
    assert!(mismatch.stdout.is_empty());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("SHA256 mismatch"));
}

#[test]
fn ambiguous_or_unsupported_manifest_inputs_are_rejected() {
    let duplicate = r#"{"focus_version":"1.3","focus_version":"1.4"}"#;
    assert!(run(duplicate, None).stdout.is_empty());
    for (field, value) in [
        ("focus_version", json!("1.4")),
        ("completeness", json!("assumed")),
    ] {
        let mut input = manifest();
        input[field] = value;
        let output = run(&input.to_string(), None);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    let mut input = manifest();
    input["conformant"] = json!(true);
    assert!(run(&input.to_string(), None).stdout.is_empty());
    let mut input = manifest();
    input["scope"]["complete"] = json!(true);
    assert!(run(&input.to_string(), None).stdout.is_empty());
}

#[test]
fn duplicate_instances_are_rejected_before_reading_any_artifacts() {
    let mut input = manifest();
    input["instances"] = json!([
        {"dataset":"cost-and-usage","dataset_instance_id":"same","artifact":"missing.csv","artifact_sha256":"0".repeat(64)},
        {"dataset":"cost-and-usage","dataset_instance_id":"same","artifact":"missing.csv","artifact_sha256":"0".repeat(64)}
    ]);
    let output = run(&input.to_string(), None);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Duplicate dataset instance"));
}

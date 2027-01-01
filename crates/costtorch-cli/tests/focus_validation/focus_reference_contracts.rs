//! Original contract applications and identity history reach both dataset reports.

use super::reference::{alter_export, run, status};
use serde_json::{Value, json};

#[test]
fn original_contract_sidecar_resolves_closed_leaves_in_both_datasets() {
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    let report = run(directory.path());
    assert_eq!(report["status"], "incomplete");
    assert_eq!(
        report["contract_evidence"]["outcomes"]
            .as_array()
            .unwrap()
            .len(),
        15
    );
    for id in [
        "CAU-ContractApplied-C-002-C",
        "CAU-ContractAppliedObject-O-024-C",
        "CAU-ContractAppliedObject-O-026-M",
        "CAU-ContractAppliedObject-O-034-C",
        "CAU-ContractAppliedObject-O-036-M",
        "CAU-ContractAppliedObject-O-049-M",
    ] {
        assert_eq!(status(&report, "CostAndUsage", id), "passed", "{id}");
    }
    for id in [
        "CAU-ContractAppliedObject-O-023-C",
        "CAU-ContractAppliedObject-O-033-C",
    ] {
        assert_eq!(
            status(&report, "CostAndUsage", id),
            "not_applicable",
            "{id}"
        );
    }
    for id in [
        "CCT-ContractCommitmentCost-C-007-M",
        "CCT-ContractCommitmentId-C-005-M",
        "CCT-ContractId-C-005-M",
    ] {
        assert_eq!(status(&report, "ContractCommitment", id), "passed", "{id}");
    }
    assert_eq!(
        status(
            &report,
            "ContractCommitment",
            "CCT-ContractCommitmentType-C-004-M"
        ),
        "unknown"
    );
    let path = directory.path().join("collection.json");
    let mut collection: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let _ = collection
        .as_object_mut()
        .unwrap()
        .remove("contract_evidence");
    std::fs::write(path, serde_json::to_vec(&collection).unwrap()).unwrap();
    let report = run(directory.path());
    assert!(report.get("contract_evidence").is_none());
    assert_eq!(
        status(&report, "CostAndUsage", "CAU-ContractAppliedObject-O-049-M"),
        "unknown"
    );
    assert_eq!(
        status(
            &report,
            "ContractCommitment",
            "CCT-ContractCommitmentId-C-005-M"
        ),
        "unknown"
    );
}

#[test]
fn rehashed_application_amount_cannot_replace_independent_original_money() {
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    alter_export(directory.path(), "ContractApplied", |value| {
        let mut applied: Value = serde_json::from_str(value).unwrap();
        applied["Elements"][0]["ContractCommitmentAppliedCost"] = json!(999);
        *value = applied.to_string();
    });
    let report = run(directory.path());
    assert_eq!(report["status"], "non_conformant");
    assert!(
        report["contract_evidence"]["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|outcome| {
                outcome["result"]["rule_id"] == "COSTTORCH-ContractCorrespondence"
                    && outcome["result"]["status"] == "failed"
            })
    );
    assert_eq!(
        status(&report, "CostAndUsage", "CAU-ContractAppliedObject-O-049-M"),
        "unknown"
    );
    assert_eq!(
        status(
            &report,
            "ContractCommitment",
            "CCT-ContractCommitmentCost-C-007-M"
        ),
        "passed"
    );
}

#[test]
fn changed_original_application_currency_fails_denomination_without_inferred_fx() {
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    let path = directory.path().join("contract-evidence.json");
    let mut source: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for charge in source["charges"].as_array_mut().unwrap() {
        charge["applications"][0]["cost"]["currency"] = json!("EUR");
    }
    std::fs::write(path, serde_json::to_vec(&source).unwrap()).unwrap();
    let report = run(directory.path());
    assert_eq!(report["status"], "non_conformant");
    assert_eq!(
        status(&report, "CostAndUsage", "CAU-ContractAppliedObject-O-049-M"),
        "failed"
    );
}

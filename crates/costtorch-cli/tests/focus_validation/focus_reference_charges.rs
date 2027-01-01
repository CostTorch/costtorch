//! Original charge facts reach CLI leaves and detect classifications changed after export.

use super::reference::{alter_export, run, status};
use serde_json::{Value, json};

#[test]
fn generated_source_charge_sidecar_resolves_only_closed_semantics() {
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    let report = run(directory.path());
    assert_eq!(report["status"], "incomplete");
    assert_eq!(
        report["charge_evidence"]["rows"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        status(&report, "CostAndUsage", "CAU-PricingCategory-C-008-C"),
        "passed"
    );
    let path = directory.path().join("collection.json");
    let mut collection: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let _ = collection
        .as_object_mut()
        .unwrap()
        .remove("charge_evidence");
    std::fs::write(path, serde_json::to_vec(&collection).unwrap()).unwrap();
    assert_eq!(
        status(
            &run(directory.path()),
            "CostAndUsage",
            "CAU-PricingCategory-C-008-C"
        ),
        "unknown"
    );
}
#[test]
fn independent_charge_source_detects_rehashed_output_and_changed_original_mechanism() {
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    alter_export(directory.path(), "PricingCategory", |value| {
        "Dynamic".clone_into(value);
    });
    let report = run(directory.path());
    assert_eq!(report["status"], "non_conformant");
    assert_eq!(
        status(&report, "CostAndUsage", "CAU-PricingCategory-C-008-C"),
        "failed"
    );
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    let path = directory.path().join("charge-evidence.json");
    let mut source: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for charge in source["charges"].as_array_mut().unwrap() {
        charge["pricing"]["mechanism"] = json!("provider_variable_without_notice");
    }
    std::fs::write(path, serde_json::to_vec(&source).unwrap()).unwrap();
    let report = run(directory.path());
    assert_eq!(
        status(&report, "CostAndUsage", "CAU-PricingCategory-C-010-C"),
        "failed"
    );
}

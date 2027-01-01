//! CostTorch checks entity correspondence and detects corrupted exports.

use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::entity_evidence::{EntityEvidenceReport, evaluate};
use costtorch_ingest::focus13::entity_manifest::EntityEvidenceManifest;
use serde_json::{Value, json};

fn report(raw: &[u8], mut sidecar: Value) -> EntityEvidenceReport {
    let artifact = super::rebind_usage(raw, &mut sidecar);
    let bound = EntityEvidenceManifest::from_json(&sidecar.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    evaluate(bound.evidence())
}

fn status(report: &EntityEvidenceReport, id: &str) -> RuleStatus {
    report
        .outcomes
        .iter()
        .find(|result| result.result.rule_id == id)
        .unwrap()
        .result
        .status
}

#[test]
fn reference_entity_evidence_passes_correspondence_rules() {
    let bundle = costtorch_generate::reference13::build().unwrap();
    let files = bundle.files();
    let sidecar = serde_json::from_str(&files["entity-evidence.json"]).unwrap();
    let outcome = report(files["cost_and_usage.csv"].as_bytes(), sidecar);
    for id in [
        "COSTTORCH-EntityEvidenceShape",
        "COSTTORCH-EntityCorrespondence",
        "CAU-BillingAccountId-C-004-M",
        "CAU-ResourceId-C-007-M",
        "CAU-ResourceName-C-006-C",
        "CAU-RegionId-C-004-C",
        "CAU-HostProviderName-C-008-C",
        "CAU-HostProviderName-C-009-C",
    ] {
        assert_eq!(status(&outcome, id), RuleStatus::Passed, "{id}");
    }
    assert!(
        !outcome
            .outcomes
            .iter()
            .any(|outcome| outcome.result.status == RuleStatus::Failed)
    );
}

#[test]
fn reference_entity_evidence_detects_corrupted_ids_names_regions_and_hosts() {
    let bundle = costtorch_generate::reference13::build().unwrap();
    let files = bundle.files();
    let sidecar: Value =
        serde_json::from_str(files.get("entity-evidence.json").expect("entity evidence")).unwrap();
    for value in [
        "reference-customer-001",
        "reference-vm-001",
        "Reference VM",
        "reference-region-1",
    ] {
        let changed = files["cost_and_usage.csv"].replace(value, "Incorrect source identity");
        assert_eq!(
            status(
                &report(changed.as_bytes(), sidecar.clone()),
                "COSTTORCH-EntityCorrespondence"
            ),
            RuleStatus::Failed,
            "{value}"
        );
    }
    let mut reader = csv::Reader::from_reader(files["cost_and_usage.csv"].as_bytes());
    let headers = reader.headers().unwrap().clone();
    let host = headers
        .iter()
        .position(|name| name == "HostProviderName")
        .unwrap();
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record(&headers).unwrap();
    for row in reader.records() {
        let mut cells: Vec<_> = row.unwrap().iter().map(str::to_owned).collect();
        cells[host] = "Wrong host".to_owned();
        writer.write_record(&cells).unwrap();
    }
    let outcome = report(&writer.into_inner().unwrap(), sidecar.clone());
    assert_eq!(
        status(&outcome, "CAU-HostProviderName-C-008-C"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(&outcome, "CAU-HostProviderName-C-009-C"),
        RuleStatus::Failed
    );
    let mut partial = sidecar;
    for inventory in partial["inventories"].as_array_mut().unwrap() {
        inventory["coverage"] = json!({"coverage":"partial"});
    }
    let outcome = report(files["cost_and_usage.csv"].as_bytes(), partial);
    assert_eq!(
        status(&outcome, "CAU-BillingAccountId-C-004-M"),
        RuleStatus::Unknown
    );
    assert_eq!(
        status(&outcome, "CAU-ResourceId-C-007-M"),
        RuleStatus::Unknown
    );
}

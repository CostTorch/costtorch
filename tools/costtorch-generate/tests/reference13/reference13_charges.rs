//! Validate charge sidecars without importing private generator modules.

use costtorch_generate::reference13;
use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::charge_evidence;
use costtorch_ingest::focus13::charge_manifest::ChargeEvidenceManifest;
use costtorch_ingest::focus13::invoice_evidence::EvidenceArtifact;
use serde_json::Value;

fn evidence(manifest: &str, original: EvidenceArtifact) -> charge_evidence::ChargeEvidenceReport {
    let bound = ChargeEvidenceManifest::from_json(manifest)
        .unwrap()
        .bind(vec![original])
        .unwrap();
    charge_evidence::evaluate(bound.evidence())
}

#[test]
fn generated_charge_evidence_passes_pricing_rules() {
    let bundle = reference13::build().unwrap();
    let files = bundle.files();
    let original = super::original("cost_and_usage.csv", files["cost_and_usage.csv"].as_bytes());
    let report = evidence(&files["charge-evidence.json"], original);
    assert_eq!(report.rows().len(), 2);
    assert!(
        report
            .outcomes()
            .iter()
            .all(|outcome| outcome.result.status != RuleStatus::Failed)
    );
    for row in report.rows() {
        assert_eq!(
            row.status("CAU-PricingCategory-C-008-C"),
            Some(RuleStatus::Passed)
        );
    }
}

#[test]
fn altered_export_cannot_rewrite_original_pricing_evidence() {
    let bundle = reference13::build().unwrap();
    let files = bundle.files();
    let csv = &files["cost_and_usage.csv"];
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader.headers().unwrap().clone();
    let pricing = headers
        .iter()
        .position(|header| header == "PricingCategory")
        .unwrap();
    let mut output = csv::Writer::from_writer(Vec::new());
    output.write_record(&headers).unwrap();
    for record in reader.records() {
        let record = record.unwrap();
        output
            .write_record(
                record
                    .iter()
                    .enumerate()
                    .map(|(index, value)| if index == pricing { "Dynamic" } else { value }),
            )
            .unwrap();
    }
    let mut sidecar: Value = serde_json::from_str(&files["charge-evidence.json"]).unwrap();
    let artifact = super::rebind_usage(&output.into_inner().unwrap(), &mut sidecar);
    let report = evidence(&sidecar.to_string(), artifact);
    assert_eq!(report.rows().len(), 2);
    for row in report.rows() {
        assert_eq!(
            row.status("CAU-PricingCategory-C-008-C"),
            Some(RuleStatus::Failed)
        );
    }
}

#[test]
fn variable_pricing_evidence_conflicts_with_the_original_export() {
    let bundle = reference13::build().unwrap();
    let files = bundle.files();
    let original = super::original("cost_and_usage.csv", files["cost_and_usage.csv"].as_bytes());
    let mut sidecar: Value = serde_json::from_str(&files["charge-evidence.json"]).unwrap();
    for charge in sidecar["charges"].as_array_mut().unwrap() {
        charge["pricing"]["mechanism"] = "provider_variable_without_notice".into();
    }
    let report = evidence(&sidecar.to_string(), original);
    assert_eq!(report.rows().len(), 2);
    for row in report.rows() {
        assert_eq!(
            row.status("CAU-PricingCategory-C-010-C"),
            Some(RuleStatus::Failed)
        );
    }
}

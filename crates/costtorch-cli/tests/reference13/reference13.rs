//! Dataset, metadata and tag validation against CostTorch's rule engine.

use costtorch_core::FocusDataset;
use costtorch_generate::reference13;
use costtorch_ingest::focus13::{self, DatasetTable, RuleStatus, ValidationContext};

#[test]
fn reference_artifacts_have_no_known_requirement_failures_but_keep_external_unknowns() {
    let bundle = reference13::build().unwrap();
    let files = bundle.files();
    for (name, dataset, context_name) in [
        (
            "cost_and_usage.csv",
            FocusDataset::CostAndUsage,
            "cost_and_usage.context.json",
        ),
        (
            "contract_commitments.csv",
            FocusDataset::ContractCommitment,
            "contract_commitments.context.json",
        ),
    ] {
        let table = DatasetTable::from_csv(&files[name]).unwrap();
        let context = ValidationContext::from_json(&files[context_name]).unwrap();
        let report = focus13::validate(dataset, &table, Some(&files["metadata.json"]), &context);
        let failures: Vec<_> = report
            .results
            .iter()
            .filter(|result| result.status == RuleStatus::Failed)
            .collect();
        assert!(failures.is_empty(), "{name}: {failures:#?}");
        assert!(
            report
                .results
                .iter()
                .any(|result| result.status == RuleStatus::Unknown)
        );
        assert_eq!(report.status, focus13::ConformanceStatus::Incomplete);
    }
}

#[test]
fn changing_a_reference_price_or_metadata_binding_is_detected() {
    let bundle = reference13::build().unwrap();
    let files = bundle.files();
    let context = ValidationContext::from_json(&files["cost_and_usage.context.json"]).unwrap();
    let mut table = DatasetTable::from_csv(&files["cost_and_usage.csv"]).unwrap();
    let index = table
        .headers
        .iter()
        .position(|name| name == "ListUnitPrice")
        .unwrap();
    table.rows[0][index] = "2.00".to_owned();
    let report = focus13::validate(
        FocusDataset::CostAndUsage,
        &table,
        Some(&files["metadata.json"]),
        &context,
    );
    assert!(
        report
            .results
            .iter()
            .any(|result| result.rule_id == "CAU-ListCost-C-011-C"
                && result.status == RuleStatus::Failed)
    );
    let mut wrong_context = context;
    wrong_context.metadata.artifact_schema_id = Some("missing-schema".to_owned());
    let table = DatasetTable::from_csv(&files["cost_and_usage.csv"]).unwrap();
    let report = focus13::validate(
        FocusDataset::CostAndUsage,
        &table,
        Some(&files["metadata.json"]),
        &wrong_context,
    );
    assert!(
        report.results.iter().any(
            |result| result.rule_id == "META-Schema-008" && result.status == RuleStatus::Failed
        )
    );
}

#[test]
fn reference_tag_evidence_binds_and_passes_applicable_rules() {
    use costtorch_ingest::focus13::tag_evidence::evaluate;
    use costtorch_ingest::focus13::tag_manifest::TagEvidenceManifest;

    let bundle = reference13::build().unwrap();
    let files = bundle.files();
    let artifact = super::original("cost_and_usage.csv", files["cost_and_usage.csv"].as_bytes());
    let evidence = TagEvidenceManifest::from_json(&files["tag-evidence.json"])
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    let report = evaluate(evidence.evidence());
    for outcome in report.outcomes() {
        assert!(
            matches!(
                outcome.result.status,
                RuleStatus::Passed | RuleStatus::NotApplicable
            ),
            "{outcome:?}"
        );
    }
}

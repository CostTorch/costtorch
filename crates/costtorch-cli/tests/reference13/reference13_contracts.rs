//! CostTorch validates original contract facts against both datasets.

use super::original;
use costtorch_generate::reference13;
use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::contract_evidence;
use costtorch_ingest::focus13::contract_manifest::ContractEvidenceManifest;

#[test]
fn bundle_emits_bound_original_contract_facts_for_both_datasets() {
    let bundle = reference13::build().unwrap();
    let files = bundle.files();
    let raw = files
        .get("contract-evidence.json")
        .expect("contract sidecar");
    let bound = ContractEvidenceManifest::from_json(raw)
        .unwrap()
        .bind(vec![
            original("cost_and_usage.csv", files["cost_and_usage.csv"].as_bytes()),
            original(
                "contract_commitments.csv",
                files["contract_commitments.csv"].as_bytes(),
            ),
        ])
        .unwrap();
    let report = contract_evidence::evaluate(bound.evidence());
    assert!(
        report
            .outcomes()
            .iter()
            .all(|outcome| outcome.result.status != RuleStatus::Failed)
    );
    for id in [
        "CAU-ContractApplied-C-002-C",
        "CAU-ContractAppliedObject-O-024-C",
        "CAU-ContractAppliedObject-O-026-M",
        "CAU-ContractAppliedObject-O-034-C",
        "CAU-ContractAppliedObject-O-036-M",
        "CAU-ContractAppliedObject-O-049-M",
        "CCT-ContractCommitmentCost-C-007-M",
        "CCT-ContractCommitmentId-C-005-M",
        "CCT-ContractId-C-005-M",
    ] {
        assert_eq!(
            report
                .outcomes()
                .iter()
                .find(|outcome| outcome.result.rule_id == id)
                .unwrap()
                .result
                .status,
            RuleStatus::Passed,
            "{id}"
        );
    }
    for id in [
        "CAU-ContractAppliedObject-O-023-C",
        "CAU-ContractAppliedObject-O-033-C",
    ] {
        assert_eq!(
            report
                .outcomes()
                .iter()
                .find(|outcome| outcome.result.rule_id == id)
                .unwrap()
                .result
                .status,
            RuleStatus::NotApplicable,
            "{id}"
        );
    }
    assert_eq!(
        report
            .outcomes()
            .iter()
            .find(|outcome| outcome.result.rule_id == "CCT-ContractCommitmentType-C-004-M")
            .unwrap()
            .result
            .status,
        RuleStatus::Unknown
    );
}

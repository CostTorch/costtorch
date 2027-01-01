//! Normative Contract Commitment identity checks apply to the delivered dataset.
//!
//! Source: FOCUS v1.3 `ContractCommitmentId` and `ContractId` column requirements.

use super::fixtures::status;
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::{DatasetTable, RuleResult, RuleStatus, ValidationContext, engine};

fn outcomes(csv: &str) -> Vec<RuleResult> {
    let table = DatasetTable::from_csv(csv).unwrap();
    engine::evaluate(
        FocusDataset::ContractCommitment,
        &table,
        &ValidationContext::default(),
    )
}

#[test]
fn identical_commitment_rows_still_violate_dataset_uniqueness() {
    let results =
        outcomes("ContractCommitmentId,ContractId\ncommit-1,contract-1\ncommit-1,contract-1\n");
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-009-M"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-007-M"),
        RuleStatus::Passed
    );
}

#[test]
fn one_commitment_cannot_have_two_parent_contracts() {
    let results =
        outcomes("ContractCommitmentId,ContractId\ncommit-1,contract-1\ncommit-1,contract-2\n");
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-009-M"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-007-M"),
        RuleStatus::Failed
    );
}

#[test]
fn one_contract_can_parent_multiple_distinct_commitments() {
    let results =
        outcomes("ContractCommitmentId,ContractId\ncommit-1,contract-1\ncommit-2,contract-1\n");
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-009-M"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-007-M"),
        RuleStatus::Passed
    );
}

#[test]
fn commitment_and_parent_identifiers_may_match() {
    let results = outcomes("ContractCommitmentId,ContractId\ncontract-1,contract-1\n");
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-009-M"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-007-M"),
        RuleStatus::Passed
    );
}

#[test]
fn dataset_uniqueness_does_not_establish_provider_wide_identity() {
    let results = outcomes("ContractCommitmentId,ContractId\ncommit-1,contract-1\n");
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-009-M"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-005-M"),
        RuleStatus::Unknown
    );
    assert_eq!(
        status(&results, "CCT-ContractId-C-005-M"),
        RuleStatus::Unknown
    );
}

#[test]
fn null_parent_is_not_a_single_valid_parent() {
    let results = outcomes("ContractCommitmentId,ContractId\ncommit-1,\n");
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-007-M"),
        RuleStatus::Failed
    );
}

#[test]
fn shared_identifiers_keep_original_casing_and_spacing() {
    let results = outcomes(
        "ContractCommitmentId,ContractId\ncommit-1,contract-1\nCommit-1,contract-1\n commit-1,contract-1\n",
    );
    assert_eq!(
        status(&results, "CCT-ContractCommitmentId-C-009-M"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&results, "StringHandling-A-003-M"),
        RuleStatus::Unknown
    );
}

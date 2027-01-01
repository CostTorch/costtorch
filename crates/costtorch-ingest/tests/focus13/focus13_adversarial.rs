//! Independent boundary checks: retained evidence must not become a false pass.

use super::fixtures::status;
use costtorch_core::FocusDataset;
use costtorch_ingest::focus_jsonl::focus_json_lines_to_table;
use costtorch_ingest::focus13::{
    DatasetTable, RuleResult, RuleStatus, ValidationContext, WireType, engine, validate,
};

fn outcomes(table: &DatasetTable) -> Vec<RuleResult> {
    engine::evaluate(
        FocusDataset::CostAndUsage,
        table,
        &ValidationContext::default(),
    )
}

#[test]
fn json_scientific_notation_reaches_rules_without_serde_rewriting_it() {
    let good = focus_json_lines_to_table(r#"{"BilledCost":1E2}"#, 4096).unwrap();
    let good = outcomes(&good);
    assert_eq!(status(&good, "CAU-BilledCost-C-001-M"), RuleStatus::Passed);
    assert_eq!(status(&good, "NumericFormat-A-006-M"), RuleStatus::Passed);
    let bad = focus_json_lines_to_table(r#"{"BilledCost":1E+2}"#, 4096).unwrap();
    let bad = outcomes(&bad);
    assert_eq!(status(&bad, "NumericFormat-A-006-M"), RuleStatus::Failed);
}

#[test]
fn json_boolean_identifiers_are_not_promoted_to_strings() {
    let table = focus_json_lines_to_table(r#"{"BillingAccountId":true}"#, 4096).unwrap();
    assert_eq!(
        status(&outcomes(&table), "CAU-BillingAccountId-C-002-M"),
        RuleStatus::Failed
    );
}

#[test]
fn json_empty_string_and_null_have_distinct_nullability_outcomes() {
    let empty = focus_json_lines_to_table(r#"{"BillingAccountId":""}"#, 4096).unwrap();
    let absent = focus_json_lines_to_table(r#"{"BillingAccountId":null}"#, 4096).unwrap();
    assert_eq!(
        status(&outcomes(&empty), "CAU-BillingAccountId-C-001-M"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&outcomes(&absent), "CAU-BillingAccountId-C-001-M"),
        RuleStatus::Failed
    );
}

#[test]
fn decimal_string_transport_is_unresolved_without_encoding_evidence() {
    let table = focus_json_lines_to_table(r#"{"BilledCost":"1.23"}"#, 4096).unwrap();
    let result = status(&outcomes(&table), "CAU-BilledCost-C-001-M");
    assert!(
        matches!(result, RuleStatus::Unknown | RuleStatus::Unsupported),
        "{result:?}"
    );
}

#[test]
fn large_exact_valid_numeric_values_do_not_become_format_failures() {
    let table = focus_json_lines_to_table(r#"{"ContractedCost":1E999999999999999999999,"ContractedUnitPrice":1E999999999999999999999,"PricingQuantity":1,"ChargeClass":null}"#, 4096).unwrap();
    let results = outcomes(&table);
    assert_eq!(
        status(&results, "CAU-ContractedCost-C-001-M"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&results, "CAU-ContractedCost-C-011-C"),
        RuleStatus::Unknown
    );
}

#[test]
fn invalid_second_json_element_cannot_hide_behind_valid_first_element() {
    let table = focus_json_lines_to_table(r#"{"ChargeCategory":"Usage","ContractApplied":{"Elements":[{"ContractCommitmentAppliedCost":1,"ContractCommitmentAppliedQuantity":null},{"ContractCommitmentAppliedCost":null,"ContractCommitmentAppliedQuantity":null}]}}"#, 4096).unwrap();
    assert_eq!(
        status(&outcomes(&table), "CAU-ContractAppliedObject-O-046-C"),
        RuleStatus::Failed
    );
}

fn shape(table: &DatasetTable) -> RuleStatus {
    let report = validate(
        FocusDataset::CostAndUsage,
        table,
        None,
        &ValidationContext::default(),
    );
    status(&report.results, "COSTTORCH-ArtifactShape")
}

#[test]
fn duplicate_csv_headers_cannot_hide_an_invalid_first_column() {
    let table = DatasetTable::from_csv("ChargeCategory,ChargeCategory\nRefund,Usage\n").unwrap();
    assert_eq!(shape(&table), RuleStatus::Failed);
}

#[test]
fn ragged_rows_are_artifact_failures_not_missing_evidence() {
    for input in [
        "ChargeCategory,BilledCost\nUsage\n",
        "ChargeCategory\nUsage,1\n",
    ] {
        let table = DatasetTable::from_csv(input).unwrap();
        assert_eq!(shape(&table), RuleStatus::Failed);
    }
}

#[test]
fn forged_wire_type_metadata_cannot_hide_populated_cells() {
    let mut table = DatasetTable::from_csv("BillingAccountId\nactual-account\n").unwrap();
    table.wire_types = Some(vec![vec![WireType::Null]]);
    assert_eq!(shape(&table), RuleStatus::Failed);
    table.wire_types = Some(vec![]);
    assert_eq!(shape(&table), RuleStatus::Failed);
    table.wire_types = Some(vec![vec![WireType::String, WireType::Number]]);
    assert_eq!(shape(&table), RuleStatus::Failed);
}

#[test]
fn wire_type_evidence_is_checked_against_encoded_value() {
    let mut table = DatasetTable::from_csv("BilledCost\ntrue\n").unwrap();
    table.wire_types = Some(vec![vec![WireType::Number]]);
    assert_eq!(shape(&table), RuleStatus::Failed);
    let table =
        focus_json_lines_to_table(r#"{"BilledCost":1E2,"BillingAccountId":""}"#, 4096).unwrap();
    assert_eq!(shape(&table), RuleStatus::Passed);
}

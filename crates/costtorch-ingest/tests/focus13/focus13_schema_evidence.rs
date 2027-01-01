//! Provided schema evidence must reach the normative checks that require it.

use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::{DatasetTable, RuleStatus, ValidationContext, validate};
use serde_json::{Value, json};

const SCHEMA_ID: &str = "bcab57c8-af50-42f2-8bc8-c7e0d218f55e";

fn metadata() -> Value {
    json!({
        "DataGenerator": {"DataGenerator":"CostTorch evidence regression"},
        "DatasetInstance": [{
            "DatasetInstanceId":"bb4ff00b-7a84-4c8e-8be7-1d057bef7eaf",
            "DatasetInstanceName":"Evidence regression",
            "FocusDatasetId":"CostAndUsage"
        }],
        "Schema": [{
            "SchemaId":SCHEMA_ID,
            "DatasetInstanceId":"bb4ff00b-7a84-4c8e-8be7-1d057bef7eaf",
            "CreationDate":"2026-01-01T00:00:00Z",
            "FocusVersion":"1.3",
            "ColumnDefinition":[
                {"ColumnName":"BilledCost","DataType":"Decimal","NumberScale":2,"NumericPrecision":3},
                {"ColumnName":"ChargeDescription","DataType":"String","StringMaxLength":4}
            ]
        }]
    })
}

fn outcome(metadata: &Value, reference: Option<&str>, id: &str) -> RuleStatus {
    let table = DatasetTable::from_csv("BilledCost,ChargeDescription\n1.23,café\n").unwrap();
    let mut context = ValidationContext::default();
    context.metadata.artifact_schema_id = reference.map(str::to_owned);
    let report = validate(
        FocusDataset::CostAndUsage,
        &table,
        Some(&metadata.to_string()),
        &context,
    );
    super::fixtures::status(&report.results, id)
}

#[test]
fn bound_schema_resolves_numeric_type_and_description_length_evidence() {
    let metadata = metadata();
    assert_eq!(
        outcome(&metadata, Some(SCHEMA_ID), "NumericFormat-A-012-M"),
        RuleStatus::Passed
    );
    assert_eq!(
        outcome(&metadata, Some(SCHEMA_ID), "CAU-ChargeDescription-C-004-O"),
        RuleStatus::Passed
    );
    assert_eq!(
        outcome(&metadata, Some(SCHEMA_ID), "NumericFormat-A-013-O"),
        RuleStatus::Unknown
    );
}

#[test]
fn unbound_or_wrong_dataset_metadata_cannot_supply_numeric_evidence() {
    let mut metadata = metadata();
    for reference in [None, Some("different-schema")] {
        assert_eq!(
            outcome(&metadata, reference, "NumericFormat-A-012-M"),
            RuleStatus::Unknown
        );
    }
    metadata["DatasetInstance"][0]["FocusDatasetId"] = json!("ContractCommitment");
    assert_eq!(
        outcome(&metadata, Some(SCHEMA_ID), "NumericFormat-A-012-M"),
        RuleStatus::Unknown
    );
}

#[test]
fn actual_unicode_row_length_is_verified_in_addition_to_the_declaration() {
    let mut metadata = metadata();
    assert_eq!(
        outcome(&metadata, Some(SCHEMA_ID), "META-Schema-009"),
        RuleStatus::Passed
    );
    metadata["Schema"][0]["ColumnDefinition"][1]["StringMaxLength"] = json!(3);
    assert_eq!(
        outcome(&metadata, Some(SCHEMA_ID), "META-Schema-009"),
        RuleStatus::Failed
    );
}

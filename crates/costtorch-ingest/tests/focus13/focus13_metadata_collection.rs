//! Explicit companion artifacts close metadata checks without inferring bindings.

use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::collection::CompleteDatasetInstance;
use costtorch_ingest::focus13::metadata::{MetadataContext, validate_metadata_with_instances};
use costtorch_ingest::focus13::{DatasetTable, RuleStatus, ValidationContext};
use serde_json::{Value, json};

const COLUMNS: &str = "META-Schema-ColumnDefinition-004";
const VERSION: &str = "META-Schema-FocusVersion-005";

fn metadata() -> Value {
    json!({
        "DatasetInstance": [
            {"DatasetInstanceId":"usage-instance", "FocusDatasetId":"CostAndUsage"},
            {"DatasetInstanceId":"contract-instance", "FocusDatasetId":"ContractCommitment"}
        ],
        "Schema": [
            {"SchemaId":"usage-schema", "DatasetInstanceId":"usage-instance", "FocusVersion":"1.3",
                "ColumnDefinition":[{"ColumnName":"BilledCost", "DataType":"Decimal"}]},
            {"SchemaId":"contract-schema", "DatasetInstanceId":"contract-instance", "FocusVersion":"1.3",
                "ColumnDefinition":[{"ColumnName":"ContractId", "DataType":"String"}]}
        ]
    })
}

fn instances() -> Vec<CompleteDatasetInstance> {
    [
        (FocusDataset::CostAndUsage, "usage", "BilledCost\n1\n"),
        (
            FocusDataset::ContractCommitment,
            "contract",
            "ContractId\ncontract1\n",
        ),
    ]
    .into_iter()
    .map(|(dataset, name, csv)| {
        let mut context = ValidationContext::default();
        context.metadata.artifact_schema_id = Some(format!("{name}-schema"));
        CompleteDatasetInstance {
            dataset,
            dataset_instance_id: format!("{name}-instance"),
            artifact_reference: format!("{name}.csv"),
            table: DatasetTable::from_csv(csv).unwrap(),
            metadata: Some(metadata().to_string()),
            context,
        }
    })
    .collect()
}

fn outcome(metadata: &Value, instances: &[CompleteDatasetInstance], id: &str) -> RuleStatus {
    let current = &instances[0];
    let results = validate_metadata_with_instances(
        Some(&metadata.to_string()),
        &current.table,
        current.dataset,
        &current.context.metadata,
        instances,
    );
    super::fixtures::status(&results, id)
}

#[test]
fn explicit_companion_tables_resolve_both_schema_requirements() {
    for id in [COLUMNS, VERSION] {
        assert_eq!(
            outcome(&metadata(), &instances(), id),
            RuleStatus::Passed,
            "{id}"
        );
    }
}

#[test]
fn missing_or_unbound_companion_stays_unknown_even_with_matching_headers() {
    let mut instances = instances();
    for id in [COLUMNS, VERSION] {
        assert_eq!(
            outcome(&metadata(), &instances[..1], id),
            RuleStatus::Unknown,
            "{id}"
        );
    }
    instances[1].context.metadata.artifact_schema_id = None;
    for id in [COLUMNS, VERSION] {
        assert_eq!(
            outcome(&metadata(), &instances, id),
            RuleStatus::Unknown,
            "{id}"
        );
    }
}

#[test]
fn sibling_column_and_version_mismatches_fail_independently() {
    let mut metadata = metadata();
    metadata["Schema"][1]["ColumnDefinition"][0]["ColumnName"] = json!("WrongColumn");
    assert_eq!(
        outcome(&metadata, &instances(), COLUMNS),
        RuleStatus::Failed
    );
    assert_eq!(
        outcome(&metadata, &instances(), VERSION),
        RuleStatus::Passed
    );
    metadata["Schema"][1]["FocusVersion"] = json!("1.2");
    assert_eq!(
        outcome(&metadata, &instances(), VERSION),
        RuleStatus::Failed
    );
}

#[test]
fn wrong_companion_instance_or_dataset_cannot_supply_binding_evidence() {
    let mut wrong_instance = instances();
    wrong_instance[1].dataset_instance_id = "unrelated".to_owned();
    let mut wrong_dataset = instances();
    wrong_dataset[1].dataset = FocusDataset::CostAndUsage;
    for supplied in [wrong_instance, wrong_dataset] {
        for id in [COLUMNS, VERSION] {
            assert_eq!(
                outcome(&metadata(), &supplied, id),
                RuleStatus::Failed,
                "{id}"
            );
        }
    }
}

#[test]
fn ambiguous_schema_or_instance_identity_fails_instead_of_selecting_one() {
    let mut duplicate_schema = metadata();
    let schema = duplicate_schema["Schema"][1].clone();
    duplicate_schema["Schema"]
        .as_array_mut()
        .unwrap()
        .push(schema);
    let mut duplicate_instance = instances();
    let mut duplicate = duplicate_instance[1].clone();
    duplicate.artifact_reference = "second-contract.csv".to_owned();
    duplicate_instance.push(duplicate);
    for id in [COLUMNS, VERSION] {
        assert_eq!(
            outcome(&duplicate_schema, &instances(), id),
            RuleStatus::Failed,
            "{id}"
        );
        assert_eq!(
            outcome(&metadata(), &duplicate_instance, id),
            RuleStatus::Failed,
            "{id}"
        );
    }
}

#[test]
fn failed_bound_sibling_is_not_hidden_by_another_unavailable_schema() {
    let mut metadata = metadata();
    metadata["Schema"][1]["FocusVersion"] = json!("1.2");
    metadata["Schema"][1]["ColumnDefinition"][0]["ColumnName"] = json!("WrongColumn");
    let mut missing = metadata["Schema"][0].clone();
    missing["SchemaId"] = json!("unavailable-schema");
    metadata["Schema"].as_array_mut().unwrap().push(missing);
    for id in [COLUMNS, VERSION] {
        assert_eq!(
            outcome(&metadata, &instances(), id),
            RuleStatus::Failed,
            "{id}"
        );
    }
}

#[test]
fn standalone_matching_headers_do_not_replace_an_explicit_schema_reference() {
    let mut metadata = metadata();
    metadata["Schema"].as_array_mut().unwrap().truncate(1);
    metadata["DatasetInstance"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    let instances = instances();
    let current = &instances[0];
    let results = validate_metadata_with_instances(
        Some(&metadata.to_string()),
        &current.table,
        current.dataset,
        &MetadataContext::default(),
        &[],
    );
    for id in [COLUMNS, VERSION] {
        assert_eq!(
            super::fixtures::status(&results, id),
            RuleStatus::Unknown,
            "{id}"
        );
    }
}

#[test]
fn duplicate_metadata_instances_or_artifact_headers_are_not_valid_bindings() {
    let mut metadata = metadata();
    let duplicate = metadata["DatasetInstance"][1].clone();
    metadata["DatasetInstance"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    for id in [COLUMNS, VERSION] {
        assert_eq!(
            outcome(&metadata, &instances(), id),
            RuleStatus::Failed,
            "{id}"
        );
    }
    let _ = metadata["DatasetInstance"].as_array_mut().unwrap().pop();
    let mut instances = instances();
    instances[1].table = DatasetTable::from_csv("ContractId,ContractId\na,b\n").unwrap();
    assert_eq!(outcome(&metadata, &instances, COLUMNS), RuleStatus::Failed);
}

#[test]
fn metadata_binding_checks_are_independent_of_collection_order() {
    let mut instances = instances();
    instances.reverse();
    for id in [COLUMNS, VERSION] {
        assert_eq!(
            outcome(&metadata(), &instances, id),
            RuleStatus::Passed,
            "{id}"
        );
    }
}

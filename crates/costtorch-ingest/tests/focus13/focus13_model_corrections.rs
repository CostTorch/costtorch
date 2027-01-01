//! Executable overlays must preserve the normative resource conditions.

use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::{DatasetTable, RuleStatus, ValidationContext, validate};

fn status(csv: &str, id: &str) -> RuleStatus {
    let table = DatasetTable::from_csv(csv).unwrap();
    let mut context = ValidationContext::default();
    context.capabilities.extend([
        (
            "BILLING_BASED_ON_PROVISIONED_RESOURCES_SUPPORTED".to_owned(),
            true,
        ),
        ("RESOURCE_TYPE_ASSIGNMENT_SUPPORTED".to_owned(), true),
    ]);
    let report = validate(FocusDataset::CostAndUsage, &table, None, &context);
    super::fixtures::status(&report.results, id)
}

#[test]
fn resource_type_nullability_uses_the_actual_resource_id_column() {
    let id = "CAU-ResourceType-C-005-C";
    assert_eq!(
        status("ResourceId,ResourceType\nvm-1,Virtual Machine\n", id),
        RuleStatus::Passed
    );
    assert_eq!(
        status("ResourceId,ResourceType\nvm-1,\n", id),
        RuleStatus::Failed
    );
    assert_eq!(
        status("ResourceId,ResourceType\n,\n", id),
        RuleStatus::NotApplicable
    );
}

#[test]
fn resource_identity_history_applies_only_to_populated_ids() {
    let id = "CAU-ResourceId-C-007-M";
    assert_eq!(
        status("ResourceId,ResourceType\n,\n", id),
        RuleStatus::NotApplicable
    );
    assert_eq!(
        status("ResourceId,ResourceType\nvm-1,Virtual Machine\n", id),
        RuleStatus::Unknown
    );
}

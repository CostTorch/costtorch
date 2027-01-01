//! Mechanical adapters retain advisory strength, source unknowns and raw types.

use super::fixtures::status;
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::{
    DatasetTable, RequirementLevel, RuleResult, RuleStatus, ValidationContext, validate,
};
use serde_json::{Value, json};

fn object_results(element: &Value) -> Vec<RuleResult> {
    let table = DatasetTable {
        headers: vec!["AllocatedMethodDetails".to_owned()],
        rows: vec![vec![json!({"Elements":[element]}).to_string()]],
        wire_types: None,
    };
    validate(
        FocusDataset::CostAndUsage,
        &table,
        None,
        &ValidationContext::default(),
    )
    .results
}

#[test]
fn optional_scalar_absence_does_not_remove_presence_or_native_type_checks() {
    let omitted = object_results(&json!({"AllocatedRatio":1}));
    assert_eq!(
        status(&omitted, "CAU-AllocatedMethodDetailsObject-O-021-M"),
        RuleStatus::NotApplicable
    );
    assert_eq!(
        status(&omitted, "JsonObjectFormat-A-009-M"),
        RuleStatus::Unknown
    );

    for quantity in [Value::Null, json!("1"), json!(true), json!({}), json!([])] {
        let results = object_results(
            &json!({"AllocatedRatio":1,"UsageQuantity":quantity,"UsageUnit":"Hour"}),
        );
        assert_eq!(
            status(&results, "CAU-AllocatedMethodDetailsObject-O-006-M"),
            RuleStatus::Failed,
            "{quantity}"
        );
        assert_eq!(
            status(&results, "JsonObjectFormat-A-009-M"),
            RuleStatus::Failed,
            "{quantity}"
        );
    }
    let missing_unit = object_results(&json!({"AllocatedRatio":1,"UsageQuantity":2}));
    assert_eq!(
        status(&missing_unit, "CAU-AllocatedMethodDetailsObject-O-016-C"),
        RuleStatus::Failed
    );
    for unit in [Value::Null, json!(1), json!(false), json!({}), json!([])] {
        let results =
            object_results(&json!({"AllocatedRatio":1,"UsageQuantity":2,"UsageUnit":unit}));
        assert_eq!(
            status(&results, "CAU-AllocatedMethodDetailsObject-O-006-M"),
            RuleStatus::Failed,
            "{unit}"
        );
    }
}

#[test]
fn required_property_absence_and_invalid_native_values_still_fail() {
    let absent = object_results(&json!({}));
    assert_eq!(
        status(&absent, "CAU-AllocatedMethodDetailsObject-O-012-M"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(&absent, "JsonObjectFormat-A-009-M"),
        RuleStatus::Failed
    );
    for ratio in [Value::Null, json!("1"), json!(true), json!({}), json!([])] {
        let results = object_results(&json!({"AllocatedRatio":ratio}));
        assert_eq!(
            status(&results, "CAU-AllocatedMethodDetailsObject-O-006-M"),
            RuleStatus::Failed,
            "{ratio}"
        );
        assert_eq!(
            status(&results, "JsonObjectFormat-A-009-M"),
            RuleStatus::Failed,
            "{ratio}"
        );
    }
}

#[test]
fn string_space_recommendation_preserves_non_ascii_whitespace_and_raw_values() {
    for value in ["\t", "\u{a0}", "\u{2003}", " \u{a0} ", " account ", "NULL"] {
        let table = DatasetTable {
            headers: vec!["BillingAccountId".to_owned()],
            rows: vec![vec![value.to_owned()]],
            wire_types: None,
        };
        let report = validate(
            FocusDataset::CostAndUsage,
            &table,
            None,
            &ValidationContext::default(),
        );
        let result = super::fixtures::rule(&report.results, "StringHandling-A-007-O");
        assert_eq!(result.status, RuleStatus::Passed, "{value:?}");
        assert_eq!(result.requirement, RequirementLevel::Should);
        assert_eq!(table.rows[0][0], value);
        assert_eq!(
            status(&report.results, "StringHandling-A-003-M"),
            RuleStatus::Unknown
        );
    }
}

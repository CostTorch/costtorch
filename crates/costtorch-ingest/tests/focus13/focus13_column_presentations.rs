//! Report/document labels are facts to check, never a conformance attestation.

use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::{DatasetTable, RuleStatus, ValidationContext, engine};
use serde_json::json;

fn result(headers: &[&str], names: serde_json::Value) -> RuleStatus {
    let table = DatasetTable {
        headers: headers.iter().map(|name| (*name).to_owned()).collect(),
        rows: Vec::new(),
        wire_types: None,
    };
    let raw = serde_json::Value::Object(
        std::iter::once(("column_display_names".to_owned(), names)).collect(),
    );
    let context = ValidationContext::from_json(&raw.to_string()).unwrap();
    let results = engine::evaluate(FocusDataset::CostAndUsage, &table, &context);
    super::fixtures::status(&results, "ColumnHandling-A-015-M")
}

#[test]
fn standard_labels_preserve_word_boundaries_and_allow_id_sku_capitalization() {
    assert_eq!(
        result(
            &["BillingAccountId", "SkuPriceId"],
            json!({
                "BillingAccountId": ["Billing Account ID", "Billing Account Id"],
                "SkuPriceId": ["SKU Price ID", "Sku Price Id"],
            })
        ),
        RuleStatus::Passed
    );
}

#[test]
fn a_wrong_label_fails_even_when_other_presentation_evidence_is_missing() {
    for label in [
        "BillingAccountId",
        "Billing AccountID",
        "Account",
        "Billing Account Identifier",
    ] {
        assert_eq!(
            result(
                &["BillingAccountId", "SkuPriceId"],
                json!({"BillingAccountId": ["Billing Account ID", label]})
            ),
            RuleStatus::Failed,
            "{label}"
        );
    }
}

#[test]
fn missing_or_empty_labels_do_not_certify_the_unsupplied_surfaces() {
    for names in [
        json!({}),
        json!({"BillingAccountId": []}),
        json!({"BillingAccountId": [""]}),
    ] {
        assert_eq!(result(&["BillingAccountId"], names), RuleStatus::Unknown);
    }
}

#[test]
fn custom_column_labels_are_not_mandatory_standard_labels() {
    assert_eq!(
        result(
            &["BillingAccountId", "x_ProviderDetail"],
            json!({"BillingAccountId": ["Billing Account ID"], "x_ProviderDetail": ["Custom"]})
        ),
        RuleStatus::Passed
    );
}

#[test]
fn ambiguous_columns_cannot_establish_presentation_coverage() {
    assert_eq!(
        result(
            &["BillingAccountId", "BillingAccountId"],
            json!({"BillingAccountId": ["Billing Account ID"]})
        ),
        RuleStatus::Unknown
    );
}

#[test]
fn duplicate_label_evidence_keys_are_rejected_at_the_json_boundary() {
    let raw = r#"{"column_display_names":{"BillingAccountId":["Billing Account ID"],"BillingAccountId":["Wrong"]}}"#;
    assert!(ValidationContext::from_json(raw).is_err());
}

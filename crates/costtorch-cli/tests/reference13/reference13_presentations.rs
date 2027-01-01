//! CostTorch parses published labels and evaluates missing and incorrect labels.

use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::{DatasetTable, RuleStatus, ValidationContext, engine};
use serde_json::Value;

#[test]
fn published_reference_column_labels_are_checked_for_both_datasets() {
    let bundle = costtorch_generate::reference13::build().unwrap();
    let files = bundle.files();
    let labels: Value = serde_json::from_str(&files["column-display-names.json"]).unwrap();
    for (dataset, name, prefix) in [
        (FocusDataset::CostAndUsage, "CostAndUsage", "cost_and_usage"),
        (
            FocusDataset::ContractCommitment,
            "ContractCommitment",
            "contract_commitments",
        ),
    ] {
        let mut context =
            ValidationContext::from_json(&files[&format!("{prefix}.context.json")]).unwrap();
        assert_eq!(
            serde_json::to_value(&context.column_display_names).unwrap(),
            labels[name]
        );
        let table = DatasetTable::from_csv(&files[&format!("{prefix}.csv")]).unwrap();
        let status = |context: &ValidationContext| {
            engine::evaluate(dataset, &table, context)
                .into_iter()
                .find(|rule| rule.rule_id == "ColumnHandling-A-015-M")
                .unwrap()
                .status
        };
        assert_eq!(status(&context), RuleStatus::Passed);
        let _ = context
            .column_display_names
            .insert("BillingCurrency".into(), vec!["Currency".into()]);
        assert_eq!(status(&context), RuleStatus::Failed);
        let _ = context.column_display_names.remove("BillingCurrency");
        assert_eq!(status(&context), RuleStatus::Unknown);
    }
}

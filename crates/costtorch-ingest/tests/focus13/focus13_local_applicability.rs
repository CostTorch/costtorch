//! Empty scopes must not invent source documentation or denomination evidence.

use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::{DatasetTable, RuleStatus, ValidationContext, WireType, engine};

const CONTRACT_CUSTOM: &str = "CAU-ContractAppliedObject-O-011-M";
const APPLIED_QUANTITY: &str = "CAU-ContractAppliedObject-O-058-M";
const SKU_CUSTOM: &str = "CAU-SkuPriceDetails-C-010-C";
const CUSTOM_JSON: &str = "JsonObjectFormat-A-010-M";
const VIRTUAL_CURRENCY: &str = "CurrencyFormat-A-002-C";

fn virtual_currency_status(
    dataset: FocusDataset,
    table: &DatasetTable,
    supported: Option<bool>,
) -> RuleStatus {
    let mut context = ValidationContext::default();
    if let Some(supported) = supported {
        let _ = context
            .capabilities
            .insert("VIRTUAL_CURRENCY_SUPPORTED".to_owned(), supported);
    }
    let results = engine::evaluate(dataset, table, &context);
    super::fixtures::status(&results, VIRTUAL_CURRENCY)
}

#[test]
fn national_only_declaration_can_resolve_virtual_currency_scope() {
    for dataset in [FocusDataset::CostAndUsage, FocusDataset::ContractCommitment] {
        let national = table("BillingCurrency", &["USD", "EUR"]);
        assert_eq!(
            virtual_currency_status(dataset, &national, Some(false)),
            RuleStatus::NotApplicable
        );
        for declaration in [None, Some(true)] {
            assert_eq!(
                virtual_currency_status(dataset, &national, declaration),
                RuleStatus::Unknown
            );
        }
    }
}

#[test]
fn currency_capability_does_not_hide_conflicting_or_missing_raw_values() {
    let mut cases = vec![
        table("BillingCurrency", &["USD", "Credits"]),
        table("BillingCurrency", &[""]),
        table("BillingCurrency", &["usd"]),
        table("x_Currency", &["USD"]),
    ];
    let mut mismatch = table("BillingCurrency", &["USD"]);
    mismatch.rows[0].clear();
    cases.push(mismatch);
    cases.push(DatasetTable {
        headers: vec!["BillingCurrency".into(), "BillingCurrency".into()],
        rows: vec![vec!["USD".into(), "Credits".into()]],
        wire_types: None,
    });
    cases.push(DatasetTable {
        headers: vec!["BillingCurrency".into(), "PricingCurrency".into()],
        rows: vec![vec!["USD".into(), "Credits".into()]],
        wire_types: None,
    });
    let mut native_empty = table("BillingCurrency", &[""]);
    native_empty.wire_types = Some(vec![vec![WireType::String]]);
    cases.push(native_empty);
    for input in cases {
        assert_eq!(
            virtual_currency_status(FocusDataset::CostAndUsage, &input, Some(false)),
            RuleStatus::Unknown,
            "{input:?}"
        );
    }
}

#[test]
fn optional_pricing_currency_can_be_null_but_not_a_native_empty_string() {
    let mut input = DatasetTable {
        headers: vec!["BillingCurrency".into(), "PricingCurrency".into()],
        rows: vec![vec!["USD".into(), String::new()]],
        wire_types: Some(vec![vec![WireType::String, WireType::Null]]),
    };
    assert_eq!(
        virtual_currency_status(FocusDataset::CostAndUsage, &input, Some(false)),
        RuleStatus::NotApplicable
    );
    input.wire_types.as_mut().unwrap()[0][1] = WireType::String;
    assert_eq!(
        virtual_currency_status(FocusDataset::CostAndUsage, &input, Some(false)),
        RuleStatus::Unknown
    );
}

fn table(column: &str, values: &[&str]) -> DatasetTable {
    DatasetTable {
        headers: vec![column.to_owned()],
        rows: values
            .iter()
            .map(|value| vec![(*value).to_owned()])
            .collect(),
        wire_types: None,
    }
}

fn status(rule: &str, dataset: FocusDataset, table: &DatasetTable) -> RuleStatus {
    let results = engine::evaluate(dataset, table, &ValidationContext::default());
    super::fixtures::status(&results, rule)
}

fn cau(rule: &str, table: &DatasetTable) -> RuleStatus {
    status(rule, FocusDataset::CostAndUsage, table)
}

#[test]
fn absent_custom_contract_properties_need_no_documentation_evidence() {
    let standard = r#"{"Elements":[{"ContractId":"c","ContractCommitmentId":"cc","ContractCommitmentAppliedCost":1,"ContractCommitmentAppliedQuantity":null,"ContractCommitmentAppliedUnit":null}],"x_RootObject":{"Detail":1}}"#;
    assert_eq!(
        cau(CONTRACT_CUSTOM, &table("ContractApplied", &["", standard])),
        RuleStatus::NotApplicable
    );
    for custom in [
        r#"{"Elements":[{"ContractId":"c"},{"x_Detail":null}]}"#,
        r#"{"Elements":[{"ContractId":"c"},{"UnprefixedCustom":1}]}"#,
    ] {
        assert_eq!(
            cau(
                CONTRACT_CUSTOM,
                &table("ContractApplied", &[standard, custom])
            ),
            RuleStatus::Unknown
        );
    }
}

#[test]
fn only_explicitly_null_applied_quantities_have_an_empty_denomination_scope() {
    let empty = r#"{"Elements":[{"ContractCommitmentAppliedQuantity":null},{"ContractCommitmentAppliedQuantity":null}]}"#;
    assert_eq!(
        cau(APPLIED_QUANTITY, &table("ContractApplied", &["", empty])),
        RuleStatus::NotApplicable
    );
    for populated in [
        r#"{"Elements":[{"ContractCommitmentAppliedQuantity":null},{"ContractCommitmentAppliedQuantity":0,"ContractCommitmentAppliedUnit":"Hours"}]}"#,
        r#"{"Elements":[{"ContractCommitmentAppliedQuantity":null},{}]}"#,
        r#"{"Elements":[{"ContractCommitmentAppliedQuantity":""}]}"#,
    ] {
        assert_eq!(
            cau(
                APPLIED_QUANTITY,
                &table("ContractApplied", &[empty, populated])
            ),
            RuleStatus::Unknown
        );
    }
}

#[test]
fn no_custom_sku_properties_make_equivalence_evidence_inapplicable() {
    let standard = r#"{"CoreCount":2,"MemorySize":4,"OperatingSystem":"Linux"}"#;
    assert_eq!(
        cau(SKU_CUSTOM, &table("SkuPriceDetails", &["", standard])),
        RuleStatus::NotApplicable
    );
    for custom in [r#"{"CoreCount":2,"x_CpuCount":2}"#, r#"{"CpuCount":2}"#] {
        assert_eq!(
            cau(SKU_CUSTOM, &table("SkuPriceDetails", &[standard, custom])),
            RuleStatus::Unknown
        );
    }
}

#[test]
fn custom_json_documentation_checks_each_populated_custom_column() {
    for dataset in [FocusDataset::CostAndUsage, FocusDataset::ContractCommitment] {
        assert_eq!(
            status(
                CUSTOM_JSON,
                dataset,
                &table("x_Note", &["", "plain text", "5"])
            ),
            RuleStatus::NotApplicable
        );
        assert_eq!(
            status(
                CUSTOM_JSON,
                dataset,
                &table("x_Note", &["", "plain text", "{}"])
            ),
            RuleStatus::Unknown
        );
        let multiple = DatasetTable {
            headers: vec!["x_Note".to_owned(), "x_Object".to_owned()],
            rows: vec![vec![String::new(), "{}".to_owned()]],
            wire_types: None,
        };
        assert_eq!(status(CUSTOM_JSON, dataset, &multiple), RuleStatus::Unknown);
    }
    assert_eq!(
        cau(CUSTOM_JSON, &table("Tags", &[r#"{"Owner":"Team"}"#])),
        RuleStatus::NotApplicable
    );
}

#[test]
fn uncertain_or_invalid_object_shapes_cannot_prove_empty_applicability() {
    for rule in [CONTRACT_CUSTOM, APPLIED_QUANTITY] {
        for raw in ["{}", "{broken", r#"{"Elements":[null]}"#, "[]"] {
            assert_eq!(
                cau(rule, &table("ContractApplied", &[raw])),
                RuleStatus::Unknown
            );
        }
    }
    let deep = format!("{}0{}", "{\"Nested\":".repeat(130), "}".repeat(130));
    for (rule, column) in [
        (CONTRACT_CUSTOM, "ContractApplied"),
        (APPLIED_QUANTITY, "ContractApplied"),
        (SKU_CUSTOM, "SkuPriceDetails"),
        (CUSTOM_JSON, "x_Object"),
    ] {
        assert_eq!(cau(rule, &table(column, &[&deep])), RuleStatus::Unknown);
        let mut missing = table(column, &[""]);
        missing.rows[0].clear();
        assert_eq!(cau(rule, &missing), RuleStatus::Unknown);
    }
    for raw in ["{broken", r#"[{"Nested":1}]"#] {
        assert_eq!(
            cau(CUSTOM_JSON, &table("x_Object", &[raw])),
            RuleStatus::Unknown
        );
    }
}

#[test]
fn ambiguous_column_layout_cannot_hide_a_populated_scope() {
    for (rule, column, populated) in [
        (
            CONTRACT_CUSTOM,
            "ContractApplied",
            r#"{"Elements":[{"x_Detail":1}]}"#,
        ),
        (
            APPLIED_QUANTITY,
            "ContractApplied",
            r#"{"Elements":[{"ContractCommitmentAppliedQuantity":1}]}"#,
        ),
        (SKU_CUSTOM, "SkuPriceDetails", r#"{"x_Cpu":2}"#),
        (CUSTOM_JSON, "x_Object", "{}"),
    ] {
        let duplicated = DatasetTable {
            headers: vec![column.to_owned(), column.to_owned()],
            rows: vec![vec![String::new(), populated.to_owned()]],
            wire_types: None,
        };
        assert_eq!(cau(rule, &duplicated), RuleStatus::Unknown);
    }
}

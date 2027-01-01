//! Pinned upstream FOCUS 1.3 requirements and explicit executable corrections.

use costtorch_core::FocusDataset;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

const UPSTREAM: &str = include_str!("../../../../specifications/focus/1.3/model-1.3.0.1.json");
const CORRECTIONS: &str = include_str!("../../../../specifications/focus/1.3/corrections.json");
const EVIDENCE: &str =
    include_str!("../../../../specifications/focus/1.3/evidence-requirements.json");

/// Describe the source input required by an explicitly reviewed external rule.
///
/// A missing entry does not imply external evidence: it remains an unsupported
/// executable check until an implementation or evidence contract exists.
///
/// # Panics
/// Panics only if the embedded, reviewed evidence artifact is invalid JSON.
#[must_use]
pub fn required_evidence(rule_id: &str) -> Option<&'static str> {
    static INVENTORY: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(EVIDENCE).expect("reviewed evidence inventory is valid JSON")
    });
    let rule = &INVENTORY["rules"][rule_id];
    (rule["kind"] == "external_evidence")
        .then(|| rule["evidence"].as_str())
        .flatten()
}

/// Official applicability identifiers and their descriptions.
///
/// # Panics
/// Panics if the embedded model or its reviewed corrections are invalid.
#[must_use]
pub fn capabilities() -> &'static BTreeMap<String, String> {
    &MODEL.capabilities
}

/// Shared normative attributes referenced by an official check function.
///
/// # Panics
/// Panics if the embedded model or its reviewed corrections are invalid.
#[must_use]
pub fn format_attributes(function: &str) -> &'static [String] {
    MODEL.attributes.get(function).map_or(&[], Vec::as_slice)
}

pub(super) const fn dataset_code(dataset: FocusDataset) -> Option<&'static str> {
    match dataset {
        FocusDataset::CostAndUsage => Some("CAU"),
        FocusDataset::ContractCommitment => Some("CCT"),
        FocusDataset::BillingPeriod | FocusDataset::InvoiceDetail | FocusDataset::SkuPrice => None,
    }
}

/// Determine scope from dataset rules, dependency edges and format attributes.
#[must_use]
pub fn applies(rule_id: &str, dataset: FocusDataset) -> bool {
    static SCOPES: LazyLock<BTreeMap<&str, BTreeSet<&str>>> = LazyLock::new(|| {
        fn references(value: &'static Value, pending: &mut Vec<&'static str>) {
            match value {
                Value::Object(object) => {
                    if let Some(id) = object.get("ModelRuleId").and_then(Value::as_str) {
                        pending.push(id);
                    }
                    if let Some(function) = object.get("CheckFunction").and_then(Value::as_str) {
                        pending.extend(format_attributes(function).iter().map(String::as_str));
                    }
                    for value in object.values() {
                        references(value, pending);
                    }
                }
                Value::Array(items) => {
                    for value in items {
                        references(value, pending);
                    }
                }
                _ => {}
            }
        }
        let mut scopes = BTreeMap::new();
        for dataset in ["CAU", "CCT"] {
            let mut scope = BTreeSet::new();
            let mut pending: Vec<_> = rules()
                .iter()
                .filter(|(_, rule)| rule["DatasetType"] == dataset)
                .map(|(id, _)| id.as_str())
                .collect();
            while let Some(id) = pending.pop() {
                if !scope.insert(id) {
                    continue;
                }
                if let Some(rule) = rules().get(id) {
                    references(&rule["ValidationCriteria"]["Requirement"], &mut pending);
                    pending.extend(
                        rule["ValidationCriteria"]["Dependencies"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str),
                    );
                }
            }
            let _ = scopes.insert(dataset, scope);
        }
        scopes
    });
    let Some(code) = dataset_code(dataset) else {
        return false;
    };
    // JsonObjectFormat's custom-column documentation requirement applies to
    // every 1.3 dataset, including Contract Commitment without standard JSON
    // columns. Its scope cannot be derived only from standard-column references.
    if rule_id == "JsonObjectFormat-A-010-M" {
        return true;
    }
    SCOPES[code].contains(rule_id)
}

/// Composite parents whose conditions also scope a referenced requirement.
#[must_use]
pub fn parents() -> &'static BTreeMap<String, Vec<String>> {
    static PARENTS: LazyLock<BTreeMap<String, Vec<String>>> = LazyLock::new(|| {
        fn collect(expression: &Value, parent: &str, parents: &mut BTreeMap<String, Vec<String>>) {
            if let Some(id) = expression["ModelRuleId"].as_str() {
                parents
                    .entry(id.to_owned())
                    .or_default()
                    .push(parent.to_owned());
            }
            if let Some(items) = expression["Items"].as_array() {
                for item in items {
                    collect(item, parent, parents);
                }
            }
        }
        let mut parents = BTreeMap::new();
        for (id, rule) in rules() {
            collect(&rule["ValidationCriteria"]["Requirement"], id, &mut parents);
        }
        parents
    });
    &PARENTS
}

/// Return the executable requirement inventory, retaining official rule IDs.
///
/// # Panics
/// Panics if embedded source bytes or reviewed correction preconditions no
/// longer match. External dataset input is never used to construct this model.
#[must_use]
pub fn rules() -> &'static BTreeMap<String, Value> {
    &MODEL.rules
}

struct Model {
    rules: BTreeMap<String, Value>,
    capabilities: BTreeMap<String, String>,
    attributes: BTreeMap<String, Vec<String>>,
}

// Extract all three registries from the same parse. Only rules receive overlays.
static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let mut model: Value = serde_json::from_str(UPSTREAM).expect("pinned model is valid JSON");
    let capabilities = model["ApplicabilityCriteria"]
        .as_object()
        .expect("applicability registry")
        .iter()
        .map(|(id, value)| {
            (
                id.clone(),
                value["Description"]
                    .as_str()
                    .expect("criterion description")
                    .to_owned(),
            )
        })
        .collect();
    let attributes = model["CheckFunctions"]
        .as_object()
        .expect("function registry")
        .iter()
        .map(|(id, value)| {
            (
                id.clone(),
                value["FormatAttributes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            )
        })
        .collect();
    let mut rules: BTreeMap<String, Value> = serde_json::from_value(model["ModelRules"].take())
        .expect("pinned model contains the rule inventory");
    let corrections: Value =
        serde_json::from_str(CORRECTIONS).expect("reviewed model corrections are valid JSON");
    for correction in corrections["corrections"]
        .as_array()
        .expect("correction list")
    {
        let id = correction["rule_id"].as_str().expect("correction rule ID");
        let path = correction["path"].as_str().expect("correction pointer");
        let rule = rules
            .get_mut(id)
            .expect("correction targets an official rule");
        assert_eq!(
            rule.pointer(path).unwrap_or(&Value::Null),
            &correction["before"],
            "upstream rule changed: {id}{path}"
        );
        if let Some(target) = rule.pointer_mut(path) {
            *target = correction["value"].clone();
        } else {
            // Overlay-only evidence annotations are top-level properties.
            assert!(!path[1..].contains('/'), "new correction must be top-level");
            rule[&path[1..]] = correction["value"].clone();
        }
    }
    Model {
        rules,
        capabilities,
        attributes,
    }
});

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn complete_inventory_retains_all_933_official_rule_ids() {
        assert_eq!(rules().len(), 933);
        assert!(rules().contains_key("CAU-CostAndUsage-D-000-M"));
        assert!(rules().contains_key("CCT-ContractCommitment-D-000-M"));
    }

    #[test]
    fn applied_errata_correct_status_enums_and_nullability() {
        let rules = rules();
        let enumeration = &rules["CAU-CommitmentDiscountStatus-C-005-M"]["ValidationCriteria"]["Requirement"]
            ["Items"];
        assert_eq!(enumeration[0]["Value"], "Used");
        assert_eq!(enumeration[1]["Value"], "Unused");
        assert_eq!(
            rules["CAU-CommitmentDiscountStatus-C-003-C"]["ValidationCriteria"]["Requirement"]["CheckFunction"],
            "CheckValue"
        );
    }

    #[test]
    fn upstream_source_bytes_match_the_pinned_release_and_errata() {
        assert_eq!(
            hex::encode(Sha256::digest(UPSTREAM.as_bytes())),
            "2c0e38136d12fc5f965c09ef7e005f8ec00dbe2fe6907e8b98d79d8257a0d272"
        );
        let errata = include_bytes!("../../../../specifications/focus/1.3/ERRATA.md");
        assert_eq!(
            hex::encode(Sha256::digest(errata)),
            "13de6bfd56d24c1545acec19d9c2daee522e562d028d444e442653793186324a"
        );
    }

    #[test]
    fn evidence_ledger_covers_every_unimplemented_upstream_expression() {
        let upstream: Value = serde_json::from_str(UPSTREAM).unwrap();
        let evidence: Value = serde_json::from_str(EVIDENCE).unwrap();
        let empty: BTreeMap<_, _> = upstream["ModelRules"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, rule)| {
                rule["ValidationCriteria"]["Requirement"]
                    .as_object()
                    .unwrap()
                    .is_empty()
            })
            .collect();
        assert_eq!(empty.len(), 303);
        assert_eq!(evidence["rules"].as_object().unwrap().len(), empty.len());
        for (id, rule) in empty {
            assert_eq!(
                evidence["rules"][id]["normative_requirement"],
                rule["ValidationCriteria"]["MustSatisfy"],
                "{id}"
            );
        }
        assert!(required_evidence("CAU-BilledCost-C-007-M").is_some());
        assert!(required_evidence("CAU-PricingCurrencyContractedUnitPrice-C-004-C").is_none());
    }
}

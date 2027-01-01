//! Dataset and object checks whose official model has no executable expression.
//!
//! Requirements that depend on original tags, catalog semantics, contracts or
//! allocation origins remain unresolved after local types and shapes pass.

use std::collections::BTreeSet;

use costtorch_core::FocusDataset;
use serde_json::{Map, Value};

use super::{
    DatasetTable, RequirementLevel, RuleResult, RuleStatus, ValidationContext, formats, model,
};

#[derive(Debug)]
struct Outcome {
    status: RuleStatus,
    message: String,
    rows: Vec<usize>,
}

impl Outcome {
    fn new(status: RuleStatus, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            rows: Vec::new(),
        }
    }
    fn checked(valid: bool, message: impl Into<String>) -> Self {
        Self::new(
            if valid {
                RuleStatus::Passed
            } else {
                RuleStatus::Failed
            },
            message,
        )
    }
}

#[derive(Debug, Clone, Copy)]
enum ObjectCheck {
    PascalKeys,
    Names,
    Types,
    ScalarValues,
    CustomScalars,
    Content,
}

#[derive(Debug, Clone, Copy)]
enum ObjectKind {
    Sku,
    Allocation,
    Contract,
}

#[derive(Debug, Clone, Copy)]
enum EvidenceScope {
    CustomProperties,
    AppliedQuantity,
}

impl ObjectKind {
    const fn column(self) -> &'static str {
        match self {
            Self::Sku => "SkuPriceDetails",
            Self::Allocation => "AllocatedMethodDetails",
            Self::Contract => "ContractApplied",
        }
    }
}

/// Evaluate a supported local rule without substituting provider assumptions.
#[must_use]
pub fn evaluate(
    rule_id: &str,
    dataset: FocusDataset,
    table: &DatasetTable,
    context: &ValidationContext,
) -> Option<RuleResult> {
    let outcome = match rule_id {
        "JsonObjectFormat-A-010-M" => custom_json_evidence_scope(dataset, table),
        "CurrencyFormat-A-002-C" => virtual_currency_scope(dataset, table, context),
        "ColumnHandling-A-015-M" => column_display_names(dataset, table, context),
        id if id.starts_with("ColumnHandling-") => column_rule(id, dataset, table)?,
        "DataGeneratorCalculatedSplitCostAllocationHandling-A-001-C"
        | "DataGeneratorCalculatedSplitCostAllocationHandling-A-002-C" => {
            allocation_columns(rule_id, dataset, table, context)
        }
        "CAU-AllocatedTags-C-006-M" => {
            if dataset == FocusDataset::CostAndUsage {
                allocated_tags(table)
            } else {
                Outcome::new(
                    RuleStatus::NotApplicable,
                    "AllocatedTags belongs to CostAndUsage",
                )
            }
        }
        _ => {
            let (kind, check) = object_rule(rule_id)?;
            if dataset == FocusDataset::CostAndUsage {
                match check {
                    ObjectRule::Evidence(scope) => object_evidence_scope(kind, scope, table),
                    ObjectRule::Local(check) => check_json_column(kind, check, table),
                }
            } else {
                Outcome::new(
                    RuleStatus::NotApplicable,
                    "This JSON column belongs to CostAndUsage",
                )
            }
        }
    };
    let rule = model::rules().get(rule_id)?;
    let requirement = match rule["ValidationCriteria"]["Keyword"].as_str() {
        Some("SHOULD" | "SHOULD NOT") => RequirementLevel::Should,
        Some("MAY") => RequirementLevel::May,
        _ => RequirementLevel::Must,
    };
    Some(RuleResult {
        rule_id: rule_id.to_owned(),
        requirement,
        status: outcome.status,
        message: format!(
            "{} {}",
            rule["ValidationCriteria"]["MustSatisfy"]
                .as_str()
                .unwrap_or_default(),
            outcome.message
        ),
        rows: outcome.rows,
    })
}

fn scope_unknown(row: usize, message: impl Into<String>) -> Outcome {
    Outcome {
        status: RuleStatus::Unknown,
        message: message.into(),
        rows: vec![row + 1],
    }
}

fn unresolved_scope_layout(table: &DatasetTable) -> Option<Outcome> {
    let mut names = BTreeSet::new();
    if table
        .headers
        .iter()
        .any(|name| name.is_empty() || !names.insert(name))
    {
        return Some(Outcome::new(
            RuleStatus::Unknown,
            "Ambiguous column names cannot establish an empty scope",
        ));
    }
    table
        .rows
        .iter()
        .position(|row| row.len() != table.headers.len())
        .map(|row| {
            scope_unknown(
                row,
                "Record widths must match the headers before establishing an empty scope",
            )
        })
}

fn virtual_currency_scope(
    dataset: FocusDataset,
    table: &DatasetTable,
    context: &ValidationContext,
) -> Outcome {
    if context.capabilities.get("VIRTUAL_CURRENCY_SUPPORTED") != Some(&false) {
        return Outcome::new(
            RuleStatus::Unknown,
            "Virtual currency classification and original string history require source evidence",
        );
    }
    if let Some(outcome) = unresolved_scope_layout(table) {
        return outcome;
    }
    if !table
        .headers
        .iter()
        .any(|column| column == "BillingCurrency")
    {
        return Outcome::new(
            RuleStatus::Unknown,
            "Missing BillingCurrency cannot confirm a national-only currency declaration",
        );
    }
    if table.wire_types.as_ref().is_some_and(|types| {
        types.len() != table.rows.len() || types.iter().any(|row| row.len() != table.headers.len())
    }) {
        return Outcome::new(
            RuleStatus::Unknown,
            "Incomplete wire types cannot establish the virtual-currency scope",
        );
    }
    for (index, column) in table.headers.iter().enumerate().filter(|(_, column)| {
        column.as_str() == "BillingCurrency"
            || (dataset == FocusDataset::CostAndUsage && column.as_str() == "PricingCurrency")
    }) {
        for (row_index, row) in table.rows.iter().enumerate() {
            if column == "PricingCurrency" && table.is_null(row_index, column) {
                continue;
            }
            if table.is_null(row_index, column)
                || table
                    .wire_type(row_index, column)
                    .is_some_and(|kind| kind != super::WireType::String)
                || formats::national_currency(&row[index]).is_err()
            {
                return scope_unknown(
                    row_index,
                    "The national-only declaration is not supported by every original currency value",
                );
            }
        }
    }
    Outcome::new(
        RuleStatus::NotApplicable,
        "The generator explicitly excludes virtual currencies and all supplied currency values are national codes",
    )
}

fn column_display_names(
    dataset: FocusDataset,
    table: &DatasetTable,
    context: &ValidationContext,
) -> Outcome {
    if let Some(outcome) = unresolved_scope_layout(table) {
        return outcome;
    }
    let known = known_columns(dataset);
    let mut checked = false;
    let mut unknown = false;
    let mut failed = false;
    for column in table
        .headers
        .iter()
        .filter(|column| known.contains(*column))
    {
        checked = true;
        let Some(labels) = context.column_display_names.get(column) else {
            unknown = true;
            continue;
        };
        unknown |= labels.is_empty();
        let mut spaced = String::new();
        for (index, character) in column.char_indices() {
            if index > 0 && character.is_ascii_uppercase() {
                spaced.push(' ');
            }
            spaced.push(character);
        }
        for label in labels {
            if label.is_empty() {
                unknown = true;
                continue;
            }
            let mut actual = label.split(' ').filter(|word| !word.is_empty());
            let matches = spaced.split(' ').all(|word| {
                actual
                    .next()
                    .is_some_and(|value| value.eq_ignore_ascii_case(word))
            }) && actual.next().is_none();
            failed |= !matches;
        }
    }
    Outcome::new(
        if failed {
            RuleStatus::Failed
        } else if unknown || !checked {
            RuleStatus::Unknown
        } else {
            RuleStatus::Passed
        },
        "Check supplied standard-column display labels against the ID's word boundaries; missing surfaces remain unknown, custom labels are advisory",
    )
}

fn object_needs_evidence(
    kind: ObjectKind,
    scope: EvidenceScope,
    object: &Map<String, Value>,
) -> bool {
    match scope {
        EvidenceScope::CustomProperties => object.keys().any(|key| !recognized(kind, key)),
        // An absent property is not evidence of an explicitly null quantity.
        EvidenceScope::AppliedQuantity => !object
            .get("ContractCommitmentAppliedQuantity")
            .is_some_and(Value::is_null),
    }
}

fn object_evidence_scope(kind: ObjectKind, scope: EvidenceScope, table: &DatasetTable) -> Outcome {
    if let Some(unresolved) = unresolved_scope_layout(table) {
        return unresolved;
    }
    let Some(index) = table.headers.iter().position(|name| name == kind.column()) else {
        return Outcome::new(RuleStatus::NotApplicable, "The JSON column is absent");
    };
    for (row_index, row) in table.rows.iter().enumerate() {
        let Some(raw) = row.get(index) else {
            return scope_unknown(row_index, "Missing cells cannot establish an empty scope");
        };
        if table.is_null(row_index, kind.column()) {
            continue;
        }
        let Ok(value) = formats::parse_json(raw) else {
            return scope_unknown(
                row_index,
                "JSON could not be decoded to establish an empty scope",
            );
        };
        let Some(root) = value.as_object() else {
            return scope_unknown(
                row_index,
                "A JSON object is needed to establish an empty scope",
            );
        };
        let needs_evidence = if matches!(kind, ObjectKind::Sku) {
            object_needs_evidence(kind, scope, root)
        } else {
            let Some(elements) = root.get("Elements").and_then(Value::as_array) else {
                return scope_unknown(
                    row_index,
                    "An Elements array is needed to establish an empty scope",
                );
            };
            elements.iter().any(|element| {
                element
                    .as_object()
                    .is_none_or(|object| object_needs_evidence(kind, scope, object))
            })
        };
        if needs_evidence {
            return scope_unknown(
                row_index,
                "A populated or unresolved property requires source documentation or denomination evidence",
            );
        }
    }
    Outcome::new(
        RuleStatus::NotApplicable,
        "All inspected rows and Elements have an empty scope for this evidence requirement",
    )
}

fn contains_json_object(value: &Value) -> bool {
    match value {
        Value::Object(_) => true,
        Value::Array(values) => values.iter().any(contains_json_object),
        // A nested serialized object may require declared decoding semantics.
        Value::String(value) => value.trim_start().starts_with(['{', '[']),
        _ => false,
    }
}

fn custom_json_evidence_scope(dataset: FocusDataset, table: &DatasetTable) -> Outcome {
    if let Some(unresolved) = unresolved_scope_layout(table) {
        return unresolved;
    }
    let known = known_columns(dataset);
    for (index, name) in table.headers.iter().enumerate() {
        if known.contains(name) {
            continue;
        }
        for (row_index, row) in table.rows.iter().enumerate() {
            let Some(raw) = row.get(index) else {
                return scope_unknown(
                    row_index,
                    "Missing custom-column cells cannot establish an empty scope",
                );
            };
            if table.is_null(row_index, name) {
                continue;
            }
            let raw = raw.trim_start();
            // Ordinary scalar text cannot be an object; candidate serialized
            // JSON must be decoded before ruling out nested objects.
            if !raw.starts_with(['{', '[', '"']) {
                continue;
            }
            match formats::parse_json(raw) {
                Ok(value) if !contains_json_object(&value) => {}
                _ => {
                    return scope_unknown(
                        row_index,
                        "A custom column contains an object or unresolved JSON; its schema documentation requires evidence",
                    );
                }
            }
        }
    }
    Outcome::new(
        RuleStatus::NotApplicable,
        "No populated custom column contains a JSON object",
    )
}

const fn dataset_prefix(dataset: FocusDataset) -> &'static str {
    match dataset {
        FocusDataset::CostAndUsage => "CAU-",
        FocusDataset::ContractCommitment => "CCT-",
        _ => "unsupported-",
    }
}

fn known_columns(dataset: FocusDataset) -> BTreeSet<String> {
    let prefix = dataset_prefix(dataset);
    model::rules()
        .iter()
        .filter(|(id, rule)| id.starts_with(prefix) && rule["EntityType"] == "Column")
        .filter_map(|(_, rule)| rule["EntityId"].as_str().map(str::to_owned))
        .collect()
}

fn pascal_case(value: &str) -> bool {
    value.chars().next().is_some_and(char::is_uppercase) && value.chars().all(char::is_alphanumeric)
}

fn column_rule(rule: &str, dataset: FocusDataset, table: &DatasetTable) -> Option<Outcome> {
    let known = known_columns(dataset);
    let standard: Vec<_> = table
        .headers
        .iter()
        .filter(|name| !name.starts_with("x_"))
        .collect();
    let custom: Vec<_> = table
        .headers
        .iter()
        .filter_map(|name| name.strip_prefix("x_"))
        .collect();
    let all_known = standard.iter().all(|name| known.contains(name.as_str()));
    Some(match rule {
        "ColumnHandling-A-001-M" => Outcome::checked(
            standard.iter().all(|name| pascal_case(name)),
            "FOCUS column identifiers use PascalCase",
        ),
        "ColumnHandling-A-003-M" => Outcome::checked(
            standard
                .iter()
                .all(|name| !name.is_empty() && name.chars().all(char::is_alphanumeric)),
            "FOCUS column identifiers contain only letters and digits",
        ),
        "ColumnHandling-A-005-O" => Outcome::checked(
            standard.iter().all(|name| name.chars().count() <= 50),
            "FOCUS column identifiers are at most 50 characters",
        ),
        "ColumnHandling-A-010-M" => Outcome::checked(
            all_known,
            "Every non-FOCUS column must use the case-sensitive x_ prefix for the selected dataset",
        ),
        "ColumnHandling-A-002-M" | "ColumnHandling-A-004-O" | "ColumnHandling-A-006-M" => {
            if all_known {
                Outcome::checked(
                    true,
                    "FOCUS-defined identifiers match the specification, including its Id/Sku exceptions",
                )
            } else {
                Outcome::new(
                    RuleStatus::Unknown,
                    "Unknown column names require their documented meaning to determine abbreviations, acronyms or identifier/name semantics",
                )
            }
        }
        "ColumnHandling-A-008-M" => categories(table, dataset, &known),
        "ColumnHandling-A-011-O" => {
            if custom.is_empty() {
                return Some(Outcome::new(
                    RuleStatus::NotApplicable,
                    "No custom columns are present",
                ));
            }
            if custom
                .iter()
                .any(|name| !pascal_case(name) || name.chars().count() + 2 > 50)
            {
                Outcome::checked(
                    false,
                    "Custom column identifiers should follow FOCUS naming rules after their required x_ prefix",
                )
            } else {
                Outcome::new(
                    RuleStatus::Unknown,
                    "Custom identifier syntax passes; their documented meaning is needed for abbreviation and display-name recommendations",
                )
            }
        }
        "ColumnHandling-A-012-O" | "ColumnHandling-A-013-O" | "ColumnHandling-A-014-O" => {
            let mut seen_custom = false;
            let mut valid = true;
            for name in &table.headers {
                if name.starts_with("x_") {
                    seen_custom = true;
                } else if known.contains(name) && seen_custom {
                    valid = false;
                }
            }
            Outcome::checked(
                valid,
                "All FOCUS columns precede custom columns; alphabetical ordering is optional",
            )
        }
        _ => return None,
    })
}

fn categories(table: &DatasetTable, dataset: FocusDataset, known: &BTreeSet<String>) -> Outcome {
    let mut failures = Vec::new();
    let mut unknown = false;
    for (index, name) in table
        .headers
        .iter()
        .enumerate()
        .filter(|(_, name)| !name.starts_with("x_") && name.ends_with("Category"))
    {
        if !known.contains(name) {
            unknown = true;
            continue;
        }
        let enum_rule = match name.as_str() {
            "ChargeCategory" => "CAU-ChargeCategory-C-003-M",
            "ServiceCategory" => "CAU-ServiceCategory-C-003-M",
            "PricingCategory" => "CAU-PricingCategory-C-007-M",
            "CommitmentDiscountCategory" => "CAU-CommitmentDiscountCategory-C-005-M",
            "ContractCommitmentCategory" => "CCT-ContractCommitmentCategory-C-003-M",
            _ => {
                unknown = true;
                continue;
            }
        };
        if !enum_rule.starts_with(dataset_prefix(dataset)) {
            unknown = true;
            continue;
        }
        let allowed: BTreeSet<_> =
            model::rules()[enum_rule]["ValidationCriteria"]["Requirement"]["Items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| item["Value"].as_str())
                .collect();
        for (row_index, row) in table.rows.iter().enumerate() {
            match row.get(index) {
                Some(value)
                    if table.is_null(row_index, name) || allowed.contains(value.as_str()) => {}
                _ => failures.push(row_index + 1),
            }
        }
    }
    if !failures.is_empty() {
        return failed_rows(
            failures,
            "Category values must use the specification's normalized values",
        );
    }
    if unknown {
        Outcome::new(
            RuleStatus::Unknown,
            "A category column is not defined in the selected FOCUS dataset",
        )
    } else {
        Outcome::checked(
            true,
            "Present category values use the FOCUS-defined enumerations; nullability is checked separately",
        )
    }
}

fn allocation_columns(
    rule: &str,
    dataset: FocusDataset,
    table: &DatasetTable,
    context: &ValidationContext,
) -> Outcome {
    if dataset != FocusDataset::CostAndUsage {
        return Outcome::new(
            RuleStatus::NotApplicable,
            "Split allocation applies to CostAndUsage",
        );
    }
    match context
        .capabilities
        .get("DATA_GENERATOR_SPLIT_COST_ALLOCATION_SUPPORTED")
    {
        Some(false) => Outcome::new(
            RuleStatus::NotApplicable,
            "Generator explicitly does not support split cost allocation",
        ),
        Some(true) => {
            let required: &[&str] = if rule.ends_with("001-C") {
                &[
                    "AllocatedMethodId",
                    "AllocatedResourceId",
                    "AllocatedResourceName",
                    "AllocatedTags",
                ]
            } else {
                &["AllocatedMethodDetails"]
            };
            Outcome::checked(
                required
                    .iter()
                    .all(|required| table.headers.iter().any(|header| header == required)),
                "Split allocation requires its defined columns, including AllocatedTags (corrected by official errata)",
            )
        }
        None => Outcome::new(
            RuleStatus::Unknown,
            "DATA_GENERATOR_SPLIT_COST_ALLOCATION_SUPPORTED must be explicitly declared",
        ),
    }
}

fn allocated_tags(table: &DatasetTable) -> Outcome {
    let Some(allocated_index) = table
        .headers
        .iter()
        .position(|name| name == "AllocatedTags")
    else {
        return Outcome::new(RuleStatus::NotApplicable, "AllocatedTags is absent");
    };
    let tags_index = table.headers.iter().position(|name| name == "Tags");
    let mut failures = Vec::new();
    let mut unknown = false;
    let mut inspected = false;
    for (row_index, row) in table.rows.iter().enumerate() {
        let Some(raw) = row.get(allocated_index) else {
            failures.push(row_index + 1);
            continue;
        };
        if table.is_null(row_index, "AllocatedTags") {
            continue;
        }
        inspected = true;
        let allocated = match formats::parse_json(raw) {
            Ok(value) => value,
            Err(error) => {
                if formats::is_resource_limit(&error) {
                    unknown = true;
                } else {
                    failures.push(row_index + 1);
                }
                continue;
            }
        };
        let Some(allocated) = allocated.as_object() else {
            failures.push(row_index + 1);
            continue;
        };
        let Some(raw_tags) = tags_index.and_then(|index| row.get(index)) else {
            unknown = true;
            continue;
        };
        if table.is_null(row_index, "Tags") {
            continue;
        }
        let tags = match formats::parse_json(raw_tags) {
            Ok(value) => value,
            Err(error) => {
                if formats::is_resource_limit(&error) {
                    unknown = true;
                } else {
                    failures.push(row_index + 1);
                }
                continue;
            }
        };
        let Some(tags) = tags.as_object() else {
            failures.push(row_index + 1);
            continue;
        };
        if allocated.keys().any(|key| tags.contains_key(key)) {
            failures.push(row_index + 1);
        }
    }
    if !failures.is_empty() {
        return failed_rows(
            failures,
            "AllocatedTags repeats a resource tag key or contains invalid JSON",
        );
    }
    if unknown {
        Outcome::new(
            RuleStatus::Unknown,
            "Tags evidence is unavailable or JSON exceeded the decoder resource limit",
        )
    } else if !inspected {
        Outcome::new(
            RuleStatus::NotApplicable,
            "No non-null AllocatedTags values are present",
        )
    } else {
        Outcome::checked(true, "AllocatedTags keys are disjoint from resource Tags")
    }
}

enum ObjectRule {
    Local(ObjectCheck),
    Evidence(EvidenceScope),
}

fn object_rule(id: &str) -> Option<(ObjectKind, ObjectRule)> {
    use ObjectCheck::{Content, CustomScalars, Names, PascalKeys, ScalarValues, Types};
    use ObjectKind::{Allocation, Contract, Sku};
    use ObjectRule::{Evidence, Local};
    Some(match id {
        "CAU-SkuPriceDetails-C-010-C" => (Sku, Evidence(EvidenceScope::CustomProperties)),
        "CAU-ContractAppliedObject-O-011-M" => {
            (Contract, Evidence(EvidenceScope::CustomProperties))
        }
        "CAU-ContractAppliedObject-O-058-M" => (Contract, Evidence(EvidenceScope::AppliedQuantity)),
        "CAU-SkuPriceDetails-C-002-O" => (Sku, Local(PascalKeys)),
        "CAU-SkuPriceDetails-C-017-C" | "CAU-SkuPriceDetails-C-020-M" => (Sku, Local(Names)),
        "CAU-SkuPriceDetails-C-021-M" => (Sku, Local(Types)),
        "CAU-AllocatedMethodDetailsObject-O-005-M" => (Allocation, Local(Names)),
        "CAU-AllocatedMethodDetailsObject-O-006-M" => (Allocation, Local(Types)),
        "CAU-AllocatedMethodDetailsObject-O-007-M" => (Allocation, Local(Content)),
        "CAU-ContractAppliedObject-O-005-M" => (Contract, Local(ScalarValues)),
        "CAU-ContractAppliedObject-O-006-O" => (Contract, Local(PascalKeys)),
        "CAU-ContractAppliedObject-O-012-M" => (Contract, Local(CustomScalars)),
        "CAU-ContractAppliedObject-O-014-M" => (Contract, Local(Names)),
        "CAU-ContractAppliedObject-O-015-M" => (Contract, Local(Types)),
        "CAU-ContractAppliedObject-O-016-M" => (Contract, Local(Content)),
        _ => return None,
    })
}

fn check_json_column(kind: ObjectKind, check: ObjectCheck, table: &DatasetTable) -> Outcome {
    let Some(index) = table.headers.iter().position(|name| name == kind.column()) else {
        return Outcome::new(RuleStatus::NotApplicable, "The JSON column is absent");
    };
    let mut failures = Vec::new();
    let mut inspected = false;
    let mut limited = false;
    for (row_index, row) in table.rows.iter().enumerate() {
        let Some(raw) = row.get(index) else {
            failures.push(row_index + 1);
            continue;
        };
        if table.is_null(row_index, kind.column()) {
            continue;
        }
        let value = match formats::parse_json(raw) {
            Ok(value) => value,
            Err(error) => {
                if formats::is_resource_limit(&error) {
                    limited = true;
                } else {
                    failures.push(row_index + 1);
                }
                continue;
            }
        };
        let Some(root) = value.as_object() else {
            failures.push(row_index + 1);
            continue;
        };
        let objects = match kind {
            ObjectKind::Sku => vec![root],
            ObjectKind::Allocation | ObjectKind::Contract => {
                let Some(elements) = root.get("Elements").and_then(Value::as_array) else {
                    failures.push(row_index + 1);
                    continue;
                };
                if elements.iter().any(|element| !element.is_object()) {
                    failures.push(row_index + 1);
                    continue;
                }
                elements.iter().filter_map(Value::as_object).collect()
            }
        };
        for object in objects {
            inspected = true;
            if !check_object(kind, check, object) {
                failures.push(row_index + 1);
            }
        }
    }
    if !failures.is_empty() {
        return failed_rows(
            failures,
            format!(
                "{} violates the local {:?} requirements",
                kind.column(),
                check
            ),
        );
    }
    if limited {
        return Outcome::new(
            RuleStatus::Unknown,
            "JSON exceeded the decoder resource limit",
        );
    }
    if !inspected {
        return Outcome::new(
            RuleStatus::NotApplicable,
            "No non-null objects require this check",
        );
    }
    if matches!(check, ObjectCheck::Content) {
        return Outcome::new(
            RuleStatus::Unknown,
            "Local content constraints pass; allocation origin/contract/provider evidence is still required for all additional normative requirements",
        );
    }
    Outcome::checked(
        true,
        format!(
            "{} satisfies the local {:?} requirements",
            kind.column(),
            check
        ),
    )
}

const SKU_NUMBERS: &[&str] = &[
    "CoreCount",
    "DiskMaxIops",
    "DiskSpace",
    "GpuCount",
    "MemorySize",
    "NetworkMaxIops",
    "NetworkMaxThroughput",
];
const SKU_STRINGS: &[&str] = &[
    "DiskType",
    "InstanceType",
    "InstanceSeries",
    "OperatingSystem",
    "Redundancy",
    "StorageClass",
];
const ALLOCATION_KEYS: &[&str] = &["AllocatedRatio", "UsageUnit", "UsageQuantity"];
const CONTRACT_KEYS: &[&str] = &[
    "ContractId",
    "ContractCommitmentId",
    "ContractCommitmentAppliedCost",
    "ContractCommitmentAppliedQuantity",
    "ContractCommitmentAppliedUnit",
];

fn recognized(kind: ObjectKind, key: &str) -> bool {
    match kind {
        ObjectKind::Sku => SKU_NUMBERS.contains(&key) || SKU_STRINGS.contains(&key),
        ObjectKind::Allocation => ALLOCATION_KEYS.contains(&key),
        ObjectKind::Contract => CONTRACT_KEYS.contains(&key),
    }
}

fn scalar(value: &Value) -> bool {
    !value.is_array() && !value.is_object()
}

fn numeric(value: &Value) -> bool {
    value.is_number() && formats::numeric(&value.to_string()).is_ok()
}

fn property_type(kind: ObjectKind, key: &str, value: &Value) -> bool {
    if !recognized(kind, key) {
        return true;
    }
    match kind {
        ObjectKind::Sku => {
            if SKU_NUMBERS.contains(&key) {
                numeric(value)
            } else {
                value.is_string()
            }
        }
        ObjectKind::Allocation => {
            if key == "UsageUnit" {
                value.is_string()
            } else {
                numeric(value)
            }
        }
        ObjectKind::Contract => {
            value.is_null()
                || if matches!(
                    key,
                    "ContractCommitmentAppliedCost" | "ContractCommitmentAppliedQuantity"
                ) {
                    numeric(value)
                } else {
                    value.is_string()
                }
        }
    }
}

fn check_object(kind: ObjectKind, check: ObjectCheck, object: &Map<String, Value>) -> bool {
    match check {
        ObjectCheck::PascalKeys => object
            .keys()
            .all(|key| pascal_case(key.strip_prefix("x_").unwrap_or(key))),
        ObjectCheck::Names => object
            .keys()
            .all(|key| key.starts_with("x_") || recognized(kind, key)),
        ObjectCheck::Types => object
            .iter()
            .all(|(key, value)| property_type(kind, key, value)),
        ObjectCheck::ScalarValues => !object.is_empty() && object.values().all(scalar),
        ObjectCheck::CustomScalars => object
            .iter()
            .filter(|(key, _)| key.starts_with("x_"))
            .all(|(_, value)| scalar(value)),
        ObjectCheck::Content => {
            if object
                .iter()
                .any(|(key, value)| !property_type(kind, key, value))
            {
                return false;
            }
            match kind {
                ObjectKind::Allocation => {
                    object.get("AllocatedRatio").is_some_and(numeric)
                        && (!object.contains_key("UsageQuantity")
                            || object.get("UsageUnit").is_some_and(Value::is_string))
                }
                ObjectKind::Contract => {
                    if !CONTRACT_KEYS.iter().all(|key| object.contains_key(*key)) {
                        return false;
                    }
                    let cost = &object["ContractCommitmentAppliedCost"];
                    let quantity = &object["ContractCommitmentAppliedQuantity"];
                    let unit = &object["ContractCommitmentAppliedUnit"];
                    (!cost.is_null() || !quantity.is_null())
                        && (quantity.is_null() == unit.is_null())
                }
                ObjectKind::Sku => true,
            }
        }
    }
}

fn failed_rows(mut rows: Vec<usize>, message: impl Into<String>) -> Outcome {
    rows.sort_unstable();
    rows.dedup();
    rows.truncate(20);
    Outcome {
        status: RuleStatus::Failed,
        message: message.into(),
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus13::RuleStatus;

    fn check(rule: &str, csv: &str) -> RuleResult {
        evaluate(
            rule,
            FocusDataset::CostAndUsage,
            &DatasetTable::from_csv(csv).unwrap(),
            &ValidationContext::default(),
        )
        .expect("implemented local rule")
    }

    #[test]
    fn decoder_limits_leave_local_objects_unresolved() {
        let raw = format!("{}0{}", "{\"a\":".repeat(130), "}".repeat(130));
        for (id, column) in [
            ("CAU-SkuPriceDetails-C-021-M", "SkuPriceDetails"),
            ("CAU-AllocatedTags-C-006-M", "AllocatedTags"),
        ] {
            assert_eq!(
                check(id, &json_csv(column, &raw)).status,
                RuleStatus::Unknown
            );
        }
    }

    #[test]
    fn provider_extensions_must_not_impersonate_standard_columns() {
        let invalid = check(
            "ColumnHandling-A-010-M",
            "BilledCost,ServiceSubCategory\n1,Storage\n",
        );
        assert_eq!(invalid.status, RuleStatus::Failed);
        let valid = check(
            "ColumnHandling-A-010-M",
            "BilledCost,x_ProviderDetail\n1,Storage\n",
        );
        assert_eq!(valid.status, RuleStatus::Passed);
    }

    #[test]
    fn allocated_tags_cannot_repeat_resource_tags() {
        let invalid = check(
            "CAU-AllocatedTags-C-006-M",
            "Tags,AllocatedTags\n\"{\"\"team\"\":\"\"a\"\"}\",\"{\"\"team\"\":\"\"b\"\"}\"\n",
        );
        assert_eq!(invalid.status, RuleStatus::Failed);
        assert_eq!(invalid.rows, [1]);
        let valid = check(
            "CAU-AllocatedTags-C-006-M",
            "Tags,AllocatedTags\n\"{\"\"team\"\":\"\"a\"\"}\",\"{\"\"pod\"\":\"\"b\"\"}\"\n",
        );
        assert_eq!(valid.status, RuleStatus::Passed);
    }

    fn json_csv(column: &str, value: &str) -> String {
        let mut writer = csv::Writer::from_writer(Vec::new());
        writer.write_record([column]).unwrap();
        writer.write_record([value]).unwrap();
        String::from_utf8(writer.into_inner().unwrap()).unwrap()
    }

    #[test]
    fn standard_columns_precede_custom_columns_without_requiring_alphabetical_order() {
        let valid = check(
            "ColumnHandling-A-012-O",
            "ServiceName,BilledCost,x_Note\na,1,n\n",
        );
        assert_eq!(valid.status, RuleStatus::Passed);
        let invalid = check(
            "ColumnHandling-A-013-O",
            "BilledCost,x_Note,ServiceName\n1,n,a\n",
        );
        assert_eq!(invalid.status, RuleStatus::Failed);
    }

    #[test]
    fn sku_property_keys_and_types_follow_the_normative_property_table() {
        for value in [
            r#"{"CoreCount":4,"StorageClass":"Archive","x_Premium":true}"#,
            r#"{"CoreCount":9007199254740993.000000000000000001}"#,
        ] {
            assert_eq!(
                check(
                    "CAU-SkuPriceDetails-C-021-M",
                    &json_csv("SkuPriceDetails", value)
                )
                .status,
                RuleStatus::Passed
            );
        }
        for value in [
            r#"{"CoreCount":"4"}"#,
            r#"{"CoreCount":null}"#,
            r#"{"StorageClass":12}"#,
        ] {
            assert_eq!(
                check(
                    "CAU-SkuPriceDetails-C-021-M",
                    &json_csv("SkuPriceDetails", value)
                )
                .status,
                RuleStatus::Failed
            );
        }
        assert_eq!(
            check(
                "CAU-SkuPriceDetails-C-017-C",
                &json_csv("SkuPriceDetails", r#"{"coreCount":4}"#)
            )
            .status,
            RuleStatus::Failed
        );
        assert_eq!(
            check(
                "CAU-SkuPriceDetails-C-020-M",
                &json_csv("SkuPriceDetails", r#"{"Corecount":4}"#)
            )
            .status,
            RuleStatus::Failed
        );
    }

    #[test]
    fn contract_properties_use_errata_id_case_and_nullable_exact_types() {
        let valid = r#"{"Elements":[{"ContractId":"c","ContractCommitmentId":"cc","ContractCommitmentAppliedCost":9007199254740993.000000000000000001,"ContractCommitmentAppliedQuantity":null,"ContractCommitmentAppliedUnit":null}]}"#;
        assert_eq!(
            check(
                "CAU-ContractAppliedObject-O-015-M",
                &json_csv("ContractApplied", valid)
            )
            .status,
            RuleStatus::Passed
        );
        let invalid = valid.replace("ContractId", "ContractID");
        assert_eq!(
            check(
                "CAU-ContractAppliedObject-O-014-M",
                &json_csv("ContractApplied", &invalid)
            )
            .status,
            RuleStatus::Failed
        );
        let invalid = valid.replace(
            "\"ContractCommitmentAppliedUnit\":null",
            "\"ContractCommitmentAppliedUnit\":4",
        );
        assert_eq!(
            check(
                "CAU-ContractAppliedObject-O-015-M",
                &json_csv("ContractApplied", &invalid)
            )
            .status,
            RuleStatus::Failed
        );
    }

    #[test]
    fn contract_custom_properties_are_scalar_but_root_extensions_are_permitted() {
        let valid = r#"{"Elements":[{"x_Detail":null}],"x_Documentation":{"uri":"example"}}"#;
        assert_eq!(
            check(
                "CAU-ContractAppliedObject-O-012-M",
                &json_csv("ContractApplied", valid)
            )
            .status,
            RuleStatus::Passed
        );
        for invalid in [
            r#"{"Elements":[{"x_Detail":{"value":1}}]}"#,
            r#"{"Elements":[{"x_Detail":[1]}]}"#,
        ] {
            assert_eq!(
                check(
                    "CAU-ContractAppliedObject-O-012-M",
                    &json_csv("ContractApplied", invalid)
                )
                .status,
                RuleStatus::Failed
            );
        }
    }

    #[test]
    fn allocated_properties_require_exact_types_and_usage_unit_with_quantity() {
        let valid =
            r#"{"Elements":[{"AllocatedRatio":0.5,"UsageQuantity":2,"UsageUnit":"Hours"}]}"#;
        assert_eq!(
            check(
                "CAU-AllocatedMethodDetailsObject-O-006-M",
                &json_csv("AllocatedMethodDetails", valid)
            )
            .status,
            RuleStatus::Passed
        );
        for invalid in [
            r#"{"Elements":[{"AllocatedRatio":"0.5"}]}"#,
            r#"{"Elements":[{"AllocatedRatio":null}]}"#,
            r#"{"Elements":[{"AllocatedRatio":0.5,"UsageUnit":2}]}"#,
        ] {
            assert_eq!(
                check(
                    "CAU-AllocatedMethodDetailsObject-O-006-M",
                    &json_csv("AllocatedMethodDetails", invalid)
                )
                .status,
                RuleStatus::Failed
            );
        }
        let missing_unit = r#"{"Elements":[{"AllocatedRatio":0.5,"UsageQuantity":2}]}"#;
        assert_eq!(
            check(
                "CAU-AllocatedMethodDetailsObject-O-007-M",
                &json_csv("AllocatedMethodDetails", missing_unit)
            )
            .status,
            RuleStatus::Failed
        );
        assert_eq!(
            check(
                "CAU-AllocatedMethodDetailsObject-O-007-M",
                &json_csv("AllocatedMethodDetails", valid)
            )
            .status,
            RuleStatus::Unknown
        );
    }

    #[test]
    fn types_cannot_prove_provider_pricing_semantics() {
        assert!(
            evaluate(
                "CAU-SkuPriceDetails-C-008-M",
                FocusDataset::CostAndUsage,
                &DatasetTable::from_csv(&json_csv("SkuPriceDetails", r#"{"CoreCount":4}"#))
                    .unwrap(),
                &ValidationContext::default()
            )
            .is_none()
        );
    }

    #[test]
    fn json_lines_empty_strings_are_not_treated_as_absent_json() {
        let mut table = DatasetTable::from_csv("SkuPriceDetails\n\"\"\n").unwrap();
        table.wire_types = Some(vec![vec![crate::focus13::WireType::String]]);
        let result = evaluate(
            "CAU-SkuPriceDetails-C-021-M",
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        )
        .unwrap();
        assert_eq!(result.status, RuleStatus::Failed);
    }

    #[test]
    fn split_allocation_column_presence_requires_an_explicit_capability() {
        let table = DatasetTable::from_csv("BilledCost\n1\n").unwrap();
        let mut context = ValidationContext::default();
        let id = "DataGeneratorCalculatedSplitCostAllocationHandling-A-001-C";
        assert_eq!(
            evaluate(id, FocusDataset::CostAndUsage, &table, &context)
                .unwrap()
                .status,
            RuleStatus::Unknown
        );
        let _ = context.capabilities.insert(
            "DATA_GENERATOR_SPLIT_COST_ALLOCATION_SUPPORTED".to_owned(),
            true,
        );
        assert_eq!(
            evaluate(id, FocusDataset::CostAndUsage, &table, &context)
                .unwrap()
                .status,
            RuleStatus::Failed
        );
        let _ = context.capabilities.insert(
            "DATA_GENERATOR_SPLIT_COST_ALLOCATION_SUPPORTED".to_owned(),
            false,
        );
        assert_eq!(
            evaluate(id, FocusDataset::CostAndUsage, &table, &context)
                .unwrap()
                .status,
            RuleStatus::NotApplicable
        );
    }
}

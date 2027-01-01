//! Evaluate pinned rule expressions without inferring missing provider evidence.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;
use std::sync::LazyLock;

use bigdecimal::BigDecimal;
use costtorch_core::FocusDataset;
use serde_json::Value;

use super::invoice_evidence::{ArtifactIdentity, EvidenceArtifact, RowLocation};
use super::{
    DatasetTable, RequirementLevel, RuleResult, RuleStatus, ValidationContext, WireType, formats,
    local_rules, metadata, model,
};

/// Evaluate every inventoried rule against the declared dataset and evidence.
#[must_use]
pub fn evaluate(
    dataset: FocusDataset,
    table: &DatasetTable,
    context: &ValidationContext,
) -> Vec<RuleResult> {
    evaluate_with_schema(dataset, table, context, None)
}

/// Evaluate a dataset with metadata explicitly bound to this artifact.
///
/// A resolved schema supplies column declarations, not provider semantics or
/// a general attestation. The existing entry point supplies no schema evidence.
#[must_use]
pub fn evaluate_with_schema(
    dataset: FocusDataset,
    table: &DatasetTable,
    context: &ValidationContext,
    schema: Option<&metadata::ResolvedSchema>,
) -> Vec<RuleResult> {
    evaluate_with_invoice_rules(dataset, table, context, schema, None)
}

pub(crate) fn evaluate_with_invoice_rules(
    dataset: FocusDataset,
    table: &DatasetTable,
    context: &ValidationContext,
    schema: Option<&metadata::ResolvedSchema>,
    invoices: Option<&super::invoice_evidence::ArtifactInvoiceRules>,
) -> Vec<RuleResult> {
    evaluate_with_source_rules(
        dataset,
        table,
        context,
        schema,
        SourceRules {
            invoices,
            ..SourceRules::default()
        },
    )
}

// Short validation-local borrows avoid cloning potentially large per-row proof
// maps. Each field has a closed adapter-specific rule whitelist, never an input
// map of arbitrary rule IDs and claimed pass/fail values.
#[derive(Default, Clone, Copy)]
pub(crate) struct SourceRules<'a> {
    pub(crate) contracts: Option<&'a super::contract_evidence::ArtifactContractRules>,
    pub(crate) charges: Option<ArtifactChargeRules<'a>>,
    pub(crate) invoices: Option<&'a super::invoice_evidence::ArtifactInvoiceRules>,
    pub(crate) periods: Option<&'a super::period_evidence::ArtifactPeriodRules>,
    pub(crate) catalogs: Option<&'a super::catalog_evidence::ArtifactCatalogRules>,
    pub(crate) tags: Option<ArtifactTagRules<'a>>,
    pub(crate) entities: Option<&'a super::entity_evidence::ArtifactEntityRules>,
}

impl SourceRules<'_> {
    fn status(self, dataset: FocusDataset, id: &str, row: usize) -> Option<RuleStatus> {
        let contracts = self.contracts.and_then(|rules| rules.status(id, row));
        let periods = || self.periods.and_then(|rules| rules.status(id, row));
        if dataset != FocusDataset::CostAndUsage {
            return contracts.or_else(periods);
        }
        contracts
            .or_else(|| self.charges.and_then(|rules| rules.status(id, row)))
            .or_else(|| self.invoices.and_then(|rules| rules.status(id, row)))
            .or_else(periods)
            .or_else(|| self.catalogs.and_then(|rules| rules.status(id, row)))
            .or_else(|| self.tags.and_then(|rules| rules.status(id, row)))
            .or_else(|| self.entities.and_then(|rules| rules.status(id, row)))
    }
}

// Reports retain artifact order. Keep a slice per artifact, including empty
// ones, so each row lookup is direct and no per-row proof maps are cloned.
fn artifact_rows<'a, T, R>(
    artifacts: &[EvidenceArtifact],
    rows: &'a [T],
    location: impl Fn(&T) -> &RowLocation,
    wrap: impl Fn(&'a [T]) -> R,
) -> BTreeMap<ArtifactIdentity, R> {
    let mut grouped: BTreeMap<_, _> = artifacts
        .iter()
        .map(|artifact| (artifact.identity().clone(), wrap(&[])))
        .collect();
    for group in rows.chunk_by(|a, b| location(a).artifact == location(b).artifact) {
        let _ = grouped.insert(location(&group[0]).artifact.clone(), wrap(group));
    }
    grouped
}

// Borrow immutable computed rows; no serialized outcome can become a proof.
#[derive(Clone, Copy, Default)]
pub(crate) struct ArtifactChargeRules<'a> {
    rows: &'a [super::charge_evidence::ChargeRowResult],
}

impl ArtifactChargeRules<'_> {
    fn status(self, id: &str, row: usize) -> Option<RuleStatus> {
        super::charge_evidence::RULES.contains(&id).then(|| {
            self.rows
                .get(row)
                .filter(|result| result.location().row == row + 1)
                .and_then(|result| result.status(id))
                .unwrap_or(RuleStatus::Unknown)
        })
    }
}

pub(crate) fn charge_rules<'a>(
    evidence: &super::charge_evidence::ChargeEvidence,
    report: &'a super::charge_evidence::ChargeEvidenceReport,
) -> BTreeMap<ArtifactIdentity, ArtifactChargeRules<'a>> {
    artifact_rows(
        &evidence.artifacts,
        report.rows(),
        super::charge_evidence::ChargeRowResult::location,
        |rows| ArtifactChargeRules { rows },
    )
}

pub(crate) const TAG_RULE_IDS: [&str; 8] = [
    "CAU-Tags-C-004-M",
    "CAU-Tags-C-005-M",
    "CAU-Tags-C-008-M",
    "CAU-Tags-C-010-C",
    "CAU-Tags-C-012-M",
    "CAU-Tags-C-015-C",
    "CAU-Tags-C-016-C",
    "CAU-Tags-C-017-M",
];

// Borrow the computed rows in their original artifact order. This avoids both
// copying the per-row proof maps and searching the full report for every cell.
#[derive(Clone, Copy, Default)]
pub(crate) struct ArtifactTagRules<'a> {
    rows: &'a [super::tag_evidence::FinalizedTagRow],
}

impl ArtifactTagRules<'_> {
    fn status(self, id: &str, row: usize) -> Option<RuleStatus> {
        TAG_RULE_IDS.contains(&id).then(|| {
            self.rows
                .get(row)
                .filter(|result| result.location().row == row + 1)
                .and_then(|result| result.status(id))
                .unwrap_or(RuleStatus::Unknown)
        })
    }
}

pub(crate) fn tag_rules<'a>(
    evidence: &super::tag_evidence::TagEvidence,
    report: &'a super::tag_evidence::TagEvidenceReport,
) -> BTreeMap<ArtifactIdentity, ArtifactTagRules<'a>> {
    artifact_rows(
        &evidence.artifacts,
        report.rows(),
        super::tag_evidence::FinalizedTagRow::location,
        |rows| ArtifactTagRules { rows },
    )
}

// The sorted inventory defines both report order and stable slots for references,
// parent edges and row caches. No slot depends on the input table.
static SLOTS: LazyLock<BTreeMap<&str, usize>> = LazyLock::new(|| {
    model::rules()
        .keys()
        .enumerate()
        .map(|(slot, id)| (id.as_str(), slot))
        .collect()
});

struct Rule {
    id: &'static str,
    raw: &'static Value,
    declared: RequirementLevel,
    level: RequirementLevel,
    parents: Vec<usize>,
    condition: Option<Check>,
    check: Check,
    column: Option<&'static str>,
    object: bool,
    populated_only: bool,
    external: bool,
}

// Resolve the recursive structure once. Leaf arguments stay in the pinned
// model so missing operands retain their function-specific fallback semantics.
enum Check {
    All(Vec<Self>),
    Any(Vec<Self>),
    Conditional(Box<[Self; 2]>),
    Rule(usize),
    Leaf(&'static str, &'static Value),
    Unsupported,
}

impl Check {
    fn new(value: &'static Value) -> Self {
        match value["CheckFunction"].as_str() {
            Some(function @ ("AND" | "OR")) => {
                let Some(items) = value["Items"].as_array() else {
                    return Self::Unsupported;
                };
                let checks = items.iter().map(Self::new).collect();
                if function == "AND" {
                    Self::All(checks)
                } else {
                    Self::Any(checks)
                }
            }
            Some("CostTorchConditional") => Self::Conditional(Box::new([
                Self::new(&value["Condition"]),
                Self::new(&value["Requirement"]),
            ])),
            Some("CheckModelRule") => value["ModelRuleId"]
                .as_str()
                .and_then(|id| SLOTS.get(id))
                .copied()
                .map_or(Self::Unsupported, Self::Rule),
            Some(function) => Self::Leaf(function, value),
            None => Self::Unsupported,
        }
    }
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    model::rules()
        .iter()
        .map(|(id, raw)| {
            let criteria = &raw["ValidationCriteria"];
            let declared = requirement(raw);
            // UnitFormat invocations are SHOULD, even for JSON properties. The
            // attribute's own MUST children still govern a projected field check.
            let level = if id.starts_with("UnitFormat-") {
                RequirementLevel::Should
            } else {
                declared
            };
            let reference = raw["Reference"].as_str().unwrap_or_default();
            let object = match reference {
                "ContractAppliedObject" => Some("ContractApplied"),
                "AllocatedMethodDetailsObject" => Some("AllocatedMethodDetails"),
                _ => None,
            };
            Rule {
                id,
                raw,
                declared,
                level,
                parents: model::parents()
                    .get(id)
                    .into_iter()
                    .flatten()
                    .map(|parent| SLOTS[parent.as_str()])
                    .collect(),
                condition: (!is_empty_expression(&criteria["Condition"]))
                    .then(|| Check::new(&criteria["Condition"])),
                check: Check::new(&criteria["Requirement"]),
                external: raw.get("CostTorchMissingEvidence").is_some()
                    || (is_empty_expression(&criteria["Requirement"])
                        && model::required_evidence(id).is_some()),
                column: object.or_else(|| (raw["EntityType"] == "Column").then_some(reference)),
                object: object.is_some(),
                populated_only: object.is_some()
                    || matches!(
                        raw["Function"].as_str(),
                        Some("Type" | "Format" | "Validation")
                    ),
            }
        })
        .collect()
});

#[derive(Clone, Copy)]
enum Binding {
    Override(RuleStatus),
    Fixed(RuleStatus),
    Row { capability_unknown: bool },
}

pub(crate) fn evaluate_with_source_rules(
    dataset: FocusDataset,
    table: &DatasetTable,
    context: &ValidationContext,
    schema: Option<&metadata::ResolvedSchema>,
    sources: SourceRules<'_>,
) -> Vec<RuleResult> {
    let mut engine = Engine {
        dataset,
        table,
        context,
        schema,
        sources,
        columns: table
            .headers
            .iter()
            .enumerate()
            .map(|(index, name)| (name.as_str(), index))
            .collect(),
        bindings: Vec::with_capacity(RULES.len()),
        cache: vec![Memo::default(); RULES.len()],
        elements: HashMap::new(),
        global: HashMap::new(),
    };
    let mut results = Vec::with_capacity(RULES.len());
    let mut pending = Vec::new();
    for (slot, rule) in RULES.iter().enumerate() {
        let id = rule.id;
        let applies = rule.raw["Status"] != "Removed" && model::applies(id, dataset);
        if applies
            && !matches!(id, "StringHandling-A-007-O" | "JsonObjectFormat-A-009-M")
            && let Some(mut result) = engine.override_result(id, table)
        {
            result.requirement = rule.level;
            engine.bindings.push(Binding::Override(result.status));
            results.push(result);
            continue;
        }
        let binding = engine.bind(rule, applies);
        engine.bindings.push(binding);
        if !matches!(binding, Binding::Fixed(RuleStatus::NotApplicable)) {
            pending.push(slot);
        }
        results.push(RuleResult {
            rule_id: id.to_owned(),
            requirement: rule.level,
            status: RuleStatus::NotApplicable,
            message: rule.raw["ValidationCriteria"]["MustSatisfy"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            rows: Vec::new(),
        });
    }
    for row in 0..table.rows.len().max(1) {
        engine.cache.fill(Memo::default());
        engine.elements.clear();
        for &slot in &pending {
            let result = &mut results[slot];
            let status = engine.rule(slot, row, None);
            let aggregate = combine_and([result.status, status]);
            if aggregate != result.status {
                result.rows.clear();
            }
            result.status = aggregate;
            if matches!(
                status,
                RuleStatus::Failed | RuleStatus::Unknown | RuleStatus::Unsupported
            ) && status == result.status
                && row < table.rows.len()
                && result.rows.len() < 20
            {
                result.rows.push(row + 1);
            }
        }
    }
    for (slot, result) in results.iter_mut().enumerate() {
        let rule = &RULES[slot];
        if matches!(engine.bindings[slot], Binding::Override(_)) {
            continue;
        }
        result.message = match result.status {
            RuleStatus::Unknown => {
                let reason = rule.raw["CostTorchMissingEvidence"]
                    .as_str()
                    .or_else(|| model::required_evidence(rule.id))
                    .unwrap_or("Explicit provider capability or referenced input is missing.");
                format!(
                    "Required evidence is unavailable. {reason} {}",
                    result.message
                )
            }
            RuleStatus::Unsupported => format!(
                "This requirement is inventoried but its check is not implemented. {}",
                result.message
            ),
            RuleStatus::NotApplicable => format!(
                "The declared dataset or explicit row condition makes this requirement inapplicable. {}",
                result.message
            ),
            RuleStatus::Passed | RuleStatus::Failed => continue,
        };
    }
    results
}

#[derive(Clone, Copy, Default)]
struct Memo {
    status: Option<RuleStatus>,
    scope: Option<RuleStatus>,
}

struct Engine<'a> {
    dataset: FocusDataset,
    table: &'a DatasetTable,
    context: &'a ValidationContext,
    schema: Option<&'a metadata::ResolvedSchema>,
    sources: SourceRules<'a>,
    columns: BTreeMap<&'a str, usize>,
    bindings: Vec<Binding>,
    cache: Vec<Memo>,
    elements: HashMap<(usize, usize), Memo>,
    global: HashMap<&'static Value, RuleStatus>,
}

impl<'a> Engine<'a> {
    fn override_result(&self, id: &str, table: &DatasetTable) -> Option<RuleResult> {
        schema_rule(id, self.dataset, table, self.schema)
            .or_else(|| local_rules::evaluate(id, self.dataset, table, self.context))
            .or_else(|| formats::evaluate_attribute(id, table, self.dataset))
    }

    fn bind(&self, rule: &Rule, applies: bool) -> Binding {
        let inactive = Binding::Fixed(RuleStatus::NotApplicable);
        if rule.raw["Status"] == "Removed" {
            return inactive;
        }
        let Some(expected) = model::dataset_code(self.dataset) else {
            return Binding::Fixed(RuleStatus::Unsupported);
        };
        // MAY describes permission, not an obligation to use the optional form.
        if !applies
            || rule.raw["DatasetType"]
                .as_str()
                .is_some_and(|code| code != expected)
            || rule.level == RequirementLevel::May
            || rule
                .column
                .is_some_and(|name| !self.columns.contains_key(name) || self.table.rows.is_empty())
        {
            return inactive;
        }
        let mut capability_unknown = false;
        for criterion in rule.raw["ApplicabilityCriteria"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            match self.context.capabilities.get(criterion) {
                Some(false) => return inactive,
                Some(true) => {}
                None => capability_unknown = true,
            }
        }
        Binding::Row { capability_unknown }
    }

    fn memo(&mut self, slot: usize, element: Option<usize>) -> &mut Memo {
        match element {
            None => &mut self.cache[slot],
            Some(index) => self.elements.entry((slot, index)).or_default(),
        }
    }

    fn rule(&mut self, slot: usize, row: usize, element: Option<usize>) -> RuleStatus {
        let capability_unknown = match self.bindings[slot] {
            Binding::Fixed(status) | Binding::Override(status) => return status,
            Binding::Row { capability_unknown } => capability_unknown,
        };
        let memo = self.memo(slot, element);
        if let Some(status) = memo.status {
            return status;
        }
        // A recursive visit to this exact rule and element is unsupported.
        memo.status = Some(RuleStatus::Unsupported);
        let status = self.rule_uncached(slot, row, element, capability_unknown);
        self.memo(slot, element).status = Some(status);
        status
    }

    fn rule_uncached(
        &mut self,
        slot: usize,
        row: usize,
        element: Option<usize>,
        capability_unknown: bool,
    ) -> RuleStatus {
        let rule = &RULES[slot];
        let id = rule.id;
        if rule.populated_only
            && rule
                .column
                .is_some_and(|name| self.table.is_null(row, name))
        {
            return RuleStatus::NotApplicable;
        }
        // Object conditions bind to each Elements item, not the entire array.
        // Otherwise one populated item could hide another item's invalid null.
        if element.is_none()
            && rule.object
            && let Some(column) = rule.column
            && let Some(raw) = self.cell(row, column)
            && let Ok(json) = formats::parse_json(raw)
            && let Some(elements) = json.get("Elements").and_then(Value::as_array)
            && !elements.is_empty()
        {
            return combine_and((0..elements.len()).map(|index| self.rule(slot, row, Some(index))));
        }
        let scope = self.scope(slot, row, element, 0);
        let condition = rule
            .condition
            .iter()
            .map(|check| self.expression(check, row, element, rule.level));
        for status in std::iter::once(scope).chain(condition) {
            match status {
                RuleStatus::Passed | RuleStatus::NotApplicable => {}
                RuleStatus::Failed => return RuleStatus::NotApplicable,
                unresolved => return unresolved,
            }
        }
        if capability_unknown {
            return RuleStatus::Unknown;
        }
        if id == "StringHandling-A-007-O" {
            return self.nonnullable_strings(row);
        }
        if id == "JsonObjectFormat-A-009-M" {
            return combine_and(
                ["AllocatedMethodDetails", "ContractApplied"]
                    .map(|column| self.json_column_definition(column, row)),
            );
        }
        if id == "DataGeneratorCalculatedSplitCostAllocationHandling-A-006-C" {
            // The dataset declares an allocated charge through its allocation
            // method. Every column requirement applies to that same row. With
            // no row-level declaration, source lineage is needed to establish
            // which charges should have been allocated.
            if self.cell(row, "AllocatedMethodId").is_none()
                || self.table.is_null(row, "AllocatedMethodId")
            {
                return RuleStatus::Unknown;
            }
            return SLOTS
                .get("CAU-CostAndUsage-D-002-M")
                .map_or(RuleStatus::Unsupported, |&child| {
                    self.rule(child, row, None)
                });
        }
        if id == "CAU-Tags-C-006-O" {
            return self.cell(row, "Tags").map_or(RuleStatus::Unknown, |raw| {
                match formats::parse_json(raw) {
                    Ok(Value::Object(tags)) => {
                        bool_status(tags.values().all(|value| !value.is_null()))
                    }
                    Ok(_) => RuleStatus::Failed,
                    Err(reason) => format_error_status(&reason),
                }
            });
        }
        // Source-backed leaves resolve per row after normal applicability. The
        // closed typed adapter cannot override schema/type/format failures or
        // supply aggregate values that would corrupt OR/AND parent evaluation.
        if let Some(status) = self.sources.status(self.dataset, id, row) {
            return status;
        }
        if rule.external {
            return RuleStatus::Unknown;
        }
        self.expression(&rule.check, row, element, rule.level)
    }

    fn scope(
        &mut self,
        slot: usize,
        row: usize,
        element: Option<usize>,
        depth: usize,
    ) -> RuleStatus {
        if let Some(status) = self.memo(slot, element).scope {
            return status;
        }
        if depth > RULES.len() {
            return RuleStatus::Unsupported;
        }
        let parents = &RULES[slot].parents;
        if parents.is_empty() {
            return RuleStatus::Passed;
        }
        // Multiple parent paths are alternatives. A direct reference from the
        // root remains unconditional even if another path has a condition.
        let status = combine_or(parents.iter().map(|&parent| {
            let ancestor = self.scope(parent, row, element, depth + 1);
            let direct = RULES[parent]
                .condition
                .as_ref()
                .map_or(RuleStatus::Passed, |condition| {
                    self.expression(condition, row, element, RequirementLevel::Must)
                });
            combine_and([ancestor, direct])
        }));
        self.memo(slot, element).scope = Some(status);
        status
    }

    fn expression(
        &mut self,
        check: &Check,
        row: usize,
        element: Option<usize>,
        level: RequirementLevel,
    ) -> RuleStatus {
        match check {
            Check::All(items) | Check::Any(items) => {
                let statuses = items
                    .iter()
                    .map(|item| self.expression(item, row, element, level));
                if matches!(check, Check::All(_)) {
                    combine_and(statuses)
                } else {
                    combine_or(statuses)
                }
            }
            Check::Conditional(pair) => match self.expression(&pair[0], row, element, level) {
                RuleStatus::Passed => self.expression(&pair[1], row, element, level),
                RuleStatus::Failed | RuleStatus::NotApplicable => RuleStatus::NotApplicable,
                unresolved => unresolved,
            },
            Check::Rule(slot) => {
                if level == RequirementLevel::Must && RULES[*slot].level != RequirementLevel::Must {
                    return RuleStatus::NotApplicable;
                }
                self.rule(*slot, row, element)
            }
            Check::Leaf("ColumnPresent", expression) => bool_status(
                self.columns
                    .contains_key(expression["ColumnName"].as_str().unwrap_or_default()),
            ),
            Check::Leaf(
                "CheckDistinctCount" | "CheckNoDuplicates" | "JSONCheckPathDistinctParent",
                expression,
            ) => {
                if let Some(result) = self.global.get(*expression) {
                    return *result;
                }
                let result = self.relationship(expression);
                let _ = self.global.insert(expression, result);
                result
            }
            Check::Leaf("CheckSameValue", expression) => {
                let a = self.cell(row, expression["ColumnAName"].as_str().unwrap_or_default());
                let b = self.cell(row, expression["ColumnBName"].as_str().unwrap_or_default());
                match (a, b) {
                    (Some(a), Some(b)) => bool_status(a == b),
                    _ => RuleStatus::Unknown,
                }
            }
            Check::Leaf("ColumnByColumnEqualsColumnValue", expression) => {
                self.arithmetic(expression, row)
            }
            Check::Leaf("JSONCheckPathSameValue", expression) => {
                self.json_same(expression, row, element)
            }
            Check::Leaf(function, expression) if function.starts_with("JSON") => {
                self.json_expression(function, expression, row, element)
            }
            Check::Leaf(function, expression) => self.scalar(function, expression, row),
            Check::Unsupported => RuleStatus::Unsupported,
        }
    }

    fn cell(&self, row: usize, column: &str) -> Option<&'a str> {
        self.columns
            .get(column)
            .and_then(|index| self.table.rows.get(row)?.get(*index))
            .map(String::as_str)
    }

    fn scalar(&mut self, function: &str, expression: &Value, row: usize) -> RuleStatus {
        let column = expression["ColumnName"].as_str().unwrap_or_default();
        let Some(value) = self.cell(row, column) else {
            return RuleStatus::Unknown;
        };
        let wire = self.table.wire_type(row, column);
        let string = wire.is_none_or(|kind| kind == WireType::String);
        if !string
            && matches!(
                function,
                "FormatString"
                    | "FormatDateTime"
                    | "FormatCurrency"
                    | "FormatUnit"
                    | "CheckNationalCurrency"
            )
        {
            return RuleStatus::Failed;
        }
        if let Some(result) = formats::evaluate_format(function, column, value) {
            let local = format_status(result);
            let definition = (function == "FormatJSON" && local == RuleStatus::Passed)
                .then(|| self.json_column_definition(column, row));
            return self.with_format_attributes(function, column, value, local, definition);
        }
        match function {
            "CheckValue" | "CheckNotValue" => {
                let matches = match &expression["Value"] {
                    Value::Null => self.table.is_null(row, column),
                    Value::String(text) => string && value == text,
                    Value::Number(number) => {
                        matches!(wire, None | Some(WireType::Number))
                            && decimal(value)
                                .zip(decimal(number.as_str()))
                                .is_some_and(|(a, b)| a == b)
                    }
                    Value::Bool(flag) => {
                        matches!(wire, None | Some(WireType::Boolean))
                            && value == if *flag { "true" } else { "false" }
                    }
                    _ => false,
                };
                bool_status(matches == (function == "CheckValue"))
            }
            "TypeString" => bool_status(string),
            "TypeDateTime" => bool_status(string && formats::datetime(value).is_ok()),
            "TypeDecimal" => match wire {
                Some(WireType::Number) => RuleStatus::Passed,
                Some(WireType::String) if decimal_lexical(value) => RuleStatus::Unknown,
                Some(_) => RuleStatus::Failed,
                None => bool_status(decimal_lexical(value)),
            },
            "CheckDecimalValue" => bool_status(decimal_lexical(value)),
            "CheckGreaterOrEqualThanValue" => {
                let a = decimal(value);
                let b = expression["Value"]
                    .as_number()
                    .and_then(|number| decimal(number.as_str()));
                match (a, b) {
                    (Some(a), Some(b)) => bool_status(a >= b),
                    _ if formats::numeric(value).is_ok() => RuleStatus::Unknown,
                    _ => RuleStatus::Failed,
                }
            }
            _ => RuleStatus::Unsupported,
        }
    }

    fn with_format_attributes(
        &self,
        function: &str,
        column: &str,
        value: &str,
        local: RuleStatus,
        json_definition: Option<RuleStatus>,
    ) -> RuleStatus {
        let attributes = model::format_attributes(function);
        if local != RuleStatus::Passed || attributes.is_empty() {
            return local;
        }
        // Project this field only: an unrelated column's invalid value cannot
        // make this field fail. Original/history evidence remains unresolved.
        let table = DatasetTable {
            headers: vec![column.to_owned()],
            rows: vec![vec![value.to_owned()]],
            wire_types: None,
        };
        let mut active = Vec::new();
        combine_and(std::iter::once(local).chain(attributes.iter().map(|id| {
            let Some(&slot) = SLOTS.get(id.as_str()) else {
                return RuleStatus::Unsupported;
            };
            self.attribute_result(slot, &table, json_definition, &mut active)
        })))
    }

    fn attribute_result(
        &self,
        slot: usize,
        table: &DatasetTable,
        json_definition: Option<RuleStatus>,
        active: &mut Vec<usize>,
    ) -> RuleStatus {
        if active.contains(&slot) {
            return RuleStatus::Unsupported;
        }
        let rule = &RULES[slot];
        if rule.id == "JsonObjectFormat-A-009-M"
            && let Some(status) = json_definition
        {
            return status;
        }
        if let Some(result) = self.override_result(rule.id, table) {
            return result.status;
        }
        let Check::All(items) = &rule.check else {
            return if model::required_evidence(rule.id).is_some() {
                RuleStatus::Unknown
            } else {
                RuleStatus::Unsupported
            };
        };
        active.push(slot);
        let status = combine_and(items.iter().map(|item| match item {
            Check::Rule(child) if RULES[*child].declared != RequirementLevel::Must => {
                RuleStatus::NotApplicable
            }
            Check::Rule(child) => self.attribute_result(*child, table, json_definition, active),
            _ => RuleStatus::Unsupported,
        }));
        let _ = active.pop();
        status
    }

    fn nonnullable_strings(&mut self, row: usize) -> RuleStatus {
        let columns = &column_rules(self.dataset).strings;
        let mut result = RuleStatus::NotApplicable;
        for (column, rules) in columns {
            let Some(value) = self.cell(row, column) else {
                continue;
            };
            if self.table.is_null(row, column) {
                // A declared null is handled by the mandatory nullability rule.
                // Empty JSON strings remain strings and are checked below.
                continue;
            }
            // The clause says "spaces", not whitespace. Interpret this as
            // U+0020; preserve tabs and Unicode spaces without normalization.
            let meaningful = value.chars().any(|character| character != ' ');
            let mut applicability = RuleStatus::NotApplicable;
            let mut active = false;
            for &slot in rules {
                let status = self.rule(slot, row, None);
                active |= matches!(status, RuleStatus::Passed | RuleStatus::Failed);
                applicability = combine_and([applicability, status]);
            }
            let status = if active {
                bool_status(meaningful)
            } else {
                applicability
            };
            result = combine_and([result, status]);
        }
        result
    }

    fn json_column_definition(&mut self, column: &str, row: usize) -> RuleStatus {
        if self.cell(row, column).is_none() || self.table.is_null(row, column) {
            return RuleStatus::NotApplicable;
        }
        let Some(leaves) = column_rules(self.dataset).json.get(column) else {
            return RuleStatus::NotApplicable;
        };
        // Re-evaluate local object checks for this row. Their report overrides
        // aggregate all rows and must not attribute another row's error here.
        let table = DatasetTable {
            headers: self.table.headers.clone(),
            rows: self.table.rows.get(row).cloned().into_iter().collect(),
            wire_types: self
                .table
                .wire_types
                .as_ref()
                .map(|types| types.get(row).cloned().into_iter().collect()),
        };
        combine_and(leaves.iter().map(|&slot| {
            if let Some(result) =
                local_rules::evaluate(RULES[slot].id, self.dataset, &table, self.context)
            {
                result.status
            } else {
                self.rule(slot, row, None)
            }
        }))
    }

    fn arithmetic(&self, expression: &Value, row: usize) -> RuleStatus {
        let [Some(a), Some(b), Some(result)] = ["ColumnAName", "ColumnBName", "ResultColumnName"]
            .map(|key| self.cell(row, expression[key].as_str().unwrap_or_default()))
        else {
            return RuleStatus::Unknown;
        };
        let values = [a, b, result];
        if values.iter().any(|value| formats::numeric(value).is_err()) {
            return RuleStatus::Failed;
        }
        let [Some(a), Some(b), Some(result)] = values.map(decimal) else {
            return RuleStatus::Unknown;
        };
        // Refuse impractical scale alignment rather than allocating an
        // attacker-controlled power of ten or rounding a cost.
        let scale = a
            .fractional_digit_count()
            .saturating_add(b.fractional_digit_count());
        if scale.abs_diff(result.fractional_digit_count()) > 10_000 {
            return RuleStatus::Unknown;
        }
        bool_status(a * b == result)
    }

    fn json_expression(
        &self,
        function: &str,
        expression: &Value,
        row: usize,
        element: Option<usize>,
    ) -> RuleStatus {
        let column = expression["ColumnName"].as_str().unwrap_or_default();
        let Some(raw) = self.cell(row, column) else {
            return RuleStatus::Unknown;
        };
        let json = match formats::parse_json(raw) {
            Ok(json) => json,
            Err(reason) => return format_error_status(&reason),
        };
        let path = expression["Path"].as_str().unwrap_or("$");
        let Ok(values) = json_path(&json, path, element) else {
            return RuleStatus::Failed;
        };
        combine_and(values.map(|value| {
            if function == "JSONCheckPathKeyExists" {
                return bool_status(value.is_some());
            }
            let Some(value) = value else {
                // Scalar formatting applies to provided values. Optional
                // properties (for example allocation UsageQuantity) need not
                // exist; their separate presence requirements decide that.
                if matches!(
                    function,
                    "JSONCheckPathNumericFormat"
                        | "JSONFormatNumeric"
                        | "JSONCheckPathUnitFormat"
                        | "JSONFormatUnit"
                        | "JSONFormatString"
                ) {
                    return RuleStatus::NotApplicable;
                }
                return RuleStatus::Failed;
            };
            match function {
                "JSONCheckPathValue" => bool_status(json_equal(value, &expression["Value"])),
                "JSONCheckPathNotValue" => bool_status(!json_equal(value, &expression["Value"])),
                "JSONCheckPathType" => {
                    if value.is_null()
                        && matches!(
                            expression["ExpectedType"].as_str(),
                            Some("String" | "Decimal" | "DateTime")
                        )
                    {
                        return RuleStatus::NotApplicable;
                    }
                    bool_status(match expression["ExpectedType"].as_str() {
                        Some("String") => value.is_string(),
                        Some("Decimal") => value
                            .as_number()
                            .is_some_and(|number| formats::numeric(number.as_str()).is_ok()),
                        Some("Object") => value.is_object(),
                        Some("Array") => value.is_array(),
                        Some("DateTime") => value
                            .as_str()
                            .is_some_and(|text| formats::datetime(text).is_ok()),
                        _ => false,
                    })
                }
                "JSONCheckPathKeyStartsWith" => {
                    let Some(object) = value.as_object() else {
                        return RuleStatus::Failed;
                    };
                    let prefix = expression["Prefix"].as_str().unwrap_or_default();
                    let ignored = expression["IgnoreKeys"].as_array();
                    bool_status(object.keys().all(|key| {
                        key.starts_with(prefix)
                            || ignored.is_some_and(|keys| {
                                keys.iter().any(|value| value.as_str() == Some(key))
                            })
                    }))
                }
                "JSONCheckPathKeyValueFormat" => {
                    let text = value.to_string();
                    let local = format_status(formats::key_value(&text));
                    self.with_format_attributes(function, column, &text, local, None)
                }
                "JSONCheckPathNumericFormat" | "JSONFormatNumeric" => {
                    if value.is_null() {
                        return RuleStatus::NotApplicable;
                    }
                    let Some(number) = value.as_number() else {
                        return RuleStatus::Failed;
                    };
                    let text = number.as_str();
                    let local = bool_status(formats::numeric(text).is_ok());
                    self.with_format_attributes(function, column, text, local, None)
                }
                "JSONCheckPathUnitFormat" | "JSONFormatUnit" | "JSONFormatString" => {
                    if value.is_null() {
                        return RuleStatus::NotApplicable;
                    }
                    let Some(text) = value.as_str() else {
                        return RuleStatus::Failed;
                    };
                    let scalar = if function == "JSONFormatString" {
                        "FormatString"
                    } else {
                        "FormatUnit"
                    };
                    let local = formats::evaluate_format(scalar, column, text)
                        .map_or(RuleStatus::Unsupported, format_status);
                    self.with_format_attributes(function, column, text, local, None)
                }
                _ => RuleStatus::Unsupported,
            }
        }))
    }

    fn json_same(&self, expression: &Value, row: usize, element: Option<usize>) -> RuleStatus {
        let values = |column_key: &str, path_key: &str| -> Result<Vec<Value>, RuleStatus> {
            let column = expression[column_key].as_str().unwrap_or_default();
            let raw = self.cell(row, column).ok_or(RuleStatus::Unknown)?;
            let Some(path) = expression[path_key].as_str() else {
                return Ok(vec![if self.table.is_null(row, column) {
                    Value::Null
                } else {
                    Value::String(raw.to_owned())
                }]);
            };
            let json = formats::parse_json(raw).map_err(|reason| format_error_status(&reason))?;
            json_path(&json, path, element)
                .map_err(|()| RuleStatus::Failed)?
                .map(|value| value.cloned().ok_or(RuleStatus::Failed))
                .collect()
        };
        let left = match values("ColumnAName", "PathA") {
            Ok(values) => values,
            Err(status) => return status,
        };
        match values("ColumnBName", "PathB") {
            Ok(right) => bool_status(left.iter().all(|a| right.iter().all(|b| json_equal(a, b)))),
            Err(status) => status,
        }
    }

    fn relationship(&self, expression: &Value) -> RuleStatus {
        let function = expression["CheckFunction"].as_str().unwrap_or_default();
        let mut groups: BTreeMap<(&str, Cow<'_, str>), BTreeSet<Cow<'_, str>>> = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut unresolved_scope = false;
        let field = |key: &str| expression[key].as_str().unwrap_or_default();
        let column = match function {
            "CheckNoDuplicates" | "JSONCheckPathDistinctParent" => field("ColumnName"),
            _ => field("ColumnAName"),
        };
        for row in 0..self.table.rows.len() {
            let Some(value) = self.cell(row, column) else {
                return RuleStatus::Unknown;
            };
            if function == "CheckNoDuplicates" {
                if !self.table.is_null(row, column) && !seen.insert(value) {
                    return RuleStatus::Failed;
                }
                continue;
            }
            // IDs are scoped to their service provider, not globally unique.
            let provider = self
                .cell(row, "ServiceProviderName")
                .or_else(|| self.cell(row, "ProviderName"));
            let scope = provider.unwrap_or_default();
            if self.dataset == FocusDataset::CostAndUsage && provider.is_none_or(str::is_empty) {
                unresolved_scope = true;
            }
            if self.table.is_null(row, column) {
                continue;
            }
            if function == "JSONCheckPathDistinctParent" {
                let json = match formats::parse_json(value) {
                    Ok(json) => json,
                    Err(reason) => return format_error_status(&reason),
                };
                let (Ok(children), Ok(parents)) = (
                    json_path(&json, field("ChildPath"), None),
                    json_path(&json, field("ParentPath"), None),
                ) else {
                    return RuleStatus::Failed;
                };
                for (child, parent) in children.zip(parents) {
                    let (Some(child), Some(parent)) = (child, parent) else {
                        return RuleStatus::Failed;
                    };
                    if child.is_null() {
                        continue;
                    }
                    if parent.is_null() {
                        return RuleStatus::Failed;
                    }
                    let _ = groups
                        .entry((scope, Cow::Owned(child.to_string())))
                        .or_default()
                        .insert(Cow::Owned(parent.to_string()));
                }
            } else {
                let other = field("ColumnBName");
                let Some(parent) = self.cell(row, other) else {
                    return RuleStatus::Unknown;
                };
                if self.table.is_null(row, other) {
                    return RuleStatus::Failed;
                }
                let _ = groups
                    .entry((scope, Cow::Borrowed(value)))
                    .or_default()
                    .insert(Cow::Borrowed(parent));
            }
        }
        if function == "CheckNoDuplicates" {
            return RuleStatus::Passed;
        }
        // Without provider identity, a collision cannot prove a violation and
        // identical IDs cannot prove that the association is provider-correct.
        if unresolved_scope {
            return RuleStatus::Unknown;
        }
        let expected = usize::try_from(expression["ExpectedCount"].as_u64().unwrap_or(1))
            .expect("pinned expected count fits usize");
        bool_status(groups.values().all(|values| values.len() == expected))
    }
}

fn schema_rule(
    id: &str,
    dataset: FocusDataset,
    table: &DatasetTable,
    schema: Option<&metadata::ResolvedSchema>,
) -> Option<RuleResult> {
    if matches!(id, "DateTimeFormat-A-007-O" | "NumericFormat-A-001-O") {
        return Some(custom_format_rule(id, table, schema));
    }
    let schema = schema?;
    let (requirement, status, message) = match id {
        "NumericFormat-A-012-M" => {
            let columns = &column_rules(dataset).numeric;
            let mut invalid = Vec::new();
            let status = combine_and(
                table
                    .headers
                    .iter()
                    .filter(|column| columns.contains(column.as_str()))
                    .map(|column| match schema.data_type(column) {
                        Some("Integer" | "Decimal") => RuleStatus::Passed,
                        Some(kind) => {
                            invalid.push(format!("{column}: {kind:?}"));
                            RuleStatus::Failed
                        }
                        None => {
                            invalid.push(format!("{column}: declaration unavailable"));
                            RuleStatus::Unknown
                        }
                    }),
            );
            (
                RequirementLevel::Must,
                status,
                if status == RuleStatus::NotApplicable {
                    "No applicable Numeric Format columns are present.".to_owned()
                } else if invalid.is_empty() {
                    format!(
                        "Bound schema {} declares Integer or Decimal for the applicable Numeric Format columns.",
                        schema.schema_id()
                    )
                } else {
                    format!(
                        "Bound schema {} must declare Integer or Decimal for Numeric Format columns: {}.",
                        schema.schema_id(),
                        invalid.join(", ")
                    )
                },
            )
        }
        "CAU-ChargeDescription-C-004-O" | "CCT-ContractCommitmentDescription-C-004-O" => {
            let column = if dataset == FocusDataset::CostAndUsage {
                "ChargeDescription"
            } else {
                "ContractCommitmentDescription"
            };
            let (status, detail) = if table.headers.iter().any(|name| name == column) {
                match schema.string_max_length(column) {
                    metadata::SchemaBound::Missing => (
                        RuleStatus::Failed,
                        "StringMaxLength is not declared".to_owned(),
                    ),
                    metadata::SchemaBound::Value(_) => (
                        RuleStatus::Passed,
                        "a valid maximum length is declared; metadata rules independently check actual row lengths".to_owned(),
                    ),
                    metadata::SchemaBound::Invalid(reason) => (RuleStatus::Failed, reason),
                    metadata::SchemaBound::Limited(reason) => (RuleStatus::Unknown, reason),
                }
            } else {
                (RuleStatus::NotApplicable, "column is absent".to_owned())
            };
            (
                RequirementLevel::Should,
                status,
                format!(
                    "Bound schema {} for {column}: {detail}.",
                    schema.schema_id()
                ),
            )
        }
        _ => return None,
    };
    Some(RuleResult {
        rule_id: id.to_owned(),
        requirement,
        status,
        message,
        rows: Vec::new(),
    })
}

fn custom_format_rule(
    id: &str,
    table: &DatasetTable,
    schema: Option<&metadata::ResolvedSchema>,
) -> RuleResult {
    let mut status = RuleStatus::NotApplicable;
    let mut rows = BTreeSet::new();
    let mut details = BTreeSet::new();
    for (index, column) in table
        .headers
        .iter()
        .enumerate()
        .filter(|(_, name)| name.starts_with("x_"))
    {
        let Some(kind) = schema.and_then(|schema| schema.data_type(column)) else {
            status = combine_and([status, RuleStatus::Unknown]);
            let _ = details.insert(format!("{column}: bound column type is unavailable"));
            continue;
        };
        let family = kind.to_ascii_lowercase();
        let numeric = matches!(family.as_str(), "integer" | "decimal" | "numeric");
        let datetime = matches!(family.as_str(), "datetime" | "date/time");
        if !numeric && !datetime && !matches!(family.as_str(), "string" | "boolean" | "json") {
            status = combine_and([status, RuleStatus::Unknown]);
            let _ = details.insert(format!(
                "{column}: provider type {kind:?} requires a documented type mapping"
            ));
            continue;
        }
        if (id == "NumericFormat-A-001-O" && !numeric)
            || (id == "DateTimeFormat-A-007-O" && !datetime)
        {
            continue;
        }
        if numeric && !matches!(kind, "Integer" | "Decimal") {
            status = RuleStatus::Failed;
            let _ = details.insert(format!(
                "{column}: Numeric Format recommends declaring Integer or Decimal"
            ));
        }
        for (row, values) in table.rows.iter().enumerate() {
            if table.is_null(row, column) {
                continue;
            }
            let Some(value) = values.get(index) else {
                status = combine_and([status, RuleStatus::Unknown]);
                continue;
            };
            let result = if datetime {
                formats::datetime(value)
            } else {
                formats::numeric(value)
            };
            let current = format_status(result);
            status = combine_and([status, current]);
            if current == RuleStatus::Failed {
                let _ = rows.insert(row + 1);
                let _ = details.insert(format!(
                    "{column}: raw value does not follow the recommended format"
                ));
            }
        }
    }
    RuleResult {
        rule_id: id.to_owned(),
        requirement: RequirementLevel::Should,
        status,
        message: if details.is_empty() {
            "Checked declared custom columns against the mandatory format clauses as a recommendation; published precision-class evidence remains a separate requirement.".to_owned()
        } else {
            details.into_iter().collect::<Vec<_>>().join("; ")
        },
        rows: rows.into_iter().take(20).collect(),
    }
}

#[derive(Default)]
struct ColumnRules {
    strings: BTreeMap<&'static str, Vec<usize>>,
    numeric: BTreeSet<&'static str>,
    json: BTreeMap<&'static str, Vec<usize>>,
}

fn column_rules(dataset: FocusDataset) -> &'static ColumnRules {
    static COLUMNS: LazyLock<BTreeMap<&str, ColumnRules>> = LazyLock::new(|| {
        let mut datasets = BTreeMap::new();
        for rule in RULES.iter() {
            if rule.raw["Status"] == "Removed" || rule.raw["EntityType"] != "Column" {
                continue;
            }
            let expression = &rule.raw["ValidationCriteria"]["Requirement"];
            if let (Some(code), Some(column)) = (
                rule.raw["DatasetType"].as_str(),
                expression["ColumnName"].as_str(),
            ) {
                let columns = datasets.entry(code).or_insert_with(ColumnRules::default);
                match rule.check {
                    Check::Leaf("TypeString", _) => {
                        let _ = columns.strings.entry(column).or_default();
                    }
                    Check::Leaf("FormatNumeric", _) => {
                        let _ = columns.numeric.insert(column);
                    }
                    _ => {}
                }
            }
        }
        for (slot, rule) in RULES.iter().enumerate() {
            let raw = rule.raw;
            let Some(columns) = raw["DatasetType"]
                .as_str()
                .and_then(|code| datasets.get_mut(code))
            else {
                continue;
            };
            if raw["Status"] == "Removed" {
                continue;
            }
            if raw["Function"] == "Nullability"
                && rule.declared == RequirementLevel::Must
                && let Some(ids) = raw["Reference"]
                    .as_str()
                    .and_then(|name| columns.strings.get_mut(name))
                && (matches!(rule.check, Check::Leaf("CheckNotValue", value) if value["Value"].is_null())
                    || raw["ValidationCriteria"]["MustSatisfy"]
                        .as_str()
                        .is_some_and(|text| text.contains("MUST NOT be null")))
            {
                ids.push(slot);
            }
            // Composite and FormatJSON edges lead back to the definition
            // attribute. Only mandatory column and object leaves belong here.
            if let Some(column @ ("AllocatedMethodDetails" | "ContractApplied")) = rule.column
                && rule.level == RequirementLevel::Must
                && raw["Function"] != "Composite"
                && !matches!(rule.check, Check::Leaf("FormatJSON", _))
            {
                columns.json.entry(column).or_default().push(slot);
            }
        }
        datasets
    });
    static EMPTY: LazyLock<ColumnRules> = LazyLock::new(ColumnRules::default);
    model::dataset_code(dataset)
        .and_then(|code| COLUMNS.get(code))
        .unwrap_or(&EMPTY)
}

fn requirement(rule: &Value) -> RequirementLevel {
    if rule["ValidationCriteria"]["MustSatisfy"]
        .as_str()
        .is_some_and(|text| text.split_whitespace().any(|word| word == "MUST"))
    {
        return RequirementLevel::Must;
    }
    match rule["ValidationCriteria"]["Keyword"].as_str() {
        Some("SHOULD" | "SHOULD NOT" | "RECOMMENDED") => RequirementLevel::Should,
        Some("MAY") => RequirementLevel::May,
        _ => RequirementLevel::Must,
    }
}

fn format_status(result: Result<(), String>) -> RuleStatus {
    match result {
        Ok(()) => RuleStatus::Passed,
        Err(reason) => format_error_status(&reason),
    }
}

fn format_error_status(reason: &str) -> RuleStatus {
    if reason.contains("resource limit") {
        RuleStatus::Unknown
    } else {
        RuleStatus::Failed
    }
}

const fn bool_status(value: bool) -> RuleStatus {
    if value {
        RuleStatus::Passed
    } else {
        RuleStatus::Failed
    }
}

fn is_empty_expression(value: &Value) -> bool {
    value.as_object().is_some_and(serde_json::Map::is_empty) || value.is_null()
}

fn decimal_lexical(value: &str) -> bool {
    let value = value.strip_prefix('+').unwrap_or(value);
    if value.contains('e') || value.contains("E+") {
        return formats::numeric(&value.replace('e', "E").replace("E+", "E")).is_ok();
    }
    formats::numeric(value).is_ok()
}

fn decimal(value: &str) -> Option<BigDecimal> {
    // Arbitrary precision is retained. This bound prevents unbounded scale
    // expansion while still exceeding the persistence layer's precision.
    if value.len() > 10_000 {
        return None;
    }
    BigDecimal::from_str(value)
        .ok()
        .filter(|number| number.fractional_digit_count().unsigned_abs() <= 10_000)
}

fn json_equal(a: &Value, b: &Value) -> bool {
    if let (Value::Number(a), Value::Number(b)) = (a, b)
        && let (Some(a), Some(b)) = (decimal(a.as_str()), decimal(b.as_str()))
    {
        return a == b;
    }
    a == b
}

/// The pinned model uses only root, object-key and Elements wildcard selectors.
/// Preserve missing keys as None, distinct from explicit JSON null.
fn json_path<'a>(
    value: &'a Value,
    path: &'a str,
    element: Option<usize>,
) -> Result<impl Iterator<Item = Option<&'a Value>>, ()> {
    let (items, key) = match path {
        "$" => (std::slice::from_ref(value), None),
        "$.Elements" => (std::slice::from_ref(value), Some("Elements")),
        _ => {
            let suffix = path.strip_prefix("$.Elements[*]").ok_or(())?;
            let elements = value.get("Elements").and_then(Value::as_array).ok_or(())?;
            let selected = element.map_or(elements.as_slice(), |index| {
                elements.get(index).map_or(&[][..], std::slice::from_ref)
            });
            let key = if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix('.').ok_or(())?)
            };
            (selected, key)
        }
    };
    Ok(items
        .iter()
        .map(move |item| key.map_or(Some(item), |key| item.get(key))))
}

pub(super) fn combine_and(statuses: impl IntoIterator<Item = RuleStatus>) -> RuleStatus {
    statuses
        .into_iter()
        .max_by_key(|status| match status {
            RuleStatus::Failed => 5,
            RuleStatus::Unsupported => 4,
            RuleStatus::Unknown => 3,
            RuleStatus::Passed => 2,
            RuleStatus::NotApplicable => 1,
        })
        .unwrap_or(RuleStatus::NotApplicable)
}

fn combine_or(statuses: impl IntoIterator<Item = RuleStatus>) -> RuleStatus {
    statuses
        .into_iter()
        .max_by_key(|status| match status {
            RuleStatus::Passed => 5,
            RuleStatus::Unsupported => 4,
            RuleStatus::Unknown => 3,
            RuleStatus::Failed => 2,
            RuleStatus::NotApplicable => 1,
        })
        .unwrap_or(RuleStatus::NotApplicable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_retained_expression_function_and_reference_is_supported() {
        const FUNCTIONS: &[&str] = &[
            "AND",
            "OR",
            "ColumnPresent",
            "CheckDistinctCount",
            "CheckNoDuplicates",
            "FormatKeyValue",
            "CheckValue",
            "CheckNotValue",
            "CheckSameValue",
            "CheckDecimalValue",
            "CheckGreaterOrEqualThanValue",
            "CheckModelRule",
            "CheckNationalCurrency",
            "TypeDecimal",
            "TypeString",
            "FormatDateTime",
            "FormatNumeric",
            "FormatString",
            "FormatUnit",
            "FormatCurrency",
            "ColumnByColumnEqualsColumnValue",
            "TypeDateTime",
            "JSONCheckPathType",
            "JSONCheckPathKeyValueFormat",
            "JSONCheckPathKeyStartsWith",
            "JSONCheckPathKeyExists",
            "JSONCheckPathValue",
            "JSONCheckPathNotValue",
            "JSONCheckPathSameValue",
            "JSONCheckPathNumericFormat",
            "JSONCheckPathUnitFormat",
            "JSONCheckPathDistinctParent",
            "FormatJSON",
            "JSONFormatString",
            "JSONFormatUnit",
            "JSONFormatNumeric",
            "CostTorchConditional",
        ];
        fn check(id: &str, expression: &Value) {
            if is_empty_expression(expression) {
                return;
            }
            let function = expression["CheckFunction"]
                .as_str()
                .unwrap_or_else(|| panic!("malformed expression in {id}: {expression}"));
            assert!(
                FUNCTIONS.contains(&function),
                "unsupported {function} in {id}"
            );
            if function == "CheckModelRule" {
                assert!(
                    model::rules().contains_key(expression["ModelRuleId"].as_str().unwrap()),
                    "dangling reference in {id}"
                );
            }
            for attribute in model::format_attributes(function) {
                assert!(
                    model::rules().contains_key(attribute),
                    "dangling attribute in {id}"
                );
            }
            for item in expression["Items"].as_array().into_iter().flatten() {
                check(id, item);
            }
            for key in ["Condition", "Requirement"] {
                check(id, &expression[key]);
            }
        }
        for (id, rule) in model::rules() {
            if rule["Status"] == "Removed" {
                continue;
            }
            for key in ["Condition", "Requirement"] {
                check(id, &rule["ValidationCriteria"][key]);
            }
            for dependency in rule["ValidationCriteria"]["Dependencies"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                assert!(
                    model::rules().contains_key(dependency),
                    "dangling dependency in {id}"
                );
            }
        }
    }

    fn status(csv: &str, id: &str) -> RuleStatus {
        let table = DatasetTable::from_csv(csv).unwrap();
        evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        )
        .into_iter()
        .find(|rule| rule.rule_id == id)
        .unwrap()
        .status
    }

    #[test]
    fn invalid_charge_category_fails_the_official_enum_rule() {
        assert_eq!(
            status("ChargeCategory\nRefund\n", "CAU-ChargeCategory-C-003-M"),
            RuleStatus::Failed
        );
    }

    #[test]
    fn unavailable_capability_stays_unknown() {
        assert_eq!(
            status("BilledCost\n1\n", "CAU-CostAndUsage-D-017-C"),
            RuleStatus::Unknown
        );
    }

    #[test]
    fn corrected_status_condition_and_enum_accept_used_and_null() {
        for csv in [
            "CommitmentDiscountId,CommitmentDiscountStatus,ChargeCategory\nid,Used,Usage\n",
            "CommitmentDiscountId,CommitmentDiscountStatus,ChargeCategory\n,,Usage\n",
        ] {
            assert_ne!(
                status(csv, "CAU-CommitmentDiscountStatus-C-003-C"),
                RuleStatus::Failed
            );
            assert_ne!(
                status(csv, "CAU-CommitmentDiscountStatus-C-004-C"),
                RuleStatus::Failed
            );
            assert_ne!(
                status(csv, "CAU-CommitmentDiscountStatus-C-005-M"),
                RuleStatus::Failed
            );
        }
    }

    #[test]
    fn corrected_currency_cost_rule_checks_its_own_signed_decimal() {
        assert_eq!(
            status(
                "PricingCurrencyEffectiveCost,PricingCurrencyListUnitPrice\n-12.34,bad\n",
                "CAU-PricingCurrencyEffectiveCost-C-004-M"
            ),
            RuleStatus::Passed
        );
        assert_eq!(
            status(
                "PricingCurrencyEffectiveCost,PricingCurrencyListUnitPrice\nbad,12.34\n",
                "CAU-PricingCurrencyEffectiveCost-C-004-M"
            ),
            RuleStatus::Failed
        );
    }

    #[test]
    fn product_checks_do_not_round_financial_values() {
        let good = "ContractedCost,ContractedUnitPrice,PricingQuantity,ChargeClass,ListUnitPrice\n0.0000000000000000000000000000000000000003,0.0000000000000000000000000000000000000001,3,,\n";
        let bad = good.replace("0003,", "0004,");
        assert_eq!(
            status(good, "CAU-PricingQuantity-C-013-C"),
            RuleStatus::Passed
        );
        assert_eq!(
            status(&bad, "CAU-PricingQuantity-C-013-C"),
            RuleStatus::Failed
        );
    }

    #[test]
    fn ordinary_purchase_is_not_assumed_to_cover_future_usage() {
        assert_eq!(
            status(
                "ChargeCategory,EffectiveCost\nPurchase,25\n",
                "CAU-EffectiveCost-C-005-C"
            ),
            RuleStatus::Unknown
        );
    }

    #[test]
    fn providers_can_reuse_the_same_sku_price_identifier() {
        let csv = "ServiceProviderName,SkuPriceId,SkuId\nFirst,price,sku-a\nSecond,price,sku-b\n";
        assert_eq!(status(csv, "CAU-SkuPriceId-C-008-M"), RuleStatus::Passed);
    }

    fn object_status(object: &Value, id: &str) -> RuleStatus {
        let table = DatasetTable {
            headers: vec![
                "ContractApplied".to_owned(),
                "ChargeCategory".to_owned(),
                "ResourceId".to_owned(),
            ],
            rows: vec![vec![
                object.to_string(),
                "Purchase".to_owned(),
                "resource".to_owned(),
            ]],
            wire_types: None,
        };
        evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        )
        .into_iter()
        .find(|rule| rule.rule_id == id)
        .unwrap()
        .status
    }

    #[test]
    fn json_conditions_bind_to_the_same_element_as_the_requirement() {
        let mixed = serde_json::json!({"Elements":[
            {"ContractCommitmentAppliedCost":1,"ContractCommitmentAppliedQuantity":null},
            {"ContractCommitmentAppliedCost":null,"ContractCommitmentAppliedQuantity":2}
        ]});
        assert_eq!(
            object_status(&mixed, "CAU-ContractAppliedObject-O-046-C"),
            RuleStatus::Passed
        );
        let invalid = serde_json::json!({"Elements":[
            {"ContractCommitmentAppliedCost":1,"ContractCommitmentAppliedQuantity":2},
            {"ContractCommitmentAppliedCost":null,"ContractCommitmentAppliedQuantity":null}
        ]});
        assert_eq!(
            object_status(&invalid, "CAU-ContractAppliedObject-O-046-C"),
            RuleStatus::Failed
        );
    }

    #[test]
    fn inherited_condition_excludes_nullable_id_from_purchase_equality() {
        let object = serde_json::json!({"Elements":[{"ContractCommitmentId":null}]});
        assert_eq!(
            object_status(&object, "CAU-ContractAppliedObject-O-039-C"),
            RuleStatus::NotApplicable
        );
    }

    #[test]
    fn valid_values_exceeding_arithmetic_budget_remain_unresolved() {
        assert_eq!(
            status(
                "ContractedCost,ContractedUnitPrice,PricingQuantity,ChargeClass,ListUnitPrice\n1E20001,1E20001,1,,\n",
                "CAU-PricingQuantity-C-013-C"
            ),
            RuleStatus::Unknown
        );
    }

    #[test]
    fn every_rule_is_reported_and_unsupported_dataset_cannot_conform() {
        let csv = format!("BilledCost\n{}", "1\n".repeat(21));
        let table = DatasetTable::from_csv(&csv).unwrap();
        let results = evaluate(
            FocusDataset::InvoiceDetail,
            &table,
            &ValidationContext::default(),
        );
        assert_eq!(results.len(), 933);
        let examples: Vec<_> = (1..=20).collect();
        for ((id, rule), result) in model::rules().iter().zip(&results) {
            assert_eq!(&result.rule_id, id);
            if rule["Status"] == "Removed" {
                assert_eq!(result.status, RuleStatus::NotApplicable, "{id}");
                assert!(result.rows.is_empty(), "{id}");
            } else {
                assert_eq!(result.status, RuleStatus::Unsupported, "{id}");
                assert_eq!(result.rows, examples, "{id}");
            }
        }
        let report =
            super::super::ConformanceReport::from_results(FocusDataset::InvoiceDetail, results);
        assert_ne!(report.status, super::super::ConformanceStatus::Conformant);
    }

    #[test]
    fn unit_attribute_must_does_not_upgrade_column_recommendation() {
        let table = DatasetTable::from_csv("PricingUnit\n1.5 Hours\n").unwrap();
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        let units: Vec<_> = results
            .iter()
            .filter(|rule| rule.rule_id.starts_with("UnitFormat-"))
            .collect();
        assert_eq!(units.len(), 5);
        for result in units {
            assert_eq!(
                result.requirement,
                RequirementLevel::Should,
                "{}",
                result.rule_id
            );
        }
    }

    #[test]
    fn original_json_types_and_empty_strings_remain_distinct_from_null() {
        let table = DatasetTable {
            headers: vec!["BillingAccountId".to_owned(), "BilledCost".to_owned()],
            rows: vec![
                vec!["true".to_owned(), "1".to_owned()],
                vec![String::new(), "1".to_owned()],
            ],
            wire_types: Some(vec![
                vec![WireType::Boolean, WireType::String],
                vec![WireType::String, WireType::Number],
            ]),
        };
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        let account_type = results
            .iter()
            .find(|rule| rule.rule_id == "CAU-BillingAccountId-C-002-M")
            .unwrap();
        assert_eq!(account_type.status, RuleStatus::Failed);
        assert_eq!(account_type.rows, [1]);
        let cost_type = results
            .iter()
            .find(|rule| rule.rule_id == "CAU-BilledCost-C-001-M")
            .unwrap();
        assert_eq!(cost_type.status, RuleStatus::Unknown);
        assert_eq!(cost_type.rows, [1]);
        let account_null = results
            .iter()
            .find(|rule| rule.rule_id == "CAU-BillingAccountId-C-001-M")
            .unwrap();
        assert_eq!(account_null.status, RuleStatus::Passed);
    }

    #[test]
    fn lexical_string_success_does_not_prove_source_preservation() {
        assert_eq!(
            status(
                "BillingAccountId\naccount\n",
                "CAU-BillingAccountId-C-003-M"
            ),
            RuleStatus::Unknown
        );
    }

    #[test]
    fn allocation_validation_reuses_row_requirements_without_a_cycle() {
        let table =
            DatasetTable::from_csv("AllocatedMethodId,ChargeCategory\nmethod,Refund\n").unwrap();
        let mut context = ValidationContext::default();
        let _ = context.capabilities.insert(
            "DATA_GENERATOR_SPLIT_COST_ALLOCATION_SUPPORTED".to_owned(),
            true,
        );
        let results = evaluate(FocusDataset::CostAndUsage, &table, &context);
        let rule = results
            .iter()
            .find(|rule| {
                rule.rule_id == "DataGeneratorCalculatedSplitCostAllocationHandling-A-006-C"
            })
            .unwrap();
        assert_eq!(rule.status, RuleStatus::Failed);
        assert_eq!(rule.rows, [1]);
    }

    #[test]
    fn historical_removed_rules_and_other_dataset_attributes_are_inapplicable() {
        let table = DatasetTable::from_csv("ContractCommitmentId\nid\n").unwrap();
        let results = evaluate(
            FocusDataset::ContractCommitment,
            &table,
            &ValidationContext::default(),
        );
        for id in [
            "StringHandling-A-001-M",
            "InvoiceHandling-A-001-M",
            "DataGeneratorCalculatedSplitCostAllocationHandling-A-006-C",
            "CAU-ContractedCost-C-009-C",
        ] {
            assert_eq!(
                results
                    .iter()
                    .find(|rule| rule.rule_id == id)
                    .unwrap()
                    .status,
                RuleStatus::NotApplicable,
                "{id}"
            );
        }
    }

    #[test]
    fn nonnull_tags_are_an_advisory_check() {
        let table = DatasetTable {
            headers: vec!["Tags".to_owned()],
            rows: vec![vec![r#"{"key":null}"#.to_owned()]],
            wire_types: None,
        };
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        let rule = results
            .iter()
            .find(|rule| rule.rule_id == "CAU-Tags-C-006-O")
            .unwrap();
        assert_eq!(rule.status, RuleStatus::Failed);
        assert_eq!(rule.requirement, RequirementLevel::Should);
    }

    fn bound_schema(
        dataset: FocusDataset,
        table: &DatasetTable,
        numeric_type: &str,
        description_bound: Option<Value>,
    ) -> metadata::ResolvedSchema {
        use metadata::{MetadataContext, SchemaResolution, resolve_schema};
        let mut columns: Vec<_> = table
            .headers
            .iter()
            .map(|name| {
                serde_json::json!({
                    "ColumnName": name,
                    "DataType": if matches!(name.as_str(), "BilledCost" | "ContractCommitmentCost") { numeric_type } else { "String" },
                })
            })
            .collect();
        if let Some(bound) = description_bound {
            for column in &mut columns {
                if column["ColumnName"] == "ChargeDescription"
                    || column["ColumnName"] == "ContractCommitmentDescription"
                {
                    column["StringMaxLength"] = bound.clone();
                }
            }
        }
        let dataset_id = match dataset {
            FocusDataset::CostAndUsage => "CostAndUsage",
            FocusDataset::ContractCommitment => "ContractCommitment",
            _ => panic!("schema fixture only supports FOCUS 1.3 datasets"),
        };
        let metadata = serde_json::json!({
            "DatasetInstance": [{"DatasetInstanceId":"6aa8036f-60f7-42cb-bd02-7a680be5a057","FocusDatasetId":dataset_id}],
            "Schema": [{"SchemaId":"bd778820-0a2c-4277-a995-cf300577a287","DatasetInstanceId":"6aa8036f-60f7-42cb-bd02-7a680be5a057","FocusVersion":"1.3","ColumnDefinition":columns}],
        });
        let context = MetadataContext {
            artifact_schema_id: Some("bd778820-0a2c-4277-a995-cf300577a287".to_owned()),
            ..MetadataContext::default()
        };
        match resolve_schema(Some(&metadata.to_string()), table, dataset, &context) {
            SchemaResolution::Resolved(schema) => schema,
            other => panic!("schema binding failed: {other:?}"),
        }
    }

    #[test]
    fn numeric_definition_uses_only_a_bound_schema_and_allowed_declarations() {
        let table = DatasetTable::from_csv("BilledCost\n1.23\n").unwrap();
        for (kind, expected) in [
            ("Decimal", RuleStatus::Passed),
            ("Integer", RuleStatus::Passed),
            ("String", RuleStatus::Failed),
            ("NUMERIC", RuleStatus::Failed),
        ] {
            let schema = bound_schema(FocusDataset::CostAndUsage, &table, kind, None);
            let results = evaluate_with_schema(
                FocusDataset::CostAndUsage,
                &table,
                &ValidationContext::default(),
                Some(&schema),
            );
            assert_eq!(
                results
                    .iter()
                    .find(|rule| rule.rule_id == "NumericFormat-A-012-M")
                    .unwrap()
                    .status,
                expected
            );
            assert_eq!(
                results
                    .iter()
                    .find(|rule| rule.rule_id == "NumericFormat-A-013-O")
                    .unwrap()
                    .status,
                RuleStatus::Unknown
            );
        }
        let results = evaluate_with_schema(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
            None,
        );
        assert_eq!(
            results
                .iter()
                .find(|rule| rule.rule_id == "NumericFormat-A-012-M")
                .unwrap()
                .status,
            RuleStatus::Unknown
        );
    }

    #[test]
    fn description_bound_requires_a_valid_declaration_in_the_bound_schema() {
        let table = DatasetTable::from_csv("ChargeDescription\nÉté☀\n").unwrap();
        for (bound, expected) in [
            (Some(serde_json::json!(4)), RuleStatus::Passed),
            (None, RuleStatus::Failed),
            (Some(serde_json::json!(-1)), RuleStatus::Failed),
        ] {
            let schema = bound_schema(FocusDataset::CostAndUsage, &table, "Decimal", bound);
            let results = evaluate_with_schema(
                FocusDataset::CostAndUsage,
                &table,
                &ValidationContext::default(),
                Some(&schema),
            );
            let rule = results
                .iter()
                .find(|rule| rule.rule_id == "CAU-ChargeDescription-C-004-O")
                .unwrap();
            assert_eq!(rule.status, expected);
            assert_eq!(rule.requirement, RequirementLevel::Should);
        }
    }

    #[test]
    fn schema_evidence_does_not_substitute_for_original_provider_values() {
        let table = DatasetTable::from_csv("BillingAccountId\nAccount A\n").unwrap();
        let schema = bound_schema(FocusDataset::CostAndUsage, &table, "Decimal", None);
        let results = evaluate_with_schema(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
            Some(&schema),
        );
        assert_eq!(
            results
                .iter()
                .find(|rule| rule.rule_id == "StringHandling-A-003-M")
                .unwrap()
                .status,
            RuleStatus::Unknown
        );
    }

    #[test]
    fn schema_declaration_failures_remain_scoped_to_the_affected_column() {
        let table = DatasetTable::from_csv("BilledCost,ListCost\n1.23,4.56\n").unwrap();
        // The fixture declares ListCost as String while BilledCost is Decimal.
        let schema = bound_schema(FocusDataset::CostAndUsage, &table, "Decimal", None);
        let results = evaluate_with_schema(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
            Some(&schema),
        );
        for (id, expected) in [
            ("NumericFormat-A-012-M", RuleStatus::Failed),
            ("CAU-BilledCost-C-002-M", RuleStatus::Passed),
            ("CAU-ListCost-C-002-M", RuleStatus::Failed),
        ] {
            assert_eq!(
                results
                    .iter()
                    .find(|rule| rule.rule_id == id)
                    .unwrap()
                    .status,
                expected,
                "{id}"
            );
        }
    }

    #[test]
    fn contract_schema_supplies_its_numeric_and_description_declarations() {
        let table = DatasetTable::from_csv(
            "ContractCommitmentCost,ContractCommitmentDescription\n1.23,café\n",
        )
        .unwrap();
        let schema = bound_schema(
            FocusDataset::ContractCommitment,
            &table,
            "Decimal",
            Some(serde_json::json!(4)),
        );
        let results = evaluate_with_schema(
            FocusDataset::ContractCommitment,
            &table,
            &ValidationContext::default(),
            Some(&schema),
        );
        for (id, expected) in [
            ("NumericFormat-A-012-M", RuleStatus::Passed),
            (
                "CCT-ContractCommitmentDescription-C-004-O",
                RuleStatus::Passed,
            ),
            ("CAU-ChargeDescription-C-004-O", RuleStatus::NotApplicable),
        ] {
            assert_eq!(
                results
                    .iter()
                    .find(|rule| rule.rule_id == id)
                    .unwrap()
                    .status,
                expected,
                "{id}"
            );
        }
    }

    fn custom_schema(table: &DatasetTable, kinds: &[&str]) -> metadata::ResolvedSchema {
        let columns: Vec<_> = table
            .headers
            .iter()
            .zip(kinds)
            .map(|(name, kind)| serde_json::json!({"ColumnName":name,"DataType":kind}))
            .collect();
        let raw = serde_json::json!({
            "DatasetInstance":[{"DatasetInstanceId":"6aa8036f-60f7-42cb-bd02-7a680be5a057","FocusDatasetId":"CostAndUsage"}],
            "Schema":[{"SchemaId":"bd778820-0a2c-4277-a995-cf300577a287","DatasetInstanceId":"6aa8036f-60f7-42cb-bd02-7a680be5a057","FocusVersion":"1.3","ColumnDefinition":columns}]
        });
        let context = metadata::MetadataContext {
            artifact_schema_id: Some("bd778820-0a2c-4277-a995-cf300577a287".to_owned()),
            ..metadata::MetadataContext::default()
        };
        match metadata::resolve_schema(
            Some(&raw.to_string()),
            table,
            FocusDataset::CostAndUsage,
            &context,
        ) {
            metadata::SchemaResolution::Resolved(schema) => schema,
            other => panic!("schema binding failed: {other:?}"),
        }
    }

    #[test]
    fn declared_custom_formats_fail_only_their_advisory_rules() {
        let table = DatasetTable::from_csv(
            "x_When,x_Quantity\n2026-01-01T00:00:00Z,1E2\n2026-01-01T00:00:00+00:00,1e+2\n",
        )
        .unwrap();
        let schema = custom_schema(&table, &["Date/Time", "Decimal"]);
        let results = evaluate_with_schema(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
            Some(&schema),
        );
        for id in ["DateTimeFormat-A-007-O", "NumericFormat-A-001-O"] {
            let rule = results.iter().find(|rule| rule.rule_id == id).unwrap();
            assert_eq!(rule.status, RuleStatus::Failed, "{id}");
            assert_eq!(rule.requirement, RequirementLevel::Should);
            assert_eq!(rule.rows, [2]);
        }
        for id in [
            "DateTimeFormat-A-001-M",
            "NumericFormat-A-002-M",
            "NumericFormat-A-000-M",
        ] {
            assert_ne!(
                results
                    .iter()
                    .find(|rule| rule.rule_id == id)
                    .unwrap()
                    .status,
                RuleStatus::Failed,
                "{id}"
            );
        }
    }

    #[test]
    fn custom_format_selection_requires_bound_recognized_types() {
        let table =
            DatasetTable::from_csv("x_When,x_Quantity\n2026-01-01T00:00:00Z,1E2\n").unwrap();
        let schema = custom_schema(&table, &["DateTime", "Decimal"]);
        let valid = evaluate_with_schema(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
            Some(&schema),
        );
        let absent = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        let unknown_schema = custom_schema(&table, &["ProviderTimestamp", "ProviderNumber"]);
        let unknown = evaluate_with_schema(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
            Some(&unknown_schema),
        );
        for id in ["DateTimeFormat-A-007-O", "NumericFormat-A-001-O"] {
            for (results, expected) in [
                (&valid, RuleStatus::Passed),
                (&absent, RuleStatus::Unknown),
                (&unknown, RuleStatus::Unknown),
            ] {
                assert_eq!(
                    results
                        .iter()
                        .find(|rule| rule.rule_id == id)
                        .unwrap()
                        .status,
                    expected,
                    "{id}"
                );
            }
        }
        assert_eq!(
            valid
                .iter()
                .find(|rule| rule.rule_id == "NumericFormat-A-013-O")
                .unwrap()
                .status,
            RuleStatus::Unknown
        );
    }

    #[test]
    fn nonnullable_string_recommendation_uses_raw_values_and_wire_nulls() {
        let table = DatasetTable {
            headers: vec!["BillingAccountId".to_owned()],
            rows: vec![
                vec!["   ".to_owned()],
                vec!["  account  ".to_owned()],
                vec![String::new()],
                vec![String::new()],
                vec!["\t".to_owned()],
                vec!["NULL".to_owned()],
            ],
            wire_types: Some(vec![
                vec![WireType::String],
                vec![WireType::String],
                vec![WireType::String],
                vec![WireType::Null],
                vec![WireType::String],
                vec![WireType::String],
            ]),
        };
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        let rule = results
            .iter()
            .find(|rule| rule.rule_id == "StringHandling-A-007-O")
            .unwrap();
        assert_eq!(rule.requirement, RequirementLevel::Should);
        assert_eq!(rule.status, RuleStatus::Failed);
        assert_eq!(rule.rows, [1, 3]);
        assert_eq!(table.rows[0][0], "   ");
    }

    #[test]
    fn nonnullable_string_recommendation_respects_row_conditions() {
        let table = DatasetTable::from_csv("RegionId,RegionName\nregion,   \n,   \n").unwrap();
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        let rule = results
            .iter()
            .find(|rule| rule.rule_id == "StringHandling-A-007-O")
            .unwrap();
        assert_eq!(rule.status, RuleStatus::Failed);
        assert_eq!(rule.rows, [1]);
        let unavailable = DatasetTable::from_csv("RegionName\n   \n").unwrap();
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &unavailable,
            &ValidationContext::default(),
        );
        assert_eq!(
            results
                .iter()
                .find(|rule| rule.rule_id == "StringHandling-A-007-O")
                .unwrap()
                .status,
            RuleStatus::Unknown
        );
    }

    #[test]
    fn json_column_shape_aggregation_preserves_failures_and_source_unknowns() {
        for (value, expected) in [
            (serde_json::json!({"Elements":{}}), RuleStatus::Failed),
            (serde_json::json!({"Elements":[]}), RuleStatus::Unknown),
        ] {
            let table = DatasetTable {
                headers: vec!["ContractApplied".to_owned()],
                rows: vec![vec![value.to_string()]],
                wire_types: None,
            };
            let results = evaluate(
                FocusDataset::CostAndUsage,
                &table,
                &ValidationContext::default(),
            );
            for id in ["JsonObjectFormat-A-009-M", "CAU-ContractApplied-C-001-M"] {
                assert_eq!(
                    results
                        .iter()
                        .find(|rule| rule.rule_id == id)
                        .unwrap()
                        .status,
                    expected,
                    "{id}"
                );
            }
        }
        let table = DatasetTable::from_csv("BilledCost\n1\n").unwrap();
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        assert_eq!(
            results
                .iter()
                .find(|rule| rule.rule_id == "JsonObjectFormat-A-009-M")
                .unwrap()
                .status,
            RuleStatus::NotApplicable
        );
    }

    #[test]
    fn json_definition_aggregation_keeps_failures_in_their_row_and_column() {
        let table = DatasetTable {
            headers: vec![
                "AllocatedMethodDetails".to_owned(),
                "ContractApplied".to_owned(),
            ],
            rows: vec![
                vec![
                    serde_json::json!({"Elements":[{"AllocatedRatio":1}]}).to_string(),
                    serde_json::json!({"Elements":[]}).to_string(),
                ],
                vec![
                    serde_json::json!({"Elements":[{"allocatedratio":1}]}).to_string(),
                    serde_json::json!({"Elements":[]}).to_string(),
                ],
            ],
            wire_types: None,
        };
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        for id in [
            "JsonObjectFormat-A-009-M",
            "CAU-AllocatedMethodDetails-C-003-M",
        ] {
            let result = results.iter().find(|result| result.rule_id == id).unwrap();
            assert_eq!(result.status, RuleStatus::Failed, "{id}");
            assert_eq!(result.rows, [2], "{id}");
        }
        assert_eq!(
            results
                .iter()
                .find(|result| result.rule_id == "CAU-ContractApplied-C-001-M")
                .unwrap()
                .status,
            RuleStatus::Unknown
        );
    }

    #[test]
    fn json_definition_does_not_upgrade_a_property_recommendation() {
        let table = DatasetTable {
            headers: vec!["AllocatedMethodDetails".to_owned()],
            rows: vec![vec![
                serde_json::json!({"Elements":[{"AllocatedRatio":1,"UsageUnit":"bad unit"}]})
                    .to_string(),
            ]],
            wire_types: None,
        };
        let results = evaluate(
            FocusDataset::CostAndUsage,
            &table,
            &ValidationContext::default(),
        );
        let advisory = results
            .iter()
            .find(|result| result.rule_id == "CAU-AllocatedMethodDetailsObject-O-018-O")
            .unwrap();
        assert_eq!(advisory.status, RuleStatus::Failed);
        assert_eq!(advisory.requirement, RequirementLevel::Should);
        let aggregate = results
            .iter()
            .find(|result| result.rule_id == "JsonObjectFormat-A-009-M")
            .unwrap();
        assert_eq!(aggregate.status, RuleStatus::Unknown);
        assert_eq!(aggregate.requirement, RequirementLevel::Must);
    }
}

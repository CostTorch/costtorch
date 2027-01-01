//! Validate finalized tags from a scoped source registry and ordered inheritance.
//!
//! Source policies, histories and documentary references are supplied facts, not
//! independent authentication. Final maps are computed, never accepted as a
//! caller-supplied attestation. See the pinned FOCUS 1.3 Tags requirements.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::collection::CollectionScope;
use super::evidence::{
    EvidenceProblems, FactIndex, RowSummary, checked, combine, is_complete as complete, outcome,
    valid_coverage as coverage, valid_document as document,
};
use super::evidence_decimal::EvidenceNumber::Tag;
use super::invoice_evidence::{
    ArtifactIdentity, Coverage, EvidenceArtifact, EvidenceDocument, LocatedOutcome, RowLocation,
};
use super::{RuleStatus, formats};

/// Ownership namespace of a source tag scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagOwner {
    /// Defined by the provider.
    Provider,
    /// Defined by the customer or user.
    User,
}

/// One documented scheme and its predetermined output key prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagScheme {
    /// Stable identity within the registry scope.
    pub id: String,
    /// Provider-defined or user-defined tags.
    pub owner: TagOwner,
    /// Exact prefix including its separator; None means no prefix is added.
    pub prefix: Option<String>,
}

/// Deterministic behavior for reserved prefixes in a prefixless user scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservedPrefixAction {
    /// Such assignments are prohibited and must not appear in actual source tags.
    RejectAssignments,
    /// The source policy permits them; this can establish a policy violation.
    AllowAssignments,
}

/// Documented prefix enforcement, checked against actual original assignments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReservedPrefixPolicy {
    /// Exact case-sensitive prefixes reserved in the generator scope.
    pub prefixes: Vec<String>,
    /// Whether this is the complete reserved-prefix registry.
    pub completeness: Coverage,
    /// Actual documented assignment gate; no generic rule-pass flag is accepted.
    pub action: ReservedPrefixAction,
    /// Document identifying the source policy.
    pub document: EvidenceDocument,
}

/// Complete or partial registry of schemes in an explicit generator scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagRegistry {
    /// Generator and availability scope to which these declarations apply.
    pub scope: CollectionScope,
    /// All known provider and user schemes.
    pub schemes: Vec<TagScheme>,
    /// Whether other schemes may exist within the declared scope.
    pub completeness: Coverage,
    /// Source registry document.
    pub document: EvidenceDocument,
    /// Missing reserved-prefix enforcement evidence remains unknown.
    pub reserved_prefix_policy: Option<ReservedPrefixPolicy>,
}

/// Original scalar, preserving null, valueless keys and decimal source spelling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum TagValue {
    /// Original string; case and spacing are significant.
    String(String),
    /// Original JSON number spelling, compared as an exact decimal value.
    Number(String),
    /// Original boolean.
    Boolean(bool),
    /// The key supports a corresponding value, explicitly null in this source.
    Null,
    /// The source key does not support a corresponding value; exports require true.
    Valueless,
}

/// One accepted assignment in an original source layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceTag {
    /// Source scheme identifier.
    pub scheme_id: String,
    /// Original unprefixed key; a literal reserved prefix remains part of this key.
    pub key: String,
    /// Original value or explicit absence of value support.
    pub value: TagValue,
}

/// One source inheritance layer; priorities must be unique for a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagLayer {
    /// Explicit precedence ordinal, independent of array order.
    pub priority: i64,
    /// Original source whose accepted assignments are listed.
    pub document: EvidenceDocument,
    /// One assignment per scheme/key within this layer.
    pub tags: Vec<SourceTag>,
}

/// Supported deterministic inheritance semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagPrecedence {
    /// The greatest priority containing a scheme/key supplies its final value.
    HigherPriorityWins,
    /// The smallest priority containing a scheme/key supplies its final value.
    LowerPriorityWins,
}

/// A documented algorithm selecting original values without altering them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagFinalizationPolicy {
    /// Deterministic source-layer selection.
    pub precedence: TagPrecedence,
    /// Documentation from which the policy was supplied.
    pub document: EvidenceDocument,
}

/// Tag sources associated with one original logical FOCUS row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargeTagFact {
    /// Verified original artifact reference and hash.
    pub artifact: ArtifactIdentity,
    /// One-based original logical row, excluding the CSV header.
    pub row: usize,
    /// Original inheritance layers; final tags are computed from these values.
    pub layers: Vec<TagLayer>,
    /// Complete must cover every relevant source layer and accepted assignment.
    pub completeness: Coverage,
    /// Unknown or unsupported source finalization semantics remain unresolved.
    pub finalization: Option<TagFinalizationPolicy>,
}

/// Source tag facts associated with privately byte-bound FOCUS artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagEvidence {
    /// Explicit scope being assessed, not a global provider assertion.
    pub scope: CollectionScope,
    /// Original immutable artifacts; clones share their verified tables.
    pub artifacts: Vec<EvidenceArtifact>,
    /// Missing scheme inventory remains unknown.
    pub registry: Option<TagRegistry>,
    /// Source-layer facts for original rows.
    pub charges: Vec<ChargeTagFact>,
}

/// Computed finalization for one original artifact row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FinalizedTagRow {
    location: RowLocation,
    finalized_tags: Option<BTreeMap<String, TagValue>>,
    statuses: BTreeMap<String, RuleStatus>,
}

impl FinalizedTagRow {
    /// Original row identity.
    #[must_use]
    pub const fn location(&self) -> &RowLocation {
        &self.location
    }
    /// Final map computed from source assignments and the supported algorithm.
    #[must_use]
    pub const fn finalized_tags(&self) -> Option<&BTreeMap<String, TagValue>> {
        self.finalized_tags.as_ref()
    }
    /// Closed normative leaf outcome computed for this row.
    #[must_use]
    pub fn status(&self, rule_id: &str) -> Option<RuleStatus> {
        self.statuses.get(rule_id).copied()
    }
}

/// Computed source evidence outcomes; no deserialized rule-pass attestation exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TagEvidenceReport {
    scope: CollectionScope,
    evidence_boundary: String,
    outcomes: Vec<LocatedOutcome>,
    rows: Vec<FinalizedTagRow>,
}

impl TagEvidenceReport {
    /// Source scope and normative/supplemental aggregate outcomes.
    #[must_use]
    pub fn outcomes(&self) -> &[LocatedOutcome] {
        &self.outcomes
    }
    /// Per-row computed results, available for a future closed engine leaf adapter.
    #[must_use]
    pub fn rows(&self) -> &[FinalizedTagRow] {
        &self.rows
    }
}

/// Compute final tags and compare them with the original exported values.
#[must_use]
pub fn evaluate(evidence: &TagEvidence) -> TagEvidenceReport {
    let (index, shape) = index_evidence(evidence);
    let mut report = TagEvidenceReport {
        scope: evidence.scope.clone(),
        evidence_boundary: "Source tag policies, completeness and histories are supplied evidence; authenticity and extraction are not independently verified. Final maps are computed only within the declared scope.".to_owned(),
        outcomes: vec![shape.clone()], rows: Vec::new(),
    };
    if !rows_within_budget(evidence) {
        for id in RULES {
            report.outcomes.push(outcome(
                id,
                RuleStatus::Unknown,
                "Tag row results exceed the evaluation resource budget",
                Vec::new(),
            ));
        }
        return report;
    }
    for artifact in &evidence.artifacts {
        for row in 0..artifact.table().rows.len() {
            let location = RowLocation {
                artifact: artifact.identity().clone(),
                row: row + 1,
            };
            let mut result = FinalizedTagRow {
                location,
                finalized_tags: None,
                statuses: BTreeMap::new(),
            };
            if artifact.table().is_null(row, "Tags") {
                set_all(&mut result, RuleStatus::NotApplicable);
            } else if shape.result.status != RuleStatus::Passed {
                set_all(&mut result, RuleStatus::Unknown);
            } else if let Some(fact) = index.get(&evidence.charges, artifact, row) {
                evaluate_row(
                    evidence.registry.as_ref(),
                    fact,
                    artifact.table().value(row, "Tags").unwrap_or_default(),
                    &mut result,
                );
            } else {
                set_all(&mut result, RuleStatus::Unknown);
            }
            report.rows.push(result);
        }
    }
    for id in RULES {
        let mut summary = RowSummary::with_unsupported();
        for row in &report.rows {
            if let Some(status) = row.status(id) {
                summary.record(status, &row.location.artifact, row.location.row);
            }
        }
        report.outcomes.push(summary.finish(id, "Compare original tags with the explicitly scoped complete scheme registry, source assignments and deterministic finalization policy", RuleStatus::NotApplicable));
    }
    report
}

const RULES: [&str; 8] = [
    "CAU-Tags-C-004-M",
    "CAU-Tags-C-005-M",
    "CAU-Tags-C-008-M",
    "CAU-Tags-C-010-C",
    "CAU-Tags-C-012-M",
    "CAU-Tags-C-015-C",
    "CAU-Tags-C-016-C",
    "CAU-Tags-C-017-M",
];

fn set_all(row: &mut FinalizedTagRow, status: RuleStatus) {
    for id in RULES {
        let _ = row.statuses.insert(id.to_owned(), status);
    }
}

fn index_evidence(evidence: &TagEvidence) -> (FactIndex, LocatedOutcome) {
    if !source_within_budget(evidence) {
        return (
            FactIndex::default(),
            outcome(
                "COSTTORCH-TagEvidenceShape",
                RuleStatus::Unknown,
                "Source tags exceed the row, assignment, comparison-work or computed-map allocation resource budget",
                Vec::new(),
            ),
        );
    }
    let mut problems = EvidenceProblems::default();
    let mut missing_scheme = false;
    if evidence.scope.generator_id.trim().is_empty()
        || evidence.scope.scope_id.trim().is_empty()
        || evidence.artifacts.is_empty()
    {
        problems.error("Generator scope and original artifacts must be explicit");
    }
    let artifacts = problems.artifacts(
        &evidence.artifacts,
        "Artifact identities must be unique",
        "Original artifact headers, rows or transport types are inconsistent",
    );
    let mut schemes = BTreeSet::new();
    if let Some(registry) = &evidence.registry {
        if registry.scope != evidence.scope
            || !coverage(&registry.completeness)
            || !document(&registry.document)
        {
            problems
                .error("Registry scope and source completeness must be explicit and consistent");
        }
        for scheme in &registry.schemes {
            if scheme.id.trim().is_empty() || !schemes.insert(scheme.id.as_str()) {
                problems.error("Scheme identities must be nonempty and unique");
            }
            if scheme.prefix.as_ref().is_some_and(String::is_empty) {
                problems.error("A prescribed prefix must be nonempty; use null for no prefix");
            }
        }
        if let Some(policy) = &registry.reserved_prefix_policy {
            let prefixes: BTreeSet<_> = policy.prefixes.iter().collect();
            if !document(&policy.document)
                || !coverage(&policy.completeness)
                || prefixes.len() != policy.prefixes.len()
                || policy.prefixes.iter().any(String::is_empty)
            {
                problems.error("Reserved-prefix policy requires a source and distinct nonempty literal prefixes");
            }
        }
    }
    let index = problems.rows(
        &artifacts,
        evidence
            .charges
            .iter()
            .map(|fact| (&fact.artifact, fact.row)),
        "Original rows must have one source history",
        "Source histories must reference original verified logical rows",
    );
    for fact in &evidence.charges {
        if !coverage(&fact.completeness)
            || fact
                .finalization
                .as_ref()
                .is_some_and(|policy| !document(&policy.document))
        {
            problems.error("Source history completeness and finalization documents must be valid");
        }
        let mut priorities = BTreeSet::new();
        let mut key_modes = BTreeMap::new();
        for layer in &fact.layers {
            if !priorities.insert(layer.priority) || !document(&layer.document) {
                problems.error("Source layers require unique priorities and valid documents");
            }
            let mut keys = BTreeSet::new();
            for tag in &layer.tags {
                let key = (&tag.scheme_id, &tag.key);
                if tag.scheme_id.trim().is_empty() || !keys.insert(key) {
                    problems
                        .error("A layer needs one assignment per nonempty scheme ID and exact key");
                }
                if let Some(registry) = &evidence.registry
                    && !schemes.contains(tag.scheme_id.as_str())
                {
                    if complete(&registry.completeness) {
                        problems.error("Source assignments must identify a declared scheme");
                    } else {
                        missing_scheme = true;
                    }
                }
                let valueless = tag.value == TagValue::Valueless;
                if key_modes
                    .insert(key, valueless)
                    .is_some_and(|prior| prior != valueless)
                {
                    problems
                        .error("A source key cannot both support and forbid corresponding values");
                }
                if let TagValue::Number(raw) = &tag.value {
                    if raw.len() > 65_536 {
                        problems.limited = true;
                    } else {
                        match formats::parse_json(raw) {
                            Ok(Value::Number(_)) => {}
                            Err(reason) if formats::is_resource_limit(&reason) => {
                                problems.limited = true;
                            }
                            _ => {
                                problems.error("Source numeric tag values must preserve valid JSON number spelling");
                            }
                        }
                    }
                }
            }
        }
    }
    problems.limited |= missing_scheme;
    let shape = problems.finish(
        "COSTTORCH-TagEvidenceShape",
        if missing_scheme {
            "A partial source registry does not describe every referenced scheme"
        } else {
            "Source evidence exceeds decoder resource bounds"
        },
        "Original artifact bindings and scoped source history references are consistent",
    );
    (index, shape)
}

const MAX_SOURCE_ITEMS: usize = 100_000;
const MAX_COMPUTED_BYTES: usize = 64 * 1024 * 1024;
const MAX_COMPARISON_WORK: usize = 20_000_000;

fn rows_within_budget(evidence: &TagEvidence) -> bool {
    if evidence.artifacts.len() > MAX_SOURCE_ITEMS {
        return false;
    }
    let mut rows_remaining = MAX_SOURCE_ITEMS;
    let mut result_remaining = MAX_COMPUTED_BYTES;
    let mut shape_remaining = MAX_COMPUTED_BYTES;
    for artifact in &evidence.artifacts {
        let Some(next) = rows_remaining.checked_sub(artifact.table().rows.len()) else {
            return false;
        };
        rows_remaining = next;
        // Row locations own their reference and digest. Collection reporting
        // retains a second passive copy alongside the eight computed statuses.
        // Include both before constructing any per-row result or proof index.
        let Some(identity_bytes) = artifact
            .identity()
            .reference
            .len()
            .checked_add(artifact.identity().sha256.len())
        else {
            return false;
        };
        let bytes = identity_bytes
            .checked_mul(2)
            .and_then(|bytes| bytes.checked_add(4096))
            .and_then(|bytes| bytes.checked_mul(artifact.table().rows.len()))
            .and_then(|bytes| {
                identity_bytes
                    .checked_mul(3)
                    .and_then(|identity| bytes.checked_add(identity))
            })
            .and_then(|bytes| bytes.checked_add(size_of::<EvidenceArtifact>()));
        let Some(next) = bytes.and_then(|bytes| result_remaining.checked_sub(bytes)) else {
            return false;
        };
        result_remaining = next;
        // Empty artifacts still require header validation and index records.
        // Repeated Arc handles cannot multiply shape scans without a bound.
        for value in artifact
            .table()
            .headers
            .iter()
            .chain(artifact.table().rows.iter().flatten())
        {
            let Some(next) = value
                .len()
                .checked_add(size_of::<String>())
                .and_then(|bytes| shape_remaining.checked_sub(bytes))
            else {
                return false;
            };
            shape_remaining = next;
        }
    }
    true
}

fn source_within_budget(evidence: &TagEvidence) -> bool {
    if !rows_within_budget(evidence)
        || evidence.charges.len() > MAX_SOURCE_ITEMS
        || evidence
            .registry
            .as_ref()
            .is_some_and(|registry| registry.schemes.len() > MAX_SOURCE_ITEMS)
    {
        return false;
    }
    if !comparison_work_within_budget(evidence) {
        return false;
    }
    let prefixes: BTreeMap<_, _> = evidence
        .registry
        .iter()
        .flat_map(|registry| &registry.schemes)
        .map(|scheme| {
            (
                scheme.id.as_str(),
                scheme.prefix.as_ref().map_or(0, String::len),
            )
        })
        .collect();
    let mut remaining = MAX_COMPUTED_BYTES;
    let mut items = MAX_SOURCE_ITEMS;
    for fact in &evidence.charges {
        let Some(next) = items.checked_sub(fact.layers.len()) else {
            return false;
        };
        items = next;
        for layer in &fact.layers {
            let Some(next) = items.checked_sub(layer.tags.len()) else {
                return false;
            };
            items = next;
            for tag in &layer.tags {
                let value_bytes = match &tag.value {
                    TagValue::String(value) | TagValue::Number(value) => value.len(),
                    TagValue::Boolean(_) | TagValue::Null | TagValue::Valueless => 8,
                };
                // Bound the repeated prefix, key and value copies retained by
                // candidate, selected and final maps before any rendered key allocation.
                let bytes = prefixes
                    .get(tag.scheme_id.as_str())
                    .copied()
                    .unwrap_or_default()
                    .checked_add(tag.key.len())
                    .and_then(|bytes| bytes.checked_add(value_bytes))
                    .and_then(|bytes| bytes.checked_add(128))
                    .and_then(|bytes| bytes.checked_mul(4));
                let Some(next) = bytes.and_then(|bytes| remaining.checked_sub(bytes)) else {
                    return false;
                };
                remaining = next;
            }
        }
    }
    true
}

// Include literal lengths in a conservative work estimate: item counts alone
// cannot bound repeated prefix comparisons or long shared prefixes.
fn comparison_work_within_budget(evidence: &TagEvidence) -> bool {
    let Some(registry) = &evidence.registry else {
        return true;
    };
    let mut scheme_bytes = 0_usize;
    for scheme in &registry.schemes {
        let Some(next) = scheme_bytes
            .checked_add(scheme.id.len())
            .and_then(|bytes| bytes.checked_add(scheme.prefix.as_ref().map_or(0, String::len)))
            .and_then(|bytes| bytes.checked_add(1))
        else {
            return false;
        };
        scheme_bytes = next;
    }
    let mut reserved_bytes = 0_usize;
    if let Some(policy) = &registry.reserved_prefix_policy {
        for prefix in &policy.prefixes {
            let Some(next) = reserved_bytes
                .checked_add(prefix.len())
                .and_then(|bytes| bytes.checked_add(1))
            else {
                return false;
            };
            reserved_bytes = next;
        }
    }
    let mut remaining = MAX_COMPARISON_WORK;
    for artifact in &evidence.artifacts {
        let Some(index) = artifact
            .table()
            .headers
            .iter()
            .position(|header| header == "Tags")
        else {
            continue;
        };
        for row in &artifact.table().rows {
            let Some(raw) = row.get(index) else {
                continue;
            };
            let cost = scheme_bytes
                .checked_mul(registry.schemes.len())
                .and_then(|cost| {
                    reserved_bytes
                        .checked_mul(raw.len().saturating_add(registry.schemes.len()))
                        .and_then(|prefix_cost| cost.checked_add(prefix_cost))
                });
            let Some(next) = cost.and_then(|cost| remaining.checked_sub(cost)) else {
                return false;
            };
            remaining = next;
        }
    }
    for fact in &evidence.charges {
        for layer in &fact.layers {
            let cost = scheme_bytes
                .checked_add(reserved_bytes)
                .and_then(|bytes| bytes.checked_mul(layer.tags.len()));
            let Some(next) = cost.and_then(|cost| remaining.checked_sub(cost)) else {
                return false;
            };
            remaining = next;
        }
    }
    true
}

fn exported(raw: &str) -> Option<BTreeMap<String, TagValue>> {
    let Value::Object(values) = formats::parse_json(raw).ok()? else {
        return None;
    };
    values
        .into_iter()
        .map(|(key, value)| {
            Some((
                key,
                match value {
                    Value::String(value) => TagValue::String(value),
                    Value::Number(value) => TagValue::Number(value.to_string()),
                    Value::Bool(value) => TagValue::Boolean(value),
                    Value::Null => TagValue::Null,
                    Value::Array(_) | Value::Object(_) => return None,
                },
            ))
        })
        .collect()
}
fn same_value(left: &TagValue, right: &TagValue) -> RuleStatus {
    match (left, right) {
        (TagValue::Number(left), TagValue::Number(right)) => {
            match (Tag.parse(left), Tag.parse(right)) {
                (Some(left), Some(right)) => checked(left == right),
                _ => RuleStatus::Unknown,
            }
        }
        _ => checked(left == right),
    }
}
fn rendered_key(scheme: &TagScheme, key: &str) -> String {
    format!("{}{key}", scheme.prefix.as_deref().unwrap_or_default())
}
fn final_value(value: &TagValue) -> TagValue {
    if value == &TagValue::Valueless {
        TagValue::Boolean(true)
    } else {
        value.clone()
    }
}

fn evaluate_row(
    registry: Option<&TagRegistry>,
    fact: &ChargeTagFact,
    raw: &str,
    result: &mut FinalizedTagRow,
) {
    set_all(result, RuleStatus::Unknown);
    let Some(registry) = registry else {
        return;
    };
    if !complete(&registry.completeness) || !complete(&fact.completeness) {
        return;
    }
    let Some(policy) = &fact.finalization else {
        return;
    };
    let Some(actual) = exported(raw) else {
        return;
    };
    let schemes: BTreeMap<_, _> = registry
        .schemes
        .iter()
        .map(|scheme| (scheme.id.as_str(), scheme))
        .collect();
    let mut layers: Vec<_> = fact.layers.iter().collect();
    layers.sort_by_key(|layer| layer.priority);
    if policy.precedence == TagPrecedence::LowerPriorityWins {
        layers.reverse();
    }
    let mut selected = BTreeMap::new();
    let mut candidates: BTreeMap<String, Vec<TagValue>> = BTreeMap::new();
    let mut valueless = BTreeSet::new();
    for layer in layers {
        for tag in &layer.tags {
            let scheme = schemes[tag.scheme_id.as_str()];
            let key = rendered_key(scheme, &tag.key);
            let value = final_value(&tag.value);
            candidates
                .entry(key.clone())
                .or_default()
                .push(value.clone());
            if tag.value == TagValue::Valueless {
                let _ = valueless.insert(key);
            }
            let _ = selected.insert((tag.scheme_id.as_str(), tag.key.as_str()), value);
        }
    }
    let mut final_tags = BTreeMap::new();
    let mut collision = false;
    for ((scheme, key), value) in &selected {
        collision |= final_tags
            .insert(rendered_key(schemes[scheme], key), value.clone())
            .is_some();
    }
    let all = checked(!collision && final_tags.keys().all(|key| actual.contains_key(key)));
    let finalized = if collision {
        RuleStatus::Unknown
    } else {
        // Completeness is rule 004. Rule 005 constrains only exported tags.
        combine(
            std::iter::once(RuleStatus::Passed).chain(actual.iter().map(|(key, value)| {
                final_tags
                    .get(key)
                    .map_or(RuleStatus::Failed, |expected| same_value(value, expected))
            })),
        )
    };
    let values = combine(
        valueless
            .iter()
            .filter_map(|key| actual.get(key))
            .map(|value| checked(value == &TagValue::Boolean(true))),
    );
    let preserved = combine(actual.iter().map(|(key, value)| {
        let Some(originals) = candidates.get(key) else {
            return RuleStatus::Unknown;
        };
        let comparisons: Vec<_> = originals
            .iter()
            .map(|original| same_value(value, original))
            .collect();
        if comparisons.contains(&RuleStatus::Passed) {
            RuleStatus::Passed
        } else if comparisons.contains(&RuleStatus::Unknown) {
            RuleStatus::Unknown
        } else {
            RuleStatus::Failed
        }
    }));
    for (id, status) in [
        (RULES[0], all),
        (RULES[1], finalized),
        (RULES[2], values),
        (RULES[3], preserved),
    ] {
        let _ = result.statuses.insert(id.to_owned(), status);
    }
    prefix_rules(registry, fact, &actual, &selected, &mut result.statuses);
    if !collision {
        result.finalized_tags = Some(final_tags);
    }
}

fn prefix_rules(
    registry: &TagRegistry,
    fact: &ChargeTagFact,
    actual: &BTreeMap<String, TagValue>,
    selected: &BTreeMap<(&str, &str), TagValue>,
    statuses: &mut BTreeMap<String, RuleStatus>,
) {
    let providers: Vec<_> = registry
        .schemes
        .iter()
        .filter(|scheme| scheme.owner == TagOwner::Provider)
        .collect();
    let users: Vec<_> = registry
        .schemes
        .iter()
        .filter(|scheme| scheme.owner == TagOwner::User)
        .collect();
    let unique = |prefix: &str| {
        !prefix.is_empty()
            && registry
                .schemes
                .iter()
                .filter(|scheme| scheme.prefix.as_deref() == Some(prefix))
                .count()
                == 1
    };
    let exported_all = |schemes: &[&TagScheme]| {
        selected
            .keys()
            .filter(|(id, _)| schemes.iter().any(|scheme| scheme.id == *id))
            .all(|(id, key)| {
                let scheme = schemes
                    .iter()
                    .find(|scheme| scheme.id == *id)
                    .expect("Selected source scheme was validated");
                actual.contains_key(&rendered_key(scheme, key))
            })
    };
    let provider = if providers.is_empty() {
        RuleStatus::NotApplicable
    } else if !providers
        .iter()
        .all(|scheme| scheme.prefix.as_deref().is_some_and(unique))
    {
        RuleStatus::Failed
    } else if exported_all(&providers) {
        RuleStatus::Passed
    } else {
        RuleStatus::Unknown
    };
    let multiple = if users.len() <= 1 {
        RuleStatus::NotApplicable
    } else if users
        .iter()
        .filter(|scheme| scheme.prefix.is_none())
        .count()
        != 1
        || !users
            .iter()
            .filter_map(|scheme| scheme.prefix.as_deref())
            .all(unique)
    {
        RuleStatus::Failed
    } else if exported_all(&users) {
        RuleStatus::Passed
    } else {
        RuleStatus::Unknown
    };
    let single = if users.len() != 1 {
        RuleStatus::NotApplicable
    } else if users[0].prefix.is_some() {
        RuleStatus::Failed
    } else if exported_all(&users) {
        RuleStatus::Passed
    } else {
        RuleStatus::Unknown
    };
    let reserved = reserved_rule(registry, fact, actual, selected);
    for (id, status) in [
        (RULES[4], provider),
        (RULES[5], multiple),
        (RULES[6], single),
        (RULES[7], reserved),
    ] {
        let _ = statuses.insert(id.to_owned(), status);
    }
}
fn reserved_rule(
    registry: &TagRegistry,
    fact: &ChargeTagFact,
    actual: &BTreeMap<String, TagValue>,
    selected: &BTreeMap<(&str, &str), TagValue>,
) -> RuleStatus {
    let prefixless: BTreeSet<_> = registry
        .schemes
        .iter()
        .filter(|scheme| scheme.owner == TagOwner::User && scheme.prefix.is_none())
        .map(|scheme| scheme.id.as_str())
        .collect();
    if prefixless.is_empty() {
        return RuleStatus::NotApplicable;
    }
    let Some(policy) = &registry.reserved_prefix_policy else {
        return RuleStatus::Unknown;
    };
    if !complete(&policy.completeness) {
        return RuleStatus::Unknown;
    }
    if registry
        .schemes
        .iter()
        .filter_map(|scheme| scheme.prefix.as_ref())
        .any(|prefix| !policy.prefixes.contains(prefix))
    {
        return RuleStatus::Failed;
    }
    if policy.prefixes.is_empty() {
        return RuleStatus::NotApplicable;
    }
    if policy.action == ReservedPrefixAction::AllowAssignments
        || fact.layers.iter().flat_map(|layer| &layer.tags).any(|tag| {
            prefixless.contains(tag.scheme_id.as_str())
                && policy
                    .prefixes
                    .iter()
                    .any(|prefix| tag.key.starts_with(prefix))
        })
    {
        return RuleStatus::Failed;
    }
    let known_keys: BTreeSet<_> = selected
        .keys()
        .map(|(id, key)| {
            let scheme = registry
                .schemes
                .iter()
                .find(|scheme| scheme.id == *id)
                .expect("Selected source scheme was validated");
            rendered_key(scheme, key)
        })
        .collect();
    if actual.keys().any(|key| {
        !known_keys.contains(key) && policy.prefixes.iter().any(|prefix| key.starts_with(prefix))
    }) {
        RuleStatus::Unknown
    } else {
        RuleStatus::Passed
    }
}

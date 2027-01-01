//! Evaluate the FOCUS 1.3 requirements against an explicitly declared dataset.
//!
//! Loadability and normative conformance are separate contracts. Missing evidence
//! and unimplemented checks remain visible; neither can establish conformance.

pub mod catalog_evidence;
pub mod catalog_manifest;
pub mod charge_evidence;
pub mod charge_manifest;
pub mod collection;
pub mod contract_evidence;
pub mod contract_manifest;
pub mod engine;
pub mod entity_evidence;
pub mod entity_manifest;
mod evidence;
mod evidence_decimal;
pub mod formats;
pub mod invoice_evidence;
pub mod invoice_manifest;
pub mod local_rules;
mod manifest;
pub mod metadata;
pub mod model;
pub mod period_evidence;
pub mod period_manifest;
pub mod tag_evidence;
pub mod tag_manifest;

use std::collections::{BTreeMap, BTreeSet};

use costtorch_core::FocusDataset;
use serde::{Deserialize, Serialize};

pub(crate) const DEFAULT_TABLE_ALLOCATION_BYTES: usize = 512 * 1024 * 1024;

pub(crate) struct TableAllocationBudget {
    remaining: usize,
}

impl TableAllocationBudget {
    pub(crate) const fn new(remaining: usize) -> Self {
        Self { remaining }
    }

    pub(crate) const fn remaining(&self) -> usize {
        self.remaining
    }

    pub(crate) fn charge(&mut self, bytes: usize) -> std::io::Result<()> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or_else(|| {
            std::io::Error::other("FOCUS table exceeds the allocation byte budget")
        })?;
        Ok(())
    }

    pub(crate) fn charge_items<T>(&mut self, count: usize) -> std::io::Result<()> {
        let bytes = count
            .checked_mul(size_of::<T>())
            .ok_or_else(|| std::io::Error::other("FOCUS table allocation size overflow"))?;
        self.charge(bytes)
    }

    pub(crate) fn text(&mut self, value: &str) -> std::io::Result<String> {
        self.charge(value.len())?;
        Ok(value.to_owned())
    }

    fn reserve<T>(&mut self, values: &mut Vec<T>) -> std::io::Result<()> {
        if values.len() < values.capacity() {
            return Ok(());
        }
        let capacity = values.capacity().saturating_mul(2).max(1);
        self.charge_items::<T>(capacity - values.capacity())?;
        values
            .try_reserve_exact(capacity - values.len())
            .map_err(|_| std::io::Error::other("FOCUS table allocation could not be reserved"))
    }
}

fn csv_allocation_preflight(content: &str, limit: usize) -> std::io::Result<()> {
    // Count raw delimiters conservatively, including quoted punctuation. This
    // rejects pathological records before csv::Reader grows its offset arrays.
    // Overestimation is a decoder limit, never a FOCUS conformance violation.
    let mut budget = TableAllocationBudget::new(limit);
    let mut estimate = || -> std::io::Result<()> {
        budget.charge(content.len())?;
        if !content.is_empty() {
            budget.charge_items::<String>(1)?;
        }
        for byte in content.bytes() {
            match byte {
                b',' => budget.charge_items::<String>(1)?,
                b'\n' | b'\r' => {
                    budget.charge_items::<String>(1)?;
                    budget.charge_items::<Vec<String>>(2)?;
                }
                _ => {}
            }
        }
        Ok(())
    };
    estimate().map_err(|_| {
        std::io::Error::other("CSV allocation preflight exceeds the decoder resource budget")
    })
}

/// Raw CSV fields before storage normalization or financial type conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetTable {
    /// Original case-sensitive column names, including duplicates.
    pub headers: Vec<String>,
    /// Original logical records. Field-count differences remain available to checks.
    pub rows: Vec<Vec<String>>,
    /// JSON Lines value types, when the transport carries explicit type evidence.
    /// CSV has no scalar wire types and uses `None`.
    pub wire_types: Option<Vec<Vec<WireType>>>,
}

/// Original JSON value type before conversion into a tabular cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireType {
    /// JSON string, including the empty string.
    String,
    /// Exact JSON numeric literal.
    Number,
    /// JSON boolean.
    Boolean,
    /// JSON null or an absent record key.
    Null,
    /// JSON object.
    Object,
    /// JSON array.
    Array,
}

impl DatasetTable {
    /// Original scalar type when the transport carries explicit type evidence.
    #[must_use]
    pub fn wire_type(&self, row: usize, column: &str) -> Option<WireType> {
        let index = self.headers.iter().position(|header| header == column)?;
        self.wire_types.as_ref()?.get(row)?.get(index).copied()
    }

    /// Whether a cell is null under the declared transport's representation.
    #[must_use]
    pub fn is_null(&self, row: usize, column: &str) -> bool {
        self.wire_type(row, column).map_or_else(
            || self.value(row, column).is_none_or(str::is_empty),
            |kind| kind == WireType::Null,
        )
    }
    /// Get a raw field by its exact column name and zero-based logical row.
    #[must_use]
    pub fn value(&self, row: usize, column: &str) -> Option<&str> {
        let index = self.headers.iter().position(|header| header == column)?;
        self.rows.get(row)?.get(index).map(String::as_str)
    }

    /// Decode logical CSV records while preserving raw scalar representations.
    ///
    /// # Errors
    /// Returns a CSV error for malformed input or the default 512 MiB allocation limit.
    pub fn from_csv(content: &str) -> Result<Self, csv::Error> {
        Self::from_csv_with_budget(content, DEFAULT_TABLE_ALLOCATION_BYTES)
    }

    /// Decode CSV within an explicit retained-table allocation budget.
    ///
    /// A conservative raw delimiter preflight runs before parsing. Quoted
    /// punctuation can therefore require a larger budget than the final table.
    /// Actual string storage and vector capacities are charged before allocation.
    ///
    /// # Errors
    /// Returns a CSV input error for malformed data or an exceeded allocation budget.
    pub fn from_csv_with_budget(
        content: &str,
        max_allocation_bytes: usize,
    ) -> Result<Self, csv::Error> {
        csv_allocation_preflight(content, max_allocation_bytes)?;
        let mut budget = TableAllocationBudget::new(max_allocation_bytes);
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(content.as_bytes());
        let header = reader.headers()?;
        budget.charge_items::<String>(header.len())?;
        let mut headers = Vec::with_capacity(header.len());
        for name in header {
            headers.push(budget.text(name)?);
        }
        let mut rows = Vec::new();
        for record in reader.records() {
            let record = record?;
            budget.reserve(&mut rows)?;
            budget.charge_items::<String>(record.len())?;
            let mut row = Vec::with_capacity(record.len());
            for value in &record {
                row.push(budget.text(value)?);
            }
            rows.push(row);
        }
        Ok(Self {
            headers,
            rows,
            wire_types: None,
        })
    }
}

/// Explicit provider capabilities that determine conditional requirements.
///
/// An absent capability is unknown. A false value is an explicit declaration,
/// not a conclusion inferred from missing columns or empty records.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ValidationContext {
    /// Capability identifiers from the pinned FOCUS model.
    pub capabilities: BTreeMap<String, bool>,
    /// Actual labels used for FOCUS column IDs in the supplied reports or documentation.
    /// Every supplied label is checked; absent labels remain unknown. This does
    /// not attest that no other presentation surfaces exist.
    pub column_display_names: BTreeMap<String, Vec<String>>,
    /// Metadata associations and history provided separately from the artifact.
    pub metadata: metadata::MetadataContext,
}

/// A validation context could not be decoded without losing evidence.
#[derive(Debug, thiserror::Error)]
pub enum ContextError {
    /// Malformed JSON or duplicate keys make the supplied evidence ambiguous.
    #[error("invalid validation context JSON: {0}")]
    Json(String),
    /// Context fields do not follow the supported typed evidence contract.
    #[error("invalid validation context fields")]
    Fields(#[source] serde_json::Error),
    /// A capability identifier is not part of the selected FOCUS model.
    #[error("unknown FOCUS 1.3 capability: {0}")]
    UnknownCapability(String),
}

impl ValidationContext {
    /// Decode context without silently accepting duplicate capability declarations.
    ///
    /// # Errors
    /// Returns an error for malformed JSON, duplicate keys, or invalid fields.
    pub fn from_json(raw: &str) -> Result<Self, ContextError> {
        let value = formats::parse_json(raw).map_err(ContextError::Json)?;
        let context: Self = serde_json::from_value(value).map_err(ContextError::Fields)?;
        if let Some(unknown) = context
            .capabilities
            .keys()
            .find(|id| !model::capabilities().contains_key(*id))
        {
            return Err(ContextError::UnknownCapability(unknown.clone()));
        }
        Ok(context)
    }
}

/// Validate a complete dataset instance against the pinned FOCUS 1.3 inventory.
///
/// CSV nulls are empty cells. Values such as `NULL` are literal strings at this
/// boundary. Supply the complete instance, not a sample. Absent metadata and
/// provider capabilities remain unknown. This does not perform ingestion or
/// certify a provider's other exports.
#[must_use]
pub fn validate(
    dataset: FocusDataset,
    table: &DatasetTable,
    metadata: Option<&str>,
    context: &ValidationContext,
) -> ConformanceReport {
    validate_with_collection_evidence(
        dataset,
        table,
        metadata,
        context,
        &[],
        engine::SourceRules::default(),
    )
}

fn validate_with_collection_evidence(
    dataset: FocusDataset,
    table: &DatasetTable,
    metadata: Option<&str>,
    context: &ValidationContext,
    instances: &[collection::CompleteDatasetInstance],
    sources: engine::SourceRules<'_>,
) -> ConformanceReport {
    let resolution = metadata::resolve_schema(metadata, table, dataset, &context.metadata);
    let schema = match &resolution {
        metadata::SchemaResolution::Resolved(schema) => Some(schema),
        _ => None,
    };
    let mut results = engine::evaluate_with_source_rules(dataset, table, context, schema, sources);
    results.extend(metadata::validate_metadata_with_instances(
        metadata,
        table,
        dataset,
        &context.metadata,
        instances,
    ));
    results.push(artifact_shape(table));
    ConformanceReport::from_results(dataset, results)
}

fn artifact_shape(table: &DatasetTable) -> RuleResult {
    let mut names = BTreeSet::new();
    let mut failed = table.headers.is_empty()
        || table
            .headers
            .iter()
            .any(|name| name.is_empty() || !names.insert(name));
    let mut unresolved = false;
    let mut failed_rows = Vec::new();
    let mut unknown_rows = Vec::new();
    if let Some(types) = &table.wire_types {
        failed |= types.len() != table.rows.len();
    }
    for (index, row) in table.rows.iter().enumerate() {
        let mut invalid_row = row.len() != table.headers.len();
        let mut unknown_row = false;
        if let Some(types) = &table.wire_types {
            if let Some(kinds) = types.get(index) {
                invalid_row |= kinds.len() != table.headers.len();
                for (value, kind) in row.iter().zip(kinds) {
                    match wire_value_matches(value, *kind) {
                        RuleStatus::Failed => invalid_row = true,
                        RuleStatus::Unknown => unknown_row = true,
                        _ => {}
                    }
                }
            } else {
                invalid_row = true;
            }
        }
        failed |= invalid_row;
        unresolved |= unknown_row;
        if invalid_row && failed_rows.len() < 20 {
            failed_rows.push(index + 1);
        } else if unknown_row && unknown_rows.len() < 20 {
            unknown_rows.push(index + 1);
        }
    }
    let (status, message, rows) = if failed {
        (
            RuleStatus::Failed,
            "Artifact requires nonempty unique headers, matching record widths, and consistent original JSON value types",
            failed_rows,
        )
    } else if unresolved {
        (
            RuleStatus::Unknown,
            "Artifact JSON exceeds the decoder resource limit; its shape has not been verified",
            unknown_rows,
        )
    } else {
        (
            RuleStatus::Passed,
            "Artifact has unique headers, matching record widths, and consistent transport types",
            Vec::new(),
        )
    };
    RuleResult {
        rule_id: "COSTTORCH-ArtifactShape".to_owned(),
        requirement: RequirementLevel::Must,
        status,
        message: message.to_owned(),
        rows,
    }
}

fn wire_value_matches(value: &str, kind: WireType) -> RuleStatus {
    let valid = match kind {
        WireType::String => true,
        WireType::Null => value.is_empty(),
        WireType::Boolean => matches!(value, "true" | "false"),
        WireType::Number | WireType::Object | WireType::Array => match formats::parse_json(value) {
            Ok(parsed) => match kind {
                WireType::Number => parsed.is_number(),
                WireType::Object => parsed.is_object(),
                WireType::Array => parsed.is_array(),
                _ => false,
            },
            Err(error) if error.contains("resource limit") => return RuleStatus::Unknown,
            Err(_) => false,
        },
    };
    if valid {
        RuleStatus::Passed
    } else {
        RuleStatus::Failed
    }
}

/// Normative strength of one requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementLevel {
    /// MUST or MUST NOT.
    Must,
    /// SHOULD or SHOULD NOT.
    Should,
    /// MAY.
    May,
}

/// Result of one requirement, including the reason it cannot be decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleStatus {
    /// The supplied evidence satisfies the check.
    Passed,
    /// The supplied evidence contradicts the requirement.
    Failed,
    /// Explicit evidence proves the requirement does not apply.
    NotApplicable,
    /// Required input, scope, or external evidence is missing.
    Unknown,
    /// CostTorch does not yet implement this check.
    Unsupported,
}

/// Traceable outcome for one normative requirement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleResult {
    /// Stable requirement identifier from the model or metadata inventory.
    pub rule_id: String,
    /// Normative strength; advisory findings cannot hide mandatory failures.
    pub requirement: RequirementLevel,
    /// Check result, distinct from ingestion acceptance.
    pub status: RuleStatus,
    /// Explanation of the result or required evidence.
    pub message: String,
    /// One-based logical data row examples; empty for dataset-level checks.
    pub rows: Vec<usize>,
}

/// Overall result of the explicitly selected specification version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConformanceStatus {
    /// Every applicable mandatory requirement passed.
    Conformant,
    /// At least one mandatory requirement failed.
    NonConformant,
    /// Required checks or evidence remain unresolved.
    Incomplete,
}

/// Requirement outcomes for one complete dataset instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceReport {
    /// Explicit specification version, independent of header inference.
    pub focus_version: String,
    /// Dataset selected by the caller.
    pub dataset: FocusDataset,
    /// Aggregate result of mandatory requirements.
    pub status: ConformanceStatus,
    /// All evaluated, inapplicable, unknown, and unsupported requirements.
    pub results: Vec<RuleResult>,
}

impl ConformanceReport {
    /// Combine a complete requirement inventory without hiding unresolved checks.
    #[must_use]
    fn from_results(dataset: FocusDataset, results: Vec<RuleResult>) -> Self {
        let mandatory: Vec<_> = results
            .iter()
            .filter(|result| result.requirement == RequirementLevel::Must)
            .collect();
        let status = if mandatory
            .iter()
            .any(|result| result.status == RuleStatus::Failed)
        {
            ConformanceStatus::NonConformant
        } else if mandatory.is_empty()
            || mandatory.iter().any(|result| {
                matches!(result.status, RuleStatus::Unknown | RuleStatus::Unsupported)
            })
        {
            ConformanceStatus::Incomplete
        } else {
            ConformanceStatus::Conformant
        };
        Self {
            focus_version: "1.3".to_owned(),
            dataset,
            status,
            results,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(status: RuleStatus) -> RuleResult {
        RuleResult {
            rule_id: "required-check".to_owned(),
            requirement: RequirementLevel::Must,
            status,
            message: String::new(),
            rows: Vec::new(),
        }
    }

    #[test]
    fn missing_evidence_or_implementation_cannot_establish_conformance() {
        for unresolved in [RuleStatus::Unknown, RuleStatus::Unsupported] {
            let report = ConformanceReport::from_results(
                FocusDataset::CostAndUsage,
                vec![outcome(RuleStatus::Passed), outcome(unresolved)],
            );
            assert_eq!(report.status, ConformanceStatus::Incomplete);
        }
        let empty = ConformanceReport::from_results(FocusDataset::CostAndUsage, Vec::new());
        assert_eq!(empty.status, ConformanceStatus::Incomplete);
    }

    #[test]
    fn mandatory_failures_take_precedence_over_unresolved_checks() {
        let report = ConformanceReport::from_results(
            FocusDataset::ContractCommitment,
            vec![outcome(RuleStatus::Unknown), outcome(RuleStatus::Failed)],
        );
        assert_eq!(report.status, ConformanceStatus::NonConformant);
    }

    #[test]
    fn raw_table_preserves_evidence_that_normalization_would_erase() {
        let table = DatasetTable::from_csv(
            "BilledCost,BilledCost,ChargePeriodStart\n+1.00,1e+2,2026-01-01\n2\n",
        )
        .unwrap();
        assert_eq!(table.headers[0], table.headers[1]);
        assert_eq!(table.rows[0], ["+1.00", "1e+2", "2026-01-01"]);
        assert_eq!(table.rows[1], ["2"]);
    }

    #[test]
    fn entrypoint_includes_metadata_and_cannot_certify_partial_evidence() {
        let table =
            DatasetTable::from_csv("ContractId,ContractCommitmentId\ncontract,commitment\n")
                .unwrap();
        let report = validate(
            FocusDataset::ContractCommitment,
            &table,
            None,
            &ValidationContext::default(),
        );
        assert!(report.results.len() >= 1079);
        assert!(
            report
                .results
                .iter()
                .any(|result| result.rule_id.starts_with("META-")
                    && result.status == RuleStatus::Unknown)
        );
        assert_ne!(report.status, ConformanceStatus::Conformant);
    }

    #[test]
    fn conflicting_capability_evidence_cannot_be_silently_overwritten() {
        assert!(
            ValidationContext::from_json(
                r#"{"capabilities":{"TAGGING_SUPPORTED":true,"TAGGING_SUPPORTED":false}}"#
            )
            .is_err()
        );
        assert!(
            ValidationContext::from_json(r#"{"capabilities":{"TAGS_SUPPORTED":true}}"#).is_err()
        );
        assert!(
            ValidationContext::from_json(r#"{"capabilities":{"TAGGING_SUPPORTED":true}}"#).is_ok()
        );
    }
}

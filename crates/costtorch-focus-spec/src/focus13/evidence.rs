//! Shared evidence checks. Applicability and source-specific diagnostics stay with each evaluator.

use std::collections::{BTreeMap, BTreeSet};

use super::invoice_evidence::{
    ArtifactIdentity, Coverage, EvidenceArtifact, EvidenceDocument, LocatedOutcome, RowLocation,
};
use super::{DatasetTable, RequirementLevel, RuleResult, RuleStatus, WireType};

pub(super) type Sources<'a> = BTreeMap<&'a ArtifactIdentity, &'a EvidenceArtifact>;

#[derive(Default)]
pub(super) struct EvidenceProblems {
    errors: BTreeSet<&'static str>,
    pub(super) limited: bool,
}

impl EvidenceProblems {
    pub(super) fn error(&mut self, message: &'static str) {
        let _ = self.errors.insert(message);
    }

    pub(super) fn require(&mut self, valid: bool, message: &'static str) {
        if !valid {
            self.error(message);
        }
    }

    pub(super) fn artifacts<'a>(
        &mut self,
        artifacts: &'a [EvidenceArtifact],
        duplicate: &'static str,
        invalid: &'static str,
    ) -> Sources<'a> {
        let mut sources = Sources::new();
        for artifact in artifacts {
            self.require(
                sources.insert(artifact.identity(), artifact).is_none(),
                duplicate,
            );
            // artifact_shape only emits Passed, Unknown or Failed, not applicability statuses.
            match super::artifact_shape(artifact.table()).status {
                RuleStatus::Passed => {}
                RuleStatus::Unknown | RuleStatus::Unsupported => self.limited = true,
                _ => self.error(invalid),
            }
        }
        sources
    }

    pub(super) fn rows<'a>(
        &mut self,
        sources: &Sources<'_>,
        rows: impl Iterator<Item = (&'a ArtifactIdentity, usize)>,
        duplicate: &'static str,
        invalid: &'static str,
    ) -> FactIndex {
        let mut index = FactIndex::default();
        for (position, (id, row)) in rows.enumerate() {
            // Verified hashes are already lowercase. Direct callers may supply mixed-case facts.
            let id = normalized(id);
            self.require(
                sources
                    .get(&id)
                    .is_some_and(|artifact| (1..=artifact.table().rows.len()).contains(&row)),
                invalid,
            );
            self.require(
                index
                    .positions
                    .entry(id)
                    .or_default()
                    .insert(row, position)
                    .is_none(),
                duplicate,
            );
        }
        index
    }

    pub(super) fn finish(self, id: &str, unknown: &str, passed: &str) -> LocatedOutcome {
        if !self.errors.is_empty() {
            let message = self.errors.into_iter().collect::<Vec<_>>().join("; ");
            outcome(id, RuleStatus::Failed, &message, Vec::new())
        } else if self.limited {
            outcome(id, RuleStatus::Unknown, unknown, Vec::new())
        } else {
            outcome(id, RuleStatus::Passed, passed, Vec::new())
        }
    }
}

#[derive(Default)]
pub(super) struct FactIndex {
    positions: BTreeMap<ArtifactIdentity, BTreeMap<usize, usize>>,
}

impl FactIndex {
    pub(super) fn get<'a, T>(
        &self,
        facts: &'a [T],
        artifact: &EvidenceArtifact,
        row: usize,
    ) -> Option<&'a T> {
        self.positions
            .get(artifact.identity())?
            .get(&(row + 1))
            .map(|&position| &facts[position])
    }
}

pub(super) fn timestamp_match(
    table: &DatasetTable,
    row: usize,
    column: &str,
    expected: &str,
) -> RuleStatus {
    match (
        table.value(row, column).and_then(timestamp),
        timestamp(expected),
    ) {
        (Some(actual), Some(expected)) => checked(actual == expected),
        _ => RuleStatus::Unknown,
    }
}

pub(super) fn timestamp(raw: &str) -> Option<(&str, &str)> {
    if raw.len() > 65_536 {
        return None;
    }
    super::formats::datetime(raw).ok()?;
    Some(timestamp_parts(raw))
}

// After UTC calendar validation, fixed-width seconds and trailing-zero-trimmed
// fractions compare lexically, without rounding or allocating for long fractions.
pub(super) fn timestamp_parts(value: &str) -> (&str, &str) {
    let fraction = if value.len() > 20 {
        value[20..value.len() - 1].trim_end_matches('0')
    } else {
        ""
    };
    (&value[..19], fraction)
}

pub(super) fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn normalized(value: &ArtifactIdentity) -> ArtifactIdentity {
    ArtifactIdentity {
        reference: value.reference.clone(),
        sha256: value.sha256.to_ascii_lowercase(),
    }
}

pub(super) fn valid_document(value: &EvidenceDocument) -> bool {
    !value.reference.trim().is_empty() && valid_hash(&value.sha256)
}

pub(super) fn valid_coverage(value: &Coverage) -> bool {
    match value {
        Coverage::Partial => true,
        Coverage::Complete { basis } => valid_document(basis),
    }
}

pub(super) const fn is_complete(value: &Coverage) -> bool {
    matches!(value, Coverage::Complete { .. })
}

pub(super) fn text<'a>(table: &'a DatasetTable, row: usize, column: &str) -> Option<&'a str> {
    if is_string(table, row, column) {
        table.value(row, column)
    } else {
        None
    }
}

pub(super) fn string_matches(
    table: &DatasetTable,
    row: usize,
    column: &str,
    expected: &str,
) -> bool {
    text(table, row, column) == Some(expected)
}

fn is_string(table: &DatasetTable, row: usize, column: &str) -> bool {
    !table.is_null(row, column)
        && matches!(table.wire_type(row, column), None | Some(WireType::String))
}

pub(super) fn original(
    table: &DatasetTable,
    row: usize,
    column: &str,
    expected: &str,
) -> RuleStatus {
    let Some(actual) = table.value(row, column) else {
        return RuleStatus::Unknown;
    };
    checked(actual == expected && is_string(table, row, column))
}

pub(super) fn nullability(
    table: &DatasetTable,
    row: usize,
    column: &str,
    required_null: bool,
) -> RuleStatus {
    if table.value(row, column).is_none() {
        return RuleStatus::Unknown;
    }
    checked(table.is_null(row, column) == required_null)
}

pub(super) const fn checked(valid: bool) -> RuleStatus {
    if valid {
        RuleStatus::Passed
    } else {
        RuleStatus::Failed
    }
}

const fn rank(status: RuleStatus) -> u8 {
    match status {
        RuleStatus::Failed => 5,
        RuleStatus::Unsupported => 4,
        RuleStatus::Unknown => 3,
        RuleStatus::Passed => 2,
        RuleStatus::NotApplicable => 1,
    }
}

pub(super) fn strongest(statuses: impl IntoIterator<Item = RuleStatus>) -> Option<RuleStatus> {
    statuses.into_iter().max_by_key(|status| rank(*status))
}

pub(super) fn combine(statuses: impl IntoIterator<Item = RuleStatus>) -> RuleStatus {
    strongest(statuses).unwrap_or(RuleStatus::NotApplicable)
}

pub(super) fn outcome(
    id: &str,
    status: RuleStatus,
    message: &str,
    locations: Vec<RowLocation>,
) -> LocatedOutcome {
    LocatedOutcome {
        result: RuleResult {
            rule_id: id.to_owned(),
            requirement: RequirementLevel::Must,
            status,
            message: message.to_owned(),
            rows: Vec::new(),
        },
        locations,
    }
}

// Keep only the first twenty examples of the strongest status in artifact/row order.
#[derive(Default)]
pub(super) struct RowSummary {
    status: Option<RuleStatus>,
    locations: Vec<RowLocation>,
    include_unsupported: bool,
}

impl RowSummary {
    pub(super) fn with_unsupported() -> Self {
        Self {
            include_unsupported: true,
            ..Self::default()
        }
    }

    pub(super) fn scan(
        &mut self,
        artifacts: &[EvidenceArtifact],
        status: impl Fn(&EvidenceArtifact, usize) -> RuleStatus,
    ) {
        for artifact in artifacts {
            for row in 0..artifact.table().rows.len() {
                self.record(status(artifact, row), artifact.identity(), row + 1);
            }
        }
    }

    pub(super) fn record(&mut self, status: RuleStatus, artifact: &ArtifactIdentity, row: usize) {
        if self
            .status
            .is_none_or(|previous| rank(status) > rank(previous))
        {
            self.status = Some(status);
            self.locations.clear();
        }
        if self.status == Some(status)
            && self.locations.len() < 20
            && (matches!(status, RuleStatus::Failed | RuleStatus::Unknown)
                || (self.include_unsupported && status == RuleStatus::Unsupported))
        {
            self.locations.push(RowLocation {
                artifact: artifact.clone(),
                row,
            });
        }
    }

    pub(super) fn finish(self, id: &str, message: &str, empty: RuleStatus) -> LocatedOutcome {
        outcome(id, self.status.unwrap_or(empty), message, self.locations)
    }
}

#[derive(Debug)]
pub struct ArtifactRules {
    rows: BTreeMap<&'static str, Vec<RuleStatus>>,
}

impl ArtifactRules {
    pub(crate) fn status(&self, id: &str, row: usize) -> Option<RuleStatus> {
        self.rows
            .get(id)
            .map(|rows| rows.get(row).copied().unwrap_or(RuleStatus::Unknown))
    }
}

pub(super) fn resolve(
    artifacts: &[EvidenceArtifact],
    rules: &[&'static str],
    status: impl Fn(&EvidenceArtifact, usize, &str) -> RuleStatus,
) -> BTreeMap<ArtifactIdentity, ArtifactRules> {
    let mut resolved = BTreeMap::new();
    for artifact in artifacts {
        let mut rows = BTreeMap::new();
        for &id in rules {
            let statuses = (0..artifact.table().rows.len())
                .map(|row| status(artifact, row, id))
                .collect();
            let _ = rows.insert(id, statuses);
        }
        let _ = resolved.insert(artifact.identity().clone(), ArtifactRules { rows });
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_ignore_trailing_zeros_but_preserve_subnanosecond_order() {
        let second = timestamp("2025-01-01T00:00:00Z").expect("valid UTC timestamp");
        assert_eq!(
            second,
            timestamp("2025-01-01T00:00:00.000Z").expect("valid UTC timestamp")
        );
        let later = timestamp("2025-01-01T00:00:00.0000000001Z").expect("valid UTC timestamp");
        assert!(later > second);
        assert_eq!(
            later,
            timestamp("2025-01-01T00:00:00.000000000100Z").expect("valid UTC timestamp")
        );
    }

    #[test]
    fn examples_follow_the_strongest_status_in_source_order() {
        let artifact = ArtifactIdentity {
            reference: "usage".to_owned(),
            sha256: "a".repeat(64),
        };
        let mut summary = RowSummary::with_unsupported();
        summary.record(RuleStatus::Unknown, &artifact, 1);
        summary.record(RuleStatus::Unsupported, &artifact, 2);
        assert_eq!(summary.locations[0].row, 2);
        for row in 3..=25 {
            summary.record(RuleStatus::Failed, &artifact, row);
        }
        let result = summary.finish("rule", "message", RuleStatus::NotApplicable);
        assert_eq!(result.result.status, RuleStatus::Failed);
        assert_eq!(
            result
                .locations
                .iter()
                .map(|location| location.row)
                .collect::<Vec<_>>(),
            (3..=22).collect::<Vec<_>>()
        );
    }

    #[test]
    fn empty_charge_results_are_unknown_but_inapplicable_rows_are_not() {
        let mut summary = RowSummary::default();
        let empty = RowSummary::default().finish("rule", "message", RuleStatus::Unknown);
        assert_eq!(empty.result.status, RuleStatus::Unknown);
        let artifact = ArtifactIdentity {
            reference: "usage".to_owned(),
            sha256: "a".repeat(64),
        };
        summary.record(RuleStatus::NotApplicable, &artifact, 1);
        let result = summary.finish("rule", "message", RuleStatus::Unknown);
        assert_eq!(result.result.status, RuleStatus::NotApplicable);
        assert!(result.locations.is_empty());
    }
}

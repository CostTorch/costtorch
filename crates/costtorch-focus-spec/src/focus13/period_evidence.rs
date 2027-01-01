//! Compare FOCUS period bounds with explicitly interpreted source intervals.
//!
//! The source supplies inclusive starts and exclusive ends independently of the
//! export. A timestamp by itself cannot prove that interpretation. References
//! identify supplied evidence; this adapter does not authenticate its author.
//! Sources are the eight period-column requirements in the pinned FOCUS 1.3
//! Cost and Usage and Contract Commitment specification.

use std::collections::{BTreeMap, BTreeSet};

use costtorch_core::FocusDataset;
use serde::{Deserialize, Serialize};

use super::evidence::{checked, timestamp_parts};
use super::invoice_evidence::{EvidenceArtifact, EvidenceDocument, RowLocation};
use super::{RequirementLevel, RuleResult, RuleStatus, formats};

const TIMESTAMP_LIMIT: usize = 64 * 1024;

/// Domain period described by a source fact, independent of its column spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodKind {
    /// The billing account's billing interval.
    Billing,
    /// Effective interval of an individual charge.
    Charge,
    /// Effective interval of the contract.
    Contract,
    /// Effective interval of a particular contract commitment.
    ContractCommitment,
}

impl PeriodKind {
    const ALL: [Self; 4] = [
        Self::Billing,
        Self::Charge,
        Self::Contract,
        Self::ContractCommitment,
    ];

    const fn columns(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Billing => ("CAU", "BillingPeriodStart", "BillingPeriodEnd"),
            Self::Charge => ("CAU", "ChargePeriodStart", "ChargePeriodEnd"),
            Self::Contract => ("CCT", "ContractPeriodStart", "ContractPeriodEnd"),
            Self::ContractCommitment => (
                "CCT",
                "ContractCommitmentPeriodStart",
                "ContractCommitmentPeriodEnd",
            ),
        }
    }

    const fn applies(self, dataset: FocusDataset) -> bool {
        matches!(
            (self, dataset),
            (Self::Billing | Self::Charge, FocusDataset::CostAndUsage)
                | (
                    Self::Contract | Self::ContractCommitment,
                    FocusDataset::ContractCommitment
                )
        )
    }
}

/// Independently established half-open source interval, without rounding.
///
/// An absent endpoint is unknown. An inclusive source end must be interpreted
/// by the evidence producer before supplying `exclusive_end`; there is no
/// universal tick size that this adapter could safely add.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceInterval {
    /// Actual inclusive start, expressed as an exact FOCUS UTC timestamp.
    pub inclusive_start: Option<String>,
    /// Actual exclusive end, expressed as an exact FOCUS UTC timestamp.
    pub exclusive_end: Option<String>,
}

/// Source interpretation attached to one original artifact row and period kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePeriodFact {
    /// Original byte hash, reference and one-based logical row.
    pub location: RowLocation,
    /// Domain interval to compare.
    pub kind: PeriodKind,
    /// Explicit endpoint meanings; values alone are not inferred as half-open.
    pub period: SourceInterval,
    /// Supplied source provenance, not an authentication certificate.
    pub source: EvidenceDocument,
}

/// Closed period-meaning leaves, derived from bound source facts per original row.
#[derive(Debug)]
pub(crate) struct ArtifactPeriodRules {
    rows: BTreeMap<String, Vec<RuleStatus>>,
}

impl ArtifactPeriodRules {
    pub(crate) fn status(&self, id: &str, row: usize) -> Option<RuleStatus> {
        self.rows
            .get(id)
            .map(|rows| rows.get(row).copied().unwrap_or(RuleStatus::Unknown))
    }
}

pub(crate) fn resolved_rules(
    dataset: FocusDataset,
    artifact: &EvidenceArtifact,
    facts: &[SourcePeriodFact],
) -> ArtifactPeriodRules {
    resolve(
        dataset,
        artifact,
        facts,
        evidence_shape(dataset, artifact, facts),
    )
}

fn resolve(
    dataset: FocusDataset,
    artifact: &EvidenceArtifact,
    facts: &[SourcePeriodFact],
    shape: RuleStatus,
) -> ArtifactPeriodRules {
    let index: BTreeMap<_, _> = facts
        .iter()
        .map(|fact| ((fact.kind, fact.location.row), &fact.period))
        .collect();
    let mut rows = BTreeMap::new();
    for kind in PeriodKind::ALL {
        let (prefix, start, end) = kind.columns();
        for (column, is_start) in [(start, true), (end, false)] {
            let statuses = (0..artifact.table().rows.len())
                .map(|row| {
                    if !kind.applies(dataset) {
                        return RuleStatus::NotApplicable;
                    }
                    if shape != RuleStatus::Passed {
                        return RuleStatus::Unknown;
                    }
                    let source = index.get(&(kind, row + 1)).and_then(|period| {
                        if is_start {
                            period.inclusive_start.as_deref()
                        } else {
                            period.exclusive_end.as_deref()
                        }
                    });
                    bound_status(artifact, row, column, source)
                })
                .collect();
            let _ = rows.insert(format!("{prefix}-{column}-C-004-M"), statuses);
        }
    }
    ArtifactPeriodRules { rows }
}

/// Evaluate all eight period-meaning requirements for one verified artifact.
///
/// Missing rows or endpoints remain unknown. Invalid, duplicate or mismatched
/// facts fail the evidence-shape check and cannot produce normative passes.
#[must_use]
pub fn evaluate(
    dataset: FocusDataset,
    artifact: &EvidenceArtifact,
    facts: &[SourcePeriodFact],
) -> Vec<RuleResult> {
    let shape = evidence_shape(dataset, artifact, facts);
    let mut results = vec![outcome(
        "COSTTORCH-PeriodEvidenceShape".to_owned(),
        shape,
        "Source periods require unique original-row bindings, valid provenance and exact half-open intervals without reversed bounds; source authenticity is not independently verified",
    )];
    let resolved = resolve(dataset, artifact, facts, shape);
    for kind in PeriodKind::ALL {
        let (prefix, start, end) = kind.columns();
        for column in [start, end] {
            let mut result = outcome(
                format!("{prefix}-{column}-C-004-M"),
                RuleStatus::NotApplicable,
                "Compared the original period bound with the explicitly interpreted source interval",
            );
            if kind.applies(dataset) {
                if shape != RuleStatus::Passed || artifact.table().rows.is_empty() {
                    result.status = RuleStatus::Unknown;
                } else {
                    for row in 0..artifact.table().rows.len() {
                        let status = resolved
                            .status(&result.rule_id, row)
                            .unwrap_or(RuleStatus::Unknown);
                        if rank(status) > rank(result.status) {
                            result.status = status;
                            result.rows.clear();
                        }
                        if status == result.status
                            && matches!(status, RuleStatus::Unknown | RuleStatus::Failed)
                            && result.rows.len() < 20
                        {
                            result.rows.push(row + 1);
                        }
                    }
                }
            }
            if result.status == RuleStatus::Unknown {
                "The bound's independent source meaning or exact value is missing, invalid or beyond the evaluator resource limit".clone_into(&mut result.message);
            }
            results.push(result);
        }
    }
    results
}

fn outcome(id: String, status: RuleStatus, message: &str) -> RuleResult {
    RuleResult {
        rule_id: id,
        requirement: RequirementLevel::Must,
        status,
        message: message.to_owned(),
        rows: Vec::new(),
    }
}

const fn rank(status: RuleStatus) -> u8 {
    match status {
        RuleStatus::NotApplicable => 0,
        RuleStatus::Passed => 1,
        RuleStatus::Unknown | RuleStatus::Unsupported => 2,
        RuleStatus::Failed => 3,
    }
}

fn evidence_shape(
    dataset: FocusDataset,
    artifact: &EvidenceArtifact,
    facts: &[SourcePeriodFact],
) -> RuleStatus {
    if !matches!(
        dataset,
        FocusDataset::CostAndUsage | FocusDataset::ContractCommitment
    ) {
        return RuleStatus::Failed;
    }
    let mut shape = super::artifact_shape(artifact.table()).status;
    let mut seen = BTreeSet::new();
    for fact in facts {
        if fact.location.artifact != *artifact.identity()
            || fact.location.row == 0
            || fact.location.row > artifact.table().rows.len()
            || !fact.kind.applies(dataset)
            || !seen.insert((fact.kind, fact.location.row))
            || !super::evidence::valid_document(&fact.source)
        {
            return RuleStatus::Failed;
        }
        let start = fact.period.inclusive_start.as_deref();
        let end = fact.period.exclusive_end.as_deref();
        let mut limited = false;
        for value in [start, end].into_iter().flatten() {
            if value.len() > TIMESTAMP_LIMIT {
                limited = true;
            } else if formats::datetime(value).is_err() {
                return RuleStatus::Failed;
            }
        }
        if limited {
            if shape != RuleStatus::Failed {
                shape = RuleStatus::Unknown;
            }
        } else if let (Some(start), Some(end)) = (start, end)
            && timestamp_parts(start) > timestamp_parts(end)
        {
            return RuleStatus::Failed;
        }
    }
    shape
}

fn bound_status(
    artifact: &EvidenceArtifact,
    row: usize,
    column: &str,
    source: Option<&str>,
) -> RuleStatus {
    let Some(expected) = source else {
        return RuleStatus::Unknown;
    };
    let Some(actual) = artifact.table().value(row, column) else {
        return RuleStatus::Failed;
    };
    if actual.len() > TIMESTAMP_LIMIT {
        return RuleStatus::Unknown;
    }
    if formats::datetime(actual).is_err() {
        return RuleStatus::Failed;
    }
    checked(timestamp_parts(actual) == timestamp_parts(expected))
}

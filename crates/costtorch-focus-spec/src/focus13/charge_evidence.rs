//! Charge semantics from independently supplied event, relationship and pricing facts.
//!
//! This adapter is limited to eighteen pinned FOCUS 1.3 leaves. Source documents
//! identify supplied facts without authenticating them. It does not establish
//! allocation conservation, global history, exchange rates or invoice amounts.

#![expect(
    clippy::empty_enums,
    reason = "Serde generates empty field enums for tagged variants with no accepted fields"
)]

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::catalog_evidence::{HalfOpenPeriod, decimal, period_state as interval};
use super::collection::CollectionScope;
use super::evidence::{
    RowSummary, checked, nullability as null_status, original as text_equal, outcome, strongest,
    timestamp, timestamp_match, valid_document as document,
};
use super::invoice_evidence::{
    EvidenceArtifact, EvidenceDocument, InvoiceKey, LocatedOutcome, RowLocation,
};
use super::{DatasetTable, RuleStatus};

/// Original source-event namespace, independent of the export's physical row.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargeIdentity {
    /// Service-provider namespace.
    pub provider: String,
    /// Invoice issuer namespace; it need not equal the service provider.
    pub invoice_issuer: String,
    /// Original billing account.
    pub billing_account_id: String,
    /// Original event identity assigned before export.
    pub event_id: String,
}

/// Original event kind; corrections are represented separately from this category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeKind {
    /// Metered or consumed service usage.
    Usage,
    /// Purchase of a product, service or commitment.
    Purchase,
    /// A tax charge.
    Tax,
    /// A credit granted to the billing account.
    Credit,
    /// An accounting adjustment.
    Adjustment,
}

/// Actual source relationship, including explicit absence and unresolved evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "relationship", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChargeRelation {
    /// Required source evidence is unavailable.
    Unknown {},
    /// The source explicitly establishes absence.
    None {},
    /// An actual relationship to a source-defined object.
    Related {
        /// Original related identity.
        id: String,
    },
}

/// Source split-allocation lineage; an unallocated remainder is still split-related.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "allocation", rename_all = "snake_case", deny_unknown_fields)]
pub enum SplitAllocation {
    /// Required source evidence is unavailable.
    Unknown {},
    /// The event has no generator-calculated split allocation.
    NotSplit {},
    /// An allocated portion assigned to a specific target.
    Allocated {
        /// Original source event whose cost was split.
        origin: ChargeIdentity,
        /// Documented source allocation method.
        method_id: String,
        /// Source target receiving the allocated cost.
        target_id: String,
    },
    /// The remainder of an origin after split allocation.
    Unallocated {
        /// Original source event whose cost was split.
        origin: ChargeIdentity,
        /// Documented source allocation method.
        method_id: String,
    },
}

/// Commitment discount purpose, distinct from negotiated pricing or spend obligations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "commitment", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommitmentUse {
    /// Required source evidence is unavailable.
    Unknown {},
    /// The source explicitly establishes absence.
    None {},
    /// Purchase of the commitment discount itself.
    Purchase {
        /// Original discount identity.
        discount_id: String,
    },
    /// Existing commitment discount reduces this charge.
    AppliedDiscount {
        /// Original discount identity.
        discount_id: String,
    },
    /// Discount relationship without coverage of this charge.
    RelatedWithoutCoverage {
        /// Original discount identity.
        discount_id: String,
    },
}

/// Evidence that an original billing period was actually invoiced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "invoicing", rename_all = "snake_case", deny_unknown_fields)]
pub enum OriginalInvoice {
    /// Required source evidence is unavailable.
    Unknown {},
    /// The original period has not been invoiced.
    NotInvoiced {},
    /// An invoice was issued for the original period.
    Issued {
        /// Original issued invoice identity, including its issuer and account.
        key: InvoiceKey,
        /// Original source documentary reference and SHA256.
        document: EvidenceDocument,
        /// Exact source issuance instant; absence leaves temporal ordering unknown.
        issued_at: Option<String>,
    },
}

/// Original correction target and invoicing state, not inferred from negative money.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "correction", rename_all = "snake_case", deny_unknown_fields)]
pub enum Correction {
    /// Required source evidence is unavailable.
    Unknown {},
    /// The source explicitly establishes absence.
    None {},
    /// An accounting adjustment.
    Adjustment {
        /// Original event being adjusted.
        target: ChargeIdentity,
        /// Independently established half-open billing interval.
        billing_period: HalfOpenPeriod,
        /// Independently supplied source fact.
        invoice: Box<OriginalInvoice>,
        /// Actual source correction event instant, independent of export periods.
        occurred_at: Option<String>,
    },
}

/// Source purchase intent, independent of the exported effective cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "purchase", rename_all = "snake_case", deny_unknown_fields)]
pub enum PurchaseIntent {
    /// Required source evidence is unavailable.
    Unknown {},
    /// The original event is not a purchase.
    NotPurchase {},
    /// Purchase applies to current use without prepayment.
    CurrentUse {},
    /// Purchase prepays the explicitly identified coverage periods.
    Prepaid {
        /// Intervals covered by this prepaid purchase.
        covered_periods: Vec<HalfOpenPeriod>,
    },
    /// Purchase applies to identified previously incurred usage.
    PreviousUsage {
        /// Original usage events to which this purchase applies.
        source_charges: Vec<ChargeIdentity>,
    },
}

/// Account-scoped published pricing mechanism and its applicable source interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PricingBasis {
    /// Source agreement, policy or named model identity, not an exported category.
    pub id: String,
    /// Service-provider namespace of the pricing mechanism.
    pub provider: String,
    /// Account for which the source mechanism applies.
    pub billing_account_id: String,
    /// Source mechanism validity, without timestamp rounding.
    pub validity: HalfOpenPeriod,
    /// Currency in which the mechanism determines prices.
    pub pricing_currency: String,
    /// Original source documentary reference and SHA256.
    pub document: EvidenceDocument,
}

/// Actual price determination; conflicting commitment evidence remains unresolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mechanism", rename_all = "snake_case", deny_unknown_fields)]
pub enum PricingMechanism {
    /// Required source evidence is unavailable.
    Unknown {},
    /// Predetermined account pricing, including negotiated rates.
    PredeterminedAgreement {
        /// Source agreement scope and provenance.
        basis: PricingBasis,
    },
    /// Provider-controlled prices may change without prior notice.
    ProviderVariableWithoutNotice {
        /// Source pricing policy scope and provenance.
        basis: PricingBasis,
    },
    /// An explicitly named model outside the other categories.
    OtherNamedModel {
        /// Source model scope and provenance.
        basis: PricingBasis,
    },
}

/// Independently supplied semantics for one exact original logical row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargeFact {
    /// Verified original artifact and one-based logical row.
    pub location: RowLocation,
    /// Original source-event identity and namespace.
    pub source: ChargeIdentity,
    /// Optional custom column explicitly carrying the original event ID.
    pub source_id_column: Option<String>,
    /// Original source documentary reference and SHA256.
    pub document: EvidenceDocument,
    /// Original economic event kind, independent of correction status.
    pub kind: ChargeKind,
    /// Independently established half-open billing interval.
    pub billing_period: HalfOpenPeriod,
    /// Independent effective half-open charge interval.
    pub charge_period: HalfOpenPeriod,
    /// Original currency in which the charge is billed.
    pub billing_currency: String,
    /// Missing pricing-currency evidence cannot prove a pricing-dependent rule.
    pub pricing_currency: Option<String>,
    /// Source split-allocation lineage or explicit absence.
    pub allocation: SplitAllocation,
    /// Whether the original charge is specific to a zone.
    pub availability_zone: ChargeRelation,
    /// Actual reservation relationship or explicit absence.
    pub capacity_reservation: ChargeRelation,
    /// Actual commitment-discount purpose or explicit absence.
    pub commitment: CommitmentUse,
    /// Original correction target and its invoicing status.
    pub correction: Correction,
    /// Source purchase coverage intent, not derived from cost values.
    pub purchase: PurchaseIntent,
    /// Source price determination for this charge.
    pub pricing: PricingMechanism,
}

/// Original FOCUS files and independently declared source event facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeEvidence {
    /// Explicit generator availability scope, not a global assertion.
    pub scope: CollectionScope,
    /// Privately byte-bound original tables; clones share their storage.
    pub artifacts: Vec<EvidenceArtifact>,
    /// Independent original event facts associated with exported rows.
    pub charges: Vec<ChargeFact>,
}

/// Closed rule outcomes computed for one original row; cannot be deserialized as proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChargeRowResult {
    location: RowLocation,
    statuses: BTreeMap<String, RuleStatus>,
}
impl ChargeRowResult {
    /// Exact original artifact and logical row.
    #[must_use]
    pub const fn location(&self) -> &RowLocation {
        &self.location
    }
    /// One of the eighteen computed normative leaves.
    #[must_use]
    pub fn status(&self, id: &str) -> Option<RuleStatus> {
        self.statuses.get(id).copied()
    }
}

/// Scoped computed comparisons; supplied provenance is not independent authentication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChargeEvidenceReport {
    scope: CollectionScope,
    outcomes: Vec<LocatedOutcome>,
    rows: Vec<ChargeRowResult>,
}
impl ChargeEvidenceReport {
    /// Source-shape/context diagnostics and closed normative outcomes.
    #[must_use]
    pub fn outcomes(&self) -> &[LocatedOutcome] {
        &self.outcomes
    }
    /// Original per-row results for future closed model integration.
    #[must_use]
    pub fn rows(&self) -> &[ChargeRowResult] {
        &self.rows
    }
}

/// Evaluate eighteen source-dependent charge semantics without claiming broader proof.
#[must_use]
pub fn evaluate(evidence: &ChargeEvidence) -> ChargeEvidenceReport {
    let within_budget = resource_budget(evidence);
    let (shape, index) = if within_budget {
        evidence_shape(evidence)
    } else {
        (RuleStatus::Unknown, BTreeMap::new())
    };
    let mut report = ChargeEvidenceReport {
        scope: evidence.scope.clone(),
        outcomes: vec![outcome(
            "COSTTORCH-ChargeEvidenceShape",
            shape,
            "Source identities, provenance, unique original rows and typed relationships must be valid; resource limits remain unresolved",
            Vec::new(),
        )],
        rows: Vec::new(),
    };
    if !within_budget {
        for id in RULES {
            report.outcomes.push(outcome(
                id,
                RuleStatus::Unknown,
                "Charge evidence exceeds source or computed-row resource limits",
                Vec::new(),
            ));
        }
        return report;
    }
    let mut contexts = RowSummary::default();
    let mut pricing_contexts = RowSummary::default();
    for artifact in &evidence.artifacts {
        for row in 0..artifact.table().rows.len() {
            let location = RowLocation {
                artifact: artifact.identity().clone(),
                row: row + 1,
            };
            let fact = index
                .get(&(artifact.identity(), row + 1))
                .map(|position| &evidence.charges[*position]);
            let context = if shape == RuleStatus::Passed {
                fact.map_or(RuleStatus::Unknown, |fact| {
                    context_status(artifact.table(), row, fact)
                })
            } else {
                RuleStatus::Unknown
            };
            contexts.record(context, &location.artifact, location.row);
            let pricing_context = if context == RuleStatus::Passed {
                fact.map_or(RuleStatus::Unknown, |fact| {
                    if artifact.table().value(row, "PricingCategory").is_none() {
                        RuleStatus::Unknown
                    } else if artifact.table().is_null(row, "PricingCategory") {
                        RuleStatus::NotApplicable
                    } else {
                        pricing_basis_status(fact)
                    }
                })
            } else {
                RuleStatus::Unknown
            };
            pricing_contexts.record(pricing_context, &location.artifact, location.row);
            let statuses = RULES
                .into_iter()
                .map(|id| {
                    let status = if context == RuleStatus::Passed {
                        fact.map_or(RuleStatus::Unknown, |fact| {
                            row_status(artifact.table(), row, fact, id)
                        })
                    } else {
                        RuleStatus::Unknown
                    };
                    (id.to_owned(), status)
                })
                .collect();
            report.rows.push(ChargeRowResult { location, statuses });
        }
    }
    report.outcomes.push(contexts.finish("COSTTORCH-ChargeEvidenceContext", "Original provider, issuer, account, event, category, periods and currencies must match source facts; a mismatch does not become a different normative pricing or allocation violation", RuleStatus::Unknown));
    report.outcomes.push(pricing_contexts.finish("COSTTORCH-ChargePricingMechanism", "Pricing facts must cover the original account, currency and charge interval; overlapping commitment and variable/other mechanisms remain unresolved without an authoritative precedence", RuleStatus::Unknown));
    for id in RULES {
        let mut summary = RowSummary::default();
        for row in &report.rows {
            if let Some(status) = row.status(id) {
                summary.record(status, &row.location.artifact, row.location.row);
            }
        }
        report.outcomes.push(summary.finish(id, "Compare the applicable source event semantics with the original exported value; unrelated cases are inapplicable and missing facts remain unknown", RuleStatus::Unknown));
    }
    report
}

pub(crate) const RULES: [&str; 18] = [
    "CAU-AllocatedMethodDetails-C-005-C",
    "CAU-AllocatedMethodId-C-004-C",
    "CAU-AllocatedMethodId-C-005-C",
    "CAU-AllocatedResourceId-C-004-C",
    "CAU-AllocatedResourceId-C-005-C",
    "CAU-AllocatedResourceId-C-006-C",
    "CAU-AllocatedTags-C-003-C",
    "CAU-AvailabilityZone-C-003-C",
    "CAU-CapacityReservationId-C-004-C",
    "CAU-ChargeClass-C-003-C",
    "CAU-ChargeClass-C-004-C",
    "CAU-CommitmentDiscountId-C-004-C",
    "CAU-CommitmentDiscountId-C-005-C",
    "CAU-PricingCategory-C-008-C",
    "CAU-PricingCategory-C-009-C",
    "CAU-PricingCategory-C-010-C",
    "CAU-PricingCategory-C-011-C",
    "CAU-PricingCurrencyEffectiveCost-C-005-M",
];
fn combine(values: impl IntoIterator<Item = RuleStatus>) -> RuleStatus {
    strongest(values).unwrap_or(RuleStatus::Unknown)
}
fn identity(value: &ChargeIdentity) -> bool {
    [
        &value.provider,
        &value.invoice_issuer,
        &value.billing_account_id,
        &value.event_id,
    ]
    .into_iter()
    .all(|text| !text.trim().is_empty())
}
fn instant(value: &str) -> RuleStatus {
    if value.len() > 65_536 {
        RuleStatus::Unknown
    } else {
        checked(timestamp(value).is_some())
    }
}
const fn price_basis(value: &PricingMechanism) -> Option<&PricingBasis> {
    match value {
        PricingMechanism::Unknown {} => None,
        PricingMechanism::PredeterminedAgreement { basis }
        | PricingMechanism::ProviderVariableWithoutNotice { basis }
        | PricingMechanism::OtherNamedModel { basis } => Some(basis),
    }
}
fn relation_valid(value: &ChargeRelation) -> bool {
    match value {
        ChargeRelation::Related { id } => !id.trim().is_empty(),
        _ => true,
    }
}
fn fact_shape(fact: &ChargeFact) -> RuleStatus {
    let mut checks = vec![
        checked(
            identity(&fact.source)
                && document(&fact.document)
                && !fact.billing_currency.trim().is_empty()
                && fact
                    .pricing_currency
                    .as_ref()
                    .is_none_or(|value| !value.trim().is_empty())
                && fact
                    .source_id_column
                    .as_ref()
                    .is_none_or(|column| column.starts_with("x_") && column.len() > 2),
        ),
        interval(&fact.billing_period),
        interval(&fact.charge_period),
        checked(
            relation_valid(&fact.availability_zone) && relation_valid(&fact.capacity_reservation),
        ),
    ];
    match &fact.allocation {
        SplitAllocation::Allocated {
            origin,
            method_id,
            target_id,
        } => checks.push(checked(
            identity(origin) && !method_id.trim().is_empty() && !target_id.trim().is_empty(),
        )),
        SplitAllocation::Unallocated { origin, method_id } => {
            checks.push(checked(identity(origin) && !method_id.trim().is_empty()));
        }
        _ => {}
    }
    match &fact.commitment {
        CommitmentUse::Purchase { discount_id } => checks.push(checked(
            !discount_id.trim().is_empty() && fact.kind == ChargeKind::Purchase,
        )),
        CommitmentUse::AppliedDiscount { discount_id }
        | CommitmentUse::RelatedWithoutCoverage { discount_id } => {
            checks.push(checked(!discount_id.trim().is_empty()));
        }
        _ => {}
    }
    if let Correction::Adjustment {
        target,
        billing_period,
        invoice,
        occurred_at,
    } = &fact.correction
    {
        checks.extend([checked(identity(target)), interval(billing_period)]);
        if let Some(value) = occurred_at {
            checks.push(instant(value));
        }
        if let OriginalInvoice::Issued {
            key,
            document: source,
            issued_at,
        } = invoice.as_ref()
        {
            checks.push(checked(
                document(source)
                    && !key.invoice_id.trim().is_empty()
                    && !key.billing_currency.trim().is_empty()
                    && (key.issuer.as_str(), key.billing_account_id.as_str())
                        == (
                            target.invoice_issuer.as_str(),
                            target.billing_account_id.as_str(),
                        ),
            ));
            if let Some(value) = issued_at {
                checks.push(instant(value));
            }
        }
    }
    match &fact.purchase {
        PurchaseIntent::NotPurchase {} => checks.push(checked(fact.kind != ChargeKind::Purchase)),
        PurchaseIntent::CurrentUse {} => checks.push(checked(fact.kind == ChargeKind::Purchase)),
        PurchaseIntent::Prepaid { covered_periods } => {
            checks.push(checked(
                fact.kind == ChargeKind::Purchase && !covered_periods.is_empty(),
            ));
            checks.extend(covered_periods.iter().map(interval));
        }
        PurchaseIntent::PreviousUsage { source_charges } => checks.push(checked(
            fact.kind == ChargeKind::Purchase
                && !source_charges.is_empty()
                && source_charges.iter().all(identity),
        )),
        PurchaseIntent::Unknown {} => {}
    }
    if let Some(basis) = price_basis(&fact.pricing) {
        checks.extend([
            checked(
                !basis.id.trim().is_empty()
                    && !basis.provider.trim().is_empty()
                    && !basis.billing_account_id.trim().is_empty()
                    && !basis.pricing_currency.trim().is_empty()
                    && document(&basis.document),
            ),
            interval(&basis.validity),
        ]);
    }
    combine(checks)
}

type FactIndex<'a> = BTreeMap<(&'a super::invoice_evidence::ArtifactIdentity, usize), usize>;
fn evidence_shape(evidence: &ChargeEvidence) -> (RuleStatus, FactIndex<'_>) {
    let mut checks = vec![checked(
        !evidence.scope.generator_id.trim().is_empty()
            && !evidence.scope.scope_id.trim().is_empty()
            && !evidence.artifacts.is_empty(),
    )];
    let artifacts: BTreeMap<_, _> = evidence
        .artifacts
        .iter()
        .map(|artifact| (artifact.identity(), artifact))
        .collect();
    checks.push(checked(artifacts.len() == evidence.artifacts.len()));
    checks.extend(
        evidence
            .artifacts
            .iter()
            .map(|artifact| super::artifact_shape(artifact.table()).status),
    );
    let mut index = BTreeMap::new();
    for (position, fact) in evidence.charges.iter().enumerate() {
        checks.push(checked(
            index
                .insert((&fact.location.artifact, fact.location.row), position)
                .is_none()
                && artifacts
                    .get(&fact.location.artifact)
                    .is_some_and(|artifact| {
                        fact.location.row > 0 && fact.location.row <= artifact.table().rows.len()
                    }),
        ));
        checks.push(fact_shape(fact));
    }
    (combine(checks), index)
}
fn context_status(table: &DatasetTable, row: usize, fact: &ChargeFact) -> RuleStatus {
    let kind = match fact.kind {
        ChargeKind::Usage => "Usage",
        ChargeKind::Purchase => "Purchase",
        ChargeKind::Tax => "Tax",
        ChargeKind::Credit => "Credit",
        ChargeKind::Adjustment => "Adjustment",
    };
    let mut checks = vec![
        text_equal(table, row, "ServiceProviderName", &fact.source.provider),
        text_equal(table, row, "InvoiceIssuerName", &fact.source.invoice_issuer),
        text_equal(
            table,
            row,
            "BillingAccountId",
            &fact.source.billing_account_id,
        ),
        text_equal(table, row, "BillingCurrency", &fact.billing_currency),
        text_equal(table, row, "ChargeCategory", kind),
    ];
    if let Some(column) = &fact.source_id_column {
        checks.push(text_equal(table, row, column, &fact.source.event_id));
    }
    if let Some(currency) = &fact.pricing_currency {
        checks.push(text_equal(table, row, "PricingCurrency", currency));
    }
    for (column, expected) in [
        ("BillingPeriodStart", &fact.billing_period.start),
        ("BillingPeriodEnd", &fact.billing_period.end),
        ("ChargePeriodStart", &fact.charge_period.start),
        ("ChargePeriodEnd", &fact.charge_period.end),
    ] {
        checks.push(timestamp_match(table, row, column, expected));
    }
    combine(checks)
}
fn conditional_null(
    table: &DatasetTable,
    row: usize,
    column: &str,
    applies: Option<bool>,
    required_null: bool,
) -> RuleStatus {
    match applies {
        Some(true) => null_status(table, row, column, required_null),
        Some(false) => RuleStatus::NotApplicable,
        None => RuleStatus::Unknown,
    }
}
const fn absent(value: &ChargeRelation) -> Option<bool> {
    match value {
        ChargeRelation::Unknown {} => None,
        ChargeRelation::None {} => Some(true),
        ChargeRelation::Related { .. } => Some(false),
    }
}
fn row_status(table: &DatasetTable, row: usize, fact: &ChargeFact, id: &str) -> RuleStatus {
    let split = match fact.allocation {
        SplitAllocation::Unknown {} => None,
        SplitAllocation::NotSplit {} => Some(false),
        _ => Some(true),
    };
    let commitment = match fact.commitment {
        CommitmentUse::Unknown {} => None,
        CommitmentUse::None {} => Some(false),
        _ => Some(true),
    };
    match id {
        "CAU-AllocatedMethodDetails-C-005-C" => conditional_null(
            table,
            row,
            "AllocatedMethodDetails",
            split.map(|value| !value),
            true,
        ),
        "CAU-AllocatedMethodId-C-004-C" => conditional_null(
            table,
            row,
            "AllocatedMethodId",
            split.map(|value| !value),
            true,
        ),
        "CAU-AllocatedMethodId-C-005-C" => {
            conditional_null(table, row, "AllocatedMethodId", split, false)
        }
        "CAU-AllocatedResourceId-C-004-C" => conditional_null(
            table,
            row,
            "AllocatedResourceId",
            split.map(|value| !value),
            true,
        ),
        "CAU-AllocatedResourceId-C-005-C" => conditional_null(
            table,
            row,
            "AllocatedResourceId",
            split.map(|_| matches!(fact.allocation, SplitAllocation::Unallocated { .. })),
            true,
        ),
        "CAU-AllocatedResourceId-C-006-C" => conditional_null(
            table,
            row,
            "AllocatedResourceId",
            split.map(|_| matches!(fact.allocation, SplitAllocation::Allocated { .. })),
            false,
        ),
        "CAU-AllocatedTags-C-003-C" => {
            conditional_null(table, row, "AllocatedTags", split.map(|value| !value), true)
        }
        "CAU-AvailabilityZone-C-003-C" => conditional_null(
            table,
            row,
            "AvailabilityZone",
            absent(&fact.availability_zone),
            true,
        ),
        "CAU-CapacityReservationId-C-004-C" => conditional_null(
            table,
            row,
            "CapacityReservationId",
            absent(&fact.capacity_reservation),
            true,
        ),
        "CAU-CommitmentDiscountId-C-004-C" => conditional_null(
            table,
            row,
            "CommitmentDiscountId",
            commitment.map(|value| !value),
            true,
        ),
        "CAU-CommitmentDiscountId-C-005-C" => {
            conditional_null(table, row, "CommitmentDiscountId", commitment, false)
        }
        "CAU-ChargeClass-C-003-C" | "CAU-ChargeClass-C-004-C" => {
            correction_status(table, row, fact, id.ends_with("003-C"))
        }
        "CAU-PricingCurrencyEffectiveCost-C-005-M" => purchase_status(table, row, fact),
        _ => pricing_status(table, row, fact, id),
    }
}
fn correction_status(
    table: &DatasetTable,
    row: usize,
    fact: &ChargeFact,
    require_null: bool,
) -> RuleStatus {
    let applies = match &fact.correction {
        Correction::Unknown {} => None,
        Correction::None {} => Some(require_null),
        Correction::Adjustment {
            billing_period,
            invoice,
            occurred_at,
            ..
        } => {
            let original = (
                timestamp(&billing_period.start),
                timestamp(&billing_period.end),
            );
            let current = (
                timestamp(&fact.billing_period.start),
                timestamp(&fact.billing_period.end),
            );
            if original == current {
                Some(require_null)
            } else if original.1 <= current.0 {
                if require_null {
                    Some(false)
                } else {
                    match invoice.as_ref() {
                        OriginalInvoice::Unknown {} => None,
                        OriginalInvoice::NotInvoiced {} => Some(false),
                        OriginalInvoice::Issued { issued_at, .. } => {
                            match (
                                issued_at.as_deref().and_then(timestamp),
                                occurred_at.as_deref().and_then(timestamp),
                            ) {
                                (Some(issued), Some(occurred)) => match issued.cmp(&occurred) {
                                    Ordering::Less => Some(true),
                                    Ordering::Greater => Some(false),
                                    // Equal recorded instants do not prove event ordering.
                                    Ordering::Equal => None,
                                },
                                _ => None,
                            }
                        }
                    }
                }
            } else {
                None
            }
        }
    };
    conditional_null(table, row, "ChargeClass", applies, require_null)
}
fn pricing_status(table: &DatasetTable, row: usize, fact: &ChargeFact, id: &str) -> RuleStatus {
    if table.value(row, "PricingCategory").is_none() {
        return RuleStatus::Unknown;
    }
    if table.is_null(row, "PricingCategory") {
        return RuleStatus::NotApplicable;
    }
    if pricing_basis_status(fact) != RuleStatus::Passed {
        return RuleStatus::Unknown;
    }
    let applied = matches!(fact.commitment, CommitmentUse::AppliedDiscount { .. });
    let expected = match (&fact.pricing, applied) {
        (_, true) => "Committed",
        (PricingMechanism::PredeterminedAgreement { .. }, false) => "Standard",
        (PricingMechanism::ProviderVariableWithoutNotice { .. }, false) => "Dynamic",
        (PricingMechanism::OtherNamedModel { .. }, false) => "Other",
        (PricingMechanism::Unknown {}, false) => return RuleStatus::Unknown,
    };
    let selected = match id {
        "CAU-PricingCategory-C-008-C" => "Standard",
        "CAU-PricingCategory-C-009-C" => "Committed",
        "CAU-PricingCategory-C-010-C" => "Dynamic",
        "CAU-PricingCategory-C-011-C" => "Other",
        _ => return RuleStatus::Unknown,
    };
    if expected == selected {
        text_equal(table, row, "PricingCategory", expected)
    } else {
        RuleStatus::NotApplicable
    }
}
fn pricing_basis_status(fact: &ChargeFact) -> RuleStatus {
    let Some(basis) = price_basis(&fact.pricing) else {
        return RuleStatus::Unknown;
    };
    let Some(currency) = &fact.pricing_currency else {
        return RuleStatus::Unknown;
    };
    if basis.provider != fact.source.provider
        || basis.billing_account_id != fact.source.billing_account_id
        || &basis.pricing_currency != currency
        || timestamp(&basis.validity.start) > timestamp(&fact.charge_period.start)
        || timestamp(&basis.validity.end) < timestamp(&fact.charge_period.end)
    {
        return RuleStatus::Failed;
    }
    if matches!(fact.commitment, CommitmentUse::Unknown {}) {
        return RuleStatus::Unknown;
    }
    let applied = matches!(fact.commitment, CommitmentUse::AppliedDiscount { .. });
    if applied
        && !matches!(
            fact.pricing,
            PricingMechanism::PredeterminedAgreement { .. }
        )
    {
        return RuleStatus::Unknown;
    }
    RuleStatus::Passed
}
fn purchase_status(table: &DatasetTable, row: usize, fact: &ChargeFact) -> RuleStatus {
    if fact.kind != ChargeKind::Purchase {
        return RuleStatus::NotApplicable;
    }
    match fact.purchase {
        PurchaseIntent::Unknown {} => RuleStatus::Unknown,
        PurchaseIntent::Prepaid { .. } | PurchaseIntent::PreviousUsage { .. } => {
            if fact.pricing_currency.is_none() {
                return RuleStatus::Unknown;
            }
            table
                .value(row, "PricingCurrencyEffectiveCost")
                .and_then(decimal)
                .map_or(RuleStatus::Unknown, |value| checked(value == 0))
        }
        PurchaseIntent::CurrentUse {} | PurchaseIntent::NotPurchase {} => RuleStatus::NotApplicable,
    }
}
fn resource_budget(evidence: &ChargeEvidence) -> bool {
    const LIMIT: usize = 64 * 1024 * 1024;
    let mut result_bytes = 0_usize;
    let mut shape_bytes = evidence
        .scope
        .generator_id
        .len()
        .saturating_add(evidence.scope.scope_id.len());
    if evidence.charges.len() > 100_000 || evidence.artifacts.len() > 100_000 {
        return false;
    }
    for artifact in &evidence.artifacts {
        let Some(bytes) = artifact
            .identity()
            .reference
            .len()
            .checked_add(artifact.identity().sha256.len())
            .and_then(|bytes| bytes.checked_mul(2))
            .and_then(|bytes| bytes.checked_add(4096))
            .and_then(|bytes| bytes.checked_mul(artifact.table().rows.len().max(1)))
            .and_then(|bytes| result_bytes.checked_add(bytes))
        else {
            return false;
        };
        result_bytes = bytes;
        if bytes > LIMIT {
            return false;
        }
        shape_bytes = shape_bytes
            .saturating_add(size_of::<EvidenceArtifact>())
            .saturating_add(artifact.identity().reference.len());
        for value in artifact
            .table()
            .headers
            .iter()
            .chain(artifact.table().rows.iter().flatten())
        {
            shape_bytes = shape_bytes
                .saturating_add(size_of::<String>())
                .saturating_add(value.len());
            if shape_bytes > LIMIT {
                return false;
            }
        }
    }
    let mut source_bytes = 0_usize;
    for fact in &evidence.charges {
        source_bytes = source_bytes.saturating_add(fact_bytes(fact));
        if source_bytes > LIMIT {
            return false;
        }
    }
    true
}
const fn identity_bytes(value: &ChargeIdentity) -> usize {
    value
        .provider
        .len()
        .saturating_add(value.invoice_issuer.len())
        .saturating_add(value.billing_account_id.len())
        .saturating_add(value.event_id.len())
}
const fn document_bytes(value: &EvidenceDocument) -> usize {
    value.reference.len().saturating_add(value.sha256.len())
}
const fn period_bytes(value: &HalfOpenPeriod) -> usize {
    value.start.len().saturating_add(value.end.len())
}
fn fact_bytes(fact: &ChargeFact) -> usize {
    let mut bytes = identity_bytes(&fact.source)
        .saturating_add(document_bytes(&fact.document))
        .saturating_add(period_bytes(&fact.billing_period))
        .saturating_add(period_bytes(&fact.charge_period))
        .saturating_add(fact.billing_currency.len())
        .saturating_add(fact.pricing_currency.as_ref().map_or(0, String::len))
        .saturating_add(fact.source_id_column.as_ref().map_or(0, String::len))
        .saturating_add(fact.location.artifact.reference.len())
        .saturating_add(1024);
    match &fact.allocation {
        SplitAllocation::Allocated {
            origin,
            method_id,
            target_id,
        } => {
            bytes = bytes
                .saturating_add(identity_bytes(origin))
                .saturating_add(method_id.len())
                .saturating_add(target_id.len());
        }
        SplitAllocation::Unallocated { origin, method_id } => {
            bytes = bytes
                .saturating_add(identity_bytes(origin))
                .saturating_add(method_id.len());
        }
        _ => {}
    }
    for relation in [&fact.availability_zone, &fact.capacity_reservation] {
        if let ChargeRelation::Related { id } = relation {
            bytes = bytes.saturating_add(id.len());
        }
    }
    match &fact.commitment {
        CommitmentUse::Purchase { discount_id }
        | CommitmentUse::AppliedDiscount { discount_id }
        | CommitmentUse::RelatedWithoutCoverage { discount_id } => {
            bytes = bytes.saturating_add(discount_id.len());
        }
        _ => {}
    }
    if let Correction::Adjustment {
        target,
        billing_period,
        invoice,
        occurred_at,
    } = &fact.correction
    {
        bytes = bytes
            .saturating_add(identity_bytes(target))
            .saturating_add(period_bytes(billing_period))
            .saturating_add(occurred_at.as_ref().map_or(0, String::len));
        if let OriginalInvoice::Issued {
            key,
            document,
            issued_at,
        } = invoice.as_ref()
        {
            bytes = bytes
                .saturating_add(key.issuer.len())
                .saturating_add(key.billing_account_id.len())
                .saturating_add(key.invoice_id.len())
                .saturating_add(key.billing_currency.len())
                .saturating_add(document_bytes(document))
                .saturating_add(issued_at.as_ref().map_or(0, String::len));
        }
    }
    match &fact.purchase {
        PurchaseIntent::Prepaid { covered_periods } => {
            if covered_periods.len() > 100_000 {
                return usize::MAX;
            }
            for period in covered_periods {
                bytes = bytes
                    .saturating_add(period_bytes(period))
                    .saturating_add(128);
            }
        }
        PurchaseIntent::PreviousUsage { source_charges } => {
            if source_charges.len() > 100_000 {
                return usize::MAX;
            }
            for source in source_charges {
                bytes = bytes
                    .saturating_add(identity_bytes(source))
                    .saturating_add(128);
            }
        }
        _ => {}
    }
    if let Some(basis) = price_basis(&fact.pricing) {
        bytes = bytes
            .saturating_add(basis.id.len())
            .saturating_add(basis.provider.len())
            .saturating_add(basis.billing_account_id.len())
            .saturating_add(period_bytes(&basis.validity))
            .saturating_add(basis.pricing_currency.len())
            .saturating_add(document_bytes(&basis.document));
    }
    bytes
}

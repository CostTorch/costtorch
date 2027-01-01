//! Check supplied provider catalog facts against original FOCUS artifact bytes.
//!
//! These facts are evidence, not another accepted billing format. Their source
//! authenticity and extraction are not independently verified. Stable SKU Price
//! IDs are separate from monetary, temporal and negotiated rate revisions, as
//! required by the pinned FOCUS 1.3 SKU Price ID definition.

use std::collections::{BTreeMap, BTreeSet};

use bigdecimal::BigDecimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::evidence::{
    EvidenceProblems, FactIndex, RowSummary, checked, combine, outcome, resolve, string_matches,
    timestamp, timestamp_match, valid_coverage, valid_document,
};
use super::evidence_decimal::EvidenceNumber::Focus;
use super::invoice_evidence::{
    ArtifactIdentity, Coverage, EvidenceArtifact, EvidenceDocument, LocatedOutcome,
};
use super::{DatasetTable, RuleStatus, formats};

/// A stable price identity is scoped to its service provider.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceKey {
    /// Exact source service provider name.
    pub provider: String,
    /// Stable price identity, excluding amount, currency and validity dates.
    pub sku_price_id: String,
}

/// Declared physical or business dimension; labels alone do not establish units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementDimension {
    /// Base measure is one second.
    Time,
    /// Base measure is one byte.
    Bytes,
    /// Base measure is one CPU core.
    Cores,
    /// Base measure is one GPU.
    Gpus,
    /// Base measure is one input/output operation per second.
    OperationsPerSecond,
    /// Base measure is one bit per second.
    BitsPerSecond,
    /// Base measure is one request.
    Requests,
    /// Base measure is one byte-second.
    ByteTime,
    /// Explicitly named provider dimension, with a documented common base.
    Other(String),
}

/// An independently declared meaning for a source or exported unit label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitDefinition {
    /// Provider namespace in which this unit definition is valid.
    pub provider: String,
    /// Original unit label, preserving case and spacing.
    pub label: String,
    /// Measurement dimension.
    pub dimension: MeasurementDimension,
    /// Positive exact number of base units represented by one labeled unit.
    pub scale_to_base: BigDecimal,
    /// Source declaring this unit meaning.
    pub document: EvidenceDocument,
}

/// A source property and the measurement basis needed to interpret its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceProperty {
    /// A quantitative property before normalization to one pricing unit.
    Numeric {
        /// Exact source measure.
        value: BigDecimal,
        /// Source measurement unit from the provider unit registry.
        source_unit: String,
        /// Positive number of the catalog's pricing units covered by this value.
        per_pricing_quantity: BigDecimal,
        /// Unit explicitly documented for a custom output property. Standard
        /// properties always use the unit defined by FOCUS, independently of this.
        custom_output_unit: Option<String>,
    },
    /// Original qualitative catalog property.
    Text {
        /// Exact original source property text.
        value: String,
    },
    /// Provider-defined boolean property.
    Boolean {
        /// Original provider-defined boolean value.
        value: bool,
    },
    /// Explicitly absent provider-defined property value.
    Null,
}

/// Stable product/pricing facts, independent of changes to monetary rates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSkuPrice {
    /// Stable provider-scoped identity.
    pub key: PriceKey,
    /// Source parent product identity.
    pub sku_id: String,
    /// Service associated with this price.
    pub service_name: String,
    /// Pricing measurement unit, resolved through the provider unit registry.
    pub pricing_unit: String,
    /// Applicable source properties, named by their documented FOCUS mapping.
    pub properties: BTreeMap<String, SourceProperty>,
    /// Whether an unlisted property is known to be inapplicable or unresolved.
    pub property_coverage: Coverage,
    /// Source catalog entry from which stable facts were supplied.
    pub document: EvidenceDocument,
}

/// Inclusive start and exclusive end of one source interval, in exact UTC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HalfOpenPeriod {
    /// Inclusive UTC start.
    pub start: String,
    /// Exclusive UTC end.
    pub end: String,
}

/// A rate's public or negotiated business applicability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RateApplicability {
    /// Published suggested price, exclusive of all discounts.
    PublicList,
    /// Agreed rate inclusive of negotiated discounts, excluding commitment or
    /// other discount classes. Scope is supplied evidence, not inferred from IDs.
    Negotiated {
        /// Exact account covered by this agreement.
        billing_account_id: String,
        /// Contract restriction, when present in the source agreement.
        contract_id: Option<String>,
    },
}

/// One independently supplied currency quote for a unit rate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoneyPerUnit {
    /// Exact nonnegative monetary amount.
    pub amount: BigDecimal,
    /// Source currency of that amount.
    pub currency: String,
    /// Pricing unit for that monetary amount.
    pub unit: String,
}

/// Monetary revision; changing this does not change the stable price identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRateRevision {
    /// Stable catalog entry to which this revision belongs.
    pub price: PriceKey,
    /// Source revision ID, unique within its stable price.
    pub revision_id: String,
    /// Effective source interval.
    pub validity: HalfOpenPeriod,
    /// Public or account/contract-specific negotiated rate.
    pub applicability: RateApplicability,
    /// Explicit original quotes; missing currencies never imply an FX conversion.
    pub quotes: Vec<MoneyPerUnit>,
    /// Source document identifying the rate or agreement.
    pub document: EvidenceDocument,
}

/// Source capability facts for the two conditional price lookup requirements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PricingPolicy {
    /// Provider to which these source capabilities apply.
    pub provider: String,
    /// Whether the provider publishes unit prices excluding all discounts.
    pub publishes_discount_exclusive_unit_prices: Option<bool>,
    /// Whether the provider supports negotiated pricing concepts.
    pub negotiated_pricing: Option<bool>,
    /// Source capability documentation.
    pub document: EvidenceDocument,
}

/// Explicit contracted-rate selection; absence never means no negotiation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContractedRateSelection {
    /// Source confirms no negotiated discount applies, so the list rate is used.
    NoNegotiatedDiscountUsesList {
        /// Selected public rate revision.
        revision_id: String,
    },
    /// Source identifies the applicable negotiated agreement rate.
    Negotiated {
        /// Selected account/contract-specific negotiated revision.
        revision_id: String,
    },
}

/// Source metering/pricing association for one original logical FOCUS row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargePricingFact {
    /// Verified original file identity.
    pub artifact: ArtifactIdentity,
    /// One-based original logical data row, excluding a CSV header.
    pub row: usize,
    /// Stable source catalog association.
    pub price: PriceKey,
    /// Original source account, needed for negotiated agreement applicability.
    pub billing_account_id: String,
    /// Source contract associated with the selected rate, when any.
    pub contract_id: Option<String>,
    /// Source resource association, absent for service-only charges.
    pub resource_id: Option<String>,
    /// Source service associated with this metering or purchase event.
    pub service_name: String,
    /// Effective charge interval, with explicit half-open semantics.
    pub period: HalfOpenPeriod,
    /// Source currency used for billed prices.
    pub billing_currency: String,
    /// Source currency used for pricing-currency prices.
    pub pricing_currency: String,
    /// Applicable public revision, if source lookup evidence is supplied.
    pub list_rate_revision: Option<String>,
    /// Explicit negotiated rate or evidence of no negotiated discount.
    pub contracted_rate: Option<ContractedRateSelection>,
}

/// Catalog facts and charge associations, without modifying billing records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEvidence {
    /// Original artifacts with private byte/hash bindings.
    pub artifacts: Vec<EvidenceArtifact>,
    /// Provider-scoped stable catalog entries.
    pub prices: Vec<SourceSkuPrice>,
    /// Separate time-/agreement-scoped rate revisions.
    pub rates: Vec<SourceRateRevision>,
    /// Explicit provider unit meanings.
    pub units: Vec<UnitDefinition>,
    /// Explicit provider capability facts.
    pub policies: Vec<PricingPolicy>,
    /// Original source charge-to-catalog associations.
    pub charges: Vec<ChargePricingFact>,
}

/// Scoped outcomes, without asserting unobserved provider history or authenticity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEvidenceReport {
    /// Boundary of supplied source evidence and independently checked relationships.
    pub evidence_boundary: String,
    /// Findings with original artifact locations.
    pub outcomes: Vec<LocatedOutcome>,
}

/// Check independently supplied catalog facts against bound original artifacts.
#[must_use]
pub fn evaluate(evidence: &CatalogEvidence) -> CatalogEvidenceReport {
    let (index, shape) = index_evidence(evidence);
    let ready = shape.result.status == RuleStatus::Passed;
    let mut outcomes = vec![shape];
    for id in LOCAL_RULES {
        outcomes.push(if ready {
            evaluate_rows(evidence, &index, id)
        } else {
            outcome(
                id,
                RuleStatus::Unknown,
                "Catalog evidence is inconsistent or cannot be evaluated within resource bounds",
                Vec::new(),
            )
        });
    }
    for id in HISTORY_RULES {
        outcomes.push(outcome(id, RuleStatus::Unknown, "A catalog snapshot cannot establish identifier consistency across complete provider history, accounts or contracts", Vec::new()));
    }
    CatalogEvidenceReport {
        evidence_boundary: "Source catalog facts, unit meanings and coverage are supplied evidence; authenticity and extraction are not independently verified. Outcomes compare those facts with verified original artifact bytes.".to_owned(),
        outcomes,
    }
}

const LOCAL_RULES: &[&str] = &[
    "COSTTORCH-CatalogContext",
    "COSTTORCH-CatalogRateValues",
    "CAU-PricingUnit-C-008-M",
    "CAU-SkuId-C-011-C",
    "CAU-SkuPriceId-C-012-C",
    "CAU-SkuPriceId-C-013-M",
    "CAU-SkuPriceId-C-014-C",
    "CAU-SkuPriceId-C-015-C",
    "CAU-SkuPriceDetails-C-007-M",
    "CAU-SkuPriceDetails-C-008-M",
    "CAU-SkuPriceDetails-C-018-C",
    "CAU-SkuPriceDetails-C-022-C",
    "CAU-ListUnitPrice-C-009-M",
    "CAU-ContractedUnitPrice-C-010-M",
    "CAU-PricingCurrencyListUnitPrice-C-009-M",
    "CAU-PricingCurrencyContractedUnitPrice-C-009-C",
];
const HISTORY_RULES: &[&str] = &[
    "CAU-SkuPriceId-C-009-M",
    "CAU-SkuPriceId-C-010-M",
    "CAU-SkuId-C-008-M",
    "CAU-SkuId-C-009-M",
    "CAU-SkuId-C-010-M",
];

#[derive(Default)]
struct Index {
    prices: BTreeMap<PriceKey, usize>,
    rates: BTreeMap<(PriceKey, String), usize>,
    units: BTreeMap<(String, String), usize>,
    policies: BTreeMap<String, usize>,
    charges: FactIndex,
}

impl EvidenceProblems {
    fn decimal(&mut self, value: &BigDecimal, strictly_positive: bool) {
        if bounded(value) {
            self.require(
                if strictly_positive {
                    value > &BigDecimal::from(0)
                } else {
                    value >= &BigDecimal::from(0)
                },
                "Catalog scales, bases and rates must have valid signs",
            );
        } else {
            self.limited = true;
        }
    }
    fn period(&mut self, period: &HalfOpenPeriod) {
        match period_state(period) {
            RuleStatus::Passed => {}
            RuleStatus::Unknown => self.limited = true,
            _ => self.require(
                false,
                "Source intervals require valid UTC timestamps and a non-reversed half-open interval",
            ),
        }
    }
}

fn nonempty(value: &str) -> bool {
    !value.trim().is_empty()
}
fn valid_key(key: &PriceKey) -> bool {
    nonempty(&key.provider) && nonempty(&key.sku_price_id)
}

fn index_evidence(evidence: &CatalogEvidence) -> (Index, LocatedOutcome) {
    let mut index = Index::default();
    let mut problems = EvidenceProblems::default();
    problems.require(
        !evidence.artifacts.is_empty(),
        "At least one verified artifact is required",
    );
    let artifacts = problems.artifacts(
        &evidence.artifacts,
        "Original artifact identities must be unique",
        "Original artifact headers, rows or transport types are inconsistent",
    );
    for (position, unit) in evidence.units.iter().enumerate() {
        problems.require(
            nonempty(&unit.provider) && nonempty(&unit.label) && valid_document(&unit.document),
            "Unit meanings require explicit provider, label and source documentation",
        );
        if let MeasurementDimension::Other(name) = &unit.dimension {
            problems.require(
                nonempty(name),
                "Custom measurement dimensions must be named",
            );
        }
        problems.require(
            index
                .units
                .insert((unit.provider.clone(), unit.label.clone()), position)
                .is_none(),
            "Provider unit labels must have one unambiguous meaning",
        );
        problems.decimal(&unit.scale_to_base, true);
    }
    for (position, price) in evidence.prices.iter().enumerate() {
        problems.require(
            valid_key(&price.key)
                && nonempty(&price.sku_id)
                && nonempty(&price.service_name)
                && nonempty(&price.pricing_unit)
                && valid_document(&price.document)
                && valid_coverage(&price.property_coverage),
            "Stable catalog entries require explicit identifiers, units, source and coverage",
        );
        problems.require(index.prices.insert(price.key.clone(), position).is_none(), "A stable provider-scoped price has one catalog entry and parent SKU; monetary revisions belong in rates");
        for (name, property) in &price.properties {
            problems.require(nonempty(name), "Property mappings must have a name");
            if let SourceProperty::Numeric {
                value,
                source_unit,
                per_pricing_quantity,
                custom_output_unit,
            } = property
            {
                if !bounded(value) {
                    problems.limited = true;
                }
                problems.decimal(per_pricing_quantity, true);
                problems.require(
                    nonempty(source_unit)
                        && custom_output_unit
                            .as_ref()
                            .is_none_or(|unit| nonempty(unit)),
                    "Numeric property unit references must not be empty",
                );
            }
        }
    }
    for (position, rate) in evidence.rates.iter().enumerate() {
        problems.require(
            index.prices.contains_key(&rate.price)
                && nonempty(&rate.revision_id)
                && valid_document(&rate.document),
            "Rate revisions require a supplied stable price, revision ID and source",
        );
        problems.require(
            index
                .rates
                .insert((rate.price.clone(), rate.revision_id.clone()), position)
                .is_none(),
            "Revision IDs must be unique within a stable price",
        );
        problems.period(&rate.validity);
        if let RateApplicability::Negotiated {
            billing_account_id,
            contract_id,
        } = &rate.applicability
        {
            problems.require(
                nonempty(billing_account_id) && contract_id.as_ref().is_none_or(|id| nonempty(id)),
                "Negotiated rates require explicit account and optional nonempty contract scope",
            );
        }
        let mut currencies = BTreeSet::new();
        problems.require(
            !rate.quotes.is_empty(),
            "A supplied rate revision needs at least one original quote",
        );
        for quote in &rate.quotes {
            problems.require(
                nonempty(&quote.currency)
                    && nonempty(&quote.unit)
                    && currencies.insert(&quote.currency),
                "A rate revision needs distinct nonempty currency quotes with explicit units",
            );
            problems.decimal(&quote.amount, false);
        }
    }
    for (position, policy) in evidence.policies.iter().enumerate() {
        problems.require(
            nonempty(&policy.provider) && valid_document(&policy.document),
            "Pricing capabilities require an explicit provider and source",
        );
        problems.require(
            index
                .policies
                .insert(policy.provider.clone(), position)
                .is_none(),
            "Provider pricing capabilities must be unambiguous",
        );
    }
    for rate in &evidence.rates {
        if let Some(policy) = index
            .policies
            .get(&rate.price.provider)
            .map(|position| &evidence.policies[*position])
        {
            let capability = match rate.applicability {
                RateApplicability::PublicList => policy.publishes_discount_exclusive_unit_prices,
                RateApplicability::Negotiated { .. } => policy.negotiated_pricing,
            };
            problems.require(capability != Some(false), "Supplied source rates contradict an explicitly unsupported provider pricing capability");
        }
    }
    index.charges = problems.rows(
        &artifacts,
        evidence
            .charges
            .iter()
            .map(|fact| (&fact.artifact, fact.row)),
        "A source charge row must have one pricing association",
        "Charge pricing facts must reference a verified original logical row",
    );
    for fact in &evidence.charges {
        problems.require(
            nonempty(&fact.billing_account_id)
                && nonempty(&fact.service_name)
                && nonempty(&fact.billing_currency)
                && nonempty(&fact.pricing_currency)
                && fact.contract_id.as_ref().is_none_or(|id| nonempty(id))
                && fact.resource_id.as_ref().is_none_or(|id| nonempty(id)),
            "Source charge identities and monetary currencies must be explicit",
        );
        problems.period(&fact.period);
        if let Some(price) = index
            .prices
            .get(&fact.price)
            .map(|position| &evidence.prices[*position])
        {
            problems.require(
                price.service_name == fact.service_name,
                "Source charge and price service associations contradict each other",
            );
        } else {
            problems.require(
                false,
                "Source charge price associations require a supplied catalog entry",
            );
        }
        if let Some(revision) = &fact.list_rate_revision {
            check_selection(evidence, &index, fact, revision, false, &mut problems);
        }
        if let Some(selection) = &fact.contracted_rate {
            let (revision, negotiated) = match selection {
                ContractedRateSelection::NoNegotiatedDiscountUsesList { revision_id } => {
                    (revision_id, false)
                }
                ContractedRateSelection::Negotiated { revision_id } => (revision_id, true),
            };
            check_selection(evidence, &index, fact, revision, negotiated, &mut problems);
        }
    }
    let shape = problems.finish(
        "COSTTORCH-CatalogEvidenceShape",
        "Evidence consistency exceeds the exact-arithmetic or decoder resource budget",
        "Original artifact bindings and supplied catalog references are consistent",
    );
    (index, shape)
}

fn check_selection(
    evidence: &CatalogEvidence,
    index: &Index,
    fact: &ChargePricingFact,
    revision: &str,
    negotiated: bool,
    problems: &mut EvidenceProblems,
) {
    let Some(rate) = index
        .rates
        .get(&(fact.price.clone(), revision.to_owned()))
        .map(|position| &evidence.rates[*position])
    else {
        problems.require(
            false,
            "Selected rate revisions must resolve within the source provider and stable price",
        );
        return;
    };
    let applicable = match &rate.applicability {
        RateApplicability::PublicList => !negotiated,
        RateApplicability::Negotiated {
            billing_account_id,
            contract_id,
        } => {
            negotiated
                && billing_account_id == &fact.billing_account_id
                && contract_id
                    .as_ref()
                    .is_none_or(|id| fact.contract_id.as_ref() == Some(id))
        }
    };
    problems.require(
        applicable,
        "The selected public/negotiated rate contradicts the source account or contract scope",
    );
    if period_state(&rate.validity) == RuleStatus::Passed
        && period_state(&fact.period) == RuleStatus::Passed
    {
        problems.require(
            timestamp(&rate.validity.start) <= timestamp(&fact.period.start)
                && timestamp(&fact.period.end) <= timestamp(&rate.validity.end),
            "The selected rate revision does not cover the source charge interval",
        );
    }
}

pub(super) fn period_state(period: &HalfOpenPeriod) -> RuleStatus {
    if period.start.len() > 65_536 || period.end.len() > 65_536 {
        return RuleStatus::Unknown;
    }
    match (timestamp(&period.start), timestamp(&period.end)) {
        (Some(start), Some(end)) => checked(start <= end),
        _ => RuleStatus::Failed,
    }
}
pub(super) fn bounded(value: &BigDecimal) -> bool {
    Focus.fits(value)
}
fn product(values: &[&BigDecimal]) -> Option<BigDecimal> {
    let mut result = BigDecimal::from(1);
    for value in values {
        if !bounded(value) {
            return None;
        }
        result *= *value;
        if !bounded(&result) {
            return None;
        }
    }
    Some(result)
}
pub(crate) fn decimal(raw: &str) -> Option<BigDecimal> {
    Focus.parse(raw)
}
fn evaluate_rows(evidence: &CatalogEvidence, index: &Index, id: &str) -> LocatedOutcome {
    let mut summary = RowSummary::default();
    summary.scan(&evidence.artifacts, |artifact, row| {
        row_status(evidence, index, artifact, row, id)
    });
    summary.finish(id, "Compare original rows with the supplied source price, applicable revision, unit meaning and property basis; absent evidence remains unknown", RuleStatus::NotApplicable)
}

fn unit<'a>(
    evidence: &'a CatalogEvidence,
    index: &Index,
    provider: &str,
    label: &str,
) -> Option<&'a UnitDefinition> {
    index
        .units
        .get(&(provider.to_owned(), label.to_owned()))
        .map(|position| &evidence.units[*position])
}
fn equal_units(
    evidence: &CatalogEvidence,
    index: &Index,
    provider: &str,
    left: &str,
    right: &str,
) -> RuleStatus {
    match (
        unit(evidence, index, provider, left),
        unit(evidence, index, provider, right),
    ) {
        (Some(left), Some(right)) => {
            checked(left.dimension == right.dimension && left.scale_to_base == right.scale_to_base)
        }
        _ => RuleStatus::Unknown,
    }
}
fn price_matches(table: &DatasetTable, row: usize, fact: &ChargePricingFact) -> bool {
    string_matches(table, row, "ServiceProviderName", &fact.price.provider)
        && string_matches(table, row, "SkuPriceId", &fact.price.sku_price_id)
}
fn context_status(table: &DatasetTable, row: usize, fact: &ChargePricingFact) -> RuleStatus {
    let account = if table.is_null(row, "BillingAccountId") {
        RuleStatus::Unknown
    } else {
        checked(string_matches(
            table,
            row,
            "BillingAccountId",
            &fact.billing_account_id,
        ))
    };
    let resource = fact.resource_id.as_ref().map_or_else(
        || checked(table.is_null(row, "ResourceId")),
        |expected| {
            table
                .value(row, "ResourceId")
                .map_or(RuleStatus::Unknown, |actual| checked(actual == expected))
        },
    );
    combine(
        [account, resource].into_iter().chain(
            [
                ("ChargePeriodStart", &fact.period.start),
                ("ChargePeriodEnd", &fact.period.end),
            ]
            .map(|(column, expected)| timestamp_match(table, row, column, expected)),
        ),
    )
}

fn row_status(
    evidence: &CatalogEvidence,
    index: &Index,
    artifact: &EvidenceArtifact,
    row: usize,
    id: &str,
) -> RuleStatus {
    let Some(fact) = index.charges.get(&evidence.charges, artifact, row) else {
        return RuleStatus::Unknown;
    };
    let table = artifact.table();
    let price = &evidence.prices[index.prices[&fact.price]];
    if id == "COSTTORCH-CatalogContext" {
        return context_status(table, row, fact);
    }
    if context_status(table, row, fact) != RuleStatus::Passed {
        return RuleStatus::Unknown;
    }
    if id == "CAU-SkuId-C-011-C" || id == "CAU-SkuPriceId-C-012-C" {
        if !matches!(
            table.value(row, "ChargeCategory"),
            Some("Usage" | "Purchase")
        ) {
            return RuleStatus::NotApplicable;
        }
        return checked(
            price_matches(table, row, fact)
                && string_matches(table, row, "SkuId", &price.sku_id)
                && string_matches(table, row, "ServiceName", &fact.service_name)
                && fact
                    .resource_id
                    .as_ref()
                    .is_none_or(|resource| string_matches(table, row, "ResourceId", resource)),
        );
    }
    if id == "CAU-SkuPriceId-C-013-M" {
        return if table.is_null(row, "SkuPriceId") {
            RuleStatus::NotApplicable
        } else {
            checked(price_matches(table, row, fact))
        };
    }
    if id == "CAU-PricingUnit-C-008-M" {
        if table.is_null(row, "PricingUnit") {
            return RuleStatus::NotApplicable;
        }
        if !price_matches(table, row, fact) {
            return RuleStatus::Failed;
        }
        return table
            .value(row, "PricingUnit")
            .map_or(RuleStatus::Unknown, |label| {
                equal_units(
                    evidence,
                    index,
                    &fact.price.provider,
                    label,
                    &price.pricing_unit,
                )
            });
    }
    if id.starts_with("CAU-SkuPriceDetails-") {
        return property_status(evidence, index, table, row, fact, price, id);
    }
    if id == "COSTTORCH-CatalogRateValues" {
        if !price_matches(table, row, fact) {
            return RuleStatus::Failed;
        }
        return combine(
            [
                ("ListUnitPrice", false, false),
                ("ContractedUnitPrice", true, false),
                ("PricingCurrencyListUnitPrice", false, true),
                ("PricingCurrencyContractedUnitPrice", true, true),
            ]
            .map(|(column, contracted, pricing_currency)| {
                if table.is_null(row, column) {
                    RuleStatus::NotApplicable
                } else {
                    rate_status(
                        evidence,
                        index,
                        table,
                        row,
                        fact,
                        price,
                        column,
                        contracted,
                        pricing_currency,
                        true,
                    )
                }
            }),
        );
    }
    let contracted = matches!(
        id,
        "CAU-SkuPriceId-C-015-C"
            | "CAU-ContractedUnitPrice-C-010-M"
            | "CAU-PricingCurrencyContractedUnitPrice-C-009-C"
    );
    if matches!(id, "CAU-SkuPriceId-C-014-C" | "CAU-SkuPriceId-C-015-C") {
        if table.is_null(row, "SkuPriceId") {
            return RuleStatus::NotApplicable;
        }
        let capability = index
            .policies
            .get(&fact.price.provider)
            .and_then(|position| {
                let policy = &evidence.policies[*position];
                if contracted {
                    policy.negotiated_pricing
                } else {
                    policy.publishes_discount_exclusive_unit_prices
                }
            });
        match capability {
            Some(false) => return RuleStatus::NotApplicable,
            None => return RuleStatus::Unknown,
            Some(true) => {}
        }
    }
    let pricing_currency = id.starts_with("CAU-PricingCurrency");
    let column = match (contracted, pricing_currency) {
        (false, false) => "ListUnitPrice",
        (true, false) => "ContractedUnitPrice",
        (false, true) => "PricingCurrencyListUnitPrice",
        (true, true) => "PricingCurrencyContractedUnitPrice",
    };
    if table.is_null(row, column) {
        return RuleStatus::NotApplicable;
    }
    if !price_matches(table, row, fact) {
        return RuleStatus::Failed;
    }
    rate_status(
        evidence,
        index,
        table,
        row,
        fact,
        price,
        column,
        contracted,
        pricing_currency,
        id.starts_with("CAU-SkuPriceId-"),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "Explicit evidence and original-row context for one monetary comparison"
)]
fn rate_status(
    evidence: &CatalogEvidence,
    index: &Index,
    table: &DatasetTable,
    row: usize,
    fact: &ChargePricingFact,
    price: &SourceSkuPrice,
    column: &str,
    contracted: bool,
    pricing_currency: bool,
    verify_amount: bool,
) -> RuleStatus {
    if context_status(table, row, fact) != RuleStatus::Passed {
        return RuleStatus::Unknown;
    }
    let revision = if contracted {
        fact.contracted_rate
            .as_ref()
            .map(|selection| match selection {
                ContractedRateSelection::NoNegotiatedDiscountUsesList { revision_id }
                | ContractedRateSelection::Negotiated { revision_id } => revision_id,
            })
    } else {
        fact.list_rate_revision.as_ref()
    };
    let Some(rate) = revision
        .and_then(|revision| index.rates.get(&(fact.price.clone(), revision.clone())))
        .map(|position| &evidence.rates[*position])
    else {
        return RuleStatus::Unknown;
    };
    let (currency_column, currency) = if pricing_currency {
        ("PricingCurrency", &fact.pricing_currency)
    } else {
        ("BillingCurrency", &fact.billing_currency)
    };
    if !string_matches(table, row, currency_column, currency) {
        return RuleStatus::Failed;
    }
    let Some(quote) = rate.quotes.iter().find(|quote| &quote.currency == currency) else {
        return RuleStatus::Unknown;
    };
    let units = combine([
        equal_units(
            evidence,
            index,
            &fact.price.provider,
            &quote.unit,
            &price.pricing_unit,
        ),
        table
            .value(row, "PricingUnit")
            .map_or(RuleStatus::Unknown, |label| {
                equal_units(evidence, index, &fact.price.provider, label, &quote.unit)
            }),
    ]);
    if units != RuleStatus::Passed {
        return if verify_amount {
            units
        } else {
            RuleStatus::Unknown
        };
    }
    table
        .value(row, column)
        .and_then(decimal)
        .map_or(RuleStatus::Unknown, |amount| {
            if amount == quote.amount {
                RuleStatus::Passed
            } else if verify_amount {
                RuleStatus::Failed
            } else {
                RuleStatus::Unknown
            }
        })
}

fn standard_property_unit(name: &str) -> Option<(MeasurementDimension, BigDecimal)> {
    match name {
        "CoreCount" => Some((MeasurementDimension::Cores, 1.into())),
        "GpuCount" => Some((MeasurementDimension::Gpus, 1.into())),
        "DiskMaxIops" | "NetworkMaxIops" => {
            Some((MeasurementDimension::OperationsPerSecond, 1.into()))
        }
        "DiskSpace" | "MemorySize" => Some((MeasurementDimension::Bytes, 1_073_741_824_u64.into())),
        "NetworkMaxThroughput" => Some((MeasurementDimension::BitsPerSecond, 1_000_000.into())),
        _ => None,
    }
}
fn property_status(
    evidence: &CatalogEvidence,
    index: &Index,
    table: &DatasetTable,
    row: usize,
    fact: &ChargePricingFact,
    price: &SourceSkuPrice,
    id: &str,
) -> RuleStatus {
    if table.is_null(row, "SkuPriceDetails") {
        return RuleStatus::NotApplicable;
    }
    if !price_matches(table, row, fact) {
        return RuleStatus::Failed;
    }
    let Some(raw) = table.value(row, "SkuPriceDetails") else {
        return RuleStatus::Unknown;
    };
    let Ok(value) = formats::parse_json(raw) else {
        return RuleStatus::Unknown;
    };
    let Some(properties) = value.as_object() else {
        return RuleStatus::Unknown;
    };
    combine(properties.iter().map(|(name, value)| {
        let Some(source) = price.properties.get(name) else {
            return if matches!(price.property_coverage, Coverage::Complete { .. }) {
                RuleStatus::Failed
            } else {
                RuleStatus::Unknown
            };
        };
        if id == "CAU-SkuPriceDetails-C-008-M" {
            return RuleStatus::Passed;
        }
        if id == "CAU-SkuPriceDetails-C-007-M" && !matches!(source, SourceProperty::Numeric { .. })
        {
            return checked(match source {
                SourceProperty::Text { value: original } => value.as_str() == Some(original),
                SourceProperty::Boolean { value: original } => value.as_bool() == Some(*original),
                SourceProperty::Null => value.is_null(),
                SourceProperty::Numeric { .. } => false,
            });
        }
        if !value.is_number() {
            return if id == "CAU-SkuPriceDetails-C-007-M" {
                RuleStatus::Failed
            } else {
                RuleStatus::NotApplicable
            };
        }
        if id == "CAU-SkuPriceDetails-C-022-C" && name.starts_with("x_") {
            return RuleStatus::NotApplicable;
        }
        let basis = table
            .value(row, "PricingUnit")
            .map_or(RuleStatus::Unknown, |label| {
                equal_units(
                    evidence,
                    index,
                    &fact.price.provider,
                    label,
                    &price.pricing_unit,
                )
            });
        if basis != RuleStatus::Passed {
            return basis;
        }
        numeric_property(evidence, index, &fact.price.provider, name, value, source)
    }))
}
fn numeric_property(
    evidence: &CatalogEvidence,
    index: &Index,
    provider: &str,
    name: &str,
    value: &Value,
    source: &SourceProperty,
) -> RuleStatus {
    let SourceProperty::Numeric {
        value: expected,
        source_unit,
        per_pricing_quantity,
        custom_output_unit,
    } = source
    else {
        return RuleStatus::Failed;
    };
    let Some(original) = unit(evidence, index, provider, source_unit) else {
        return RuleStatus::Unknown;
    };
    let target = standard_property_unit(name).or_else(|| {
        custom_output_unit
            .as_ref()
            .and_then(|label| unit(evidence, index, provider, label))
            .map(|unit| (unit.dimension.clone(), unit.scale_to_base.clone()))
    });
    let Some((dimension, scale)) = target else {
        return RuleStatus::Unknown;
    };
    if original.dimension != dimension {
        return RuleStatus::Failed;
    }
    let Some(actual) = decimal(&value.to_string()) else {
        return RuleStatus::Unknown;
    };
    match (
        product(&[&actual, per_pricing_quantity, &scale]),
        product(&[expected, &original.scale_to_base]),
    ) {
        (Some(actual), Some(expected)) => checked(actual == expected),
        _ => RuleStatus::Unknown,
    }
}

/// Closed catalog leaf outcomes created only from verified artifact bindings.
pub(crate) type ArtifactCatalogRules = super::evidence::ArtifactRules;

pub(crate) fn resolved_rules(
    evidence: &CatalogEvidence,
    _report: &CatalogEvidenceReport,
) -> BTreeMap<ArtifactIdentity, ArtifactCatalogRules> {
    let (index, shape) = index_evidence(evidence);
    let rules: Vec<_> = LOCAL_RULES
        .iter()
        .copied()
        .filter(|id| id.starts_with("CAU-"))
        .collect();
    resolve(&evidence.artifacts, &rules, |artifact, row, id| {
        if shape.result.status != RuleStatus::Passed {
            return RuleStatus::Unknown;
        }
        row_status(evidence, &index, artifact, row, id)
    })
}

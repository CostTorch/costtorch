//! Explicit metric semantics; exact arithmetic is not sufficient for valid sums.

use crate::{
    FocusDataset,
    dimension::{QuerySpec, QuerySpecValidationError, ValidatedTimeRange},
};
use serde::Serialize;

/// Meaning of a numeric result, independent of its field spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    /// Additive monetary amount in one known currency.
    Money,
    /// Additive quantity in one known unit.
    Quantity,
    /// Exact number of input records (allocated outputs are record equivalents).
    Count,
    /// Non-additive price; no automatic sum or unweighted average is valid.
    UnitPrice,
    /// Non-additive ratio; requires a defined numerator and denominator.
    Percentage,
}

/// Safe default aggregation, when a metric has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricAggregation {
    /// Sum observed exact values; an entirely missing input remains NULL.
    Sum,
    /// Count records without coercing missing monetary values to zero.
    Count,
}

/// Versioned semantics for a known numeric metric.
#[derive(Debug, Clone, Serialize)]
pub struct MetricDefinition {
    /// Canonical query/result name.
    pub name: String,
    /// Numeric interpretation.
    pub kind: MetricKind,
    /// Safe default, or none when explicit aggregation semantics are required.
    pub aggregation: Option<MetricAggregation>,
    /// Currency prerequisite, if monetary.
    pub currency_column: Option<String>,
    /// Compatible-unit prerequisite, if a quantity.
    pub unit_column: Option<String>,
    /// Datasets in which this metric is available.
    pub datasets: Vec<FocusDataset>,
    /// Whether calendar comparison is defined for the default aggregation.
    pub supports_comparison: bool,
    /// Whether exact allocation is defined for the default aggregation.
    pub supports_allocation: bool,
    /// Missing additive values stay missing; partial sums require disclosure.
    pub null_behavior: String,
}

pub use crate::decimal::postgres_numeric_representable;

/// Whether every JSON number fits exact `PostgreSQL` `JSONB` numeric storage.
/// Parsed source JSON is depth-bounded by serde before this traversal.
pub fn postgres_json_representable(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Number(number) => {
            number.as_str().parse::<crate::decimal::PgDecimal>().is_ok()
        }
        serde_json::Value::Array(values) => values.iter().all(postgres_json_representable),
        serde_json::Value::Object(object) => object.values().all(postgres_json_representable),
        _ => true,
    }
}

/// Registry contract version included in calculation evidence.
pub const METRIC_REGISTRY_VERSION: &str = "1";

// Each metric is registered once, in schema display order. A measure carries
// only its required column: currency for amounts/prices, unit for quantities.
#[derive(Clone, Copy)]
enum Measure {
    Count,
    Money(&'static str),
    Quantity(&'static str),
    UnitPrice(&'static str),
    Percentage,
}

struct Metric(&'static str, Measure, &'static [FocusDataset]);

const METRICS: &[Metric] = {
    use FocusDataset::{BillingPeriod, ContractCommitment, CostAndUsage, InvoiceDetail};
    use Measure::{Count, Money, Percentage, Quantity, UnitPrice};
    const USAGE: &[FocusDataset] = &[CostAndUsage];
    const CONTRACT: &[FocusDataset] = &[ContractCommitment];
    const ALL: &[FocusDataset] = &[
        CostAndUsage,
        InvoiceDetail,
        ContractCommitment,
        BillingPeriod,
    ];

    const BILLING_COST: Measure = Money("billing_currency");
    const PRICING_COST: Measure = Money("pricing_currency");
    const BILLING_PRICE: Measure = UnitPrice("billing_currency");
    const PRICING_PRICE: Measure = UnitPrice("pricing_currency");

    &[
        Metric("count", Count, ALL),
        Metric("effective_cost", BILLING_COST, USAGE),
        Metric("billed_cost", BILLING_COST, &[CostAndUsage, InvoiceDetail]),
        Metric("list_cost", BILLING_COST, USAGE),
        Metric("contracted_cost", BILLING_COST, USAGE),
        Metric("public_on_demand_cost", BILLING_COST, USAGE),
        Metric("pricing_currency_effective_cost", PRICING_COST, USAGE),
        Metric(
            "payment_currency_billed_cost",
            Money("payment_currency"),
            &[InvoiceDetail],
        ),
        Metric("commitment_cost", BILLING_COST, CONTRACT),
        Metric("contract_commitment_cost", BILLING_COST, CONTRACT),
        Metric(
            "pricing_currency_contract_commitment_cost",
            PRICING_COST,
            CONTRACT,
        ),
        Metric("consumed_quantity", Quantity("consumed_unit"), USAGE),
        Metric("pricing_quantity", Quantity("pricing_unit"), USAGE),
        Metric(
            "commitment_discount_quantity",
            Quantity("commitment_discount_unit"),
            USAGE,
        ),
        Metric("commitment_quantity", Quantity("commitment_unit"), CONTRACT),
        Metric(
            "contract_commitment_quantity",
            Quantity("contract_commitment_unit"),
            CONTRACT,
        ),
        Metric("list_unit_price", BILLING_PRICE, USAGE),
        Metric("contracted_unit_price", BILLING_PRICE, USAGE),
        Metric("effective_unit_price", BILLING_PRICE, USAGE),
        Metric("public_on_demand_unit_price", BILLING_PRICE, USAGE),
        Metric("pricing_currency_list_unit_price", PRICING_PRICE, USAGE),
        Metric(
            "pricing_currency_contracted_unit_price",
            PRICING_PRICE,
            USAGE,
        ),
        Metric(
            "contract_commitment_discount_percentage",
            Percentage,
            CONTRACT,
        ),
        Metric(
            "contract_commitment_payment_upfront_percentage",
            Percentage,
            CONTRACT,
        ),
    ]
};

impl Metric {
    fn definition(&self) -> MetricDefinition {
        let Self(name, measure, datasets) = *self;
        let (kind, currency, unit) = match measure {
            Measure::Count => (MetricKind::Count, None, None),
            Measure::Money(c) => (MetricKind::Money, Some(c), None),
            Measure::Quantity(u) => (MetricKind::Quantity, None, Some(u)),
            Measure::UnitPrice(c) => (MetricKind::UnitPrice, Some(c), Some("pricing_unit")),
            Measure::Percentage => (MetricKind::Percentage, None, None),
        };
        let aggregation = match kind {
            MetricKind::Money | MetricKind::Quantity => Some(MetricAggregation::Sum),
            MetricKind::Count => Some(MetricAggregation::Count),
            MetricKind::UnitPrice | MetricKind::Percentage => None,
        };
        MetricDefinition {
            name: name.to_owned(),
            kind,
            aggregation,
            currency_column: currency.map(str::to_owned),
            unit_column: unit.map(str::to_owned),
            datasets: datasets.to_vec(),
            supports_comparison: aggregation.is_some(),
            supports_allocation: aggregation.is_some(),
            null_behavior: "preserve_missing; disclose_partial_coverage".to_string(),
        }
    }
}

fn lookup(name: &str) -> Option<&'static Metric> {
    METRICS
        .iter()
        .find(|Metric(canonical, ..)| canonical.eq_ignore_ascii_case(name))
}

/// All metrics discoverable through the schema API, including unsupported defaults.
pub fn metric_definitions() -> Vec<MetricDefinition> {
    METRICS.iter().map(Metric::definition).collect()
}

/// Resolve a known metric case-insensitively without inferring meaning from spelling.
pub fn metric_definition(name: &str) -> Option<MetricDefinition> {
    lookup(name).map(Metric::definition)
}

fn result_metric(name: &str) -> Option<&'static Metric> {
    let base = ["_delta_pct", "_previous", "_delta"]
        .into_iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(name);
    lookup(base)
}

/// Whether a result field must be transmitted as an exact decimal string.
pub fn exact_decimal_result(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    result_metric(&name).is_some_and(|Metric(_, measure, _)| {
        !matches!(measure, Measure::Count) || name.ends_with("_delta_pct")
    })
}

/// A canonical request whose bounds and safe default metric semantics are proven.
#[derive(Debug, Clone)]
pub struct ValidatedQuerySpec {
    spec: QuerySpec,
    time_range: ValidatedTimeRange,
}

impl ValidatedQuerySpec {
    /// Borrow the canonical wire request for compilation.
    pub const fn spec(&self) -> &QuerySpec {
        &self.spec
    }
    /// Consume this boundary value, retaining its canonical names.
    pub fn into_spec(self) -> QuerySpec {
        self.spec
    }
    /// Parsed, ordered calendar window.
    pub const fn time_range(&self) -> ValidatedTimeRange {
        self.time_range
    }
}

/// A request cannot be given safe canonical metric semantics.
#[derive(Debug, thiserror::Error)]
pub enum MetricRequestError {
    /// Invalid dates, limits, comparison, or request complexity.
    #[error("{0}")]
    Bounds(#[from] QuerySpecValidationError),
    /// An unknown metric is not treated as an arbitrary SUM expression.
    #[error("Unknown metric '{0}'")]
    Unknown(String),
    /// Prices and ratios require explicit aggregation and comparable denominators.
    #[error(
        "Metric '{0}' has no safe additive aggregation; prices and ratios require explicit comparable denominators"
    )]
    NonAdditive(String),
    /// Case aliases cannot request the same output twice.
    #[error("Metric '{0}' was requested more than once")]
    Duplicate(String),
}

impl TryFrom<QuerySpec> for ValidatedQuerySpec {
    type Error = MetricRequestError;
    fn try_from(mut spec: QuerySpec) -> Result<Self, Self::Error> {
        let time_range = spec.validate_bounds()?;
        let mut names = std::collections::BTreeSet::new();
        for name in &mut spec.metrics {
            let definition =
                metric_definition(name).ok_or_else(|| MetricRequestError::Unknown(name.clone()))?;
            if definition.aggregation.is_none() && !spec.distinct {
                return Err(MetricRequestError::NonAdditive(name.clone()));
            }
            *name = definition.name;
            if !names.insert(name.clone()) {
                return Err(MetricRequestError::Duplicate(name.clone()));
            }
        }
        if let Some(comparison) = &mut spec.comparison {
            for name in &mut comparison.metrics {
                *name = name.to_ascii_lowercase();
            }
        }
        for sort in &mut spec.sort {
            let lower = sort.column.to_ascii_lowercase();
            if result_metric(&lower).is_some() {
                sort.column = lower;
            }
        }
        Ok(Self { spec, time_range })
    }
}

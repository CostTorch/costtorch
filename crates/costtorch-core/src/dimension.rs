//! Query, dimension, comparison, and sort types.
//!
//! A dimension defines a grouping. A built-in dimension maps to a FOCUS
//! column. A tag dimension reads `tags`. A custom dimension applies ordered
//! matching rules.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::allocation::AllocationDefinition;

/// Direct Cost and Usage groupings. Allocated service is a second view of
/// the same charge, not a shared-cost calculation or a fallback for service.
pub fn cost_attribution_column(name: &str) -> Option<&'static str> {
    match name {
        "service" => Some("service_name"),
        "allocated_service" => Some("allocated_service_name"),
        "principal_id" => Some("principal_id"),
        "credential_id" => Some("credential_id"),
        _ => None,
    }
}

/// Requester evidence is not an analytical field. `PostgreSQL` also accepts
/// the table name as a whole-row reference, which would include that evidence.
pub const fn private_cost_field(name: &str) -> bool {
    name.eq_ignore_ascii_case("requester_details") || name.eq_ignore_ascii_case("cost_lines")
}

/// A named grouping definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dimension {
    /// Unique dimension name, such as `service` or `tag:environment`.
    pub name: String,
    /// Human-readable label.
    pub label: String,
    /// The kind of dimension.
    #[serde(rename = "type")]
    pub dim_type: DimensionType,
    /// SQL expression for a built-in or tag dimension.
    #[serde(default)]
    pub expression: Option<String>,
    /// Rules for custom dimensions (ordered list, first match wins).
    #[serde(default)]
    pub rules: Vec<DimensionRule>,
    /// Default value when no rule matches.
    #[serde(default = "default_fallback", alias = "default")]
    pub fallback: String,
    /// Shared-cost allocation executed for allocation dimensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocation: Option<AllocationDefinition>,
    /// Monotonic persisted definition revision.
    #[serde(default = "default_revision")]
    pub revision: i64,
    /// Canonical definition hash used by plan/apply clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_hash: Option<String>,
}

/// The kind of dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DimensionType {
    /// Maps directly to a FOCUS column.
    Builtin,
    /// Extracts a value from the tags JSONB column.
    Tag,
    /// Uses matching rules to compute a value.
    Custom,
    /// Distributes identified shared spend across a base grouping dimension.
    Allocation,
}

/// A single matching rule for a custom dimension.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DimensionRule {
    /// Conditions that must all match (AND).
    #[serde(default, alias = "when")]
    pub conditions: Vec<RuleCondition>,
    /// Dimension value when the conditions match.
    #[serde(default, alias = "then")]
    pub value: String,
    /// Optional column or tag that supplies the result value.
    #[serde(default)]
    pub value_from: Option<String>,
    /// Optional regex extraction spec to derive the dimension value from a column.
    #[serde(default)]
    pub extract: Option<ExtractSpec>,
}

/// Regular-expression extraction for a dimension value.
///
/// # No-match semantics
///
/// When a condition matches but the expression has no capture, `PostgreSQL`
/// returns `NULL`. The rule fallback does not replace this null value.
///
/// An out-of-range capture group also returns `NULL`. Add a matching
/// [`RuleOp::Regex`] condition when a no-match value must use the fallback.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractSpec {
    /// Column or tag expression to extract from.
    pub column: String,
    /// Regular-expression pattern.
    pub pattern: String,
    /// Capture group index (1-based; compiler enforces `>= 1`).
    pub group: usize,
}

/// A single condition within a dimension rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleCondition {
    /// Column or tag expression to match against.
    /// For example, `service_name`, `tag:team`, or `region`.
    #[serde(alias = "field")]
    pub column: String,
    /// Match operator.
    pub op: RuleOp,
    /// Value(s) to match against.
    pub value: serde_json::Value,
}

/// Operators for dimension rule conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleOp {
    /// Exact equality.
    Eq,
    /// Inequality.
    Neq,
    /// Membership in an array of values.
    In,
    /// Exclusion from an array of values.
    NotIn,
    /// SQL `LIKE` pattern matching.
    Like,
    /// String-prefix matching.
    StartsWith,
    /// String-suffix matching.
    EndsWith,
    /// Substring matching.
    Contains,
    /// Match absent values.
    IsNull,
    /// Match present values.
    IsNotNull,
    /// Regular-expression matching.
    Regex,
}

/// The query specification that the API accepts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuerySpec {
    /// Dimension names to group by.
    pub dimensions: Vec<String>,
    /// Metrics to aggregate.
    #[serde(default = "default_metrics")]
    pub metrics: Vec<String>,
    /// Optional filter tree.
    #[serde(default)]
    pub filters: Option<FilterTree>,
    /// Time range.
    pub time_range: TimeRange,
    /// Sort specification.
    #[serde(default)]
    pub sort: Vec<SortSpec>,
    /// Maximum number of rows to return.
    #[serde(default = "default_limit")]
    pub limit: u64,
    /// Whether to include a time-series breakdown.
    #[serde(default)]
    pub include_time_series: bool,
    /// When true and no metrics requested, use SELECT DISTINCT instead of GROUP BY.
    #[serde(default)]
    pub distinct: bool,
    /// Optional calendar-period comparison.
    ///
    /// Each compared metric adds `_previous`, `_delta`, and `_delta_pct`
    /// fields to the result.
    #[serde(default)]
    pub comparison: Option<ComparisonSpec>,
}

/// Largest row limit accepted at the HTTP query boundary.
///
/// The explorer exports up to 10,000 rows, so this cap preserves its existing
/// request while preventing accidentally unbounded result sets.
pub const MAX_QUERY_LIMIT: u64 = 10_000;

/// A malformed or unsafe-to-execute [`QuerySpec`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QuerySpecValidationError {
    /// Filter depth/cardinality or field-list complexity exceeds admitted bounds.
    #[error("query exceeds dimension, metric, sort, or filter complexity budgets")]
    InvalidComplexity,
    /// A time-range endpoint is not a `YYYY-MM-DD` calendar date.
    #[error("invalid time_range.{field} date: '{value}'")]
    InvalidDate {
        /// Name of the invalid time-range endpoint.
        field: &'static str,
        /// Original malformed date text.
        value: String,
    },
    /// The inclusive start must precede the exclusive end.
    #[error("time_range.start must be before time_range.end")]
    InvalidTimeRange,
    /// Query limits are bounded to protect the database and response size.
    #[error("limit must be between 1 and {MAX_QUERY_LIMIT}")]
    InvalidLimit,
    /// Comparison offsets must identify an earlier period.
    #[error("comparison.offset_periods must be at least 1")]
    InvalidComparisonOffset,
}

impl QuerySpec {
    /// Validate external query bounds before compilation, comparison shifting,
    /// or database work.
    ///
    /// # Errors
    ///
    /// Returns [`QuerySpecValidationError`] for malformed/reversed dates,
    /// out-of-range limits, or a zero comparison offset.
    pub fn validate(&self) -> Result<(), QuerySpecValidationError> {
        self.validate_bounds().map(|_| ())
    }

    pub(crate) fn validate_bounds(&self) -> Result<ValidatedTimeRange, QuerySpecValidationError> {
        let time_range = ValidatedTimeRange::try_from(&self.time_range)?;
        if self.dimensions.len() > 16
            || self.metrics.len() > 16
            || self.sort.len() > 16
            || self
                .dimensions
                .iter()
                .chain(&self.metrics)
                .any(|name| name.len() > 128)
            || self.sort.iter().any(|sort| sort.column.len() > 128)
            || self
                .filters
                .as_ref()
                .is_some_and(|filter| !filter.within_budget())
        {
            return Err(QuerySpecValidationError::InvalidComplexity);
        }
        if !(1..=MAX_QUERY_LIMIT).contains(&self.limit) {
            return Err(QuerySpecValidationError::InvalidLimit);
        }
        if self
            .comparison
            .as_ref()
            .is_some_and(|comparison| comparison.offset_periods == 0)
        {
            return Err(QuerySpecValidationError::InvalidComparisonOffset);
        }
        Ok(time_range)
    }
}

fn parse_query_date(value: &str) -> Option<NaiveDate> {
    if value.len() != 10
        || !value.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
    {
        return None;
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .filter(|date| chrono::Datelike::year(date) >= 1)
}

// ── Period-over-period comparison ─────────────────────────────────────

/// A calendar-period comparison for a query.
///
/// The comparison shifts the time range by whole calendar periods.
/// `billing_period_start` remains the time key. An empty object selects the
/// previous calendar month.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ComparisonSpec {
    /// Calendar unit for the shift. The default is one calendar month.
    pub period: ComparisonPeriod,
    /// Number of earlier periods. The default is `1`; validation rejects zero.
    pub offset_periods: u32,
    /// Metrics to compare.
    ///
    /// An empty list selects all requested FOCUS cost metrics.
    pub metrics: Vec<String>,
}

/// Calendar period unit for a [`ComparisonSpec`] shift.
///
/// `serde` uses lowercase values, such as `"month"` and `"year"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComparisonPeriod {
    /// Shift by calendar days.
    Day,
    /// Shift by seven-day calendar periods.
    Week,
    #[default]
    /// Shift by calendar months.
    Month,
    /// Shift by three-month calendar quarters.
    Quarter,
    /// Shift by calendar years.
    Year,
}

impl Default for ComparisonSpec {
    fn default() -> Self {
        Self {
            period: ComparisonPeriod::Month,
            offset_periods: 1,
            metrics: Vec::new(),
        }
    }
}

/// Shorthand for filters (avoid importing `FilterTree` via a different path).
pub use crate::filter::FilterTree;

/// Time range specification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeRange {
    /// Inclusive start date in `YYYY-MM-DD` format.
    pub start: String,
    /// Exclusive end date in `YYYY-MM-DD` format.
    pub end: String,
    /// Granularity of time buckets.
    pub granularity: Granularity,
}

/// A parsed, ordered [`TimeRange`] safe for internal calendar arithmetic.
///
/// Construct this only through [`TryFrom`], which proves both endpoints are
/// valid `YYYY-MM-DD` dates and that the inclusive start precedes the exclusive
/// end. Internal query code can then consume dates without reparsing strings or
/// relying on caller discipline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedTimeRange {
    start: NaiveDate,
    end: NaiveDate,
    granularity: Granularity,
}

impl ValidatedTimeRange {
    /// Parsed inclusive start date.
    pub const fn start(self) -> NaiveDate {
        self.start
    }

    /// Parsed exclusive end date.
    pub const fn end(self) -> NaiveDate {
        self.end
    }

    /// Requested result-bucket granularity.
    pub const fn granularity(self) -> Granularity {
        self.granularity
    }
}

impl TryFrom<&TimeRange> for ValidatedTimeRange {
    type Error = QuerySpecValidationError;

    fn try_from(value: &TimeRange) -> Result<Self, Self::Error> {
        let start = parse_query_date(&value.start).ok_or_else(|| {
            QuerySpecValidationError::InvalidDate {
                field: "start",
                value: value.start.clone(),
            }
        })?;
        let end =
            parse_query_date(&value.end).ok_or_else(|| QuerySpecValidationError::InvalidDate {
                field: "end",
                value: value.end.clone(),
            })?;
        if start >= end {
            return Err(QuerySpecValidationError::InvalidTimeRange);
        }

        Ok(Self {
            start,
            end,
            granularity: value.granularity,
        })
    }
}

/// Time granularity for grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Granularity {
    /// One result bucket per hour.
    Hourly,
    /// One result bucket per calendar day.
    Daily,
    /// One result bucket per calendar week.
    Weekly,
    /// One result bucket per calendar month.
    Monthly,
}

/// Sort specification for query results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SortSpec {
    /// Result column or metric to order by.
    pub column: String,
    /// Requested ordering direction.
    #[serde(default = "default_sort_dir")]
    pub direction: SortDirection,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortDirection {
    /// Lowest values first.
    Asc,
    /// Highest values first.
    Desc,
}

fn default_fallback() -> String {
    "Other".to_string()
}

const fn default_revision() -> i64 {
    1
}

fn default_metrics() -> Vec<String> {
    vec!["effective_cost".to_string()]
}

const fn default_limit() -> u64 {
    100
}

const fn default_sort_dir() -> SortDirection {
    SortDirection::Desc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_old_dimension_rule_parses_unchanged() {
        let json = serde_json::json!({
            "conditions": [{"column": "service_name", "op": "eq", "value": "ec2"}],
            "value": "compute"
        });
        let rule: DimensionRule = serde_json::from_value(json).expect("old rule must parse");
        assert_eq!(rule.value, "compute");
        assert_eq!(rule.conditions.len(), 1);
        assert!(rule.value_from.is_none(), "value_from must default to None");
        assert!(rule.extract.is_none(), "extract must default to None");
    }

    #[test]
    fn test_rule_with_value_from() {
        let json = serde_json::json!({
            "conditions": [],
            "value": "x",
            "value_from": "tag:team"
        });
        let rule: DimensionRule =
            serde_json::from_value(json).expect("rule with value_from must parse");
        assert_eq!(rule.value_from.as_deref(), Some("tag:team"));
    }

    #[test]
    fn test_rule_with_extract() {
        let json = serde_json::json!({
            "conditions": [],
            "value": "x",
            "extract": {"column": "resource_id", "pattern": "^i-(.*)", "group": 1}
        });
        let rule: DimensionRule =
            serde_json::from_value(json).expect("rule with extract must parse");
        let extract = rule.extract.expect("extract present");
        assert_eq!(extract.column, "resource_id");
        assert_eq!(extract.pattern, "^i-(.*)");
        assert_eq!(extract.group, 1);
    }

    #[test]
    fn test_rule_op_is_null_is_not_null_regex_serialize_snake_case() {
        for (op, expected) in [
            (RuleOp::IsNull, "is_null"),
            (RuleOp::IsNotNull, "is_not_null"),
            (RuleOp::Regex, "regex"),
        ] {
            let s = serde_json::to_string(&op).expect("serialize");
            assert_eq!(s, format!("\"{expected}\""), "serialize {op:?}");
            let back: RuleOp = serde_json::from_str(&s).expect("deserialize");
            assert_eq!(back, op, "round-trip {op:?}");
        }
    }

    #[test]
    fn query_spec_validation_rejects_invalid_ranges_and_limits() {
        for (start, end, limit) in [
            ("not-a-date", "2024-10-01", 100),
            ("2024-9-01", "2024-10-01", 100),
            ("+2024-09-01", "2024-10-01", 100),
            ("2024-09-01", "still-not-a-date", 100),
            ("2024-10-01", "2024-09-01", 100),
            ("2024-09-01", "2024-09-01", 100),
            ("2024-09-01", "2024-10-01", 0),
            ("2024-09-01", "2024-10-01", MAX_QUERY_LIMIT + 1),
        ] {
            let spec = QuerySpec {
                dimensions: vec![],
                metrics: vec![],
                filters: None,
                time_range: TimeRange {
                    start: start.to_string(),
                    end: end.to_string(),
                    granularity: Granularity::Monthly,
                },
                sort: vec![],
                limit,
                include_time_series: false,
                distinct: false,
                comparison: None,
            };
            assert!(spec.validate().is_err(), "accepted {start}..{end}, {limit}");
        }
    }

    #[test]
    fn query_spec_validation_accepts_explorer_limit_and_calendar_dates() {
        let spec = QuerySpec {
            dimensions: vec![],
            metrics: vec![],
            filters: None,
            time_range: TimeRange {
                start: "2024-09-01".to_string(),
                end: "2024-10-01".to_string(),
                granularity: Granularity::Monthly,
            },
            sort: vec![],
            limit: MAX_QUERY_LIMIT,
            include_time_series: false,
            distinct: false,
            comparison: None,
        };
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn query_spec_validation_rejects_timestamp_bounds() {
        let mut spec = QuerySpec {
            dimensions: vec![],
            metrics: vec![],
            filters: None,
            time_range: TimeRange {
                start: "2024-09-01T00:00:00Z".to_string(),
                end: "2024-10-01".to_string(),
                granularity: Granularity::Monthly,
            },
            sort: vec![],
            limit: MAX_QUERY_LIMIT,
            include_time_series: false,
            distinct: false,
            comparison: None,
        };
        assert!(spec.validate().is_err());

        spec.time_range.start = "2024-09-01".to_string();
        spec.time_range.end = "2024-10-01T00:00:00+01:00".to_string();
        assert!(spec.validate().is_err());
    }
}

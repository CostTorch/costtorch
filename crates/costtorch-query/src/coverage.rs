//! Input completeness observations, distinct from provider semantic confidence.

use serde::Serialize;
use serde_json::Value;

use crate::{MetricCoverageQuery, QueryError, executor::DenominationScope};

/// Observed completeness of one numeric input column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricCoverageStatus {
    /// No input rows matched the scope.
    Empty,
    /// Every matching row has an observed finite value.
    Complete,
    /// Some, but not all, matching rows have an observed value.
    Partial,
    /// Matching rows exist, but no value is observed.
    Missing,
}

/// Full filtered-input counts; completeness is not semantic certification.
#[derive(Debug, Clone, Serialize)]
pub struct MetricCoverage {
    /// Requested canonical metric.
    pub metric: String,
    /// Input record count as an exact integer string.
    pub input_rows: String,
    /// Non-null value count as an exact integer string.
    pub observed_rows: String,
    /// Completeness of the observed input column.
    pub status: MetricCoverageStatus,
    /// False until a versioned provider profile proves the requested meaning.
    pub provider_semantics_verified: bool,
}

/// Rows and input-completeness evidence from a single calculation snapshot.
#[derive(Debug)]
pub struct ExecutedQuery {
    /// Bounded exact result rows.
    pub rows: Vec<serde_json::Map<String, Value>>,
    /// Full input coverage before grouping and truncation.
    pub coverage: Vec<MetricCoverage>,
}

/// Parse a metric-coverage JSON observation, enforcing single-denomination scope
/// and rejecting non-finite numeric inputs without requiring database access.
pub fn parse_metric_coverage(
    value: &Value,
    coverage: &MetricCoverageQuery,
    denominations: &mut DenominationScope,
) -> Result<Vec<MetricCoverage>, QueryError> {
    let input = count(value, "input_rows")?;
    if input > 0 {
        for (index, column) in coverage.currency_columns.iter().enumerate() {
            let non_null = count(value, &format!("currency_non_null_count_{index}"))?;
            let blank = count(value, &format!("currency_blank_count_{index}"))?;
            let sample = value
                .get(format!("currency_sample_{index}"))
                .and_then(Value::as_str)
                .filter(|_| blank == 0 && non_null == 1);
            denominations.record_optional(column, sample)?;
        }
    }
    let mut observations = Vec::with_capacity(coverage.metrics.len());
    for (index, metric) in coverage.metrics.iter().enumerate() {
        let observed = count(value, &format!("observed_{index}"))?;
        let invalid = count(value, &format!("invalid_{index}"))?;
        if invalid > 0 {
            return Err(QueryError::UnsupportedCalculation(
                "Calculation contains non-finite numeric input; repair the source data".to_string(),
            ));
        }
        let status = if input == 0 {
            MetricCoverageStatus::Empty
        } else if observed == input {
            MetricCoverageStatus::Complete
        } else if observed == 0 {
            MetricCoverageStatus::Missing
        } else {
            MetricCoverageStatus::Partial
        };
        observations.push(MetricCoverage {
            metric: metric.clone(),
            input_rows: input.to_string(),
            observed_rows: observed.to_string(),
            status,
            provider_semantics_verified: false,
        });
    }
    Ok(observations)
}

fn count(value: &Value, field: &str) -> Result<i64, QueryError> {
    value
        .get(field)
        .and_then(Value::as_i64)
        .filter(|count| *count >= 0)
        .ok_or_else(|| {
            QueryError::CalculationInvariant("Coverage query omitted a valid count".to_string())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_query() -> MetricCoverageQuery {
        MetricCoverageQuery {
            sql: String::new(),
            params: Vec::new(),
            metrics: vec!["effective_cost".to_owned(), "billed_cost".to_owned()],
            currency_columns: vec!["billing_currency".to_owned()],
        }
    }

    #[test]
    fn classifies_complete_partial_missing_and_empty_coverage() {
        let query = sample_query();
        let mut scope = DenominationScope::default();
        let rows = parse_metric_coverage(
            &json!({
                "input_rows": 10,
                "currency_non_null_count_0": 1,
                "currency_blank_count_0": 0,
                "currency_sample_0": "USD",
                "observed_0": 10,
                "invalid_0": 0,
                "observed_1": 4,
                "invalid_1": 0,
            }),
            &query,
            &mut scope,
        )
        .unwrap();
        assert_eq!(rows[0].status, MetricCoverageStatus::Complete);
        assert_eq!(rows[1].status, MetricCoverageStatus::Partial);
        assert!(!rows[0].provider_semantics_verified);
        assert_eq!(
            scope.map().get("billing_currency").map(String::as_str),
            Some("USD")
        );

        let missing = parse_metric_coverage(
            &json!({
                "input_rows": 5,
                "currency_non_null_count_0": 1,
                "currency_blank_count_0": 0,
                "currency_sample_0": "USD",
                "observed_0": 0,
                "invalid_0": 0,
                "observed_1": 5,
                "invalid_1": 0,
            }),
            &query,
            &mut scope,
        )
        .unwrap();
        assert_eq!(missing[0].status, MetricCoverageStatus::Missing);

        // Empty input produces Empty status without requiring a currency sample.
        let mut empty_scope = DenominationScope::default();
        let empty = parse_metric_coverage(
            &json!({
                "input_rows": 0,
                "observed_0": 0,
                "invalid_0": 0,
                "observed_1": 0,
                "invalid_1": 0,
            }),
            &query,
            &mut empty_scope,
        )
        .unwrap();
        assert_eq!(empty[0].status, MetricCoverageStatus::Empty);
        assert!(empty_scope.map().is_empty());
    }

    #[test]
    fn rejects_non_finite_values_mixed_currencies_and_missing_counts() {
        let query = sample_query();
        let mut scope = DenominationScope::default();

        assert!(matches!(
            parse_metric_coverage(
                &json!({
                    "input_rows": 3,
                    "currency_non_null_count_0": 1,
                    "currency_blank_count_0": 0,
                    "currency_sample_0": "USD",
                    "observed_0": 3,
                    "invalid_0": 1,
                    "observed_1": 3,
                    "invalid_1": 0,
                }),
                &query,
                &mut scope,
            ),
            Err(QueryError::UnsupportedCalculation(_))
        ));

        for (distinct, blank, sample) in [(2, 0, "USD"), (1, 1, "USD"), (1, 0, "\t")] {
            let mut bad_currency_scope = DenominationScope::default();
            let result = parse_metric_coverage(
                &json!({
                    "input_rows": 3,
                    "currency_non_null_count_0": distinct,
                    "currency_blank_count_0": blank,
                    "currency_sample_0": sample,
                    "observed_0": 3,
                    "invalid_0": 0,
                    "observed_1": 3,
                    "invalid_1": 0,
                }),
                &query,
                &mut bad_currency_scope,
            );
            assert!(matches!(result, Err(QueryError::CurrencyScopeRequired(_))));
            assert!(bad_currency_scope.map().is_empty());
        }

        let mut missing_field_scope = DenominationScope::default();
        assert!(matches!(
            parse_metric_coverage(&json!({}), &query, &mut missing_field_scope),
            Err(QueryError::CalculationInvariant(_))
        ));
    }
}

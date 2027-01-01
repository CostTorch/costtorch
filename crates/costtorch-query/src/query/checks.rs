//! Denomination preconditions and single-pass scope coverage queries.

use crate::query::{CurrencyCheck, MetricCoverageQuery, QueryParam};

/// Include dimension expressions so their bind parameters remain typed and used.
pub(super) fn scope_dimensions(expressions: &[String]) -> String {
    use std::fmt::Write;
    let mut dimensions = String::new();
    for (index, expression) in expressions.iter().enumerate() {
        write!(dimensions, ", {expression} AS scope_dim_{index}").expect("writing to a String");
    }
    dimensions
}

/// Build per-column denomination checks for callers that inspect `currency_checks` directly.
pub(super) fn currency_checks(
    columns: &[String],
    table: &str,
    predicate: &str,
    dimensions: &str,
    params: &[QueryParam],
) -> Vec<CurrencyCheck> {
    columns
        .iter()
        .map(|column| CurrencyCheck {
            column: (*column).clone(),
            sql: format!(
                "SELECT DISTINCT scope_currency FROM (SELECT {column} AS scope_currency{dimensions} FROM {table} WHERE {predicate}) currency_scope LIMIT 2"
            ),
            params: params.to_vec(),
        })
        .collect()
}

/// Build one bounded full-scope aggregate checking both metric completeness and denominations.
pub(super) fn metric_coverage_query(
    metrics: &[String],
    currency_columns: Vec<String>,
    table: &str,
    predicate: &str,
    dimensions: &str,
    params: &[QueryParam],
) -> MetricCoverageQuery {
    let mut input = vec![format!("1 AS scope_record{dimensions}")];
    let mut aggregates = vec!["COUNT(*) AS input_rows".to_string()];
    for (index, metric) in metrics.iter().enumerate() {
        if metric == "count" {
            aggregates.push(format!("COUNT(*) AS observed_{index}"));
            aggregates.push(format!("0::bigint AS invalid_{index}"));
        } else {
            input.push(format!("{metric} AS scope_metric_{index}"));
            aggregates.push(format!("COUNT(scope_metric_{index}) AS observed_{index}"));
            aggregates.push(format!(
                "COUNT(*) FILTER (WHERE scope_metric_{index}::text IN ('NaN', 'Infinity', '-Infinity')) AS invalid_{index}"
            ));
        }
    }
    for (index, column) in currency_columns.iter().enumerate() {
        input.push(format!("{column} AS scope_currency_{index}"));
        aggregates.push(format!(
            "COUNT(DISTINCT scope_currency_{index}) AS currency_non_null_count_{index}"
        ));
        aggregates.push(format!(
            "COUNT(*) FILTER (WHERE scope_currency_{index} IS NULL OR btrim(scope_currency_{index}) = '') AS currency_blank_count_{index}"
        ));
        aggregates.push(format!(
            "MIN(scope_currency_{index}) AS currency_sample_{index}"
        ));
    }
    MetricCoverageQuery {
        sql: format!(
            "SELECT to_json(coverage) FROM (SELECT {} FROM (SELECT {} FROM {table} WHERE {predicate}) input_scope) coverage",
            aggregates.join(", "),
            input.join(", ")
        ),
        params: params.to_vec(),
        metrics: metrics.to_vec(),
        currency_columns,
    }
}

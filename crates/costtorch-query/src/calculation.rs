//! Shared calculation assembly for all dataset query entry points.

use crate::{
    ExecutedQuery, MetricCoverage, MetricCoverageStatus, QueryError, QuerySession,
    executor::INPUT_ROW_LIMIT, merge_dimensions,
};
use costtorch_core::dimension::{ComparisonSpec, Dimension, DimensionType, QuerySpec};
use costtorch_core::metric::{ValidatedQuerySpec, metric_definition};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::time::Duration;

/// Exact bounded results and input-completeness evidence.
#[derive(Debug, serde::Serialize)]
pub struct CalculationResult {
    /// Dataset table that was queried.
    pub table: String,
    /// Canonical query actually executed.
    pub query: QuerySpec,
    /// Exact rows keyed by dimension and metric name.
    pub rows: Vec<Map<String, Value>>,
    /// Number of returned current-window rows.
    pub row_count: usize,
    /// Current full-input completeness before grouping and limits.
    pub coverage: Vec<MetricCoverage>,
    /// Comparison-window completeness, independently observed before limits.
    pub comparison_coverage: Vec<MetricCoverage>,
}

/// Calculate queries and comparisons with definitions and data in one snapshot.
///
/// Sort and LIMIT select current-window rows. The comparison input is complete
/// within the execution budget; exceeding it fails instead of returning partial deltas.
///
/// # Errors
/// Returns request, definition, denomination, input-quality, execution, or budget errors.
pub async fn calculate(
    pool: &PgPool,
    spec: QuerySpec,
    definitions: Vec<Dimension>,
    table: &str,
    timeout: Duration,
) -> Result<CalculationResult, QueryError> {
    let validated = ValidatedQuerySpec::try_from(spec)?;
    let mut session = QuerySession::begin(pool, timeout).await?;
    let stored = session.load_stored_dimensions().await?;
    let definitions = merge_dimensions(definitions, stored);
    let result = calculate_validated(&mut session, validated, &definitions, table).await?;
    session.finish().await?;
    Ok(result)
}

/// Calculate against explicit definitions in a caller-owned snapshot.
///
/// # Errors
/// Returns the same validation, currency and execution errors as [`calculate`].
pub async fn calculate_in_session(
    session: &mut QuerySession,
    spec: QuerySpec,
    definitions: &[Dimension],
    table: &str,
) -> Result<CalculationResult, QueryError> {
    let validated = ValidatedQuerySpec::try_from(spec)?;
    calculate_validated(session, validated, definitions, table).await
}

async fn calculate_validated(
    session: &mut QuerySession,
    validated: ValidatedQuerySpec,
    definitions: &[Dimension],
    table: &str,
) -> Result<CalculationResult, QueryError> {
    session.reset_denominations();
    let time_range = validated.time_range();
    let spec = validated.into_spec();
    let compare_metrics = spec
        .comparison
        .as_ref()
        .map(|comparison| resolve_compare_metrics(comparison, &spec.metrics))
        .transpose()?;
    let allocation = spec.dimensions.iter().find_map(|name| {
        definitions.iter().find(|definition| {
            definition.name == *name && definition.dim_type == DimensionType::Allocation
        })
    });
    let ExecutedQuery { mut rows, coverage } =
        execute_scope(session, &spec, definitions, table, allocation).await?;
    let mut comparison_coverage = Vec::new();
    if let Some((comparison, metrics)) = spec.comparison.as_ref().zip(compare_metrics) {
        let mut shifted = spec.clone();
        shifted.time_range = crate::shift_time_range(&time_range, comparison)?;
        shifted.sort.clear();
        shifted.limit = INPUT_ROW_LIMIT;
        shifted.comparison = None;
        let previous = execute_scope(session, &shifted, definitions, table, allocation).await?;
        comparison_coverage = previous.coverage;
        let alignment = spec
            .include_time_series
            .then_some((comparison, spec.time_range.granularity));
        rows = crate::comparison::merge_rows(
            rows,
            &previous.rows,
            &spec.dimensions,
            &metrics,
            alignment,
        )?;
    }
    session.label_rows(&mut rows);
    crate::executor::validate_result_rows(&rows)?;
    let row_count = rows.len();
    Ok(CalculationResult {
        table: table.to_string(),
        query: spec,
        rows,
        row_count,
        coverage,
        comparison_coverage,
    })
}

async fn execute_scope(
    session: &mut QuerySession,
    spec: &QuerySpec,
    definitions: &[Dimension],
    table: &str,
    allocation: Option<&Dimension>,
) -> Result<ExecutedQuery, QueryError> {
    if let Some(allocation) = allocation {
        if table != "cost_lines" {
            return Err(QueryError::UnsupportedCalculation(
                "Allocation dimensions are available only for cost and usage queries".to_string(),
            ));
        }
        let mut input = spec.clone();
        input.dimensions.clear();
        input.sort.clear();
        let compiled = crate::compile_query_for_table(&input, definitions, table)?;
        let coverage = session.check_inputs(&compiled, table).await?;
        require_complete_allocation_inputs(&coverage)?;
        let rows = crate::run_allocation_rows(session, spec, definitions, allocation).await?;
        Ok(ExecutedQuery { rows, coverage })
    } else {
        let compiled = crate::compile_query_for_table(spec, definitions, table)?;
        session.execute_with_coverage(&compiled, table).await
    }
}

/// Reject incomplete observations before distributing costs.
///
/// # Errors
/// Returns an unsupported-calculation error for missing or partial inputs.
pub fn require_complete_allocation_inputs(coverage: &[MetricCoverage]) -> Result<(), QueryError> {
    if coverage.iter().any(|item| {
        matches!(
            item.status,
            MetricCoverageStatus::Partial | MetricCoverageStatus::Missing
        )
    }) {
        return Err(QueryError::UnsupportedCalculation("Allocation requires complete observed metric inputs; missing values cannot be allocated as zero".to_string()));
    }
    Ok(())
}

fn resolve_compare_metrics(
    comparison: &ComparisonSpec,
    requested: &[String],
) -> Result<Vec<String>, QueryError> {
    let comparable =
        |name: &str| metric_definition(name).is_some_and(|metric| metric.supports_comparison);
    if comparison.metrics.is_empty() {
        return Ok(requested
            .iter()
            .filter(|name| comparable(name))
            .cloned()
            .collect());
    }
    let mut names = std::collections::BTreeSet::new();
    for name in &comparison.metrics {
        if !comparable(name) || !requested.contains(name) || !names.insert(name) {
            return Err(QueryError::InvalidCalculation {
                message: format!("Invalid comparison metric '{name}'"),
                details: Some("Comparison metrics must be unique requested metrics with registry-defined comparison semantics".to_string()),
            });
        }
    }
    Ok(comparison.metrics.clone())
}

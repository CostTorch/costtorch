//! Compile CostTorch query types into parameterized SQL.
//!
//! Compiles a [`QuerySpec`] into a full parameterized `SELECT` statement:
//!
//! ```sql
//! SELECT {dimensions}, SUM({metrics})
//! FROM {table}
//! WHERE billing_period_start >= $1::timestamptz AND billing_period_start < $2::timestamptz [AND {filters}]
//! GROUP BY {dimensions}
//! [ORDER BY {sort}]
//! LIMIT $N
//! ```
//!
//! The compiler supports `cost_lines`, `billing_periods`, `invoice_details`,
//! and `contract_commitments`.

mod checks;
mod filter;
mod identifiers;
#[cfg(test)]
mod tests;

use std::fmt::Write;

use bigdecimal::BigDecimal;
use costtorch_core::dimension::{Dimension, Granularity, QuerySpec};

use self::checks::{currency_checks, metric_coverage_query, scope_dimensions};
use self::filter::{compile_filter_node, push_param};
use self::identifiers::{
    compile_metrics, compile_order_by, is_safe_dimension_name, is_safe_metric_name,
    resolve_dimension,
};

pub use self::filter::{compile_filter, compile_filter_with_dims};
pub use self::identifiers::{is_safe_identifier, is_safe_tag_key};

// ── Error type ────────────────────────────────────────────────────────

/// Errors during SQL query compilation and execution.
#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    /// A persisted dimension could not be decoded; source values stay private.
    #[error("Stored dimension '{name}' has invalid {field}")]
    StoredDimension {
        /// Safe identifier of the corrupt definition.
        name: String,
        /// Definition field that failed decoding.
        field: &'static str,
        /// Original decoding cause.
        #[source]
        source: serde_json::Error,
    },
    /// A valid request cannot be calculated under the current semantic contract.
    #[error("{0}")]
    UnsupportedCalculation(String),
    /// User-supplied calculation rules are incompatible or overlap.
    #[error("{message}")]
    InvalidCalculation {
        /// Safe explanation of the rejected operation.
        message: String,
        /// Additional safe user-facing rule context.
        details: Option<String>,
    },
    /// Stored calculation state violated an internal invariant; diagnostics stay private.
    #[error("Calculation state error: {0}")]
    CalculationInvariant(String),
    /// Exact allocation failed without discarding its domain cause.
    #[error("{0}")]
    Allocation(#[from] crate::AllocationError),
    /// Canonical metric validation failed at the external request boundary.
    #[error("{0}")]
    MetricRequest(#[from] costtorch_core::metric::MetricRequestError),
    /// A metric lacks safe aggregation or availability for the selected dataset.
    #[error("Unsupported metric: {0}")]
    UnsupportedMetric(String),
    /// A request failed boundary validation.
    #[error("{0}")]
    InvalidQuery(#[from] costtorch_core::dimension::QuerySpecValidationError),
    /// A user-selected executable field or operator is invalid; SQL details stay private.
    #[error("Invalid query field, value, or operator for the selected dataset")]
    InvalidExecution(#[source] sqlx::Error),
    /// A bounded calculation exhausted its time budget.
    #[error("Query exceeded the PostgreSQL statement timeout or request deadline")]
    QueryTimeout {
        /// Database cancellation cause, when one exists.
        #[source]
        source: Option<sqlx::Error>,
    },
    /// Intermediate/result cardinality or byte size exceeds the execution budget.
    #[error("Query result exceeds the 10,000-row or 16 MiB budget; narrow the scope")]
    ResultLimitExceeded,
    /// A filter condition has an invalid value for its operator.
    #[error("invalid filter value for operator '{op}': expected {expected}")]
    InvalidFilterValue {
        /// Operator whose value could not be compiled.
        op: String,
        /// Human-readable description of the required value shape.
        expected: String,
    },
    /// An unknown dimension name was requested and no definition was provided.
    #[error("unknown dimension: '{0}'")]
    UnknownDimension(String),
    /// A column name contains invalid characters (potential SQL injection).
    #[error("invalid column name: '{0}'")]
    InvalidColumnName(String),
    /// A database error occurred during query execution.
    #[error("database error: {0}")]
    DatabaseError(#[from] sqlx::Error),
    /// A comparison offset moves a valid date outside chrono's supported range.
    #[error("comparison offset moves date '{date}' outside the supported calendar range")]
    ComparisonDateOutOfRange {
        /// Valid date that could not be shifted by the requested comparison.
        date: chrono::NaiveDate,
    },
    /// A calculation contains multiple currencies without a currency filter.
    /// The API maps this error to HTTP 422 and identifies the currencies.
    #[error("{0}")]
    CurrencyScopeRequired(String),
}

// ── Public types ──────────────────────────────────────────────────────

/// A scalar value supported by the `PostgreSQL` query executor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryParam {
    /// `PostgreSQL` text (also used for timestamp strings with an explicit SQL cast).
    Text(String),
    /// Exact `PostgreSQL` `NUMERIC` value; never converted through `f64`.
    Numeric(BigDecimal),
    /// Signed 64-bit integer.
    Integer(i64),
    /// `PostgreSQL` boolean.
    Bool(bool),
}

impl QueryParam {
    /// Return the text value when this is [`Self::Text`].
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value),
            _ => None,
        }
    }
}

/// Compiled SQL fragment with bind parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledFilter {
    /// SQL WHERE fragment, such as `(provider_name = $1 AND service_name = $2)`.
    pub sql: String,
    /// Bind parameter values, matching `$N` placeholders in `sql`.
    pub params: Vec<QueryParam>,
}

/// A compiled calculation and its required currency preconditions.
///
/// Executors must validate `currency_checks` (or the combined
/// `metric_coverage` query) before executing `sql`, using the same database
/// snapshot. Running the SQL alone bypasses monetary safety.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledQuery {
    /// Complete SQL statement.
    pub sql: String,
    /// Bind parameter values, matching `$N` placeholders in `sql`.
    pub params: Vec<QueryParam>,
    /// Currency scopes that must be checked in the same snapshot before execution.
    /// These cover the entire filtered input, before grouping, sorting, or LIMIT.
    pub currency_checks: Vec<CurrencyCheck>,
    /// Single-pass full filtered input coverage and denomination verification query.
    pub metric_coverage: Option<MetricCoverageQuery>,
}

/// One bounded aggregate proving missingness, finite values, and single-denomination scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricCoverageQuery {
    /// Aggregate SQL returning input, observed, invalid, and denomination counts.
    pub sql: String,
    /// Parameters shared with the full input scope.
    pub params: Vec<QueryParam>,
    /// Canonical metrics in aggregate-column order.
    pub metrics: Vec<String>,
    /// Currency and unit columns checked in the same scan.
    pub currency_columns: Vec<String>,
}

/// A parameterized single-currency precondition for a monetary calculation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrencyCheck {
    /// Canonical currency column governing the requested metrics.
    pub column: String,
    /// SQL returning distinct currencies (including NULL), capped at two.
    pub sql: String,
    /// Bind parameters for the currency query.
    pub params: Vec<QueryParam>,
}

// ── Public compilation API ────────────────────────────────────────────

/// Compile a `QuerySpec` into a full parameterized SELECT statement.
///
/// Queries against the `cost_lines` table (the default dataset). Executors must
/// enforce the returned [`CompiledQuery::currency_checks`] in the same snapshot.
///
/// # Errors
///
/// Returns [`QueryError::InvalidFilterValue`] for bad filter values,
/// [`QueryError::UnknownDimension`] for dimension names that cannot be resolved,
/// or [`QueryError::InvalidColumnName`] for unsafe column names.
pub fn compile_query(
    spec: &QuerySpec,
    dimensions: &[Dimension],
) -> Result<CompiledQuery, QueryError> {
    compile_query_for_table(spec, dimensions, "cost_lines")
}

/// Compile a `QuerySpec` against a specific table.
///
/// The `table` parameter is validated to be a safe identifier.
///
/// # Errors
///
/// Returns [`QueryError::InvalidColumnName`] if the table name is unsafe,
/// [`QueryError::InvalidFilterValue`] for bad filter values,
/// [`QueryError::UnknownDimension`] for dimension names that cannot be resolved.
pub fn compile_query_for_table(
    spec: &QuerySpec,
    dimensions: &[Dimension],
    table: &str,
) -> Result<CompiledQuery, QueryError> {
    let mut params = Vec::new();

    for name in &spec.dimensions {
        if !is_safe_dimension_name(name) {
            return Err(QueryError::InvalidColumnName(name.clone()));
        }
    }
    for m in &spec.metrics {
        if !is_safe_metric_name(m) {
            return Err(QueryError::InvalidColumnName(m.clone()));
        }
    }
    for s in &spec.sort {
        if !is_safe_dimension_name(&s.column) {
            return Err(QueryError::InvalidColumnName(s.column.clone()));
        }
    }

    let mut dim_exprs = Vec::with_capacity(spec.dimensions.len());
    let mut select_parts = Vec::with_capacity(spec.dimensions.len() + spec.metrics.len());
    for name in &spec.dimensions {
        let expr = resolve_dimension(name, dimensions, &mut params)?;
        select_parts.push(format!(r#"{expr} AS "{name}""#));
        dim_exprs.push(expr);
    }

    let denomination_columns = if spec.distinct {
        Vec::new()
    } else {
        compile_metrics(&spec.metrics, table, &mut select_parts)?
    };

    let time_column = time_column_for_table(table);
    let time_expr = spec.include_time_series.then(|| {
        let trunc = granularity_sql(spec.time_range.granularity);
        format!("date_trunc('{trunc}', {time_column})")
    });
    if let Some(expr) = &time_expr {
        select_parts.push(format!(r#"{expr} AS "period""#));
    }

    if !is_safe_identifier(table) {
        return Err(QueryError::InvalidColumnName(table.to_string()));
    }

    let time_start_idx = push_param(&mut params, QueryParam::Text(spec.time_range.start.clone()));
    let time_end_idx = push_param(&mut params, QueryParam::Text(spec.time_range.end.clone()));
    let mut where_clause = format!(
        "{time_column} >= ${time_start_idx}::timestamptz AND {time_column} < ${time_end_idx}::timestamptz"
    );
    if let Some(filter) = &spec.filters {
        where_clause.push_str(" AND ");
        where_clause.push_str(&compile_filter_node(filter, &mut params, dimensions)?);
    }

    // Both preconditions cover exactly the same input, before grouping and LIMIT.
    let (checks, metric_coverage) = if spec.distinct {
        (Vec::new(), None)
    } else {
        let scope = scope_dimensions(&dim_exprs);
        let checks = currency_checks(&denomination_columns, table, &where_clause, &scope, &params);
        let coverage = metric_coverage_query(
            &spec.metrics,
            denomination_columns,
            table,
            &where_clause,
            &scope,
            &params,
        );
        (checks, Some(coverage))
    };

    let order_clause = compile_order_by(spec, &dim_exprs)?;

    let limit_idx = push_limit(&mut params, spec.limit)?;

    let mut group_parts = dim_exprs;
    group_parts.extend(time_expr);
    let group_clause = if spec.distinct || group_parts.is_empty() {
        String::new()
    } else {
        format!("\nGROUP BY {}", group_parts.join(", "))
    };

    let select_keyword = if spec.distinct {
        "SELECT DISTINCT"
    } else {
        "SELECT"
    };

    let sql = format!(
        "{select_keyword} {}\nFROM {table}\nWHERE {where_clause}{}{}\nLIMIT ${limit_idx}",
        select_parts.join(",\n       "),
        group_clause,
        order_clause,
    );

    Ok(CompiledQuery {
        sql,
        params,
        currency_checks: checks,
        metric_coverage,
    })
}

fn push_limit(params: &mut Vec<QueryParam>, limit: u64) -> Result<usize, QueryError> {
    let limit = i64::try_from(limit).map_err(|_| QueryError::InvalidFilterValue {
        op: "limit".to_string(),
        expected: "an integer no greater than 9223372036854775807".to_string(),
    })?;
    Ok(push_param(params, QueryParam::Integer(limit)))
}

pub const fn granularity_sql(granularity: Granularity) -> &'static str {
    match granularity {
        Granularity::Hourly => "hour",
        Granularity::Daily => "day",
        Granularity::Weekly => "week",
        Granularity::Monthly => "month",
    }
}

fn time_column_for_table(table: &str) -> &'static str {
    match table {
        "cost_lines" => "COALESCE(charge_period_start, billing_period_start)",
        "contract_commitments" => {
            "COALESCE(contract_commitment_period_start, billing_period_start)"
        }
        _ => "billing_period_start",
    }
}

// ── Dimension value discovery ─────────────────────────────────────────

/// How to order dimension-value discovery results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ValueSort {
    /// By spend (`SUM` of `effective_cost`), descending. Top movers first.
    #[default]
    Spend,
    /// Alphabetically by the dimension value, ascending.
    Value,
}

/// Options for a dimension-values discovery query.
#[derive(Debug, Clone)]
pub struct DimensionValuesOptions {
    /// Cap on the number of values returned.
    pub limit: u64,
    /// Optional prefix/type-ahead filter on the dimension value.
    pub search: Option<String>,
    /// Sort order for the returned values.
    pub sort: ValueSort,
}

impl Default for DimensionValuesOptions {
    fn default() -> Self {
        Self {
            limit: 100,
            search: None,
            sort: ValueSort::default(),
        }
    }
}

/// A dimension-values discovery query pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DimensionValuesCompiled {
    /// The values query (returns `value`, `effective_cost`, `records` rows).
    pub values_query: CompiledQuery,
    /// The count query (returns a single `count` row).
    pub count_query: CompiledQuery,
}

/// Compile a dimension-values discovery query for the given dimension name.
///
/// # Errors
///
/// Returns [`QueryError::UnknownDimension`] if `name` cannot be resolved,
/// or [`QueryError::InvalidColumnName`] if the name is not a safe identifier.
pub fn compile_dimension_values_query(
    name: &str,
    definitions: &[Dimension],
    options: &DimensionValuesOptions,
    extra_where_sql: &str,
) -> Result<DimensionValuesCompiled, QueryError> {
    if !is_safe_dimension_name(name) {
        return Err(QueryError::InvalidColumnName(name.to_string()));
    }

    let mut params = Vec::new();
    let dim_expr = resolve_dimension(name, definitions, &mut params)?;

    let mut predicate = String::from("TRUE");
    if !extra_where_sql.is_empty() {
        predicate.push_str(" AND ");
        predicate.push_str(extra_where_sql);
    }
    if let Some(prefix) = options.search.as_ref().filter(|s| !s.is_empty()) {
        let index = push_param(&mut params, QueryParam::Text(format!("{prefix}%")));
        let _ = write!(predicate, " AND {dim_expr} LIKE ${index}");
    }

    let count_params = params.clone();
    let (checks, cost_expression, order_clause) = match options.sort {
        ValueSort::Spend => (
            currency_checks(
                &["billing_currency".to_string()],
                "cost_lines",
                &predicate,
                &scope_dimensions(std::slice::from_ref(&dim_expr)),
                &params,
            ),
            "TO_JSONB(SUM(effective_cost))",
            "\nORDER BY SUM(effective_cost) DESC, 1",
        ),
        ValueSort::Value => (Vec::new(), "NULL::jsonb", "\nORDER BY 1 ASC"),
    };
    let limit_idx = push_limit(&mut params, options.limit)?;

    let values_sql = format!(
        "SELECT {dim_expr} AS \"value\", \
         {cost_expression} AS \"effective_cost\", \
         COUNT(*) AS \"records\" \
         FROM cost_lines \
         WHERE {predicate} \
         GROUP BY {dim_expr}{order_clause} \
         LIMIT ${limit_idx}",
    );

    let count_sql = format!(
        "SELECT COUNT(*) AS \"count\" FROM \
         (SELECT DISTINCT {dim_expr} FROM cost_lines WHERE {predicate}) sub",
    );

    Ok(DimensionValuesCompiled {
        values_query: CompiledQuery {
            sql: values_sql,
            params,
            currency_checks: checks,
            metric_coverage: None,
        },
        count_query: CompiledQuery {
            sql: count_sql,
            params: count_params,
            currency_checks: Vec::new(),
            metric_coverage: None,
        },
    })
}

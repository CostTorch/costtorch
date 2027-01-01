//! Query-time execution of shared-cost allocation dimensions.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use crate::{AllocationAmount, AllocationWeight, allocate_exact};
use bigdecimal::BigDecimal;
use costtorch_core::allocation::{AllocationMethod, RecipientSelection};
use costtorch_core::dimension::{Dimension, DimensionType, Granularity, QuerySpec, SortDirection};
use costtorch_core::filter::{Condition, FilterOp, FilterTree};
use serde_json::{Map, Value};

use crate::executor::{INPUT_ROW_LIMIT, MAX_RESULT_BYTES, MAX_RESULT_ROWS, ResultBudget};
use crate::query::granularity_sql;
use crate::{QueryError, QuerySession};

/// Execute one allocation dimension against immutable FOCUS cost rows.
///
/// # Errors
///
/// Returns a query error when the definition is invalid, its base dimension is
/// unavailable, telemetry scopes overlap, or an underlying query fails.
pub async fn run_allocation_rows(
    session: &mut QuerySession,
    spec: &QuerySpec,
    dimensions: &[Dimension],
    dimension: &Dimension,
) -> Result<Vec<Map<String, Value>>, QueryError> {
    if matches!(
        dimension.name.as_str(),
        "billing_currency" | "pricing_currency" | "payment_currency"
    ) {
        return Err(QueryError::UnsupportedCalculation(
            "Currency metadata names cannot be used for allocation dimensions".to_string(),
        ));
    }
    if spec.dimensions.len() != 1 || spec.dimensions[0] != dimension.name {
        return Err(QueryError::UnsupportedCalculation(
            "Allocation dimensions currently support one grouping dimension per query".to_string(),
        ));
    }
    reject_output_dimension_filter(spec.filters.as_ref(), &dimension.name)?;
    let definition = dimension.allocation.as_ref().ok_or_else(|| {
        QueryError::UnsupportedCalculation(format!(
            "Allocation dimension '{}' has no definition",
            dimension.name
        ))
    })?;
    let base = dimensions
        .iter()
        .find(|candidate| candidate.name == definition.base_dimension)
        .ok_or_else(|| {
            QueryError::UnsupportedCalculation(format!(
                "Unknown allocation base dimension '{}'",
                definition.base_dimension
            ))
        })?;
    if base.dim_type == DimensionType::Allocation {
        return Err(QueryError::UnsupportedCalculation(
            "Allocation dimensions cannot currently use another allocation dimension as their base"
                .to_string(),
        ));
    }

    // Validate the entire allocation scope, not each rule/recipient separately.
    // Proportional weights use effective cost even when the output is a count.
    let scope = internal_spec(
        spec,
        Vec::new(),
        vec!["effective_cost".to_string()],
        spec.filters.clone(),
    );
    let compiled = crate::compile_query(&scope, dimensions)?;
    session.check(&compiled, "cost_lines").await?;

    let target_filters: Vec<_> = definition
        .rules
        .iter()
        .map(|rule| rule.spend_filter.clone())
        .collect();
    let not_targets = previous_exclusion(&target_filters);

    let direct_spec = internal_spec(
        spec,
        vec![definition.base_dimension.clone()],
        spec.metrics.clone(),
        and_optional([spec.filters.clone(), not_targets.clone()]),
    );
    let direct_rows = execute_internal(session, &direct_spec, dimensions).await?;
    let mut output = rows_to_totals(
        &direct_rows,
        &definition.base_dimension,
        &spec.metrics,
        &dimension.fallback,
    )?;

    for (index, rule) in definition.rules.iter().enumerate() {
        let rule_scope = and_optional([
            spec.filters.clone(),
            Some(rule.spend_filter.clone()),
            previous_exclusion(&target_filters[..index]),
        ]);
        let target_amounts = query_amounts(session, spec, dimensions, rule_scope.clone()).await?;
        let distribute = |weights: &[AllocationWeight]| {
            allocate_exact(&target_amounts, weights, &dimension.fallback).map_err(allocation_error)
        };
        let allocations = match &rule.method {
            AllocationMethod::Even => {
                let weights = if rule.recipients.include.is_empty() {
                    row_weights(&direct_rows, base, &rule.recipients, |_| {
                        Ok(BigDecimal::from(1))
                    })?
                } else {
                    explicit_even_weights(&target_amounts, &rule.recipients, &base.fallback)?
                };
                distribute(&weights)?
            }
            AllocationMethod::Proportional { basis_filter } => {
                let basis_spec = internal_spec(
                    spec,
                    vec![base.name.clone()],
                    vec!["effective_cost".to_string()],
                    and_optional([
                        spec.filters.clone(),
                        basis_filter.clone(),
                        not_targets.clone(),
                    ]),
                );
                let basis_rows = execute_internal(session, &basis_spec, dimensions).await?;
                let weights = row_weights(&basis_rows, base, &rule.recipients, |row| {
                    row_decimal(row, "effective_cost")
                })?;
                distribute(&weights)?
            }
            AllocationMethod::Telemetry { stream } => {
                telemetry_allocations(
                    session,
                    spec,
                    dimensions,
                    stream,
                    &rule.recipients,
                    &base.fallback,
                    rule_scope,
                    &target_amounts,
                    &dimension.fallback,
                )
                .await?
            }
        };
        add_allocated(&mut output, allocations)?;
    }

    let mut rows = totals_to_rows(
        output,
        &dimension.name,
        &spec.metrics,
        spec.include_time_series,
    )?;
    crate::executor::validate_result_rows(&rows)?;
    sort_rows(&mut rows, spec);
    rows.truncate(usize::try_from(spec.limit).unwrap_or(usize::MAX));
    Ok(rows)
}

async fn execute_internal(
    session: &mut QuerySession,
    spec: &QuerySpec,
    dimensions: &[Dimension],
) -> Result<Vec<Map<String, Value>>, QueryError> {
    let compiled = crate::compile_query(spec, dimensions)?;
    let result = session
        .execute_with_coverage(&compiled, "cost_lines")
        .await?;
    crate::calculation::require_complete_allocation_inputs(&result.coverage)?;
    // The extra sentinel row trips the session's streaming result budget.
    Ok(result.rows)
}

async fn query_amounts(
    session: &mut QuerySession,
    spec: &QuerySpec,
    dimensions: &[Dimension],
    filters: Option<FilterTree>,
) -> Result<Vec<AllocationAmount>, QueryError> {
    let amount_spec = internal_spec(spec, Vec::new(), spec.metrics.clone(), filters);
    let rows = execute_internal(session, &amount_spec, dimensions).await?;
    rows.iter()
        .map(|row| {
            Ok(AllocationAmount {
                period: row_period(row)?,
                metrics: row_metrics(row, &spec.metrics)?,
            })
        })
        .collect()
}

fn internal_spec(
    outer: &QuerySpec,
    dimensions: Vec<String>,
    metrics: Vec<String>,
    filters: Option<FilterTree>,
) -> QuerySpec {
    QuerySpec {
        dimensions,
        metrics,
        filters,
        time_range: outer.time_range.clone(),
        sort: Vec::new(),
        limit: INPUT_ROW_LIMIT,
        include_time_series: true,
        comparison: None,
        distinct: false,
    }
}

#[derive(Default)]
struct Totals {
    rows: BTreeMap<(String, Option<String>), BTreeMap<String, BigDecimal>>,
    bytes: usize,
}

fn rows_to_totals(
    rows: &[Map<String, Value>],
    dimension: &str,
    metrics: &[String],
    fallback: &str,
) -> Result<Totals, QueryError> {
    let mut totals = Totals::default();
    for row in rows {
        let element = row
            .get(dimension)
            .and_then(Value::as_str)
            .unwrap_or(fallback)
            .to_string();
        add_metrics(
            &mut totals,
            (element, row_period(row)?),
            row_metrics(row, metrics)?,
        )?;
    }
    Ok(totals)
}

fn add_allocated(totals: &mut Totals, rows: Vec<crate::AllocatedAmount>) -> Result<(), QueryError> {
    for row in rows {
        add_metrics(totals, (row.element, row.period), row.metrics)?;
    }
    Ok(())
}

fn add_metrics(
    totals: &mut Totals,
    key: (String, Option<String>),
    metrics: BTreeMap<String, BigDecimal>,
) -> Result<(), QueryError> {
    if !totals.rows.contains_key(&key) {
        if totals.rows.len() == MAX_RESULT_ROWS {
            return Err(QueryError::ResultLimitExceeded);
        }
        totals.bytes = totals.bytes.saturating_add(
            serde_json::to_vec(&key)
                .map_err(|_| {
                    QueryError::CalculationInvariant("Cannot serialize allocation key".to_string())
                })?
                .len(),
        );
    }
    let entry = totals.rows.entry(key).or_default();
    for (name, value) in metrics {
        let old_bytes = entry.get(&name).map_or(0, |value| value.to_string().len());
        if !entry.contains_key(&name) {
            totals.bytes = totals.bytes.saturating_add(name.len() + 8);
        }
        let result = entry
            .entry(name)
            .and_modify(|current| *current += &value)
            .or_insert(value);
        if !costtorch_core::metric::postgres_numeric_representable(result) {
            return Err(QueryError::UnsupportedCalculation(
                "Allocated metric exceeds supported numeric bounds".to_string(),
            ));
        }
        totals.bytes = totals
            .bytes
            .saturating_sub(old_bytes)
            .saturating_add(result.to_string().len());
        if totals.bytes > MAX_RESULT_BYTES {
            return Err(QueryError::ResultLimitExceeded);
        }
    }
    Ok(())
}

/// Explicit recipients get equal weights for every target period, even without direct rows.
fn explicit_even_weights(
    amounts: &[AllocationAmount],
    selection: &RecipientSelection,
    base_fallback: &str,
) -> Result<Vec<AllocationWeight>, QueryError> {
    let recipients: BTreeSet<_> = selection
        .include
        .iter()
        .filter(|element| recipient_allowed(element, selection, base_fallback))
        .collect();
    if amounts.len().saturating_mul(recipients.len()) > MAX_RESULT_ROWS {
        return Err(QueryError::ResultLimitExceeded);
    }
    let mut weights = Vec::new();
    for amount in amounts {
        for &element in &recipients {
            weights.push(AllocationWeight {
                period: amount.period.clone(),
                element: element.clone(),
                weight: BigDecimal::from(1),
            });
        }
    }
    Ok(weights)
}

/// Apply identical recipient and period rules to even and proportional base rows.
fn row_weights(
    rows: &[Map<String, Value>],
    base: &Dimension,
    selection: &RecipientSelection,
    weight: impl Fn(&Map<String, Value>) -> Result<BigDecimal, QueryError>,
) -> Result<Vec<AllocationWeight>, QueryError> {
    let mut weights = Vec::new();
    for row in rows {
        if let Some(element) = row.get(&base.name).and_then(Value::as_str)
            && recipient_allowed(element, selection, &base.fallback)
        {
            weights.push(AllocationWeight {
                period: row_period(row)?,
                element: element.to_string(),
                weight: weight(row)?,
            });
        }
    }
    Ok(weights)
}

async fn telemetry_allocations(
    session: &mut QuerySession,
    spec: &QuerySpec,
    dimensions: &[Dimension],
    stream: &str,
    selection: &RecipientSelection,
    base_fallback: &str,
    rule_scope: Option<FilterTree>,
    whole_amounts: &[AllocationAmount],
    fallback: &str,
) -> Result<Vec<crate::AllocatedAmount>, QueryError> {
    let (telemetry, stream_granularity) =
        load_telemetry_weights(session, spec, stream, selection, base_fallback).await?;
    if telemetry.is_empty() {
        return allocate_exact(whole_amounts, &[], fallback).map_err(allocation_error);
    }
    let mut groups: BTreeMap<String, TelemetryGroup> = BTreeMap::new();
    for row in telemetry {
        if !recipient_allowed(&row.element, selection, base_fallback) {
            continue;
        }
        let key = serde_json::to_string(&row.filters).map_err(|error| {
            QueryError::InvalidCalculation {
                message: "Invalid telemetry filters".to_string(),
                details: Some(error.to_string()),
            }
        })?;
        let group = groups.entry(key).or_insert_with(|| TelemetryGroup {
            filters: row.filters.clone(),
            weights: Vec::new(),
        });
        group.weights.push(AllocationWeight {
            period: Some(row.period),
            element: row.element,
            weight: row.value,
        });
    }
    validate_disjoint_scopes(groups.values().map(|group| &group.filters))?;

    if groups.len() == 1
        && let Some(group) = groups.values().next()
        && group.filters.is_empty()
    {
        let weights = align_telemetry_weights(
            &group.weights,
            whole_amounts,
            stream_granularity,
            spec.time_range.granularity,
        )?;
        return allocate_exact(whole_amounts, &weights, fallback).map_err(allocation_error);
    }

    let mut allocated = Vec::new();
    let mut covered: BTreeMap<Option<String>, BTreeMap<String, BigDecimal>> = BTreeMap::new();
    for group in groups.values() {
        let scope_filter = filters_to_tree(&group.filters);
        let amounts = query_amounts(
            session,
            spec,
            dimensions,
            and_optional([rule_scope.clone(), scope_filter]),
        )
        .await?;
        for amount in &amounts {
            let entry = covered.entry(amount.period.clone()).or_default();
            for (metric, value) in &amount.metrics {
                let _metric = entry
                    .entry(metric.clone())
                    .and_modify(|current| *current += value)
                    .or_insert_with(|| value.clone());
            }
        }
        let weights = align_telemetry_weights(
            &group.weights,
            &amounts,
            stream_granularity,
            spec.time_range.granularity,
        )?;
        let rows = allocate_exact(&amounts, &weights, fallback).map_err(allocation_error)?;
        if allocated.len().saturating_add(rows.len()) > MAX_RESULT_ROWS {
            return Err(QueryError::ResultLimitExceeded);
        }
        allocated.extend(rows);
    }

    let residual = residual_amounts(whole_amounts, &covered);
    let rows = allocate_exact(&residual, &[], fallback).map_err(allocation_error)?;
    if allocated.len().saturating_add(rows.len()) > MAX_RESULT_ROWS {
        return Err(QueryError::ResultLimitExceeded);
    }
    allocated.extend(rows);
    Ok(allocated)
}

#[derive(Debug, Clone)]
struct TelemetryRow {
    period: String,
    element: String,
    value: BigDecimal,
    filters: BTreeMap<String, Vec<String>>,
}

#[derive(Debug)]
struct TelemetryGroup {
    filters: BTreeMap<String, Vec<String>>,
    weights: Vec<AllocationWeight>,
}

/// Generous intermediate memory/row safety cap for grouped telemetry inputs
/// (distinct from the 10,000-row output cap so large multi-period streams succeed).
const MAX_TELEMETRY_ROWS: usize = 100_000;
const MAX_TELEMETRY_BYTES: usize = 64 * 1024 * 1024;

async fn load_telemetry_weights(
    session: &mut QuerySession,
    spec: &QuerySpec,
    stream: &str,
    selection: &RecipientSelection,
    base_fallback: &str,
) -> Result<(Vec<TelemetryRow>, Granularity), QueryError> {
    session.apply_remaining_timeout().await?;
    let stream_granularity: Option<String> =
        sqlx::query_scalar("SELECT granularity FROM allocation_streams WHERE name = $1")
            .bind(stream)
            .fetch_optional(session.connection())
            .await
            .map_err(crate::classify_database_error)?;
    let stream_granularity = stream_granularity
        .ok_or_else(|| {
            QueryError::UnsupportedCalculation(format!(
                "Unknown allocation telemetry stream '{stream}'"
            ))
        })
        .and_then(|value| parse_granularity(&value))?;
    let query_granularity = spec.time_range.granularity;
    let bucket_granularity =
        if granularity_rank(stream_granularity) > granularity_rank(query_granularity) {
            stream_granularity
        } else {
            query_granularity
        };
    let trunc = granularity_sql(bucket_granularity);
    let lower_trunc = granularity_sql(stream_granularity);
    let limit = MAX_TELEMETRY_ROWS + 1;
    let mut excluded: Vec<String> = selection.exclude.clone();
    if !excluded.iter().any(|item| item == base_fallback) {
        excluded.push(base_fallback.to_owned());
    }
    let has_include = !selection.include.is_empty();
    let include_clause = if has_include {
        " AND r.element_name = ANY($4)"
    } else {
        ""
    };
    let exclude_idx = if has_include { 5 } else { 4 };
    let sql = format!(
        "SELECT date_trunc('{trunc}', r.recorded_at) AS period, r.element_name, \
                SUM(r.value) AS value, r.filters \
         FROM allocation_telemetry_records r \
         JOIN allocation_streams s ON s.id = r.stream_id \
         WHERE s.name = $1 AND r.deleted_at IS NULL \
           AND r.recorded_at >= date_trunc('{lower_trunc}', $2::timestamptz) \
           AND r.recorded_at < $3::timestamptz{include_clause} \
           AND NOT (r.element_name = ANY(${exclude_idx})) \
         GROUP BY 1, r.element_name, r.filters ORDER BY 1, r.element_name LIMIT {limit}"
    );
    session.apply_remaining_timeout().await?;
    let mut query =
        sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, String, BigDecimal, Value)>(
            sqlx::AssertSqlSafe(sql.as_str()),
        )
        .bind(stream)
        .bind(&spec.time_range.start)
        .bind(&spec.time_range.end);
    if has_include {
        query = query.bind(&selection.include);
    }
    let mut stream = query.bind(&excluded).fetch(session.connection());
    let mut rows = Vec::new();
    let mut budget = ResultBudget::with_limits(MAX_TELEMETRY_ROWS, MAX_TELEMETRY_BYTES);
    while let Some((period, element, value, filters)) =
        futures_util::TryStreamExt::try_next(&mut stream)
            .await
            .map_err(crate::classify_database_error)?
    {
        let row_bytes = element
            .len()
            .saturating_add(value.to_string().len())
            .saturating_add(filters.to_string().len())
            .saturating_add(32);
        budget.record(row_bytes)?;
        let filters = serde_json::from_value(filters).map_err(|error| {
            QueryError::CalculationInvariant(format!("Invalid stored telemetry filters: {error}"))
        })?;
        rows.push(TelemetryRow {
            period: period.to_rfc3339(),
            element,
            value,
            filters,
        });
    }
    Ok((rows, stream_granularity))
}

fn align_telemetry_weights(
    weights: &[AllocationWeight],
    amounts: &[AllocationAmount],
    stream_granularity: Granularity,
    query_granularity: Granularity,
) -> Result<Vec<AllocationWeight>, QueryError> {
    crate::allocation::check_input_budget(amounts, weights).map_err(allocation_error)?;
    if granularity_rank(stream_granularity) <= granularity_rank(query_granularity) {
        return Ok(weights.to_vec());
    }

    let mut aligned = Vec::new();
    for amount in amounts {
        let Some(period) = &amount.period else {
            continue;
        };
        let stream_period = truncate_period(period, stream_granularity)?;
        for weight in weights
            .iter()
            .filter(|weight| weight.period.as_deref() == Some(stream_period.as_str()))
        {
            if aligned.len() == MAX_RESULT_ROWS {
                return Err(QueryError::ResultLimitExceeded);
            }
            let mut weight = weight.clone();
            weight.period.clone_from(&amount.period);
            aligned.push(weight);
        }
    }
    Ok(aligned)
}

fn truncate_period(period: &str, granularity: Granularity) -> Result<String, QueryError> {
    use chrono::Timelike;

    let timestamp = chrono::DateTime::parse_from_rfc3339(period)
        .map_err(|error| {
            QueryError::CalculationInvariant(format!("Invalid allocation period: {error}"))
        })?
        .to_utc();
    let date = crate::comparison::bucket_date(timestamp.date_naive(), granularity);
    let hour = if granularity == Granularity::Hourly {
        timestamp.hour()
    } else {
        0
    };
    let boundary = date.and_hms_opt(hour, 0, 0).ok_or_else(|| {
        QueryError::CalculationInvariant("Invalid allocation period boundary".to_string())
    })?;
    Ok(boundary.and_utc().to_rfc3339())
}

fn residual_amounts(
    totals: &[AllocationAmount],
    covered: &BTreeMap<Option<String>, BTreeMap<String, BigDecimal>>,
) -> Vec<AllocationAmount> {
    // Scope disjointness is checked before querying. The uncovered rows may
    // include credits, so a negative difference does not imply overlap.
    let mut residual = totals.to_vec();
    for amount in &mut residual {
        let Some(values) = covered.get(&amount.period) else {
            continue;
        };
        for (metric, value) in &mut amount.metrics {
            if let Some(allocated) = values.get(metric) {
                *value -= allocated;
            }
        }
    }
    residual
}

fn validate_disjoint_scopes<'a>(
    scopes: impl Iterator<Item = &'a BTreeMap<String, Vec<String>>>,
) -> Result<(), QueryError> {
    let scopes: Vec<_> = scopes.collect();
    // Bound the pairwise proof before comparing potentially large filter sets.
    if scopes.len().saturating_mul(scopes.len().saturating_sub(1)) / 2 > 1_000_000 {
        return Err(QueryError::ResultLimitExceeded);
    }
    for (index, left) in scopes.iter().enumerate() {
        for right in scopes.iter().skip(index + 1) {
            let provably_disjoint = left.iter().any(|(key, left_values)| {
                right.get(key).is_some_and(|right_values| {
                    left_values
                        .iter()
                        .all(|value| !right_values.contains(value))
                })
            });
            if !provably_disjoint {
                return Err(QueryError::InvalidCalculation {
                    message: "Telemetry filter scopes overlap".to_string(),
                    details: Some(
                        "Use disjoint filter values within one allocation stream".to_string(),
                    ),
                });
            }
        }
    }
    Ok(())
}

fn filters_to_tree(filters: &BTreeMap<String, Vec<String>>) -> Option<FilterTree> {
    let conditions = filters.iter().map(|(column, values)| {
        let (op, value) = match values.as_slice() {
            [only] => (FilterOp::Eq, Value::String(only.clone())),
            _ => (
                FilterOp::In,
                Value::Array(values.iter().cloned().map(Value::String).collect()),
            ),
        };
        FilterTree::Condition(Condition {
            column: column.clone(),
            op,
            value,
        })
    });
    conjunction(conditions.collect())
}

fn recipient_allowed(element: &str, selection: &RecipientSelection, base_fallback: &str) -> bool {
    element != base_fallback
        && (selection.include.is_empty() || selection.include.iter().any(|value| value == element))
        && !selection.exclude.iter().any(|value| value == element)
}

fn row_metrics(
    row: &Map<String, Value>,
    metrics: &[String],
) -> Result<BTreeMap<String, BigDecimal>, QueryError> {
    metrics
        .iter()
        .map(|metric| Ok((metric.clone(), row_decimal(row, metric)?)))
        .collect()
}

fn row_decimal(row: &Map<String, Value>, name: &str) -> Result<BigDecimal, QueryError> {
    let value = row.get(name).ok_or_else(|| {
        QueryError::CalculationInvariant(format!("Allocation query omitted metric '{name}'"))
    })?;
    crate::comparison::metric_decimal(value)?.ok_or_else(|| {
        QueryError::CalculationInvariant(format!("Allocation metric '{name}' is null"))
    })
}

fn row_period(row: &Map<String, Value>) -> Result<Option<String>, QueryError> {
    let Some(value) = row.get("period") else {
        return Ok(None);
    };
    let text = value.as_str().ok_or_else(|| {
        QueryError::CalculationInvariant("Allocation query period is not a timestamp".to_string())
    })?;
    let timestamp = chrono::DateTime::parse_from_rfc3339(text).map_err(|error| {
        QueryError::CalculationInvariant(format!("Invalid allocation query period: {error}"))
    })?;
    Ok(Some(timestamp.to_utc().to_rfc3339()))
}

fn totals_to_rows(
    totals: Totals,
    dimension: &str,
    metrics: &[String],
    include_time_series: bool,
) -> Result<Vec<Map<String, Value>>, QueryError> {
    let mut collapsed = Totals::default();
    for ((element, period), values) in totals.rows {
        let key = (element, include_time_series.then_some(period).flatten());
        add_metrics(&mut collapsed, key, values)?;
    }
    collapsed
        .rows
        .into_iter()
        .map(|((element, period), values)| {
            let mut row = Map::new();
            let _dimension = row.insert(dimension.to_string(), Value::String(element));
            for metric in metrics {
                let value = values.get(metric).cloned().ok_or_else(|| {
                    QueryError::CalculationInvariant(
                        "Allocated output omitted a requested metric".to_string(),
                    )
                })?;
                let _metric = row.insert(metric.clone(), Value::String(value.to_string()));
            }
            if let Some(period) = period {
                let _period = row.insert("period".to_string(), Value::String(period));
            }
            Ok(row)
        })
        .collect()
}

fn sort_rows(rows: &mut [Map<String, Value>], spec: &QuerySpec) {
    rows.sort_by(|left, right| {
        for sort in &spec.sort {
            let is_metric = spec.metrics.iter().any(|metric| metric == &sort.column);
            let ordering =
                compare_values(left.get(&sort.column), right.get(&sort.column), is_metric);
            if ordering != Ordering::Equal {
                return match sort.direction {
                    SortDirection::Asc => ordering,
                    SortDirection::Desc => ordering.reverse(),
                };
            }
        }
        Ordering::Equal
    });
}

/// Total order over JSON cell values so `slice::sort_by` can never observe a cycle.
///
/// - `None` / `Value::Null` always sort first.
/// - For metric columns, numeric values (`Value::Number` or decimal-parseable `Value::String`)
///   sort before non-numeric strings, ordered by exact `BigDecimal` (with raw text tie-breaker).
/// - For dimension/period columns, strings sort lexicographically without numeric parsing,
///   avoiding cycles across mixed labels like `"2"`, `"11"`, and `"1a"`.
fn compare_values(left: Option<&Value>, right: Option<&Value>, is_metric: bool) -> Ordering {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum SortKey<'a> {
        Null,
        Numeric(BigDecimal, &'a str),
        Text(&'a str),
        Other(String),
    }

    fn key(value: Option<&Value>, is_metric: bool) -> SortKey<'_> {
        match value {
            None | Some(Value::Null) => SortKey::Null,
            Some(Value::Number(number)) => numeric_key(number.as_str()),
            Some(Value::String(text)) if is_metric => numeric_key(text),
            Some(Value::String(text)) => SortKey::Text(text),
            Some(other) => SortKey::Other(other.to_string()),
        }
    }

    fn numeric_key(text: &str) -> SortKey<'_> {
        BigDecimal::from_str(text)
            .map_or(SortKey::Text(text), |number| SortKey::Numeric(number, text))
    }

    key(left, is_metric).cmp(&key(right, is_metric))
}

fn and_optional<const N: usize>(filters: [Option<FilterTree>; N]) -> Option<FilterTree> {
    conjunction(filters.into_iter().flatten().collect())
}

fn conjunction(filters: Vec<FilterTree>) -> Option<FilterTree> {
    match filters.len() {
        0 => None,
        1 => filters.into_iter().next(),
        _ => Some(FilterTree::And { filters }),
    }
}

fn previous_exclusion(filters: &[FilterTree]) -> Option<FilterTree> {
    let excluded = match filters {
        [] => return None,
        [filter] => filter.clone(),
        _ => FilterTree::Or {
            filters: filters.to_vec(),
        },
    };
    Some(FilterTree::NotTrue {
        filter: Box::new(excluded),
    })
}

fn reject_output_dimension_filter(
    filter: Option<&FilterTree>,
    dimension: &str,
) -> Result<(), QueryError> {
    let Some(filter) = filter else {
        return Ok(());
    };
    match filter {
        FilterTree::And { filters } | FilterTree::Or { filters } => filters
            .iter()
            .try_for_each(|child| reject_output_dimension_filter(Some(child), dimension)),
        FilterTree::Not { filter } | FilterTree::NotTrue { filter } => {
            reject_output_dimension_filter(Some(filter), dimension)
        }
        FilterTree::Condition(condition) if condition.column == dimension => {
            Err(QueryError::UnsupportedCalculation(format!(
                "Filtering by allocation output dimension '{dimension}' is not yet supported; filter the underlying FOCUS fields instead"
            )))
        }
        FilterTree::Condition(_) => Ok(()),
    }
}

const fn allocation_error(error: crate::AllocationError) -> QueryError {
    match error {
        crate::AllocationError::ResultLimitExceeded => QueryError::ResultLimitExceeded,
        crate::AllocationError::InvalidInputs => QueryError::Allocation(error),
    }
}

const fn granularity_rank(granularity: Granularity) -> u8 {
    match granularity {
        Granularity::Hourly => 0,
        Granularity::Daily => 1,
        Granularity::Weekly => 2,
        Granularity::Monthly => 3,
    }
}

fn parse_granularity(value: &str) -> Result<Granularity, QueryError> {
    match value {
        "hourly" => Ok(Granularity::Hourly),
        "daily" => Ok(Granularity::Daily),
        "weekly" => Ok(Granularity::Weekly),
        "monthly" => Ok(Granularity::Monthly),
        _ => Err(QueryError::CalculationInvariant(format!(
            "Invalid stored telemetry granularity '{value}'"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_requires_present_non_null_bounded_metrics() {
        let row = serde_json::from_str(
            r#"{"cost":9007199254740993.125,"credit":"-0.125","null":null,"large":"1e131072","invalid":"NaN"}"#,
        )
        .unwrap();
        assert_eq!(
            row_decimal(&row, "cost").unwrap(),
            "9007199254740993.125".parse::<BigDecimal>().unwrap()
        );
        assert_eq!(
            row_decimal(&row, "credit").unwrap(),
            "-0.125".parse::<BigDecimal>().unwrap()
        );
        for name in ["missing", "null"] {
            assert!(
                matches!(
                    row_decimal(&row, name),
                    Err(QueryError::CalculationInvariant(_))
                ),
                "{name}"
            );
        }
        for name in ["large", "invalid"] {
            assert!(
                matches!(
                    row_decimal(&row, name),
                    Err(QueryError::UnsupportedCalculation(_))
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn uncovered_telemetry_credits_return_to_fallback() {
        let amount = |cost: i64| AllocationAmount {
            period: None,
            metrics: BTreeMap::from([("effective_cost".to_string(), BigDecimal::from(cost))]),
        };
        let covered = BTreeMap::from([(None, amount(10).metrics)]);
        let residual = residual_amounts(&[amount(7)], &covered);
        let rows = allocate_exact(&residual, &[], "Other").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].element, "Other");
        assert_eq!(rows[0].metrics, amount(-3).metrics);
    }

    #[test]
    fn telemetry_filter_scopes_must_be_disjoint() {
        let first = BTreeMap::from([(
            "service_name".to_string(),
            vec!["RDS".to_string(), "S3".to_string()],
        )]);
        let overlap = BTreeMap::from([("service_name".to_string(), vec!["RDS".to_string()])]);
        assert!(validate_disjoint_scopes([&first, &overlap].into_iter()).is_err());
        assert!(matches!(
            validate_disjoint_scopes(std::iter::repeat_n(&first, 1_415)),
            Err(QueryError::ResultLimitExceeded)
        ));
    }

    #[test]
    fn telemetry_filter_scopes_accept_disjoint_values() {
        let first = BTreeMap::from([("service_name".to_string(), vec!["RDS".to_string()])]);
        let second = BTreeMap::from([("service_name".to_string(), vec!["S3".to_string()])]);
        assert!(validate_disjoint_scopes([&first, &second].into_iter()).is_ok());
    }

    #[test]
    fn telemetry_filter_scopes_on_different_keys_may_overlap() {
        let provider = BTreeMap::from([("provider_name".to_string(), vec!["AWS".to_string()])]);
        let service = BTreeMap::from([("service_name".to_string(), vec!["S3".to_string()])]);
        assert!(validate_disjoint_scopes([&provider, &service].into_iter()).is_err());
    }

    #[test]
    fn telemetry_filter_scopes_are_disjoint_when_one_shared_key_cannot_overlap() {
        let first = BTreeMap::from([
            ("provider_name".to_string(), vec!["AWS".to_string()]),
            ("service_name".to_string(), vec!["S3".to_string()]),
        ]);
        let second = BTreeMap::from([
            ("provider_name".to_string(), vec!["Azure".to_string()]),
            ("service_name".to_string(), vec!["S3".to_string()]),
        ]);
        assert!(validate_disjoint_scopes([&first, &second].into_iter()).is_ok());
    }

    #[test]
    fn even_recipient_expansion_is_bounded_before_collection() {
        let amounts = vec![
            AllocationAmount {
                period: None,
                metrics: BTreeMap::new()
            };
            21
        ];
        let selection = RecipientSelection {
            include: (0..500).map(|index| format!("recipient-{index}")).collect(),
            exclude: vec![],
        };
        assert!(matches!(
            explicit_even_weights(&amounts, &selection, "Other"),
            Err(QueryError::ResultLimitExceeded)
        ));
    }

    #[test]
    fn allocation_buckets_use_utc_before_calendar_truncation() {
        // Monday locally, but still Sunday in the previous month in UTC.
        let period = "2024-04-01T01:30:15+02:00";
        for (granularity, expected) in [
            (Granularity::Hourly, "2024-03-31T23:00:00+00:00"),
            (Granularity::Daily, "2024-03-31T00:00:00+00:00"),
            (Granularity::Weekly, "2024-03-25T00:00:00+00:00"),
            (Granularity::Monthly, "2024-03-01T00:00:00+00:00"),
        ] {
            assert_eq!(truncate_period(period, granularity).unwrap(), expected);
        }
    }

    #[test]
    fn monthly_telemetry_weights_apply_to_each_daily_cost_bucket() {
        let weights = vec![AllocationWeight {
            period: Some("2026-08-01T00:00:00+00:00".to_string()),
            element: "checkout".to_string(),
            weight: BigDecimal::from(3),
        }];
        let amounts = [
            AllocationAmount {
                period: Some("2026-08-14T00:00:00+00:00".to_string()),
                metrics: BTreeMap::new(),
            },
            AllocationAmount {
                period: Some("2026-08-15T00:00:00+00:00".to_string()),
                metrics: BTreeMap::new(),
            },
        ];

        let aligned =
            align_telemetry_weights(&weights, &amounts, Granularity::Monthly, Granularity::Daily)
                .expect("weights align");

        assert_eq!(aligned.len(), 2);
        assert_eq!(aligned[0].period, amounts[0].period);
        assert_eq!(aligned[1].period, amounts[1].period);
    }

    #[test]
    fn previous_exclusion_total_classifies_null_predicates() {
        let filter = FilterTree::Condition(Condition {
            column: "tag:team".to_string(),
            op: FilterOp::Eq,
            value: Value::String("platform".to_string()),
        });
        assert!(matches!(
            previous_exclusion(&[filter]),
            Some(FilterTree::NotTrue { .. })
        ));
    }

    #[test]
    fn internal_spec_compiles_limit_10001() {
        let outer = QuerySpec {
            dimensions: vec![],
            metrics: vec!["effective_cost".to_string()],
            filters: None,
            time_range: costtorch_core::dimension::TimeRange {
                start: "2024-09-01".to_string(),
                end: "2024-10-01".to_string(),
                granularity: Granularity::Monthly,
            },
            sort: vec![],
            limit: 1,
            include_time_series: false,
            distinct: false,
            comparison: None,
        };
        let internal = internal_spec(&outer, vec![], outer.metrics.clone(), None);
        let compiled = crate::compile_query(&internal, &[]).expect("compile internal query");
        assert_eq!(
            compiled.params.last(),
            Some(&crate::QueryParam::Integer(10_001))
        );
    }

    #[test]
    fn compare_values_defines_a_strict_total_order_for_metrics_and_labels() {
        let twenty = serde_json::json!(20);
        let hundred = serde_json::json!(100);
        let neg_fifty = serde_json::json!(-50);
        let decimal_str = serde_json::json!("20.5");

        assert_eq!(
            compare_values(Some(&twenty), Some(&hundred), true),
            Ordering::Less
        );
        assert_eq!(
            compare_values(Some(&neg_fifty), Some(&twenty), true),
            Ordering::Less
        );
        assert_eq!(
            compare_values(Some(&twenty), Some(&decimal_str), true),
            Ordering::Less
        );
        assert_eq!(
            compare_values(Some(&decimal_str), Some(&hundred), true),
            Ordering::Less
        );

        // Verify antisymmetry and transitivity across mixed numeric, non-numeric,
        // scientific-notation, and null values for both metric and label modes.
        let sample = [
            None,
            Some(serde_json::json!(null)),
            Some(serde_json::json!(-50)),
            Some(serde_json::json!(0)),
            Some(serde_json::json!("-0")),
            Some(serde_json::json!("2")),
            Some(serde_json::json!("9")),
            Some(serde_json::json!("10")),
            Some(serde_json::json!(10)),
            Some(serde_json::json!("11")),
            Some(serde_json::json!("1e2")),
            Some(serde_json::json!("1a")),
            Some(serde_json::json!("10a")),
            Some(serde_json::json!("Other")),
        ];
        for is_metric in [false, true] {
            for a in &sample {
                assert_eq!(
                    compare_values(a.as_ref(), a.as_ref(), is_metric),
                    Ordering::Equal
                );
                for b in &sample {
                    let first_second = compare_values(a.as_ref(), b.as_ref(), is_metric);
                    let second_first = compare_values(b.as_ref(), a.as_ref(), is_metric);
                    assert_eq!(first_second, second_first.reverse(), "antisymmetry failed");
                    for c in &sample {
                        let second_third = compare_values(b.as_ref(), c.as_ref(), is_metric);
                        let first_third = compare_values(a.as_ref(), c.as_ref(), is_metric);
                        if first_second != Ordering::Greater && second_third != Ordering::Greater {
                            assert_ne!(first_third, Ordering::Greater, "transitivity failed");
                        }
                    }
                }
            }
        }
    }
}

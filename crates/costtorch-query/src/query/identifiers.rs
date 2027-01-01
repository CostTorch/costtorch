//! SQL identifier validation, dimension expression resolution, and metric compilation.

use std::fmt::Write;

use costtorch_core::dimension::{
    Dimension, DimensionType, QuerySpec, RuleCondition, RuleOp, SortDirection,
    cost_attribution_column, private_cost_field,
};

use crate::query::filter::{
    compile_membership, push_param, push_text_param, push_value_param, require_string,
};
use crate::query::{QueryError, QueryParam};

/// Resolve a dimension name to its SQL expression.
///
/// Resolution has this order:
///
/// 1. Use a reserved column or a matching registered definition
/// 2. Extract a tag when the name starts with `tag:`
/// 3. Return [`QueryError::UnknownDimension`].
///
/// An allocation definition returns [`QueryError::UnknownDimension`]. The API
/// executes it through the shared-cost allocation query path.
pub(super) fn resolve_dimension(
    name: &str,
    definitions: &[Dimension],
    params: &mut Vec<QueryParam>,
) -> Result<String, QueryError> {
    // Currency columns are reserved canonical dimensions, available without a migration.
    if matches!(
        name,
        "billing_currency" | "pricing_currency" | "payment_currency"
    ) {
        return Ok(name.to_string());
    }
    // First, check registered definitions.
    if let Some(dim) = definitions.iter().find(|d| d.name == name) {
        return match dim.dim_type {
            DimensionType::Builtin | DimensionType::Tag => dim
                .expression
                .clone()
                .ok_or_else(|| QueryError::UnknownDimension(name.to_string())),
            DimensionType::Custom => compile_custom_dimension(dim, params),
            DimensionType::Allocation => Err(QueryError::UnknownDimension(name.to_string())),
        };
    }

    // Preserve pre-existing custom definitions when a migration skipped a
    // conflicting name. Standalone compilation also works without the catalogue.
    if let Some(column) = cost_attribution_column(name) {
        return Ok(column.to_owned());
    }

    // Then, check the tag shorthand.
    if name.starts_with("tag:") {
        return resolve_column(name);
    }

    // The caller has already validated the identifier syntax.
    Err(QueryError::UnknownDimension(name.to_string()))
}

/// Compile a custom dimension's rules into a parameterized `CASE WHEN ... END` expression.
fn compile_custom_dimension(
    dim: &Dimension,
    params: &mut Vec<QueryParam>,
) -> Result<String, QueryError> {
    let mut cases = String::new();
    for rule in &dim.rules {
        let cond_sql = compile_rule_conditions(&rule.conditions, params)?;
        // THEN-clause precedence: extract > value_from > value.
        // `extract`/`value_from` resolve to validated column expressions (never raw
        // interpolation); plain `value` stays a bind parameter.
        let then_expr = if let Some(ex) = &rule.extract {
            if ex.group == 0 {
                return Err(QueryError::InvalidFilterValue {
                    op: "extract".to_string(),
                    expected: "capture group index >= 1 (group 0 is not a valid array index)"
                        .to_string(),
                });
            }
            let col = resolve_column(&ex.column)?;
            let pidx = bind_regex(params, &ex.pattern)?;
            format!("(regexp_match({col}, ${pidx}))[{}]", ex.group)
        } else if let Some(vf) = &rule.value_from {
            resolve_column(vf)?
        } else {
            format!(
                "${}",
                push_param(params, QueryParam::Text(rule.value.clone()))
            )
        };
        let _ = write!(cases, "WHEN {cond_sql} THEN {then_expr} ");
    }
    let fallback_idx = push_param(params, QueryParam::Text(dim.fallback.clone()));
    if cases.is_empty() {
        Ok(format!("CASE WHEN true THEN ${fallback_idx} END"))
    } else {
        Ok(format!("CASE {cases}ELSE ${fallback_idx} END"))
    }
}

/// Compile a dimension rule's conditions into a single SQL boolean expression.
fn compile_rule_conditions(
    conditions: &[RuleCondition],
    params: &mut Vec<QueryParam>,
) -> Result<String, QueryError> {
    let mut parts: Vec<String> = conditions
        .iter()
        .map(|c| compile_rule_condition(c, params))
        .collect::<Result<_, QueryError>>()?;
    if parts.len() == 1 {
        Ok(parts.swap_remove(0))
    } else {
        Ok(format!("({})", parts.join(" AND ")))
    }
}

/// Compile a single rule condition to a parameterized SQL comparison.
fn compile_rule_condition(
    cond: &RuleCondition,
    params: &mut Vec<QueryParam>,
) -> Result<String, QueryError> {
    let col = resolve_column(&cond.column)?;

    match cond.op {
        RuleOp::Eq => {
            let idx = push_value_param(params, &cond.value, "eq")?;
            Ok(format!("{col} = ${idx}"))
        }
        RuleOp::Neq => {
            let idx = push_value_param(params, &cond.value, "neq")?;
            Ok(format!("{col} != ${idx}"))
        }
        RuleOp::Like => {
            let idx = push_text_param(params, &cond.value, "like", "a string pattern")?;
            Ok(format!("{col} LIKE ${idx}"))
        }
        RuleOp::StartsWith | RuleOp::EndsWith | RuleOp::Contains => {
            let (prefix, op, suffix) = match cond.op {
                RuleOp::StartsWith => ("", "starts_with", "%"),
                RuleOp::EndsWith => ("%", "ends_with", ""),
                _ => ("%", "contains", "%"),
            };
            let value = require_string(&cond.value, op, "a string")?;
            let idx = push_param(params, QueryParam::Text(format!("{prefix}{value}{suffix}")));
            Ok(format!("{col} LIKE ${idx}"))
        }
        RuleOp::In | RuleOp::NotIn => {
            // Unlike filters, rules accept a scalar and define empty-set membership.
            let values = match &cond.value {
                serde_json::Value::Array(values) => values.as_slice(),
                value => std::slice::from_ref(value),
            };
            let negated = cond.op == RuleOp::NotIn;
            if values.is_empty() {
                return Ok(if negated { "TRUE" } else { "FALSE" }.to_string());
            }
            compile_membership(&col, values, params, negated)
        }
        RuleOp::IsNull => Ok(format!("{col} IS NULL")),
        RuleOp::IsNotNull => Ok(format!("{col} IS NOT NULL")),
        RuleOp::Regex => {
            let pattern = require_string(&cond.value, "regex", "a string regex pattern")?;
            let idx = bind_regex(params, pattern)?;
            Ok(format!("{col} ~ ${idx}"))
        }
    }
}

/// Validate that a name is a safe SQL identifier (alphanumeric + underscore).
/// Rejects names that could be used for SQL injection.
pub fn is_safe_identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Validate a tag key for safe interpolation into `tags->>'{key}'` and
/// `AS "tag:{key}"`.
///
/// Tag keys land in a single-quoted string literal (`tags->>'...'`) and a
/// double-quoted identifier (`AS "tag:..."`), not an unquoted identifier
/// slot. We deny quotes, NUL, and control characters; other characters pass.
pub fn is_safe_tag_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c != '\'' && c != '"' && !c.is_control())
}

/// Validate a dimension name for safe use as a SQL double-quoted identifier.
pub(super) fn is_safe_dimension_name(name: &str) -> bool {
    name.strip_prefix("tag:")
        .map_or_else(|| is_safe_identifier(name), is_safe_tag_key)
}

/// Validate a metric name for safe interpolation into SQL.
pub(super) fn is_safe_metric_name(name: &str) -> bool {
    is_safe_identifier(name)
}

/// Validate a user-supplied regex pattern before it reaches SQL.
fn bind_regex(params: &mut Vec<QueryParam>, pattern: &str) -> Result<usize, QueryError> {
    if pattern.contains('\n') {
        return Err(QueryError::InvalidFilterValue {
            op: "regex".to_string(),
            expected: "a single-line regex pattern without newline characters".to_string(),
        });
    }
    if regex::Regex::new(pattern).is_err() {
        return Err(QueryError::InvalidFilterValue {
            op: "regex".to_string(),
            expected: "a valid regex pattern".to_string(),
        });
    }
    Ok(push_param(params, QueryParam::Text(pattern.to_string())))
}

/// Resolve `tag:<key>` to a JSON tag expression.
pub(super) fn resolve_column(column: &str) -> Result<String, QueryError> {
    let (expression, _) = resolve_column_with_dims(column, &[])?;
    Ok(expression)
}

/// Return the SQL expression and the validated cast suffix for scalar binds.
/// Literal "::" inside a tag key never supplies SQL outside the tag literal.
pub(super) fn resolve_column_with_dims<'a>(
    column: &'a str,
    dimensions: &[Dimension],
) -> Result<(String, &'a str), QueryError> {
    if let Some(tag_key) = column.strip_prefix("tag:") {
        if !is_safe_tag_key(tag_key) {
            return Err(QueryError::InvalidColumnName(column.to_string()));
        }
        return Ok((format!("tags->>'{tag_key}'"), ""));
    }

    if let Some(dim) = dimensions.iter().find(|d| d.name == column)
        && let Some(ref expr) = dim.expression
    {
        return Ok((expr.clone(), ""));
    }

    let (base, cast) = match column.rsplit_once("::") {
        Some((base, ty)) if is_safe_identifier(ty) => (base, &column[base.len()..]),
        _ => (column, ""),
    };
    if !is_safe_identifier(base) || private_cost_field(base) {
        return Err(QueryError::InvalidColumnName(column.to_string()));
    }
    // Before 1.5, requester evidence could be stored as a custom header.
    // Redact the old key at read time without rewriting archived deliveries.
    if base.eq_ignore_ascii_case("extended_attributes") {
        return Ok((
            format!("(extended_attributes - 'RequesterDetails'){cast}"),
            cast,
        ));
    }
    if let Some(expression) = cost_attribution_column(base) {
        return Ok((format!("{expression}{cast}"), cast));
    }
    Ok((column.to_string(), cast))
}

/// Reuse selected expressions, including CASE bind positions. A tag key is
/// safe inside its literal, never as a raw ORDER BY fragment.
pub(super) fn compile_order_by(
    spec: &QuerySpec,
    dim_exprs: &[String],
) -> Result<String, QueryError> {
    let mut sql = String::new();
    for sort in &spec.sort {
        sql.push_str(if sql.is_empty() { "\nORDER BY " } else { ", " });
        let name = &sort.column;
        if let Some(index) = spec.dimensions.iter().position(|dim| dim == name) {
            sql.push_str(&dim_exprs[index]);
        } else if spec.metrics.contains(name) {
            if name == "count" {
                sql.push_str("COUNT(*)");
            } else {
                let _ = write!(sql, "SUM({name})");
            }
        } else if name.starts_with("tag:") {
            // A tag expression must be grouped before it can order aggregate rows.
            return Err(QueryError::InvalidColumnName(name.clone()));
        } else {
            sql.push_str(&resolve_column(name)?);
        }
        sql.push_str(match sort.direction {
            SortDirection::Asc => " ASC",
            SortDirection::Desc => " DESC",
        });
    }
    Ok(sql)
}

/// Append safe aggregations and collect their denomination columns in first-use order.
pub(super) fn compile_metrics(
    metrics: &[String],
    table: &str,
    select: &mut Vec<String>,
) -> Result<Vec<String>, QueryError> {
    use costtorch_core::metric::{MetricAggregation, metric_definition};

    let dataset = match table {
        "cost_lines" => costtorch_core::FocusDataset::CostAndUsage,
        "invoice_details" => costtorch_core::FocusDataset::InvoiceDetail,
        "contract_commitments" => costtorch_core::FocusDataset::ContractCommitment,
        "billing_periods" => costtorch_core::FocusDataset::BillingPeriod,
        _ => return Err(QueryError::InvalidColumnName(table.to_string())),
    };
    let mut columns = Vec::new();
    for metric in metrics {
        let definition = metric_definition(metric)
            .ok_or_else(|| QueryError::UnsupportedMetric(metric.clone()))?;
        if !definition.datasets.contains(&dataset) {
            return Err(QueryError::UnsupportedMetric(format!(
                "{metric} is unavailable in {table}"
            )));
        }
        let name = definition.name;
        select.push(match definition.aggregation {
            Some(MetricAggregation::Count) => r#"COUNT(*) AS "count""#.to_string(),
            Some(MetricAggregation::Sum) => format!(r#"SUM({name}) AS "{name}""#),
            None => {
                return Err(QueryError::UnsupportedMetric(format!(
                    "{metric} has no safe additive aggregation"
                )));
            }
        });
        for column in definition
            .currency_column
            .into_iter()
            .chain(definition.unit_column)
        {
            if !columns.contains(&column) {
                columns.push(column);
            }
        }
    }
    Ok(columns)
}

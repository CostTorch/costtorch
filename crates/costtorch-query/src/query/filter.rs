//! Recursive `FilterTree` compilation and typed SQL parameter binding.

use costtorch_core::decimal::PgDecimal;
use costtorch_core::dimension::{Dimension, DimensionType};
use costtorch_core::filter::{Condition, FilterOp, FilterTree};
use serde_json::Value;

use crate::query::identifiers::{resolve_column_with_dims, resolve_dimension};
use crate::query::{CompiledFilter, QueryError, QueryParam};

/// Compile a `FilterTree` into a parameterized SQL WHERE clause.
///
/// Returns a [`CompiledFilter`] with the SQL fragment and bind parameters.
/// The fragment does **not** include the `WHERE` keyword.
///
/// Filter columns use dimension aliases when definitions are available.
/// A `tag:<key>` column extracts a tag. Other safe names remain raw column
/// references.
///
/// # Errors
///
/// Returns [`QueryError::InvalidFilterValue`] if a condition's value does not
/// match what the operator expects, or [`QueryError::InvalidColumnName`] if a
/// column name contains unsafe characters.
pub fn compile_filter(tree: &FilterTree) -> Result<CompiledFilter, QueryError> {
    compile_filter_with_dims(tree, &[])
}

/// Compile a `FilterTree` with dimension definitions for column alias resolution.
///
/// This is the same as [`compile_filter`] but accepts dimension definitions
/// so that filter columns like `"provider"` resolve to `"provider_name"`.
///
/// # Errors
///
/// Returns [`QueryError::InvalidFilterValue`] if a condition's value does not
/// match what the operator expects, or [`QueryError::InvalidColumnName`] if a
/// column name contains unsafe characters.
pub fn compile_filter_with_dims(
    tree: &FilterTree,
    dimensions: &[Dimension],
) -> Result<CompiledFilter, QueryError> {
    let mut params = Vec::new();
    let sql = compile_filter_node(tree, &mut params, dimensions)?;
    Ok(CompiledFilter { sql, params })
}

pub(super) fn compile_filter_node(
    node: &FilterTree,
    params: &mut Vec<QueryParam>,
    dimensions: &[Dimension],
) -> Result<String, QueryError> {
    match node {
        FilterTree::And { filters } => compile_logical("AND", filters, params, dimensions),
        FilterTree::Or { filters } => compile_logical("OR", filters, params, dimensions),
        FilterTree::Not { filter } => {
            let inner = compile_filter_node(filter, params, dimensions)?;
            Ok(format!("NOT({inner})"))
        }
        FilterTree::NotTrue { filter } => {
            let inner = compile_filter_node(filter, params, dimensions)?;
            Ok(format!("({inner}) IS NOT TRUE"))
        }
        FilterTree::Condition(cond) => compile_filter_condition(cond, params, dimensions),
    }
}

fn compile_logical(
    op: &str,
    children: &[FilterTree],
    params: &mut Vec<QueryParam>,
    dimensions: &[Dimension],
) -> Result<String, QueryError> {
    if children.is_empty() {
        return Ok("TRUE".to_string());
    }
    let parts: Vec<String> = children
        .iter()
        .map(|c| compile_filter_node(c, params, dimensions))
        .collect::<Result<_, QueryError>>()?;
    Ok(format!("({})", parts.join(&format!(" {op} "))))
}

fn compile_filter_condition(
    cond: &Condition,
    params: &mut Vec<QueryParam>,
    dimensions: &[Dimension],
) -> Result<String, QueryError> {
    let (col, cast) = if dimensions.iter().any(|dimension| {
        dimension.name == cond.column && dimension.dim_type == DimensionType::Custom
    }) {
        (resolve_dimension(&cond.column, dimensions, params)?, "")
    } else {
        resolve_column_with_dims(&cond.column, dimensions)?
    };

    let value = &cond.value;
    let (operator, name) = match cond.op {
        FilterOp::IsNull => return Ok(format!("{col} IS NULL")),
        FilterOp::IsNotNull => return Ok(format!("{col} IS NOT NULL")),
        _ if value.is_null() => {
            return Err(QueryError::InvalidFilterValue {
                op: format!("{:?}", cond.op).to_lowercase(),
                expected: "a non-null value (omit value only for is_null/is_not_null)".to_string(),
            });
        }
        FilterOp::In | FilterOp::NotIn => {
            let negated = cond.op == FilterOp::NotIn;
            let values = value
                .as_array()
                .ok_or_else(|| QueryError::InvalidFilterValue {
                    op: if negated { "not_in" } else { "in" }.to_string(),
                    expected: "array of values".to_string(),
                })?;
            return compile_membership(&col, values, params, negated);
        }
        FilterOp::Between => {
            let Some([lo, hi]) = value.as_array().map(Vec::as_slice) else {
                return Err(QueryError::InvalidFilterValue {
                    op: "between".to_string(),
                    expected: "array of exactly two elements".to_string(),
                });
            };
            let lo = push_value_param(params, lo, "between")?;
            let hi = push_value_param(params, hi, "between")?;
            return Ok(format!("{col} BETWEEN ${lo}{cast} AND ${hi}{cast}"));
        }
        FilterOp::Eq => ("=", "eq"),
        FilterOp::Neq => ("!=", "neq"),
        FilterOp::Gt => (">", "gt"),
        FilterOp::Gte => (">=", "gte"),
        FilterOp::Lt => ("<", "lt"),
        FilterOp::Lte => ("<=", "lte"),
        FilterOp::Like => ("LIKE", "like"),
        FilterOp::Ilike => ("ILIKE", "like"),
        FilterOp::Contains => ("@>", "contains"),
        FilterOp::ContainedIn => ("<@", "contained_in"),
    };
    let idx = match cond.op {
        FilterOp::Like | FilterOp::Ilike => {
            push_text_param(params, value, name, "a string pattern")?
        }
        _ => push_value_param(params, value, name)?,
    };
    let cast = match cond.op {
        FilterOp::Contains | FilterOp::ContainedIn => "",
        _ => cast,
    };
    Ok(format!("{col} {operator} ${idx}{cast}"))
}

pub(super) fn compile_membership(
    col: &str,
    arr: &[Value],
    params: &mut Vec<QueryParam>,
    negated: bool,
) -> Result<String, QueryError> {
    let op_name = if negated { "not_in" } else { "in" };
    if arr.is_empty() {
        return Err(QueryError::InvalidFilterValue {
            op: op_name.to_string(),
            expected: "non-empty array of values".to_string(),
        });
    }
    let placeholders: Vec<String> = arr
        .iter()
        .map(|value| push_value_param(params, value, op_name).map(|index| format!("${index}")))
        .collect::<Result<_, QueryError>>()?;
    let op = if negated { "NOT IN" } else { "IN" };
    Ok(format!("{col} {op} ({})", placeholders.join(", ")))
}

pub(super) fn require_string<'a>(
    value: &'a Value,
    op: &str,
    expected: &str,
) -> Result<&'a str, QueryError> {
    value
        .as_str()
        .ok_or_else(|| QueryError::InvalidFilterValue {
            op: op.to_string(),
            expected: expected.to_string(),
        })
}

pub(super) fn push_text_param(
    params: &mut Vec<QueryParam>,
    value: &Value,
    op: &str,
    expected: &str,
) -> Result<usize, QueryError> {
    let value = require_string(value, op, expected)?;
    Ok(push_param(params, QueryParam::Text(value.to_string())))
}

/// Convert one JSON scalar into the exact `PostgreSQL` bind type used by execution.
pub(super) fn push_value_param(
    params: &mut Vec<QueryParam>,
    value: &Value,
    op: &str,
) -> Result<usize, QueryError> {
    let invalid = || QueryError::InvalidFilterValue {
        op: op.to_string(),
        expected: "a scalar string, exact number, or boolean".to_string(),
    };
    let param = match value {
        Value::String(value) => QueryParam::Text(value.clone()),
        Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                QueryParam::Integer(value)
            } else {
                let decimal = value.as_str().parse::<PgDecimal>().map_err(|_| invalid())?;
                QueryParam::Numeric(decimal.into_inner())
            }
        }
        Value::Bool(value) => QueryParam::Bool(*value),
        Value::Null | Value::Array(_) | Value::Object(_) => return Err(invalid()),
    };
    Ok(push_param(params, param))
}

/// Push a bind parameter, return its 1-based index.
pub(super) fn push_param(params: &mut Vec<QueryParam>, value: QueryParam) -> usize {
    params.push(value);
    params.len()
}

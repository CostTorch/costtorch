//! Shared test helpers for integration tests.
//!
//! Provides common functions for executing compiled queries, extracting
//! numeric values from JSON result rows, and building standard dimensions.
//!
//! # Usage
//!
//! ```rust,ignore
//! use costtorch_test_utils::helpers::*;
//!
//! let rows = execute_query(&pool, &spec, &dims).await;
//! let cost = json_cost(&rows[0], "effective_cost");
//! let row = find_row(&rows, "provider", "AWS");
//! let total = sum_cost(&rows, "effective_cost");
//! ```

#![allow(
    clippy::missing_panics_doc,
    clippy::doc_markdown,
    clippy::ref_option,
    clippy::redundant_closure,
    clippy::missing_const_for_fn
)]

use bigdecimal::BigDecimal;
use costtorch_core::dimension::{Dimension, DimensionType};
use costtorch_query::{QueryParam, compile_query, compile_query_for_table};
use sqlx::PgConnection;

/// Extract a BigDecimal from a JSON row field.
///
/// Handles both string and number JSON values (integer or float).
/// `PostgreSQL` `to_jsonb` serializes NUMERIC columns as strings,
/// while COUNT produces integers. This function handles both cases.
pub fn json_cost(row: &serde_json::Map<String, serde_json::Value>, field: &str) -> BigDecimal {
    match row.get(field) {
        Some(serde_json::Value::String(s)) => s.parse().unwrap_or_default(),
        Some(serde_json::Value::Number(n)) => {
            // n.to_string().parse() handles both integers and floats
            // without special-casing or floating-point precision loss.
            n.to_string().parse().unwrap_or_default()
        }
        _ => BigDecimal::from(0),
    }
}

/// Execute a compiled QuerySpec against `cost_lines` and return rows as JSON maps.
///
/// Wraps the compiled SQL in `SELECT to_jsonb(sub) FROM (...) sub` so that
/// all result columns are returned as a single JSON object per row.
pub async fn execute_query(
    conn: &mut PgConnection,
    spec: &costtorch_core::dimension::QuerySpec,
    dims: &[Dimension],
) -> Vec<serde_json::Map<String, serde_json::Value>> {
    execute_query_on_table(conn, spec, dims, "cost_lines").await
}

/// Execute a compiled QuerySpec against any table and return rows as JSON maps.
///
/// Use this for `billing_periods`, `invoice_details`, and `contract_commitments`
/// tables.
pub async fn execute_query_on_table(
    conn: &mut PgConnection,
    spec: &costtorch_core::dimension::QuerySpec,
    dims: &[Dimension],
    table: &str,
) -> Vec<serde_json::Map<String, serde_json::Value>> {
    let compiled = if table == "cost_lines" {
        compile_query(spec, dims).unwrap()
    } else {
        compile_query_for_table(spec, dims, table).unwrap()
    };

    let wrapped_sql = format!("SELECT to_jsonb(sub) FROM ({}) sub", compiled.sql);

    let mut query =
        sqlx::query_scalar::<_, serde_json::Value>(sqlx::AssertSqlSafe(wrapped_sql.as_str()));
    for param in &compiled.params {
        match param {
            QueryParam::Text(value) => query = query.bind(value.clone()),
            QueryParam::Numeric(value) => query = query.bind(value.clone()),
            QueryParam::Integer(value) => query = query.bind(*value),
            QueryParam::Bool(value) => query = query.bind(*value),
        }
    }

    let rows: Vec<serde_json::Value> = query.fetch_all(conn).await.unwrap();
    rows.into_iter()
        .filter_map(|val| val.as_object().cloned())
        .collect()
}

/// Find a row by dimension value.
///
/// Returns the first row where `row[dim] == value` (as a string).
pub fn find_row<'a>(
    rows: &'a [serde_json::Map<String, serde_json::Value>],
    dim: &str,
    value: &str,
) -> Option<&'a serde_json::Map<String, serde_json::Value>> {
    rows.iter()
        .find(|r| r.get(dim).and_then(|v| v.as_str()) == Some(value))
}

/// Find a row by dimension value, panicking if not found.
///
/// Use this in tests where the row must exist.
pub fn find_row_unwrap<'a>(
    rows: &'a [serde_json::Map<String, serde_json::Value>],
    dim: &str,
    value: &str,
) -> &'a serde_json::Map<String, serde_json::Value> {
    find_row(rows, dim, value).unwrap_or_else(|| panic!("No row found where {dim} = '{value}'"))
}

/// Sum a numeric field across all rows.
pub fn sum_cost(rows: &[serde_json::Map<String, serde_json::Value>], field: &str) -> BigDecimal {
    rows.iter()
        .map(|r| json_cost(r, field))
        .fold(BigDecimal::from(0), |acc, x| acc + x)
}

/// Get the string value of a field in a row.
pub fn str_val<'a>(
    row: &'a serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Option<&'a str> {
    row.get(field).and_then(|v| v.as_str())
}

/// Get sorted unique dimension values from result rows.
pub fn dim_values(rows: &[serde_json::Map<String, serde_json::Value>], dim: &str) -> Vec<String> {
    let mut vals: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get(dim).and_then(|v| v.as_str()).map(String::from))
        .collect();
    vals.sort();
    vals
}

/// Create a builtin dimension that maps directly to a FOCUS column.
pub fn builtin(name: &str, expression: &str) -> Dimension {
    Dimension {
        name: name.to_string(),
        label: name.to_string(),
        dim_type: DimensionType::Builtin,
        expression: Some(expression.to_string()),
        rules: vec![],
        fallback: String::new(),
        allocation: None,
        revision: 1,
        definition_hash: None,
    }
}

/// Create a custom dimension with rules and a fallback value.
pub fn custom_dim(
    name: &str,
    rules: Vec<costtorch_core::dimension::DimensionRule>,
    fallback: &str,
) -> Dimension {
    Dimension {
        name: name.to_string(),
        label: name.to_string(),
        dim_type: DimensionType::Custom,
        expression: None,
        rules,
        fallback: fallback.to_string(),
        allocation: None,
        revision: 1,
        definition_hash: None,
    }
}

/// Create a dimension rule with conditions and a resulting value.
pub fn rule(
    value: &str,
    conditions: Vec<costtorch_core::dimension::RuleCondition>,
) -> costtorch_core::dimension::DimensionRule {
    // Keep optional rule outputs absent in the basic test dimension.
    costtorch_core::dimension::DimensionRule {
        conditions,
        value: value.to_string(),
        value_from: None,
        extract: None,
    }
}

/// Create a dimension rule whose value comes from another column, such as a tag.
/// `value_from` takes precedence over the static `value` field at compile time.
pub fn rule_from(
    value_from: &str,
    conditions: Vec<costtorch_core::dimension::RuleCondition>,
) -> costtorch_core::dimension::DimensionRule {
    costtorch_core::dimension::DimensionRule {
        conditions,
        value: String::new(),
        value_from: Some(value_from.to_string()),
        extract: None,
    }
}

/// Create a dimension rule whose value is derived via regex extraction.
pub fn rule_extract(
    extract: costtorch_core::dimension::ExtractSpec,
    conditions: Vec<costtorch_core::dimension::RuleCondition>,
) -> costtorch_core::dimension::DimensionRule {
    costtorch_core::dimension::DimensionRule {
        conditions,
        value: String::new(),
        value_from: None,
        extract: Some(extract),
    }
}

/// Build a regex extraction spec (1-based capture group).
pub fn extract_spec(
    column: &str,
    pattern: &str,
    group: usize,
) -> costtorch_core::dimension::ExtractSpec {
    costtorch_core::dimension::ExtractSpec {
        column: column.to_string(),
        pattern: pattern.to_string(),
        group,
    }
}

/// Create a rule condition (column, operator, value).
pub fn rc(
    column: &str,
    op: costtorch_core::dimension::RuleOp,
    value: serde_json::Value,
) -> costtorch_core::dimension::RuleCondition {
    costtorch_core::dimension::RuleCondition {
        column: column.to_string(),
        op,
        value,
    }
}

/// Create a rule condition using the shorthand name.
pub fn rule_cond(
    column: &str,
    op: costtorch_core::dimension::RuleOp,
    value: serde_json::Value,
) -> costtorch_core::dimension::RuleCondition {
    rc(column, op, value)
}

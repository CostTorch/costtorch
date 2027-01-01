//! Cost and Usage query execution and response formatting.

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use costtorch_core::dimension::QuerySpec;
use serde_json::{Map, Value};

use crate::error::{ApiError, success};
use crate::routes::dimension_input::parse_dimension_values;
use crate::routes::query_helpers;
use crate::state::AppState;

/// Execute a Cost and Usage query.
///
/// The request body is a [`QueryRequest`]:
///
/// ```json
/// {
///   "spec": {
///     "dimensions": ["service", "region"],
///     "metrics": ["effective_cost"],
///     "filters": { "type": "condition", "column": "provider_name", "op": "eq", "value": "AWS" },
///     "time_range": { "start": "2024-09-01", "end": "2024-10-01", "granularity": "monthly" },
///     "sort": [{ "column": "effective_cost", "direction": "desc" }],
///     "limit": 20
///   },
///   "dimensions_defs": [],
///   "format": "csv"
/// }
/// ```
///
/// `format` defaults to `json`. The `csv` and `ndjson` formats contain result
/// rows only.
///
/// # Errors
///
/// Returns `400` for invalid filter values or query execution failures,
/// `422` for unknown dimensions, `500` for database errors.
pub async fn execute_query(
    State(state): State<std::sync::Arc<AppState>>,
    Json(req): Json<QueryRequest>,
) -> Result<Response, ApiError> {
    let result = if let Some(id) = req.change_set_id {
        if !req.dimensions_defs.is_empty() {
            return Err(ApiError::UnprocessableEntity(
                "Use either change_set_id or inline definitions".into(),
            ));
        }
        crate::proposals::staged_query(&state, id, req.spec).await?
    } else {
        let dimensions = parse_dimension_values(req.dimensions_defs)?;
        query_helpers::calculate(&state, req.spec, dimensions, "cost_lines").await?
    };
    Ok(match req.format {
        QueryFormat::Json => success(result).into_response(),
        QueryFormat::Csv => render_csv(&result.rows),
        QueryFormat::Ndjson => render_ndjson(&result.rows),
    })
}

/// Build a `text/csv` response.
///
/// The first row supplies the column order. SQL null values become empty cells.
/// The `csv` crate supplies RFC 4180 quoting. Numeric text stays exact.
fn render_csv(rows: &[Map<String, Value>]) -> Response {
    let mut wtr = csv::Writer::from_writer(Vec::new());
    if let Some(first) = rows.first() {
        // Preserve the SELECT column order in the CSV header.
        wtr.write_record(first.keys())
            .expect("in-memory csv write is infallible");
        for row in rows {
            let cells = first
                .keys()
                .map(|key| cell_value(row.get(key).unwrap_or(&Value::Null)));
            wtr.write_record(cells)
                .expect("in-memory csv write is infallible");
        }
    }
    let body = wtr.into_inner().expect("in-memory csv flush is infallible");

    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"costtorch-export.csv\"",
            ),
        ],
        Body::from(body),
    )
        .into_response()
}

/// Build an NDJSON body with one object on each line.
fn render_ndjson(rows: &[Map<String, Value>]) -> Response {
    let mut body = Vec::new();
    for row in rows {
        serde_json::to_writer(&mut body, row).expect("row came from the DB as JSON");
        body.push(b'\n');
    }

    (
        [(header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8")],
        Body::from(body),
    )
        .into_response()
}

/// Render a single JSON value as a CSV cell string.
///
/// Null values become empty cells. Numeric values use the exact JSON text.
/// A tab neutralizes a string that starts with a spreadsheet formula prefix.
fn cell_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) if serde_json::from_str::<serde_json::Number>(s).is_ok() => s.clone(),
        Value::String(s) => sanitize_formula(s),
        // Numbers retain their exact text; structured values use JSON.
        other => other.to_string(),
    }
}

/// Prefix a potential spreadsheet formula with a tab.
fn sanitize_formula(s: &str) -> String {
    if matches!(s.as_bytes().first(), Some(b'=' | b'+' | b'-' | b'@')) {
        format!("\t{s}")
    } else {
        s.to_string()
    }
}

/// The request body for `POST /api/v1/query`.
#[derive(Debug, serde::Deserialize)]
pub struct QueryRequest {
    /// Optional durable proposal overlay; cannot be combined with inline definitions.
    #[serde(default)]
    pub change_set_id: Option<i64>,
    /// The query specification to execute.
    pub spec: QuerySpec,
    /// Optional inline dimension definitions (override stored ones by name).
    #[serde(default)]
    pub dimensions_defs: Vec<Value>,
    /// Response format: `json` (default), `csv`, or `ndjson`.
    #[serde(default)]
    pub format: QueryFormat,
}

/// Response format for `POST /api/v1/query`.
///
/// Defaults to `Json` (the existing envelope) for backward compatibility.
#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueryFormat {
    /// JSON envelope `{ "success": true, "data": { ... } }` (default).
    #[default]
    Json,
    /// CSV download (`text/csv`).
    Csv,
    /// Newline-delimited JSON (`application/x-ndjson`).
    Ndjson,
}

// ── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_value_null_is_empty() {
        assert_eq!(cell_value(&Value::Null), "");
    }

    #[test]
    fn cell_value_string_is_raw() {
        assert_eq!(cell_value(&Value::String("a,b".into())), "a,b");
    }

    #[test]
    fn cell_value_neutralizes_formula_injection() {
        // OWASP CSV-injection: cells starting with = + - @ get a tab prefix.
        assert_eq!(
            cell_value(&Value::String("=cmd|'/c calc'!A1".into())),
            "\t=cmd|'/c calc'!A1"
        );
        assert_eq!(cell_value(&Value::String("+1+1".into())), "\t+1+1");
        assert_eq!(cell_value(&Value::String("-1+1".into())), "\t-1+1");
        assert_eq!(cell_value(&Value::String("@SUM(A1)".into())), "\t@SUM(A1)");
        // Normal strings are untouched.
        assert_eq!(
            cell_value(&Value::String("EC2 Instance".into())),
            "EC2 Instance"
        );
        assert_eq!(cell_value(&Value::String("us-east-1".into())), "us-east-1");
    }

    #[test]
    fn cell_value_preserves_exact_negative_decimal_strings() {
        assert_eq!(
            cell_value(&Value::String("-9007199254740993.125".to_string())),
            "-9007199254740993.125"
        );
        assert_eq!(cell_value(&Value::String("-1+cmd".to_string())), "\t-1+cmd");
    }

    #[test]
    fn cell_value_preserves_high_precision_number() {
        // With serde_json arbitrary_precision, Number keeps exact text —
        // no f64 round-trip, no scientific notation.
        let n: serde_json::Number = serde_json::from_str("12345678901234.56789").unwrap();
        assert_eq!(cell_value(&Value::Number(n)), "12345678901234.56789");
        let tiny: serde_json::Number = serde_json::from_str("0.000000000123456789").unwrap();
        assert_eq!(cell_value(&Value::Number(tiny)), "0.000000000123456789");
    }

    #[test]
    fn format_defaults_to_json() {
        // serde default must be Json (backward compat) — deserializing without
        // the field yields Json.
        let req: QueryRequest = serde_json::from_str(
            r#"{"spec":{"dimensions":[],"metrics":[],"time_range":{"start":"2024-01-01","end":"2024-02-01","granularity":"monthly"}}}"#,
        )
        .expect("default format parses");
        assert!(matches!(req.format, QueryFormat::Json));
    }

    #[test]
    fn format_parses_lowercase() {
        let req: QueryRequest = serde_json::from_str(
            r#"{"spec":{"dimensions":[],"metrics":[],"time_range":{"start":"2024-01-01","end":"2024-02-01","granularity":"monthly"}},"format":"csv"}"#,
        )
        .expect("csv format parses");
        assert!(matches!(req.format, QueryFormat::Csv));
    }
}

//! Read-only delivery evidence, including the original CSV on explicit request.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderName, header};
use costtorch_query::provenance::{self, DeliveryRowPage, ProvenanceError};
use serde::Deserialize;
use serde_json::Value;

use crate::error::{ApiError, ApiResult, bad_request, success};
use crate::state::AppState;

/// Exclusive ordinal cursor and bounded page size for source-row evidence.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowPageRequest {
    /// Return records after this original logical-record ordinal.
    #[serde(default)]
    pub after: i64,
    /// Number of records to return, from one to one thousand.
    #[serde(default = "default_limit")]
    pub limit: i64,
}

async fn ensure_source_ownership(state: &AppState, id: i64) -> Result<(), ApiError> {
    let source: Option<String> = sqlx::query_scalar("SELECT s.name FROM ingestion_deliveries d JOIN sources s ON s.id = d.source_id WHERE d.id = $1")
        .bind(id).fetch_optional(&state.pool).await?;
    if source
        .as_ref()
        .is_some_and(|source| !state.access_policy.can_write_source(source))
    {
        return Err(ApiError::Forbidden(
            "The writer credential does not own this source".to_string(),
        ));
    }
    Ok(())
}

const fn default_limit() -> i64 {
    100
}

impl From<ProvenanceError> for ApiError {
    fn from(error: ProvenanceError) -> Self {
        match error {
            ProvenanceError::InvalidPagination => bad_request(error.to_string()),
            ProvenanceError::Database(error) => Self::from(error),
        }
    }
}

/// Return immutable delivery metadata and its current supersession state.
///
/// # Errors
///
/// Returns 404 for missing delivery evidence or a sanitized database error.
pub async fn get_delivery(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> ApiResult<Value> {
    let mut metadata = provenance::get_delivery(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Ingestion delivery {id} not found")))?;
    let original_access = state.access_policy.role(&headers) == Some(crate::security::Role::Writer)
        && metadata
            .get("source")
            .and_then(Value::as_str)
            .is_some_and(|source| state.access_policy.can_write_source(source));
    if !original_access {
        if let Some(result) = metadata.get_mut("result") {
            redact_original_values(result);
        }
        let _ = metadata
            .as_object_mut()
            .ok_or_else(|| ApiError::InternalServerError("Invalid delivery metadata".to_string()))?
            .insert("original_values_redacted".to_string(), Value::Bool(true));
    }
    Ok(success(metadata))
}

fn redact_original_values(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                if matches!(key.as_str(), "value" | "observed_value" | "actual_value") {
                    *value = Value::String("[redacted]".to_string());
                } else {
                    redact_original_values(value);
                }
            }
        }
        Value::Array(array) => {
            for value in array {
                redact_original_values(value);
            }
        }
        _ => {}
    }
}

/// Read a bounded page of original observations and normalized snapshots.
///
/// # Errors
///
/// Rejects unowned sources or invalid cursors; returns 404 for missing deliveries.
pub async fn get_delivery_rows(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Query(page): Query<RowPageRequest>,
) -> ApiResult<DeliveryRowPage> {
    ensure_source_ownership(&state, id).await?;
    let page = provenance::get_delivery_rows(&state.pool, id, page.after, page.limit)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Ingestion delivery {id} not found")))?;
    Ok(success(page))
}

/// Download the original decoded CSV bytes without rewriting or sanitizing them.
///
/// # Errors
///
/// Returns 404 for a missing delivery or a sanitized database error.
pub async fn get_delivery_content(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<([(HeaderName, &'static str); 2], String), ApiError> {
    ensure_source_ownership(&state, id).await?;
    let value = provenance::get_delivery_content(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::NotFound("Ingestion delivery not found".to_owned()))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"delivery.csv\"",
            ),
        ],
        value,
    ))
}

#[cfg(test)]
mod tests {
    use super::redact_original_values;
    #[test]
    fn original_issue_values_are_not_read_only_metadata() {
        let mut value = serde_json::json!({"records_ingested":1,"issues":[{"column":"BilledCost","value":"sensitive-original-cell","message":"invalid decimal"}],"conformance":{"actual_value":"another-secret","count":2}});
        redact_original_values(&mut value);
        assert!(!value.to_string().contains("sensitive-original-cell"));
        assert!(!value.to_string().contains("another-secret"));
        assert_eq!(value["records_ingested"], 1);
        assert_eq!(value["issues"][0]["message"], "invalid decimal");
    }
}

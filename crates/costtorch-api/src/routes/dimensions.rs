//! Dimension management, draft validation, preview, application, and discovery.

use axum::Json;
use axum::extract::{Path, Query, State};
use bigdecimal::BigDecimal;
use costtorch_core::dimension::{
    Dimension, DimensionType, Granularity, QuerySpec, SortDirection, SortSpec, TimeRange,
};
use costtorch_query::{
    DimensionValuesOptions, ValueSort, compile_dimension_values_query, compile_filter,
    compile_query, load_stored_dimension,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::error::{ApiError, ApiResult, bad_request, success};
use crate::routes::dimension_input::{dimension_scope, parse_dimension_value};
use crate::routes::query_helpers::{QuerySession, exclusion_predicate, load_stored_dimensions};
use crate::state::AppState;

/// Response containing all stored dimension definitions.
#[derive(Debug, Serialize)]
pub struct DimensionListResponse {
    /// Stored dimensions.
    pub dimensions: Vec<Dimension>,
    /// Number of returned dimensions.
    pub count: usize,
}

/// Request body for creating a dimension.
#[derive(Debug, Deserialize)]
pub struct CreateDimensionRequest {
    /// Dimension definition in the accepted wire format.
    pub dimension: Value,
    /// Current persisted revision; required when updating an existing definition.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// Request that applies a previously tested dimension draft.
#[derive(Debug, Deserialize)]
pub struct ApplyDimensionRequest {
    /// Structured draft that produced the tested preview hash.
    pub dimension: Value,
    /// Definition hash returned by the successful preview being applied.
    pub tested_hash: String,
    /// Current persisted revision when updating; omit only when creating.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// Request body for previewing a dimension against a query scope.
#[derive(Debug, Deserialize)]
pub struct PreviewDimensionRequest {
    /// Unpersisted dimension definition.
    pub dimension: Value,
    /// Query scope. Preview replaces dimensions, metrics, and sort while
    /// retaining the time range and filters.
    pub spec: QuerySpec,
}

/// Result of validating and normalizing a dimension definition.
#[derive(Debug, Serialize)]
pub struct DimensionValidationResponse {
    /// Always true for a successful response.
    pub valid: bool,
    /// Normalized safe dimension definition.
    pub dimension: Dimension,
}

/// Coverage summary for an unpersisted dimension preview.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct DimensionPreviewSummary {
    /// Number of resulting dimension buckets.
    pub buckets: usize,
    /// Records evaluated by the preview.
    pub total_records: i64,
    /// Records assigned by an explicit rule.
    pub matched_records: i64,
    /// Records assigned to the configured fallback bucket.
    pub fallback_records: i64,
    /// Records assigned to a null bucket.
    pub null_records: i64,
}

/// Real-data result for an unpersisted dimension definition.
#[derive(Debug, Serialize)]
pub struct DimensionPreviewResponse {
    /// Normalized draft that was executed.
    pub dimension: Dimension,
    /// Exact cost and record-count buckets.
    pub rows: Vec<Map<String, Value>>,
    /// Coverage summary derived from all returned buckets.
    pub summary: DimensionPreviewSummary,
}

/// Confirmation returned after deleting a dimension.
#[derive(Debug, Serialize)]
pub struct DeleteResponse {
    /// Name of the deleted dimension.
    pub deleted: String,
}

/// List all stored dimension definitions.
///
/// # Errors
///
/// Returns `500` on database failure.
pub async fn list_dimensions(
    State(state): State<std::sync::Arc<AppState>>,
) -> ApiResult<DimensionListResponse> {
    let dims = load_stored_dimensions(&state.pool, state.query_timeout).await?;
    let count = dims.len();

    tracing::info!(count, "Listed dimensions");

    Ok(success(DimensionListResponse {
        dimensions: dims,
        count,
    }))
}

/// Get one dimension definition by name.
///
/// # Errors
///
/// Returns `404` if not found, `500` on database failure.
pub async fn get_dimension(
    State(state): State<std::sync::Arc<AppState>>,
    Path(name): Path<String>,
) -> ApiResult<Dimension> {
    tracing::debug!(%name, "Fetching dimension");
    let dim = load_stored_dimension(&state.pool, &name, state.query_timeout)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Dimension '{name}' not found")))?;

    Ok(success(dim))
}

/// Create or update a user-defined dimension.
///
/// Builtin dimensions cannot be created. If a dimension with the same name
/// already exists, updating requires the observed `expected_revision`.
///
/// # Errors
///
/// Returns `400` for reserved names, `409` for missing/stale revisions, or `500` on database failure.
pub async fn create_dimension(
    State(state): State<std::sync::Arc<AppState>>,
    Json(req): Json<CreateDimensionRequest>,
) -> ApiResult<Dimension> {
    let dim = validated_draft(req.dimension)?;
    persist_dimension(&state.pool, dim, req.expected_revision)
        .await
        .map(success)
}

/// Apply a draft only when its tested hash and stored revision are current.
///
/// # Errors
///
/// Returns `409` if the preview hash or expected persisted revision is stale.
pub async fn apply_dimension(
    State(state): State<std::sync::Arc<AppState>>,
    Json(req): Json<ApplyDimensionRequest>,
) -> ApiResult<Dimension> {
    let dim = validated_draft(req.dimension)?;
    let definition_hash = dimension_definition_hash(&dim)?;
    if definition_hash != req.tested_hash {
        return Err(ApiError::Conflict(
            "Dimension changed after it was tested; preview the current draft again".to_string(),
        ));
    }
    persist_dimension(&state.pool, dim, req.expected_revision)
        .await
        .map(success)
}

async fn lock_dimension(
    transaction: &mut sqlx::PgTransaction<'_>,
    name: &str,
) -> Result<Option<(i64, String)>, ApiError> {
    // A row lock cannot protect a name that does not exist yet. Serialize all
    // creates and updates for the same name so two concurrent plan/apply
    // clients cannot both observe an absent dimension and upsert over each
    // other.
    let _lock = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(name)
        .execute(&mut **transaction)
        .await?;
    let current =
        sqlx::query_as("SELECT revision, type FROM dimensions WHERE name = $1 FOR UPDATE")
            .bind(name)
            .fetch_optional(&mut **transaction)
            .await?;
    Ok(current)
}

async fn persist_dimension(
    pool: &sqlx::PgPool,
    mut dim: Dimension,
    expected_revision: Option<i64>,
) -> Result<Dimension, ApiError> {
    tracing::info!(name = %dim.name, dim_type = ?dim.dim_type, "Creating/updating dimension");
    let mut transaction = pool.begin().await?;
    let current = lock_dimension(&mut transaction, &dim.name).await?;
    if current.as_ref().is_some_and(|(_, kind)| kind == "builtin") {
        return Err(ApiError::Conflict(
            "Builtin dimensions cannot be overwritten".to_string(),
        ));
    }
    let current_revision = current.map(|(revision, _)| revision);
    match (current_revision, expected_revision) {
        (None, None) => {}
        (Some(current), Some(expected)) if current == expected => {}
        (Some(current), Some(expected)) => {
            return Err(ApiError::Conflict(format!(
                "Dimension revision changed: expected {expected}, current {current}"
            )));
        }
        (Some(current), None) => {
            return Err(ApiError::Conflict(format!(
                "Dimension already exists at revision {current}; provide expected_revision"
            )));
        }
        (None, Some(expected)) => {
            return Err(ApiError::Conflict(format!(
                "Dimension does not exist; expected_revision {expected} is stale"
            )));
        }
    }

    // Serialize rules to JSONB.
    let rules_json = serde_json::to_value(&dim.rules)
        .map_err(|_| ApiError::InternalServerError("Invalid dimension rules".to_string()))?;
    let allocation_json = dim
        .allocation
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(|error| ApiError::BadRequest {
            message: "Invalid allocation definition".to_string(),
            details: Some(error.to_string()),
        })?;
    let definition_hash = dimension_definition_hash(&dim)?;

    let type_str = match dim.dim_type {
        DimensionType::Builtin => "builtin",
        DimensionType::Tag => "tag",
        DimensionType::Custom => "custom",
        DimensionType::Allocation => "allocation",
    };

    let revision: i64 = sqlx::query_scalar(
        "INSERT INTO dimensions (name, label, type, expression, rules, fallback, allocation, definition_hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (name) DO UPDATE \
         SET label = EXCLUDED.label, \
             type = EXCLUDED.type, \
             expression = EXCLUDED.expression, \
             rules = EXCLUDED.rules, \
             fallback = EXCLUDED.fallback, \
             allocation = EXCLUDED.allocation, \
             definition_hash = EXCLUDED.definition_hash, \
             revision = dimensions.revision + 1, \
             updated_at = NOW() \
         RETURNING revision",
    )
    .bind(&dim.name)
    .bind(&dim.label)
    .bind(type_str)
    .bind(&dim.expression)
    .bind(&rules_json)
    .bind(&dim.fallback)
    .bind(&allocation_json)
    .bind(&definition_hash)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|e| {
        tracing::error!(%e, "Failed to save dimension");
        ApiError::InternalServerError("Failed to save dimension".to_string())
    })?;

    transaction.commit().await?;
    dim.revision = revision;
    dim.definition_hash = Some(definition_hash);
    Ok(dim)
}

pub(crate) fn dimension_definition_hash(dim: &Dimension) -> Result<String, ApiError> {
    let canonical = serde_json::json!({
        "name": dim.name,
        "label": dim.label,
        "type": dim.dim_type,
        "expression": dim.expression,
        "rules": dim.rules,
        "fallback": dim.fallback,
        "allocation": dim.allocation,
    });
    let bytes = serde_json::to_vec(&canonical).map_err(|error| ApiError::BadRequest {
        message: "Invalid dimension definition".to_string(),
        details: Some(error.to_string()),
    })?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

/// Validate and normalize a draft without a database write.
///
/// This function uses the same compiler as preview and stored queries.
///
/// # Errors
///
/// Returns `400` or `422` when the definition cannot be parsed or compiled.
pub async fn validate_dimension(
    Json(req): Json<CreateDimensionRequest>,
) -> ApiResult<DimensionValidationResponse> {
    let dim = hashed_draft(req.dimension)?;

    Ok(success(DimensionValidationResponse {
        valid: true,
        dimension: dim,
    }))
}

/// Execute a draft against cost data without persisting it.
///
/// The supplied query contributes only its scope (time range and filters).
/// Grouping and metrics are pinned to the draft dimension, `effective_cost`,
/// and `count`, so preview results always show coverage and exact cost buckets.
/// The draft is passed inline to the query compiler and is never persisted.
///
/// # Errors
///
/// Returns `400` or `422` for invalid definitions/specifications and `500` for
/// database failures.
pub async fn preview_dimension(
    State(state): State<std::sync::Arc<AppState>>,
    Json(req): Json<PreviewDimensionRequest>,
) -> ApiResult<DimensionPreviewResponse> {
    let dim = hashed_draft(req.dimension)?;

    let mut spec = dimension_scope(req.spec, &dim.name, "effective_cost");
    spec.sort.push(SortSpec {
        column: "effective_cost".to_string(),
        direction: SortDirection::Desc,
    });

    let response =
        super::query_helpers::calculate(&state, spec, vec![dim.clone()], "cost_lines").await?;
    let summary = preview_summary(&dim, &response.rows);

    Ok(success(DimensionPreviewResponse {
        dimension: dim,
        rows: response.rows,
        summary,
    }))
}

fn hashed_draft(value: Value) -> Result<Dimension, ApiError> {
    let mut dim = validated_draft(value)?;
    dim.definition_hash = Some(dimension_definition_hash(&dim)?);
    Ok(dim)
}

fn validated_draft(value: Value) -> Result<Dimension, ApiError> {
    let dim = parse_dimension_value(value)?;
    if let Some(allocation) = &dim.allocation {
        for rule in &allocation.rules {
            let _spend = compile_filter(&rule.spend_filter)?;
            if let costtorch_core::allocation::AllocationMethod::Proportional {
                basis_filter: Some(filter),
            } = &rule.method
            {
                let _basis = compile_filter(filter)?;
            }
        }
        return Ok(dim);
    }
    let spec = QuerySpec {
        dimensions: vec![dim.name.clone()],
        metrics: vec!["effective_cost".to_string()],
        filters: None,
        time_range: TimeRange {
            start: "2000-01-01".to_string(),
            end: "2000-02-01".to_string(),
            granularity: Granularity::Monthly,
        },
        sort: Vec::new(),
        limit: 1,
        include_time_series: false,
        distinct: false,
        comparison: None,
    };
    let _compiled = compile_query(&spec, std::slice::from_ref(&dim))?;
    Ok(dim)
}

fn preview_summary(dim: &Dimension, rows: &[Map<String, Value>]) -> DimensionPreviewSummary {
    let mut total_records = BigDecimal::from(0);
    let mut fallback_records = BigDecimal::from(0);
    let mut null_records = BigDecimal::from(0);

    for row in rows {
        let records = json_decimal(row.get("count")).unwrap_or_else(|| BigDecimal::from(0));
        total_records += &records;
        match row.get(&dim.name) {
            None | Some(Value::Null) => {
                null_records += &records;
            }
            Some(Value::String(value)) if value == &dim.fallback => {
                fallback_records += &records;
            }
            _ => {}
        }
    }

    let total_records = decimal_i64(&total_records).unwrap_or(0);
    let fallback_records = decimal_i64(&fallback_records).unwrap_or(0);
    let null_records = decimal_i64(&null_records).unwrap_or(0);

    DimensionPreviewSummary {
        buckets: rows.len(),
        total_records,
        matched_records: total_records
            .saturating_sub(fallback_records)
            .saturating_sub(null_records),
        fallback_records,
        null_records,
    }
}

fn json_decimal(value: Option<&Value>) -> Option<BigDecimal> {
    match value {
        Some(Value::Number(number)) => number.to_string().parse().ok(),
        Some(Value::String(number)) => number.parse().ok(),
        _ => None,
    }
}

fn decimal_i64(value: &BigDecimal) -> Option<i64> {
    let normalized = value.normalized().to_string();
    if let Some((integer, fraction)) = normalized.split_once('.') {
        if !fraction.chars().all(|digit| digit == '0') {
            return None;
        }
        integer.parse().ok()
    } else {
        normalized.parse().ok()
    }
}

/// Delete a user-defined dimension.
///
/// Builtin dimensions cannot be deleted; other deletions require `expected_revision`.
///
/// # Errors
///
/// Returns `400` for builtins, `404` if missing, `409` for stale/missing revisions,
/// or `500` on database failure.
pub async fn delete_dimension(
    State(state): State<std::sync::Arc<AppState>>,
    Path(name): Path<String>,
    Query(params): Query<DeleteDimensionParams>,
) -> ApiResult<DeleteResponse> {
    let mut transaction = state.pool.begin().await?;
    let (revision, kind) = lock_dimension(&mut transaction, &name)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Dimension '{name}' not found")))?;
    if kind == "builtin" {
        return Err(bad_request("Cannot delete builtin dimensions"));
    }
    if params.expected_revision != Some(revision) {
        return Err(ApiError::Conflict(format!(
            "Dimension revision changed or missing; provide expected_revision {revision}"
        )));
    }
    let _ = sqlx::query("DELETE FROM dimensions WHERE name = $1 AND revision = $2")
        .bind(&name)
        .bind(revision)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(success(DeleteResponse { deleted: name }))
}

/// Revision precondition for deleting a dimension definition.
#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteDimensionParams {
    /// Current revision observed by the deleting client.
    pub expected_revision: Option<i64>,
}

// ── Dimension value discovery ─────────────────────────────────────────

/// Query-string parameters for `GET /api/v1/dimensions/{name}/values`.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct DimensionValuesParams {
    /// Maximum number of values to return (default 100, capped at 1000).
    #[serde(default = "default_value_limit")]
    pub limit: u64,
    /// Optional prefix/type-ahead filter on the dimension value.
    #[serde(default)]
    pub search: Option<String>,
    /// Sort order: `spend` (default, descending) or `value` (alphabetical).
    #[serde(default)]
    pub sort: Option<String>,
    /// When `true`, include known test/fixture providers in the result set.
    /// The default is `false`.
    #[serde(default)]
    pub include_test: bool,
}

/// The maximum number of distinct values a discovery call will return.
const MAX_VALUE_LIMIT: u64 = 1000;

const fn default_value_limit() -> u64 {
    100
}

/// A single discovered dimension value with its sample spend.
#[derive(Debug, Serialize)]
pub struct DimensionValue {
    /// The distinct dimension value, such as `"Amazon Web Services"`.
    pub value: Value,
    /// Sum of `effective_cost` for records holding this value, serialized as a
    /// NUMERIC string (never `f64`).
    pub effective_cost: Value,
    /// Currency of sample spend; null for alphabetical (nonfinancial) discovery.
    pub billing_currency: Value,
    /// Number of `cost_lines` records contributing to this value.
    pub records: i64,
}

/// Response for `GET /api/v1/dimensions/{name}/values`.
#[derive(Debug, Serialize)]
pub struct DimensionValuesResponse {
    /// The dimension name that was resolved.
    pub dimension: String,
    /// The distinct values, ordered per `sort`.
    pub values: Vec<DimensionValue>,
    /// The untruncated cardinality (independent of `limit`).
    pub total_values: i64,
    /// `true` when `limit` truncated the result set.
    pub truncated: bool,
}

/// List the distinct values for one dimension and their `effective_cost`.
///
/// Builtin dimensions select their columns. Tag dimensions extract tag values.
/// Custom dimensions return the values calculated by their rules.
/// Allocation dimensions are not supported by this discovery operation.
///
/// # Errors
///
/// Returns `422` for an unknown or allocation dimension. Returns `500` for a
/// database failure.
pub async fn dimension_values(
    State(state): State<std::sync::Arc<AppState>>,
    Path(name): Path<String>,
    Query(params): Query<DimensionValuesParams>,
) -> ApiResult<DimensionValuesResponse> {
    let pool = &state.pool;
    let limit = params.limit.clamp(1, MAX_VALUE_LIMIT);
    let sort = match params.sort.as_deref() {
        Some("value") => ValueSort::Value,
        _ => ValueSort::Spend, // default; unknown values fall back to spend
    };

    // Load dimensions, run the discovery queries, and assemble the response.
    let mut session = QuerySession::begin(pool, state.query_timeout).await?;
    let stored = session.load_stored_dimensions().await?;
    let options = DimensionValuesOptions {
        limit,
        search: params.search,
        sort,
    };
    let compiled = compile_dimension_values_query(
        &name,
        &stored,
        &options,
        exclusion_predicate(params.include_test),
    )?;

    let rows = session
        .execute(&compiled.values_query, "cost_lines")
        .await?;
    let values: Vec<DimensionValue> = rows
        .into_iter()
        .map(|r| DimensionValue {
            value: r.get("value").cloned().unwrap_or(Value::Null),
            effective_cost: r.get("effective_cost").cloned().unwrap_or(Value::Null),
            billing_currency: r.get("billing_currency").cloned().unwrap_or(Value::Null),
            records: r.get("records").and_then(Value::as_i64).unwrap_or(0),
        })
        .collect();

    // Untruncated cardinality (independent of `limit`).
    let total_values: i64 = session
        .execute(&compiled.count_query, "cost_lines")
        .await?
        .first()
        .and_then(|r| r.get("count"))
        .and_then(Value::as_i64)
        .unwrap_or(0);

    session.finish().await?;
    let truncated = i64::try_from(values.len()).map_or(true, |n| total_values > n);

    Ok(success(DimensionValuesResponse {
        dimension: name,
        values,
        total_values,
        truncated,
    }))
}

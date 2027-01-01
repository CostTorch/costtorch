//! Schema discovery route.
//!
//! `GET /api/v1/schema` — returns the available columns, tag keys, and
//! stored dimension names across all FOCUS dataset tables. Clients can use
//! this information to construct valid queries.

use axum::extract::State;
use serde::Serialize;
use sqlx::FromRow;

use crate::error::{ApiError, ApiResult, success};
use crate::state::AppState;

// ── Types ─────────────────────────────────────────────────────────────

/// Discoverable columns, tags, dimensions, and dataset tables.
#[derive(Debug, Serialize)]
pub struct SchemaResponse {
    /// Versioned aggregation, null, currency, and unit semantics.
    pub metrics: Vec<costtorch_core::metric::MetricDefinition>,
    /// Registry version required to interpret these defaults.
    pub metric_registry_version: String,
    /// FOCUS columns available in the `cost_lines` table.
    pub columns: Vec<ColumnInfo>,
    /// Tag keys found in the data.
    pub tag_keys: Vec<String>,
    /// Stored dimension definitions (names).
    pub dimensions: Vec<String>,
    /// Columns for additional FOCUS dataset tables.
    pub tables: Vec<TableSchema>,
}

/// Name and `PostgreSQL` type of a queryable column.
#[derive(Debug, Serialize, FromRow)]
pub struct ColumnInfo {
    /// Column name.
    pub name: String,
    /// `PostgreSQL` data type reported by `information_schema`.
    pub data_type: String,
}

/// Schema summary for one FOCUS dataset table.
#[derive(Debug, Serialize)]
pub struct TableSchema {
    /// Table name.
    pub name: String,
    /// Columns available in this table.
    pub columns: Vec<ColumnInfo>,
}

// ── Handler ───────────────────────────────────────────────────────────

/// `GET /api/v1/schema`
///
/// Returns the database schema, discovered tag keys, and stored
/// dimension names. Clients can use this response to select query fields.
///
/// # Errors
///
/// Returns `500` on database failure.
pub async fn get_schema(
    State(state): State<std::sync::Arc<AppState>>,
) -> ApiResult<SchemaResponse> {
    load_schema(&state.pool).await.map(success)
}

/// Load discoverable columns, tags, dimensions, and dataset tables from `PostgreSQL`.
///
/// # Errors
///
/// Returns `ApiError::InternalServerError` on database failure.
pub(crate) async fn load_schema(pool: &sqlx::PgPool) -> Result<SchemaResponse, ApiError> {
    // 1. Column info from information_schema
    let mut columns = table_columns(pool, "cost_lines").await.map_err(|e| {
        tracing::error!(%e, "Failed to query schema");
        ApiError::InternalServerError("Failed to query schema".to_string())
    })?;
    columns.retain(|column| !costtorch_core::dimension::private_cost_field(&column.name));

    // 2. Distinct tag keys (from the tags JSONB column, sample to keep it fast)
    let tag_keys = sqlx::query_scalar(
        "SELECT DISTINCT key FROM \
         (SELECT jsonb_object_keys(tags) AS key FROM cost_lines LIMIT 10000) sub \
         ORDER BY key",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    // 3. Stored dimension names
    let dimensions = sqlx::query_scalar("SELECT name FROM dimensions ORDER BY name")
        .fetch_all(pool)
        .await
        .unwrap_or_default();

    // 4. Additional FOCUS dataset tables
    let mut tables = Vec::new();
    for table_name in super::tables::EXTRA_TABLES {
        let cols = table_columns(pool, table_name).await.unwrap_or_default();
        if !cols.is_empty() {
            tables.push(TableSchema {
                name: table_name.to_string(),
                columns: cols,
            });
        }
    }

    Ok(SchemaResponse {
        metrics: costtorch_core::metric::metric_definitions(),
        metric_registry_version: costtorch_core::metric::METRIC_REGISTRY_VERSION.to_string(),
        columns,
        tag_keys,
        dimensions,
        tables,
    })
}

async fn table_columns(pool: &sqlx::PgPool, table: &str) -> Result<Vec<ColumnInfo>, sqlx::Error> {
    sqlx::query_as(
        "SELECT column_name AS name, data_type \
         FROM information_schema.columns \
         WHERE table_name = $1 ORDER BY ordinal_position",
    )
    .bind(table)
    .fetch_all(pool)
    .await
}

//! Return a summary of the stored cost data.
//!
//! `GET /api/v1/summary` returns:
//!
//! - Total records and cost
//! - Time range of data
//! - Distinct providers, services, regions, accounts, categories
//! - Tag keys with sample values
//! - Stored dimensions
//! - Cost breakdown by provider

use axum::extract::{Query, State};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::error::{ApiError, ApiResult, success};
use crate::routes::query_helpers::exclusion_fragment;
use crate::state::AppState;

// The unit tests verify that the shared provider names and predicate agree.
#[cfg(test)]
use crate::routes::query_helpers::{TEST_PROVIDER_NAMES, TEST_PROVIDER_PREDICATE};

// ── Types ─────────────────────────────────────────────────────────────

/// Summary of the stored cost data.
#[derive(Debug, Serialize)]
pub struct SummaryResponse {
    /// Total number of cost line items.
    pub total_records: i64,
    /// Total effective cost only when all records have one known currency; null otherwise.
    pub total_effective_cost: Value,
    /// Currency of the legacy scalar total (null for empty or incompatible scopes).
    pub billing_currency: Option<String>,
    /// Currency-separated totals, including an explicit unknown-currency bucket.
    pub cost_by_currency: Vec<CurrencySummary>,
    /// Time range of the data (null if empty).
    pub time_range: Option<TimeRangeInfo>,
    /// Distinct provider names.
    pub providers: Vec<String>,
    /// Distinct service names.
    pub services: Vec<String>,
    /// Distinct region IDs.
    pub regions: Vec<String>,
    /// Distinct billing account IDs.
    pub accounts: Vec<String>,
    /// Distinct service categories.
    pub service_categories: Vec<String>,
    /// Tag keys with sample values for discovery.
    pub tag_keys: Map<String, Value>,
    /// Stored dimension definitions (name + type + label).
    pub dimensions: Vec<DimensionSummary>,
    /// Cost aggregated by provider.
    pub cost_by_provider: Map<String, Value>,
    /// Record counts for additional FOCUS dataset tables.
    pub dataset_counts: Map<String, Value>,
}

/// Effective-cost summary for exactly one billing currency.
#[derive(Debug, Serialize)]
pub struct CurrencySummary {
    /// Null means the source did not identify its currency.
    pub billing_currency: Option<String>,
    /// Number of cost rows in this currency.
    pub records: i64,
    /// Exact effective-cost total, or null for unknown currency. Never converted.
    pub effective_cost: Value,
    /// Provider totals in this currency only.
    pub cost_by_provider: Map<String, Value>,
}

/// Time range information.
#[derive(Debug, Serialize)]
pub struct TimeRangeInfo {
    /// Earliest `billing_period_start` in the data.
    pub start: String,
    /// Latest `billing_period_start` in the data.
    pub end: String,
}

/// Lightweight dimension summary for discovery.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct DimensionSummary {
    /// Stable dimension name used in query requests.
    pub name: String,
    /// Human-readable display label.
    pub label: String,
    /// Dimension kind (`builtin`, `tag`, or `custom`).
    #[sqlx(rename = "type")]
    pub r#type: String,
}

// ── Handler ───────────────────────────────────────────────────────────

/// `GET /api/v1/summary`
///
/// Return an overview that clients can use before they create queries.
///
/// By default, known test/fixture providers (`F64Probe`, `TestProbe`,
/// `FormulaTest`, `Test`) are excluded from every aggregate so a single
/// precision-probe row cannot dominate the total. Set `include_test=true`
/// to include them.
///
/// # Response fields
///
/// - `total_records` — count of cost line items
/// - `total_effective_cost` — total only for a single known currency; null otherwise
/// - `billing_currency` — currency of the scalar total
/// - `cost_by_currency` — separate currency totals and per-provider breakdowns
/// - `time_range` — earliest and latest billing period dates (null if no data)
/// - `providers` - distinct cloud provider names, such as AWS and Azure
/// - `services` - distinct service names, such as Amazon EC2
/// - `regions` - distinct region IDs, such as `us-east-1`
/// - `accounts` — distinct billing account IDs
/// - `service_categories` - distinct categories, such as Compute and Storage
/// - `tag_keys` - map of tag key to sample values
/// - `dimensions` — stored dimension definitions (name, label, type)
/// - `cost_by_provider` - map of provider name to total effective cost
///
/// # Errors
///
/// Returns `500` on database failure.
pub async fn get_summary(
    State(state): State<std::sync::Arc<AppState>>,
    Query(params): Query<SummaryParams>,
) -> ApiResult<SummaryResponse> {
    load_summary(&state.pool, params.include_test)
        .await
        .map(success)
}

/// Load a summary of stored cost data directly from `PostgreSQL`.
///
/// # Errors
///
/// Returns `ApiError::InternalServerError` on database failure.
pub(crate) async fn load_summary(
    pool: &sqlx::PgPool,
    include_test: bool,
) -> Result<SummaryResponse, ApiError> {
    let groups = fetch_currency_summary(pool, include_test).await?;
    let mut summary = SummaryResponse::from_currency_groups(groups);
    if summary.total_records > 0 {
        let (start, end) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT MIN(billing_period_start)::text, MAX(billing_period_start)::text \
             FROM cost_lines {}",
            exclusion_fragment(include_test, "WHERE")
        )))
        .fetch_one(pool)
        .await
        .map_err(|error| {
            tracing::error!(%error, "Failed to query time range");
            summary_error()
        })?;
        summary.time_range = Some(TimeRangeInfo { start, end });

        let exclusion = exclusion_fragment(include_test, "AND");
        for (column, values) in [
            ("provider_name", &mut summary.providers),
            ("service_name", &mut summary.services),
            ("region_id", &mut summary.regions),
            ("billing_account_id", &mut summary.accounts),
            ("service_category", &mut summary.service_categories),
        ] {
            *values = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT DISTINCT {column} FROM cost_lines \
                 WHERE {column} IS NOT NULL AND {column} != '' {exclusion} ORDER BY {column}"
            )))
            .fetch_all(pool)
            .await
            .map_err(|error| {
                tracing::error!(%error, %column, "Failed to query distinct values");
                summary_error()
            })?;
        }
        summary.tag_keys = fetch_tag_samples(pool, include_test).await?;
    }

    // Definitions and other datasets are independent of the cost-line provider filter.
    summary.dimensions = sqlx::query_as("SELECT name, label, type FROM dimensions ORDER BY name")
        .fetch_all(pool)
        .await
        .map_err(|error| {
            tracing::error!(%error, "Failed to query dimensions");
            summary_error()
        })?;
    for table in super::tables::EXTRA_TABLES {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(pool)
                .await
                .map_err(|error| {
                    tracing::error!(%error, %table, "Failed to query dataset count");
                    summary_error()
                })?;
        let _ = summary
            .dataset_counts
            .insert(table.to_string(), Value::from(count));
    }
    Ok(summary)
}

impl SummaryResponse {
    /// Derive every financial field from one currency-grouped statement. Only a
    /// single known currency can supply the legacy scalar and provider totals.
    fn from_currency_groups(cost_by_currency: Vec<CurrencySummary>) -> Self {
        let total_records = cost_by_currency.iter().map(|group| group.records).sum();
        let (billing_currency, total_effective_cost, cost_by_provider) =
            match cost_by_currency.as_slice() {
                [group]
                    if group
                        .billing_currency
                        .as_deref()
                        .is_some_and(|c| !c.trim().is_empty()) =>
                {
                    (
                        group.billing_currency.clone(),
                        group.effective_cost.clone(),
                        group.cost_by_provider.clone(),
                    )
                }
                _ if total_records == 0 => (None, Value::from(0), Map::new()),
                _ => (None, Value::Null, Map::new()),
            };
        Self {
            total_records,
            total_effective_cost,
            billing_currency,
            cost_by_currency,
            cost_by_provider,
            time_range: None,
            providers: Vec::new(),
            services: Vec::new(),
            regions: Vec::new(),
            accounts: Vec::new(),
            service_categories: Vec::new(),
            tag_keys: Map::new(),
            dimensions: Vec::new(),
            dataset_counts: Map::new(),
        }
    }
}

fn summary_error() -> ApiError {
    ApiError::InternalServerError("Failed to query summary".to_string())
}

/// Fetch tag keys with up to 10 sample values each.
async fn fetch_tag_samples(
    pool: &sqlx::PgPool,
    include_test: bool,
) -> Result<Map<String, Value>, ApiError> {
    let keys: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT key FROM \
         (SELECT jsonb_object_keys(tags) AS key FROM cost_lines {}) sub \
         ORDER BY key",
        exclusion_fragment(include_test, "WHERE")
    )))
    .fetch_all(pool)
    .await
    .map_err(|error| {
        tracing::error!(%error, "Failed to query tag keys");
        summary_error()
    })?;

    let mut result = Map::new();
    let exclusion = exclusion_fragment(include_test, "AND");
    for key in keys {
        let values: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT DISTINCT tags->>$1 FROM cost_lines \
             WHERE tags ? $1 AND tags->>$1 IS NOT NULL {exclusion} \
             ORDER BY tags->>$1 \
             LIMIT 10"
        )))
        .bind(&key)
        .fetch_all(pool)
        .await
        .map_err(|error| {
            tracing::error!(%error, %key, "Failed to query tag values");
            summary_error()
        })?;

        let _ = result.insert(key, Value::from(values));
    }

    Ok(result)
}

/// Fetch provider totals grouped by billing currency in a single snapshot.
async fn fetch_currency_summary(
    pool: &sqlx::PgPool,
    include_test: bool,
) -> Result<Vec<CurrencySummary>, ApiError> {
    use sqlx::types::Json;

    let rows: Vec<(Option<String>, i64, Value, Json<Map<String, Value>>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT billing_currency, SUM(records)::bigint, COALESCE(TO_JSONB((CASE WHEN NULLIF(BTRIM(billing_currency), '') IS NOT NULL THEN COALESCE(SUM(cost), 0) END)::text), 'null'::jsonb), \
         jsonb_object_agg(provider_name, cost::text) FROM ( \
         SELECT billing_currency, provider_name, COUNT(*) AS records, CASE WHEN NULLIF(BTRIM(billing_currency), '') IS NOT NULL THEN SUM(effective_cost) END AS cost \
         FROM cost_lines {} GROUP BY billing_currency, provider_name) providers \
         GROUP BY billing_currency ORDER BY billing_currency",
            exclusion_fragment(include_test, "WHERE")
        )))
        .fetch_all(pool)
        .await
        .map_err(|error| { tracing::error!(%error, "Failed to query cost by provider"); summary_error() })?;

    Ok(rows
        .into_iter()
        .map(
            |(billing_currency, records, effective_cost, Json(cost_by_provider))| CurrencySummary {
                billing_currency,
                records,
                effective_cost,
                cost_by_provider,
            },
        )
        .collect())
}

// ── Request query parameters ──────────────────────────────────────────

/// Query-string parameters for `GET /api/v1/summary`.
#[derive(Debug, Default, Copy, Clone, serde::Deserialize)]
pub struct SummaryParams {
    /// When `true`, include known test/fixture providers (`F64Probe`,
    /// `TestProbe`, `FormulaTest`, `Test`) in all aggregates. Default
    /// `false`. Test data is excluded so a precision probe cannot dominate
    /// the total.
    #[serde(default)]
    pub include_test: bool,
}

// ── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exclusion_fragment_includes_predicate_when_excluding() {
        let f = exclusion_fragment(false, "WHERE");
        assert!(
            f.starts_with("WHERE provider_name NOT IN ("),
            "WHERE form must lead with the keyword + predicate, got: {f}"
        );
        let f = exclusion_fragment(false, "AND");
        assert!(
            f.starts_with("AND provider_name NOT IN ("),
            "AND form must lead with the keyword + predicate, got: {f}"
        );
    }

    #[test]
    fn test_exclusion_fragment_empty_when_including() {
        assert_eq!(exclusion_fragment(true, "WHERE"), "");
        assert_eq!(exclusion_fragment(true, "AND"), "");
    }

    #[test]
    fn test_predicate_and_names_constant_in_sync() {
        // Guard against someone adding a name to TEST_PROVIDER_NAMES but
        // forgetting TEST_PROVIDER_PREDICATE (or vice versa) — the predicate
        // literal must mention every name.
        for name in TEST_PROVIDER_NAMES {
            let quoted = format!("'{name}'");
            assert!(
                TEST_PROVIDER_PREDICATE.contains(&quoted),
                "TEST_PROVIDER_PREDICATE is missing '{name}'; keep it in sync with TEST_PROVIDER_NAMES"
            );
        }
    }

    #[test]
    fn test_summary_params_defaults_to_excluding_test_data() {
        let p: SummaryParams = serde_json::from_str("{}").unwrap();
        assert!(!p.include_test, "`include_test` must default to false");
    }

    #[test]
    fn test_summary_params_parses_include_test_true() {
        let p: SummaryParams = serde_json::from_str("{\"include_test\":true}").unwrap();
        assert!(p.include_test);
    }
}

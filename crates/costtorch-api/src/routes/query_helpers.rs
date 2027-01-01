//! Shared query execution helpers.
//!
//! Common functions used by all query routes: dimension loading, merging,
//! and query execution with informative error messages.

#[cfg(test)]
use costtorch_core::dimension::DimensionType;
use costtorch_core::dimension::{Dimension, QuerySpec};
use costtorch_query::CompiledQuery;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::time::Duration;

use crate::error::{ApiError, ApiResult, success};
use crate::state::AppState;

// ── Test provider exclusion ───────────────────────────────────────────
//
// Summary and dimension value queries exclude CostTorch test data by default.
// The provider names are compile-time constants and are not user input.
// A request can set `include_test=true` to include these records.

#[cfg(test)]
pub(crate) use costtorch_query::TEST_PROVIDER_NAMES;
pub(crate) use costtorch_query::TEST_PROVIDER_PREDICATE;

/// Build a SQL fragment that excludes test providers.
///
/// `keyword` must be `WHERE` or `AND`. The function returns an empty string
/// when `include_test` is true.
pub(crate) fn exclusion_fragment(include_test: bool, keyword: &'static str) -> String {
    match exclusion_predicate(include_test) {
        "" => String::new(),
        predicate => format!("{keyword} {predicate}"),
    }
}

/// Return the exclusion predicate without a `WHERE` or `AND` keyword.
pub(crate) const fn exclusion_predicate(include_test: bool) -> &'static str {
    if include_test {
        ""
    } else {
        TEST_PROVIDER_PREDICATE
    }
}

// ── Types ─────────────────────────────────────────────────────────────

pub use costtorch_query::CalculationResult as GenericQueryResponse;

pub use costtorch_query::{load_stored_dimensions, merge_dimensions};

// ── Query execution ───────────────────────────────────────────────────

/// Execute a compiled query and return rows as JSON objects.
///
/// Database diagnostics remain private; results are bounded and exact.
///
/// # Errors
///
/// Returns `ApiError::BadRequest` for a `PostgreSQL` query error.
/// Returns `ApiError::InternalServerError` for other database failures.
pub async fn execute_compiled(
    pool: &PgPool,
    compiled: &CompiledQuery,
    table: &str,
    statement_timeout: Duration,
) -> Result<Vec<Map<String, Value>>, ApiError> {
    let mut session = QuerySession::begin(pool, statement_timeout).await?;
    let rows = session.execute(compiled, table).await?;
    session.finish().await?;
    Ok(rows)
}

pub(crate) use costtorch_query::QuerySession;

/// Render the shared domain calculation in the API envelope.
///
/// # Errors
/// Returns the centrally mapped calculation error without database diagnostics.
pub async fn run_query(
    state: &std::sync::Arc<AppState>,
    spec: QuerySpec,
    dimensions_defs: Vec<Dimension>,
    table: &str,
) -> ApiResult<GenericQueryResponse> {
    calculate(state, spec, dimensions_defs, table)
        .await
        .map(success)
}

/// Return the underlying calculation for callers that supply their own response format.
pub(super) async fn calculate(
    state: &AppState,
    spec: QuerySpec,
    dimensions_defs: Vec<Dimension>,
    table: &str,
) -> Result<GenericQueryResponse, ApiError> {
    costtorch_query::calculate(
        &state.pool,
        spec,
        dimensions_defs,
        table,
        state.query_timeout,
    )
    .await
    .map_err(ApiError::from)
}

// ── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn currency_check_and_calculation_share_a_snapshot() {
        let pool = costtorch_test_utils::setup_pool("currency_snapshot").await;
        let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, billing_period_start, billing_period_end, provider_name, billing_account_id, billing_currency, effective_cost) VALUES (decode('01','hex'), '2024-09-01', '2024-10-01', 'AWS', 'account', 'USD', 10)")
            .execute(&pool).await.unwrap();
        let spec = serde_json::from_value(serde_json::json!({"dimensions":[], "metrics":["effective_cost"], "time_range":{"start":"2024-09-01","end":"2024-10-01","granularity":"monthly"}})).unwrap();
        let compiled = costtorch_query::compile_query(&spec, &[]).unwrap();
        let mut session = QuerySession::begin(&pool, Duration::from_secs(10))
            .await
            .unwrap();
        session.check(&compiled, "cost_lines").await.unwrap();
        let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, billing_period_start, billing_period_end, provider_name, billing_account_id, billing_currency, effective_cost) VALUES (decode('02','hex'), '2024-09-01', '2024-10-01', 'AWS', 'account', 'EUR', 20)")
            .execute(&pool).await.unwrap();
        let rows = session.execute(&compiled, "cost_lines").await.unwrap();
        assert_eq!(rows[0]["effective_cost"], "10");
        assert_eq!(rows[0]["billing_currency"], "USD");
        session.finish().await.unwrap();
        assert!(
            execute_compiled(&pool, &compiled, "cost_lines", Duration::from_secs(10))
                .await
                .is_err()
        );
    }

    fn builtin(name: &str, label: &str, column: &str) -> Dimension {
        Dimension {
            name: name.into(),
            label: label.into(),
            dim_type: DimensionType::Builtin,
            expression: Some(column.into()),
            rules: vec![],
            fallback: String::new(),
            allocation: None,
            revision: 1,
            definition_hash: None,
        }
    }

    #[test]
    fn test_merge_dimensions_inline_takes_precedence() {
        let inline = vec![builtin("provider", "Provider", "provider_name")];
        let stored = vec![builtin("provider", "Old Provider", "old_provider")];

        let merged = merge_dimensions(inline, stored);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].expression.as_deref(), Some("provider_name"));
    }

    #[test]
    fn test_merge_dimensions_adds_stored() {
        let inline = vec![builtin("provider", "Provider", "provider_name")];
        let stored = vec![builtin("service", "Service", "service_name")];

        let merged = merge_dimensions(inline, stored);
        assert_eq!(merged.len(), 2);
    }
}

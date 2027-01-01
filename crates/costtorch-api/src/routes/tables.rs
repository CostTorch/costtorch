//! Queries for auxiliary FOCUS datasets. Catalog snapshots are not spend.

use axum::Json;
use axum::extract::State;
use costtorch_core::dimension::QuerySpec;

use crate::error::ApiResult;
use crate::routes::dimension_input::parse_dimension_values;
use crate::routes::query_helpers::{self, GenericQueryResponse};
use crate::state::AppState;

/// Additional FOCUS datasets exposed by schema and summary discovery, in response order.
pub(super) const EXTRA_TABLES: [&str; 4] = [
    "billing_periods",
    "invoice_details",
    "contract_commitments",
    "sku_prices",
];

/// A SKU price identifier is scoped to its service provider.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PriceLookup {
    service_provider_name: String,
    sku_price_id: String,
    #[serde(default)]
    after_id: i64,
}

/// Return individual snapshots, not a sum or an implicit "current" rate.
/// Use strings for exact tier boundaries and rates even with JS consumers.
pub(super) async fn sku_prices(
    State(state): State<std::sync::Arc<AppState>>,
    axum::extract::Query(lookup): axum::extract::Query<PriceLookup>,
) -> ApiResult<Vec<serde_json::Value>> {
    if [&lookup.service_provider_name, &lookup.sku_price_id]
        .iter()
        .any(|v| v.trim().is_empty() || v.contains('\0'))
        || lookup.after_id < 0
    {
        return Err(crate::error::bad_request(
            "Expected a provider, SKU price ID and nonnegative cursor",
        ));
    }
    let prices = sqlx::query_scalar(
        "SELECT to_jsonb(snapshot) FROM (
            SELECT id::text AS id, service_provider_name, sku_id, sku_price_id,
                   pricing_service_name, pricing_region_id, sku_price_description,
                   pricing_currency, pricing_currency_category, pricing_unit,
                   unit_price::text AS unit_price, unit_price_type,
                   quantity_tier_minimum::text AS quantity_tier_minimum,
                   quantity_tier_maximum::text AS quantity_tier_maximum,
                   sku_price_effective_start, sku_price_effective_end,
                   sku_price_created, sku_price_last_updated, sku_price_eligibility,
                   contract_id, commitment_discount_category, charge_category,
                   purchase_duration_type, purchase_payment_model
            FROM sku_prices p
            WHERE digest(service_provider_name, 'sha256') = digest($1::text, 'sha256')
              AND digest(sku_price_id, 'sha256') = digest($2::text, 'sha256')
              AND service_provider_name = $1 AND sku_price_id = $2 AND p.id > $3
            ORDER BY p.id LIMIT 100
        ) snapshot",
    )
    .bind(lookup.service_provider_name)
    .bind(lookup.sku_price_id)
    .bind(lookup.after_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(crate::error::success(prices))
}

/// Request body for the dataset-table query endpoints.
#[derive(Debug, serde::Deserialize)]
pub struct TableQueryRequest {
    /// The query specification to execute.
    pub spec: QuerySpec,
    /// Optional inline dimension definitions (override stored ones by name).
    #[serde(default)]
    pub dimensions_defs: Vec<serde_json::Value>,
}

/// Query the `billing_periods` table.
///
/// # Errors
///
/// Returns `400` for invalid filter values or execution failures, `422` for
/// unknown dimensions, `500` for database errors.
pub async fn execute_billing_periods_query(
    State(state): State<std::sync::Arc<AppState>>,
    Json(req): Json<TableQueryRequest>,
) -> ApiResult<GenericQueryResponse> {
    let dimensions_defs = parse_dimension_values(req.dimensions_defs)?;
    query_helpers::run_query(&state, req.spec, dimensions_defs, "billing_periods").await
}

/// Query the `invoice_details` table.
///
/// # Errors
///
/// Returns `400` for invalid filter values or execution failures, `422` for
/// unknown dimensions, `500` for database errors.
pub async fn execute_invoice_details_query(
    State(state): State<std::sync::Arc<AppState>>,
    Json(req): Json<TableQueryRequest>,
) -> ApiResult<GenericQueryResponse> {
    let dimensions_defs = parse_dimension_values(req.dimensions_defs)?;
    query_helpers::run_query(&state, req.spec, dimensions_defs, "invoice_details").await
}

/// Query the `contract_commitments` table.
///
/// # Errors
///
/// Returns `400` for invalid filter values or execution failures, `422` for
/// unknown dimensions, `500` for database errors.
pub async fn execute_contract_commitments_query(
    State(state): State<std::sync::Arc<AppState>>,
    Json(req): Json<TableQueryRequest>,
) -> ApiResult<GenericQueryResponse> {
    query_helpers::run_query(
        &state,
        req.spec,
        parse_dimension_values(req.dimensions_defs)?,
        "contract_commitments",
    )
    .await
}

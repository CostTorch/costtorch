//! Reconcile invoice-detail costs with cost-line costs.
//!
//! `POST /api/v1/reconciliation/invoice-tie-out` delegates calculations to
//! [`costtorch_query::invoice_tie_out`].

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;

use costtorch_query::{TieOutRequest, TieOutResult, invoice_tie_out_with_timeout};

use crate::error::{ApiError, ApiResult, success};
use crate::state::AppState;

/// `POST /api/v1/reconciliation/invoice-tie-out`
///
/// Body: `{ time_range, invoice_issuer_name?, billing_currency? }`. Returns
/// one [`costtorch_query::IssuerTieOut`] per issuer in `rows`.
///
/// # Errors
///
/// `400` for a malformed body (no `time_range`), `422` for an unscoped
/// multi-currency window or missing billed costs, `500` for database errors.
pub async fn invoice_tie_out_route(
    State(state): State<std::sync::Arc<AppState>>,
    req: Result<Json<TieOutRequest>, JsonRejection>,
) -> ApiResult<TieOutResult> {
    let Json(req) = req.map_err(|e| ApiError::BadRequest {
        message: "Malformed request body".to_string(),
        details: Some(e.to_string()),
    })?;
    let result = invoice_tie_out_with_timeout(&state.pool, &req, state.query_timeout).await?;
    Ok(success(result))
}

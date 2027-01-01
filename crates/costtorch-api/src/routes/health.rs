//! Separate process liveness from bounded database readiness.
use crate::{
    error::{ApiResponse, success},
    state::AppState,
};
use axum::{Json, extract::State, http::StatusCode};
use serde::Serialize;
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

/// Probe state and exact binary revision.
#[derive(Debug, Serialize)]
pub struct HealthResponse {
    /// Ready/live status, or degraded when unavailable or draining.
    pub status: String,
    /// Application package version.
    pub version: String,
    /// Immutable CI build revision or local revision.
    pub git_sha: String,
}
fn response(ready: bool) -> Json<ApiResponse<HealthResponse>> {
    success(HealthResponse {
        status: if ready { "ok" } else { "degraded" }.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        git_sha: env!("COSTTORCH_GIT_SHA").to_string(),
    })
}

/// Process liveness, without database I/O.
pub async fn live() -> Json<ApiResponse<HealthResponse>> {
    response(true)
}

/// One-second database readiness; unavailable/draining probes return 503.
pub async fn ready(
    State(state): State<Arc<AppState>>,
) -> (StatusCode, Json<ApiResponse<HealthResponse>>) {
    let ready = !state.draining.load(Ordering::Acquire)
        && tokio::time::timeout(
            Duration::from_secs(1),
            sqlx::query("SELECT 1").execute(&state.pool),
        )
        .await
        .is_ok_and(|result| result.is_ok());
    (
        if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        response(ready),
    )
}

/// Backward-compatible readiness; a failed probe is no longer HTTP 200.
pub async fn health(
    state: State<Arc<AppState>>,
) -> (StatusCode, Json<ApiResponse<HealthResponse>>) {
    ready(state).await
}

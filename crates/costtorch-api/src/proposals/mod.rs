//! Durable proposals, background validation, and atomic publication routes.

mod service;
mod types;
mod validation;

use std::sync::Arc;

use axum::extract::{
    Path, Query, State,
    rejection::{JsonRejection, QueryRejection},
};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde_json::Value;

use crate::AppState;
use crate::error::{ApiResponse, ApiResult, bad_request, success};
use crate::identities::Actor;

pub use self::service::{
    commit_service, create_service, edit_service, get_service, get_validation_run, staged_query,
    start_validation,
};
pub use self::types::{ChangeSetStatus, Commit, Edit, ListParams, Proposal, Revision};

// Preserve Axum's status (including body limits) and the UI's JSON envelope.
fn invalid_payload(error: &JsonRejection) -> Response {
    let message = if matches!(error, JsonRejection::JsonDataError(_)) {
        "Invalid proposal fields. Cost assertions require an exact decimal string of at most 256 bytes."
    } else {
        error
            .status()
            .canonical_reason()
            .unwrap_or("Invalid proposal request")
    };
    (error.status(), Json(ApiResponse::error(message.to_owned()))).into_response()
}

/// `POST /api/v1/change-sets` — create a new draft proposal.
pub async fn create(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    payload: Result<Json<Proposal>, JsonRejection>,
) -> Response {
    match payload {
        Ok(Json(p)) => create_service(&s, &a, p).await.map(success).into_response(),
        Err(error) => invalid_payload(&error),
    }
}

/// `GET /api/v1/change-sets` — list recent draft and committed proposals.
pub async fn list(
    State(s): State<Arc<AppState>>,
    query: Result<Query<ListParams>, QueryRejection>,
) -> ApiResult<Vec<Value>> {
    let Query(params) =
        query.map_err(|_| bad_request("The status filter must be draft or committed"))?;
    Ok(success(
        sqlx::query_scalar(
            "SELECT to_jsonb(c)-'base_model'-'proposal' FROM change_sets c WHERE ($1::text IS NULL OR c.status=$1) ORDER BY updated_at DESC LIMIT 200",
        )
        .bind(params.status.as_ref().map(ChangeSetStatus::as_str))
        .fetch_all(&s.pool)
        .await?,
    ))
}

/// `GET /api/v1/change-sets/{id}` — fetch one proposal with events and validation status.
pub async fn get(State(s): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult<Value> {
    get_service(&s, id).await.map(success)
}

/// `POST /api/v1/change-sets/{id}` — edit a draft proposal at its expected revision.
pub async fn edit(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
    payload: Result<Json<Edit>, JsonRejection>,
) -> Response {
    match payload {
        Ok(Json(req)) => edit_service(&s, &a, id, req)
            .await
            .map(success)
            .into_response(),
        Err(error) => invalid_payload(&error),
    }
}

/// `POST /api/v1/change-sets/{id}/rebase` — rebase a draft onto the latest published model.
pub async fn rebase(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
    Json(req): Json<Revision>,
) -> ApiResult<Value> {
    service::rebase_service(&s, &a, id, req.expected_revision)
        .await
        .map(success)
}

/// `POST /api/v1/change-sets/{id}/validate` — enqueue background snapshot validation.
pub async fn validate_route(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
    Json(req): Json<Revision>,
) -> ApiResult<Value> {
    start_validation(s, &a, id, req.expected_revision)
        .await
        .map(success)
}

/// `POST /api/v1/change-sets/{id}/commit` — atomically publish a validated proposal.
pub async fn commit(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
    Json(req): Json<Commit>,
) -> ApiResult<Value> {
    commit_service(&s, &a, id, req).await.map(success)
}

/// `GET /api/v1/validation-runs/{id}` — inspect a proposal validation run.
pub async fn run(State(s): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult<Value> {
    get_validation_run(&s, id).await.map(success)
}

/// `POST /api/v1/validation-runs/{id}/cancel` — cancel an active validation run.
pub async fn cancel(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
) -> ApiResult<Value> {
    service::cancel_validation_service(&s, &a, id)
        .await
        .map(success)
}

/// `GET /api/v1/charts` — list published organization charts.
pub async fn charts(State(s): State<Arc<AppState>>) -> ApiResult<Vec<Value>> {
    Ok(success(
        sqlx::query_scalar(
            "SELECT definition || jsonb_build_object('revision',revision) FROM published_charts ORDER BY name",
        )
        .fetch_all(&s.pool)
        .await?,
    ))
}

/// `GET /api/v1/releases` — list immutable published model releases.
pub async fn releases(State(s): State<Arc<AppState>>) -> ApiResult<Vec<Value>> {
    Ok(success(
        sqlx::query_scalar(
            "SELECT to_jsonb(r)-'model'-'previous_model' FROM model_releases r ORDER BY id DESC LIMIT 200",
        )
        .fetch_all(&s.pool)
        .await?,
    ))
}

/// `POST /api/v1/releases/{id}/rollback` — create a draft proposal restoring a previous release.
pub async fn rollback(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
) -> ApiResult<Value> {
    service::rollback_service(&s, &a, id).await.map(success)
}

/// `GET /api/v1/charts/{name}/result` — evaluate a published chart in one snapshot.
pub async fn chart_result(
    State(s): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> ApiResult<Value> {
    service::chart_result_service(&s, &name).await.map(success)
}

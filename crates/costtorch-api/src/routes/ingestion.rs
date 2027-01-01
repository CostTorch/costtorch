//! Source inventory, import history and managed storage controls.

use std::sync::Arc;

use crate::identities::Actor;
use axum::extract::{Path, Query, State};
use axum::{Extension, Json};
use costtorch_query::ingestion::{self, ImportPage, IngestionManagementError};
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResponse, ApiResult, bad_request, success};
use crate::ingestion_management::{
    self, CreateSource, ManagedSourcePage, ManagedSourceSummary, UpdateSource,
};
use crate::state::AppState;

/// Public storage profiles contain no credentials or secret environment values.
#[derive(Debug, Serialize)]
pub struct ConnectionProfilePage {
    /// Available endpoints provisioned by the deployment operator.
    pub profiles: Vec<costtorch_ingest::connectors::config::SafeS3Profile>,
}

/// List storage endpoints available for managed source setup.
///
/// # Errors
/// The API rejects unauthorized callers before this handler executes.
pub async fn list_connection_profiles(
    State(state): State<Arc<AppState>>,
) -> ApiResult<ConnectionProfilePage> {
    Ok(success(ConnectionProfilePage {
        profiles: state.s3_profiles.safe_profiles(),
    }))
}

/// Exclusive source cursor and bounded source page size.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePageRequest {
    /// Return sources after this numeric identifier; zero starts the inventory.
    #[serde(default)]
    pub after: i64,
    /// Number of sources, from one to one thousand.
    #[serde(default = "source_limit")]
    pub limit: i64,
}

/// Exclusive import cursor and bounded import page size.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportPageRequest {
    /// Return imports before this numeric identifier; zero starts with the newest.
    #[serde(default)]
    pub before: i64,
    /// Number of imports, from one to one hundred.
    #[serde(default = "import_limit")]
    pub limit: i64,
}

const fn source_limit() -> i64 {
    100
}
const fn import_limit() -> i64 {
    25
}

impl From<IngestionManagementError> for ApiError {
    fn from(error: IngestionManagementError) -> Self {
        match error {
            IngestionManagementError::InvalidPagination => bad_request(error.to_string()),
            IngestionManagementError::Database(error) => Self::from(error),
        }
    }
}

/// List all configured sources and their recorded import activity.
///
/// # Errors
/// Rejects invalid pagination and returns sanitized database failures.
pub async fn list_sources(
    State(state): State<Arc<AppState>>,
    Query(page): Query<SourcePageRequest>,
    Extension(actor): Extension<Actor>,
) -> ApiResult<ManagedSourcePage> {
    let sources =
        ingestion_management::list(&state, page.after, page.limit, actor.role.can_administer())
            .await?;
    Ok(success(sources))
}

/// Read current metadata for a selected source.
///
/// # Errors
/// Returns 404 for unknown sources and sanitizes database failures.
pub async fn get_source(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Extension(actor): Extension<Actor>,
) -> ApiResult<ManagedSourceSummary> {
    let source = ingestion_management::source(&state, id, actor.role.can_administer()).await?;
    Ok(success(source))
}

/// List per-import counts and FOCUS declarations for a single source.
///
/// # Errors
/// Rejects invalid pagination, returns 404 for unknown sources and sanitizes
/// database failures.
pub async fn list_imports(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Query(page): Query<ImportPageRequest>,
) -> ApiResult<ImportPage> {
    let imports = ingestion::list_imports(&state.pool, id, page.before, page.limit)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Ingestion source {id} not found")))?;
    Ok(success(imports))
}

/// Register an S3 source in an owned namespace.
///
/// # Errors
/// Rejects unsupported settings, conflicting identity and unowned namespaces.
pub async fn create_source(
    State(state): State<Arc<AppState>>,
    Json(request): Json<CreateSource>,
) -> ApiResult<ManagedSourceSummary> {
    ingestion_management::create(&state, request)
        .await
        .map(success)
}

/// Pause or resume scheduled scans while preserving evidence.
///
/// # Errors
/// Rejects unknown sources and unowned namespaces.
pub async fn update_source(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(request): Json<UpdateSource>,
) -> ApiResult<ManagedSourceSummary> {
    ingestion_management::update(&state, id, request)
        .await
        .map(success)
}

/// Check list and object-read access without importing financial data.
///
/// # Errors
/// Rejects unknown sources, unowned namespaces and database failures.
pub async fn test_connection(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> ApiResult<costtorch_ingest::connectors::storage::ConnectionTestResult> {
    ingestion_management::test(&state, id).await.map(success)
}

/// Durably enqueue a bounded scan, independent of the HTTP request lifetime.
///
/// # Errors
/// Rejects unknown sources, unowned namespaces and database failures.
pub async fn sync_source(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<
    (
        axum::http::StatusCode,
        Json<ApiResponse<costtorch_ingest::connectors::storage::SyncReceipt>>,
    ),
    ApiError,
> {
    Ok((
        axum::http::StatusCode::ACCEPTED,
        success(ingestion_management::sync(&state, id).await?),
    ))
}

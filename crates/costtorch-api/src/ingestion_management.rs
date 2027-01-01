//! Managed source orchestration and safe connector metadata projection.

use costtorch_ingest::connectors::{
    ConnectorError,
    config::S3SourceConfig,
    storage::{self, ManagedSource, SourceConnectionMetadata},
};
use costtorch_query::ingestion::{self, SourceSummary};
use serde::{Deserialize, Serialize};

use crate::{
    AppState,
    error::{ApiError, bad_request},
};

/// Source inventory with public connection and scan state.
#[derive(Debug, Serialize)]
pub struct ManagedSourceSummary {
    /// Existing source inventory and import totals.
    #[serde(flatten)]
    pub source: SourceSummary,
    /// Exact number of latest object revisions retaining processing issues; null for file sources.
    pub files_with_processing_issues: Option<String>,
    /// Whether this actor may manage this source namespace.
    pub can_manage_source: bool,
    /// Safe operator connection settings for S3 sources.
    pub connection: Option<serde_json::Value>,
    /// Most recent import scan, excluding independent connection checks.
    pub latest_sync: Option<storage::SyncRunSummary>,
}

/// Bounded source inventory including connector metadata.
#[derive(Debug, Serialize)]
pub struct ManagedSourcePage {
    /// Recorded sources in ascending ID order.
    pub sources: Vec<ManagedSourceSummary>,
    /// Exclusive source cursor when more sources exist.
    pub next_after: Option<String>,
}

/// Create a managed S3 source using an operator-owned connection profile.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSource {
    /// Stable ingestion namespace.
    pub name: String,
    /// Supported transport; currently S3 only.
    pub connector: String,
    /// Whether scheduled discovery is enabled.
    pub enabled: bool,
    /// Bounded source settings without credentials or endpoint overrides.
    pub config: S3SourceConfig,
}

/// Pause or resume scheduled discovery without rewriting source identity.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateSource {
    /// Whether scheduled discovery is enabled.
    pub enabled: bool,
}

impl From<ConnectorError> for ApiError {
    fn from(error: ConnectorError) -> Self {
        match error {
            ConnectorError::Database(error) => Self::from(error),
            ConnectorError::NotFound => Self::NotFound("Managed ingestion source not found".into()),
            ConnectorError::Conflict(_) => Self::Conflict(
                "Ingestion source identity or operation conflicts with existing state".into(),
            ),
            ConnectorError::SourceDisabled => {
                Self::Conflict("Scheduled discovery is paused for this source".into())
            }
            ConnectorError::Configuration(_) => bad_request(error.to_string()),
            _ => Self::InternalServerError(
                "The storage operation could not complete. Check the recorded connection error."
                    .into(),
            ),
        }
    }
}

pub async fn source(
    state: &AppState,
    id: i64,
    can_write: bool,
) -> Result<ManagedSourceSummary, ApiError> {
    let source = ingestion::get_source(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::NotFound("Ingestion source not found".into()))?;
    enrich(state, source, can_write).await
}

pub async fn list(
    state: &AppState,
    after: i64,
    limit: i64,
    can_write: bool,
) -> Result<ManagedSourcePage, ApiError> {
    let page = ingestion::list_sources(&state.pool, after, limit).await?;
    let mut sources = Vec::with_capacity(page.sources.len());
    for source in page.sources {
        sources.push(enrich(state, source, can_write).await?);
    }
    Ok(ManagedSourcePage {
        sources,
        next_after: page.next_after,
    })
}

async fn enrich(
    state: &AppState,
    source: SourceSummary,
    can_write: bool,
) -> Result<ManagedSourceSummary, ApiError> {
    let can_manage_source =
        can_write && source.connector == "s3" && state.access_policy.can_write_source(&source.name);
    if source.connector != "s3" {
        return Ok(ManagedSourceSummary {
            source,
            can_manage_source,
            files_with_processing_issues: None,
            connection: None,
            latest_sync: None,
        });
    }
    let id = source
        .id
        .parse()
        .map_err(|_| ApiError::InternalServerError("Invalid stored source identity".into()))?;
    let metadata = storage::load_source_metadata(&state.pool, id).await?;
    let Some(metadata) = metadata else {
        return Ok(ManagedSourceSummary {
            source,
            can_manage_source,
            files_with_processing_issues: None,
            connection: None,
            latest_sync: None,
        });
    };
    let connection = connection(state, &source, &metadata)?;
    let files_with_processing_issues: String = sqlx::query_scalar(
        "SELECT count(*)::text FROM (SELECT DISTINCT ON (object_key) error_code
         FROM source_object_revisions WHERE source_id=$1 ORDER BY object_key,id DESC) latest
         WHERE error_code IS NOT NULL",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await?;
    Ok(ManagedSourceSummary {
        source,
        can_manage_source,
        files_with_processing_issues: Some(files_with_processing_issues),
        connection: Some(connection),
        latest_sync: metadata.latest_sync,
    })
}

fn connection(
    state: &AppState,
    source: &SourceSummary,
    metadata: &SourceConnectionMetadata,
) -> Result<serde_json::Value, ApiError> {
    let mut value = serde_json::to_value(&metadata.config)
        .map_err(|_| ApiError::InternalServerError("Invalid stored connection metadata".into()))?;
    let object = value.as_object_mut().ok_or_else(|| {
        ApiError::InternalServerError("Invalid stored connection metadata".into())
    })?;
    if let Some(profile) = state
        .s3_profiles
        .safe_profiles()
        .into_iter()
        .find(|profile| profile.id == metadata.config.profile_id)
    {
        let profile = serde_json::to_value(profile).map_err(|_| {
            ApiError::InternalServerError("Invalid stored connection profile".into())
        })?;
        for field in ["endpoint", "region", "auth_method", "label"] {
            let _ = object.insert(field.into(), profile[field].clone());
        }
    }
    let _ = object.insert(
        "enabled".into(),
        serde_json::json!(source.status == "active"),
    );
    let _ = object.insert(
        "last_checked_at".into(),
        serde_json::json!(metadata.last_checked_at),
    );
    let _ = object.insert(
        "last_connected_at".into(),
        serde_json::json!(metadata.last_connected_at),
    );
    let _ = object.insert(
        "last_new_object_at".into(),
        serde_json::json!(metadata.last_new_object_at),
    );
    let _ = object.insert(
        "last_imported_at".into(),
        serde_json::json!(metadata.last_imported_at),
    );
    let _ = object.insert(
        "next_poll_at".into(),
        serde_json::json!(metadata.next_poll_at),
    );
    let _ = object.insert(
        "last_connection_error".into(),
        serde_json::json!(metadata.last_connection_error),
    );
    let _ = object.insert(
        "list_access_verified".into(),
        serde_json::json!(metadata.list_access_verified),
    );
    let _ = object.insert(
        "object_read_access_verified".into(),
        serde_json::json!(metadata.object_read_access_verified),
    );
    Ok(value)
}

fn own(state: &AppState, name: &str) -> Result<(), ApiError> {
    if state.access_policy.can_write_source(name) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            "Credentials do not own this ingestion source".into(),
        ))
    }
}

async fn owned(state: &AppState, id: i64) -> Result<ManagedSource, ApiError> {
    let source = storage::load_source(&state.pool, id)
        .await?
        .ok_or(ConnectorError::NotFound)?;
    own(state, &source.name)?;
    Ok(source)
}

pub async fn create(
    state: &AppState,
    request: CreateSource,
) -> Result<ManagedSourceSummary, ApiError> {
    let name = request.name.trim();
    own(state, name)?;
    if request.connector != "s3" {
        return Err(bad_request(
            "Managed ingestion supports S3-compatible storage",
        ));
    }
    let id = storage::create_source(
        &state.pool,
        &state.s3_profiles,
        name,
        request.enabled,
        &request.config,
    )
    .await?;
    source(state, id, true).await
}

pub async fn update(
    state: &AppState,
    id: i64,
    request: UpdateSource,
) -> Result<ManagedSourceSummary, ApiError> {
    let managed = owned(state, id).await?;
    storage::update_source(&state.pool, id, request.enabled, &managed.config).await?;
    source(state, id, true).await
}

pub async fn test(state: &AppState, id: i64) -> Result<storage::ConnectionTestResult, ApiError> {
    let _ = owned(state, id).await?;
    Ok(storage::test_connection(&state.pool, &state.s3_profiles, id).await?)
}

pub async fn sync(state: &AppState, id: i64) -> Result<storage::SyncReceipt, ApiError> {
    let _ = owned(state, id).await?;
    Ok(storage::enqueue_sync(&state.pool, id, "manual").await?)
}

//! Durable source configuration, safe operational metadata and sync dispatch.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgConnection, PgPool, Row, types::Json};

use super::ConnectorError;
use super::config::{S3ConnectionProfiles, S3SourceConfig};
use super::s3::{ClientConnectionTest, S3Client};

pub use super::worker::{recover_interrupted, run_sync};

/// Closed set of safe public diagnostic categories for managed storage connectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SafeErrorCode {
    /// Configured operator profile or credentials could not be resolved.
    ProfileUnavailable,
    /// Storage listing or read-probe verification failed.
    ConnectionFailed,
    /// Storage operation timed out.
    ConnectionTimeout,
    /// Object download failed during sync.
    ObjectReadFailed,
    /// Object changed between listing and conditional download.
    ObjectChanged,
    /// Object exceeded the 64 MiB compressed/decoded limit.
    ObjectTooLarge,
    /// Object failed decompression, UTF-8, or FOCUS JSONL/CSV decoding.
    ObjectDecodeFailed,
    /// Detected FOCUS dataset did not match source declaration.
    DatasetMismatch,
    /// An already-imported object key was overwritten.
    CorrectionRequired,
    /// Delivery or billing scope conflicts with an existing delivery.
    BillingScopeConflict,
    /// Structural FOCUS conformance validation failed.
    ValidationFailed,
    /// One or more rows were rejected during processing.
    RowRejections,
    /// Database commit or persistence failed.
    DatabaseFailed,
    /// Worker attempt was interrupted before completion.
    ImportInterrupted,
    /// Source is paused.
    SourcePaused,
    /// Fallback category for unclassified processing failures.
    ProcessingFailed,
}

impl SafeErrorCode {
    /// Every supported safe diagnostic category in canonical order.
    pub const ALL: [Self; 16] = [
        Self::ProfileUnavailable,
        Self::ConnectionFailed,
        Self::ConnectionTimeout,
        Self::ObjectReadFailed,
        Self::ObjectChanged,
        Self::ObjectTooLarge,
        Self::ObjectDecodeFailed,
        Self::DatasetMismatch,
        Self::CorrectionRequired,
        Self::BillingScopeConflict,
        Self::ValidationFailed,
        Self::RowRejections,
        Self::DatabaseFailed,
        Self::ImportInterrupted,
        Self::SourcePaused,
        Self::ProcessingFailed,
    ];

    /// Stable wire identifier for UI branching and persistence.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProfileUnavailable => "profile_unavailable",
            Self::ConnectionFailed => "connection_failed",
            Self::ConnectionTimeout => "connection_timeout",
            Self::ObjectReadFailed => "object_read_failed",
            Self::ObjectChanged => "object_changed",
            Self::ObjectTooLarge => "object_too_large",
            Self::ObjectDecodeFailed => "object_decode_failed",
            Self::DatasetMismatch => "dataset_mismatch",
            Self::CorrectionRequired => "correction_required",
            Self::BillingScopeConflict => "billing_scope_conflict",
            Self::ValidationFailed => "validation_failed",
            Self::RowRejections => "row_rejections",
            Self::DatabaseFailed => "database_failed",
            Self::ImportInterrupted => "import_interrupted",
            Self::SourcePaused => "source_paused",
            Self::ProcessingFailed => "processing_failed",
        }
    }

    /// Parse a persisted or external code, falling back safely to [`Self::ProcessingFailed`].
    pub fn from_code(code: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == code)
            .unwrap_or(Self::ProcessingFailed)
    }

    /// Safe public explanation of this diagnostic category.
    pub const fn message(self) -> &'static str {
        match self {
            Self::ProfileUnavailable => "The operator storage profile is unavailable.",
            Self::ConnectionFailed => "The storage connection could not be verified.",
            Self::ConnectionTimeout => "The storage operation timed out.",
            Self::ObjectReadFailed => "The FOCUS object could not be downloaded.",
            Self::ObjectChanged => "The object changed between listing and download.",
            Self::ObjectTooLarge => "The FOCUS object exceeds the 64 MiB processing limit.",
            Self::ObjectDecodeFailed => "The object could not be decoded as FOCUS text.",
            Self::DatasetMismatch => {
                "The object's detected FOCUS dataset differs from the source declaration."
            }
            Self::CorrectionRequired => "An accepted object key was overwritten.",
            Self::BillingScopeConflict => {
                "The file conflicts with an existing delivery or billing scope."
            }
            Self::ValidationFailed => "FOCUS structural validation failed.",
            Self::RowRejections => "Some FOCUS records were rejected during processing.",
            Self::DatabaseFailed => "The file could not be committed to storage.",
            Self::ImportInterrupted => "The file attempt was interrupted before completion.",
            Self::SourcePaused => "The source is paused.",
            Self::ProcessingFailed => "The FOCUS object could not be processed.",
        }
    }

    /// Safe actionable next step for this diagnostic category.
    pub const fn next_step(self) -> &'static str {
        match self {
            Self::ProfileUnavailable => {
                "Ask the operator to restore the configured profile and read-only credentials, then sync again."
            }
            Self::ConnectionFailed => {
                "Check the operator endpoint, bucket, prefix and List/Get permissions, then test again."
            }
            Self::ConnectionTimeout => {
                "Check storage availability and retry the connection test or sync."
            }
            Self::ObjectReadFailed => {
                "Check GetObject permission and object availability, then request a manual sync."
            }
            Self::ObjectChanged => {
                "Publish a complete immutable file and request a manual sync after it settles."
            }
            Self::ObjectTooLarge => {
                "Publish smaller files with disjoint billing scopes; overlapping chunks require an explicit delivery workflow."
            }
            Self::ObjectDecodeFailed => {
                "Check UTF-8, gzip and CSV or JSON Lines encoding; publish corrected input under a new key."
            }
            Self::DatasetMismatch => {
                "Publish the declared dataset, or configure a separate source for this dataset."
            }
            Self::CorrectionRequired => {
                "Restore the accepted object and review an explicit correction; this connector does not replace accepted files."
            }
            Self::BillingScopeConflict => {
                "Check for cumulative or overlapping exports and review an explicit correction before importing."
            }
            Self::ValidationFailed => {
                "Check the declared FOCUS dataset and specification, then publish corrected input under a new key."
            }
            Self::RowRejections => {
                "Review the export's required fields and value formats; accepted records remain imported."
            }
            Self::DatabaseFailed => {
                "Ask the operator to check database availability, then request a manual sync."
            }
            Self::ImportInterrupted => {
                "The next sync will retry the uncommitted object automatically."
            }
            Self::SourcePaused => "Enable the source to continue discovery and queued syncs.",
            Self::ProcessingFailed => {
                "Check the export format and source settings, then request a manual sync."
            }
        }
    }

    /// Whether this failure represents a connection-level rather than file-level error.
    pub const fn is_connection_error(self) -> bool {
        matches!(
            self,
            Self::ProfileUnavailable
                | Self::ConnectionFailed
                | Self::ConnectionTimeout
                | Self::ObjectReadFailed
        )
    }

    /// Build the serialized [`SafeError`] representation for this code.
    pub fn to_safe_error(self) -> SafeError {
        SafeError {
            code: self.as_str().to_owned(),
            message: self.message().to_owned(),
            next_step: self.next_step().to_owned(),
        }
    }
}

impl From<SafeErrorCode> for SafeError {
    fn from(code: SafeErrorCode) -> Self {
        code.to_safe_error()
    }
}

/// Validated sync dispatch trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncTrigger {
    Manual,
    Scheduled,
}

impl SyncTrigger {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Scheduled => "scheduled",
        }
    }

    pub(crate) fn parse(value: &str) -> Result<Self, ConnectorError> {
        match value {
            "manual" => Ok(Self::Manual),
            "scheduled" => Ok(Self::Scheduled),
            _ => Err(ConnectorError::Configuration(
                "sync trigger must be manual or scheduled",
            )),
        }
    }
}

/// Durable lifecycle state for a sync run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncRunStatus {
    Queued,
    Running,
    Success,
    PartialSuccess,
    Failed,
}

impl SyncRunStatus {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Success => "success",
            Self::PartialSuccess => "partial_success",
            Self::Failed => "failed",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "success" => Some(Self::Success),
            "partial_success" => Some(Self::PartialSuccess),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Durable processing state for a discovered remote object revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RevisionStatus {
    Discovered,
    Processing,
    Imported,
    Rejected,
    Failed,
    CorrectionRequired,
}

impl RevisionStatus {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Discovered => "discovered",
            Self::Processing => "processing",
            Self::Imported => "imported",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::CorrectionRequired => "correction_required",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "discovered" => Some(Self::Discovered),
            "processing" => Some(Self::Processing),
            "imported" => Some(Self::Imported),
            "rejected" => Some(Self::Rejected),
            "failed" => Some(Self::Failed),
            "correction_required" => Some(Self::CorrectionRequired),
            _ => None,
        }
    }
}

/// Fixed public guidance. Original objects, credentials and database errors are excluded.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SafeError {
    /// Stable category suitable for UI branching.
    pub code: String,
    /// Safe explanation of the failed operation.
    pub message: String,
    /// Action the source writer or operator can take.
    pub next_step: String,
}

impl SafeError {
    /// Construct one of the connector's fixed safe diagnostic categories.
    pub fn from_code(code: &str) -> Self {
        SafeErrorCode::from_code(code).to_safe_error()
    }

    /// Recover safe guidance from a fixed message stored on an earlier attempt.
    pub fn from_recorded_message(message: &str) -> Option<Self> {
        SafeErrorCode::ALL
            .into_iter()
            .find(|code| code.message() == message)
            .map(SafeErrorCode::to_safe_error)
    }

    /// Sanitize an ingestion failure without including source cells or SQL.
    pub fn for_ingest(error: &crate::IngestError) -> Self {
        let code = match error {
            crate::IngestError::IdentityConflict(_) | crate::IngestError::InvalidDelivery(_) => {
                SafeErrorCode::BillingScopeConflict
            }
            crate::IngestError::ConformanceViolation(..) => SafeErrorCode::ValidationFailed,
            crate::IngestError::DatabaseError { .. } => SafeErrorCode::DatabaseFailed,
            _ => SafeErrorCode::ProcessingFailed,
        };
        code.to_safe_error()
    }

    /// Sanitize a connector failure without including keys or credentials.
    pub fn for_connector(error: &ConnectorError) -> Self {
        match error {
            ConnectorError::Credentials
            | ConnectorError::ProfileJson(_)
            | ConnectorError::Configuration(_) => SafeErrorCode::ProfileUnavailable.to_safe_error(),
            ConnectorError::Storage(_) => SafeErrorCode::ObjectReadFailed.to_safe_error(),
            ConnectorError::Timeout => SafeErrorCode::ConnectionTimeout.to_safe_error(),
            ConnectorError::ObjectChanged => SafeErrorCode::ObjectChanged.to_safe_error(),
            ConnectorError::ObjectTooLarge => SafeErrorCode::ObjectTooLarge.to_safe_error(),
            ConnectorError::Decompression(_)
            | ConnectorError::Encoding(_)
            | ConnectorError::JsonLines(_) => SafeErrorCode::ObjectDecodeFailed.to_safe_error(),
            ConnectorError::Ingestion(error) => Self::for_ingest(error),
            ConnectorError::Database(_) => SafeErrorCode::DatabaseFailed.to_safe_error(),
            ConnectorError::SourceDisabled => SafeErrorCode::SourcePaused.to_safe_error(),
            ConnectorError::ReadProbe(error) => Self::for_connector(error),
            _ => SafeErrorCode::ProcessingFailed.to_safe_error(),
        }
    }
}

/// Registered source identity and nonsecret configuration.
#[derive(Debug, Clone)]
pub struct ManagedSource {
    /// Stable database source identifier.
    pub id: i64,
    /// Namespace used by every dataset's import history.
    pub name: String,
    /// Configured operational state.
    pub status: String,
    /// Whether discovery is enabled.
    pub enabled: bool,
    /// Validated connector settings without credential values or references.
    pub config: S3SourceConfig,
}

/// Result of a persisted connection test, independent of FOCUS processing.
#[derive(Debug, Clone, Serialize)]
pub struct ConnectionTestResult {
    /// `connected` or `failed`.
    pub status: String,
    /// Time this connection check began.
    pub checked_at: DateTime<Utc>,
    /// Whether this bucket and prefix could be listed.
    pub list_access_verified: bool,
    /// Whether an eligible object's read permission was verified; null if skipped.
    pub object_read_access_verified: Option<bool>,
    /// Fixed safe failure guidance when access could not be verified.
    pub error: Option<SafeError>,
}

/// Durable dispatch receipt; identifiers remain exact in JSON.
#[derive(Debug, Clone, Serialize)]
pub struct SyncReceipt {
    /// Queued or already-active sync identifier.
    pub sync_id: String,
    /// `queued` or `running`.
    pub status: String,
}

/// Safe summary of the latest sync or connection test.
#[derive(Debug, Clone, Serialize)]
pub struct SyncRunSummary {
    /// Exact durable sync identifier.
    pub id: String,
    /// Manual, scheduled or connection-test trigger.
    pub trigger: String,
    /// Durable outcome; running is not proof of worker liveness.
    pub status: String,
    /// Number of newly observed revisions, represented exactly.
    pub objects_found: String,
    /// Objects committed successfully, represented exactly.
    pub objects_imported: String,
    /// Previously handled or ineligible objects, represented exactly.
    pub objects_skipped: String,
    /// Failed or blocked object attempts, represented exactly.
    pub objects_failed: String,
    /// Queue creation time.
    pub created_at: DateTime<Utc>,
    /// Worker start time; null while queued.
    pub started_at: Option<DateTime<Utc>>,
    /// Terminal completion time.
    pub completed_at: Option<DateTime<Utc>>,
    /// Fixed safe processing or connection guidance.
    pub error: Option<SafeError>,
}

/// Safe connection settings and separately observed operational timestamps.
#[derive(Debug, Clone, Serialize)]
pub struct SourceConnectionMetadata {
    /// Nonsecret connection configuration.
    pub config: S3SourceConfig,
    /// Most recent list or connection test attempt.
    pub last_checked_at: Option<DateTime<Utc>>,
    /// Most recent successful connection observation.
    pub last_connected_at: Option<DateTime<Utc>>,
    /// Most recent discovery of a new eligible revision.
    pub last_new_object_at: Option<DateTime<Utc>>,
    /// Most recent committed import.
    pub last_imported_at: Option<DateTime<Utc>>,
    /// Planned discovery time, absent while paused.
    pub next_poll_at: Option<DateTime<Utc>>,
    /// Most recent connection observation's list-access result.
    pub list_access_verified: Option<bool>,
    /// Most recent connection observation's object-read result, if verified.
    pub object_read_access_verified: Option<bool>,
    /// Last connection failure, cleared by a later successful check.
    pub last_connection_error: Option<SafeError>,
    /// Latest durable file-scan outcome, excluding connection tests.
    pub latest_sync: Option<SyncRunSummary>,
}

/// Register one immutable source location under an available operator profile.
/// Enabled sources queue their initial scan in the same transaction.
///
/// # Errors
/// Rejects invalid configuration, duplicate namespaces and database failures.
pub async fn create_source(
    pool: &PgPool,
    profiles: &S3ConnectionProfiles,
    name: &str,
    enabled: bool,
    config: &S3SourceConfig,
) -> Result<i64, ConnectorError> {
    let _ = profiles.profile_for(config)?;
    if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(ConnectorError::Configuration(
            "source name must be nonblank, at most 128 bytes and contain no control characters",
        ));
    }
    let mut transaction = pool.begin().await?;
    let id=sqlx::query_scalar("INSERT INTO sources (name, connector, config, status, next_poll_at) VALUES ($1, 's3', $2, $3, CASE WHEN $4 THEN clock_timestamp() ELSE NULL END) RETURNING id")
        .bind(name.trim()).bind(Json(config)).bind(if enabled { "active" } else { "paused" }).bind(enabled)
        .fetch_one(&mut *transaction).await.map_err(|error| {
            if error.as_database_error().is_some_and(|error| error.code().as_deref() == Some("23505")) {
                ConnectorError::Conflict("this source name is already registered")
            } else { ConnectorError::Database(error) }
        })?;
    if enabled {
        let _ = enqueue_on(&mut transaction, id, SyncTrigger::Scheduled).await?;
    }
    transaction.commit().await?;
    Ok(id)
}

/// Load a managed S3 source, or return none for an unknown/non-S3 source.
///
/// # Errors
/// Rejects malformed stored configuration and database failures.
pub async fn load_source(pool: &PgPool, id: i64) -> Result<Option<ManagedSource>, ConnectorError> {
    let mut conn = pool.acquire().await?;
    load_source_on(&mut conn, id).await
}

pub(super) async fn load_source_on(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<ManagedSource>, ConnectorError> {
    let row: Option<(i64, String, String, Json<S3SourceConfig>)> = sqlx::query_as("SELECT id, name, COALESCE(status,'paused'), config FROM sources WHERE id=$1 AND connector='s3'")
        .bind(id).fetch_optional(conn).await?;
    let Some((id, name, status, Json(config))) = row else {
        return Ok(None);
    };
    config.validate()?;
    Ok(Some(ManagedSource {
        id,
        name,
        enabled: status == "active",
        status,
        config,
    }))
}

/// Change pause and schedule settings while preserving the source identity.
///
/// # Errors
/// Rejects identity/declaration changes, unknown sources and database failures.
pub async fn update_source(
    pool: &PgPool,
    id: i64,
    enabled: bool,
    config: &S3SourceConfig,
) -> Result<(), ConnectorError> {
    config.validate()?;
    let mut transaction = pool.begin().await?;
    let current: Option<Json<S3SourceConfig>> =
        sqlx::query_scalar("SELECT config FROM sources WHERE id=$1 AND connector='s3' FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *transaction)
            .await?;
    let Json(current) = current.ok_or(ConnectorError::NotFound)?;
    if current.profile_id != config.profile_id
        || current.bucket != config.bucket
        || current.prefix != config.prefix
        || current.strict_mode != config.strict_mode
        || current.expected_dataset != config.expected_dataset
        || current.focus_version_declared != config.focus_version_declared
    {
        return Err(ConnectorError::Conflict(
            "the source location and FOCUS declarations are immutable",
        ));
    }
    let _ = sqlx::query("UPDATE sources SET config=$2, status=$3, next_poll_at=CASE WHEN $4 THEN clock_timestamp() ELSE NULL END, updated_at=clock_timestamp() WHERE id=$1")
        .bind(id).bind(Json(config)).bind(if enabled { "active" } else { "paused" }).bind(enabled).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(())
}

/// Queue or return an existing active sync without waiting for object processing.
///
/// # Errors
/// Rejects invalid triggers, scheduled dispatch of paused sources, unknown
/// sources and database failures. Manual scans remain available while paused.
pub async fn enqueue_sync(
    pool: &PgPool,
    id: i64,
    trigger: &str,
) -> Result<SyncReceipt, ConnectorError> {
    let trigger = SyncTrigger::parse(trigger)?;
    let mut transaction = pool.begin().await?;
    let (sync_id, status) = enqueue_on(&mut transaction, id, trigger).await?;
    transaction.commit().await?;
    Ok(SyncReceipt {
        sync_id: sync_id.to_string(),
        status: status.as_str().to_owned(),
    })
}

async fn enqueue_on(
    conn: &mut PgConnection,
    id: i64,
    trigger: SyncTrigger,
) -> Result<(i64, SyncRunStatus), ConnectorError> {
    let status: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(status,'paused') FROM sources WHERE id=$1 AND connector='s3' FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    if status.ok_or(ConnectorError::NotFound)? != "active" && trigger == SyncTrigger::Scheduled {
        return Err(ConnectorError::SourceDisabled);
    }
    let existing: Option<(i64, String, String)> = sqlx::query_as("SELECT id,status,trigger FROM source_sync_runs WHERE source_id=$1 AND trigger<>'connection_test' AND status IN ('queued','running')")
        .bind(id).fetch_optional(&mut *conn).await?;
    if let Some((run_id, status, existing_trigger)) = existing {
        let run_status = SyncRunStatus::parse(&status).ok_or(ConnectorError::Configuration(
            "stored sync run status is invalid",
        ))?;
        if trigger == SyncTrigger::Manual
            && SyncTrigger::parse(&existing_trigger).ok() == Some(SyncTrigger::Scheduled)
        {
            if run_status == SyncRunStatus::Queued {
                let _ = sqlx::query("UPDATE source_sync_runs SET trigger='manual' WHERE id=$1")
                    .bind(run_id)
                    .execute(&mut *conn)
                    .await?;
                let _ = sqlx::query("UPDATE sources SET scan_cursor=NULL WHERE id=$1")
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
            } else {
                let _ =
                    sqlx::query("UPDATE source_sync_runs SET manual_requested=true WHERE id=$1")
                        .bind(run_id)
                        .execute(&mut *conn)
                        .await?;
            }
        }
        return Ok((run_id, run_status));
    }
    let sync_id: i64 = sqlx::query_scalar(
        "INSERT INTO source_sync_runs (source_id,trigger) VALUES ($1,$2) RETURNING id",
    )
    .bind(id)
    .bind(trigger.as_str())
    .fetch_one(&mut *conn)
    .await?;
    let _ = sqlx::query("UPDATE sources SET next_poll_at=NULL,scan_cursor=CASE WHEN $2='manual' THEN NULL ELSE scan_cursor END WHERE id=$1").bind(id).bind(trigger.as_str()).execute(conn).await?;
    Ok((sync_id, SyncRunStatus::Queued))
}

/// Atomically dispatch a bounded set of due active sources.
///
/// # Errors
/// Rejects invalid limits and database failures.
pub async fn enqueue_due(pool: &PgPool, limit: i64) -> Result<Vec<i64>, ConnectorError> {
    bounded_limit(limit)?;
    let mut transaction = pool.begin().await?;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM sources WHERE connector='s3' AND status='active' AND next_poll_at <= clock_timestamp() ORDER BY next_poll_at,id LIMIT $1 FOR UPDATE SKIP LOCKED")
        .bind(limit).fetch_all(&mut *transaction).await?;
    let mut result = Vec::with_capacity(ids.len());
    for id in ids {
        let (sync_id, _) = enqueue_on(&mut transaction, id, SyncTrigger::Scheduled).await?;
        result.push(sync_id);
    }
    transaction.commit().await?;
    Ok(result)
}

/// Load bounded queued runs for enabled sources and manually requested scans.
///
/// # Errors
/// Rejects invalid limits and database failures.
pub async fn pending_syncs(pool: &PgPool, limit: i64) -> Result<Vec<i64>, ConnectorError> {
    bounded_limit(limit)?;
    Ok(sqlx::query_scalar("SELECT r.id FROM source_sync_runs r JOIN sources s ON s.id=r.source_id WHERE r.status='queued' AND r.trigger<>'connection_test' AND (s.status='active' OR r.trigger='manual') ORDER BY r.id LIMIT $1")
        .bind(limit).fetch_all(pool).await?)
}

fn bounded_limit(limit: i64) -> Result<(), ConnectorError> {
    if !(1..=1000).contains(&limit) {
        return Err(ConnectorError::Configuration(
            "sync dispatch limit must be between 1 and 1000",
        ));
    }
    Ok(())
}

/// Classify a connection probe outcome into a safe, persisted [`ConnectionTestResult`].
pub(crate) fn classify_connection_probe(
    result: Result<ClientConnectionTest, ConnectorError>,
    checked_at: DateTime<Utc>,
) -> ConnectionTestResult {
    match result {
        Ok(probe) => ConnectionTestResult {
            status: "connected".to_owned(),
            checked_at,
            list_access_verified: probe.list_access_verified,
            object_read_access_verified: probe.object_read_access_verified,
            error: None,
        },
        Err(error) => {
            let read_failed = matches!(error, ConnectorError::ReadProbe(_));
            let safe = match &error {
                ConnectorError::Storage(_) => SafeErrorCode::ConnectionFailed.to_safe_error(),
                ConnectorError::ReadProbe(inner)
                    if matches!(**inner, ConnectorError::Storage(_)) =>
                {
                    SafeErrorCode::ConnectionFailed.to_safe_error()
                }
                _ => SafeError::for_connector(&error),
            };
            ConnectionTestResult {
                status: "failed".to_owned(),
                checked_at,
                list_access_verified: read_failed,
                object_read_access_verified: read_failed.then_some(false),
                error: Some(safe),
            }
        }
    }
}

/// Persist and return a bounded List/Get access test without decoding FOCUS.
///
/// # Errors
/// Returns unknown-source/database errors. Access failures are safe result values.
pub async fn test_connection(
    pool: &PgPool,
    profiles: &S3ConnectionProfiles,
    id: i64,
) -> Result<ConnectionTestResult, ConnectorError> {
    let mut conn = pool.acquire().await?;
    conn.close_on_drop();
    let source = load_source_on(&mut conn, id)
        .await?
        .ok_or(ConnectorError::NotFound)?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(super::worker::test_lock(id))
        .fetch_one(&mut *conn)
        .await?;
    if !locked {
        return Err(ConnectorError::Conflict(
            "another connection test is running for this source",
        ));
    }
    let checked_at = Utc::now();
    let run: i64 = sqlx::query_scalar("INSERT INTO source_sync_runs (source_id,trigger,status,checked_at,started_at) VALUES ($1,'connection_test','running',$2,$2) RETURNING id")
        .bind(id).bind(checked_at).fetch_one(&mut *conn).await?;
    let probe_result = match S3Client::new(&source.config, profiles) {
        Ok(client) => client.test().await,
        Err(error) => Err(error),
    };
    let outcome = classify_connection_probe(probe_result, checked_at);
    let run_status = if outcome.error.is_none() {
        SyncRunStatus::Success
    } else {
        SyncRunStatus::Failed
    };
    let _ = sqlx::query("UPDATE source_sync_runs SET status=$2, connected_at=CASE WHEN $3 THEN clock_timestamp() ELSE NULL END, completed_at=clock_timestamp(), error_code=$4,error_message=$5,error_next_step=$6,list_access_verified=$7,object_read_access_verified=$8 WHERE id=$1")
        .bind(run).bind(run_status.as_str()).bind(outcome.error.is_none())
        .bind(outcome.error.as_ref().map(|error| &error.code)).bind(outcome.error.as_ref().map(|error| &error.message)).bind(outcome.error.as_ref().map(|error| &error.next_step)).bind(outcome.list_access_verified).bind(outcome.object_read_access_verified).execute(&mut *conn).await?;
    Ok(outcome)
}

/// Read safe operational observations for a managed source.
///
/// # Errors
/// Rejects malformed saved configuration and database failures.
pub async fn load_source_metadata(
    pool: &PgPool,
    id: i64,
) -> Result<Option<SourceConnectionMetadata>, ConnectorError> {
    let mut conn = pool.acquire().await?;
    let Some(source) = load_source_on(&mut conn, id).await? else {
        return Ok(None);
    };
    let row = sqlx::query("SELECT s.next_poll_at, max(r.checked_at) AS last_checked_at, max(r.connected_at) AS last_connected_at, max(r.new_object_at) AS last_new_object_at, max(r.imported_at) AS last_imported_at FROM sources s LEFT JOIN source_sync_runs r ON r.source_id=s.id WHERE s.id=$1 GROUP BY s.id")
        .bind(id).fetch_one(&mut *conn).await?;
    let connection: Option<(Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as("SELECT error_code,connected_at FROM source_sync_runs WHERE source_id=$1 AND checked_at IS NOT NULL AND (trigger='connection_test' OR connected_at IS NOT NULL OR error_code IN ('profile_unavailable','connection_failed','connection_timeout','object_read_failed')) ORDER BY id DESC LIMIT 1")
        .bind(id).fetch_optional(&mut *conn).await?;
    let last_connection_error = connection.and_then(|(code, connected)| {
        code.map(|code| SafeErrorCode::from_code(&code))
            .filter(|code| connected.is_none() || code.is_connection_error())
            .map(SafeErrorCode::to_safe_error)
    });
    let checks: Option<(Option<bool>,Option<bool>)> = sqlx::query_as("SELECT list_access_verified,object_read_access_verified FROM source_sync_runs WHERE source_id=$1 AND checked_at IS NOT NULL ORDER BY id DESC LIMIT 1")
        .bind(id).fetch_optional(&mut *conn).await?;
    let (list_access_verified, object_read_access_verified) = checks.unwrap_or((None, None));
    let latest = sqlx::query("SELECT id,trigger,status,objects_found,objects_imported,objects_skipped,objects_failed,created_at,started_at,completed_at,error_code FROM source_sync_runs WHERE source_id=$1 AND trigger<>'connection_test' ORDER BY id DESC LIMIT 1")
        .bind(id).fetch_optional(&mut *conn).await?;
    let latest_sync = latest
        .map(|row| -> Result<SyncRunSummary, sqlx::Error> {
            Ok(SyncRunSummary {
                id: row.try_get::<i64, _>("id")?.to_string(),
                trigger: row.try_get("trigger")?,
                status: row.try_get("status")?,
                objects_found: row.try_get::<i64, _>("objects_found")?.to_string(),
                objects_imported: row.try_get::<i64, _>("objects_imported")?.to_string(),
                objects_skipped: row.try_get::<i64, _>("objects_skipped")?.to_string(),
                objects_failed: row.try_get::<i64, _>("objects_failed")?.to_string(),
                created_at: row.try_get("created_at")?,
                started_at: row.try_get("started_at")?,
                completed_at: row.try_get("completed_at")?,
                error: row
                    .try_get::<Option<String>, _>("error_code")?
                    .map(|code| SafeError::from_code(&code)),
            })
        })
        .transpose()?;
    Ok(Some(SourceConnectionMetadata {
        config: source.config,
        last_checked_at: row.try_get("last_checked_at")?,
        last_connected_at: row.try_get("last_connected_at")?,
        last_new_object_at: row.try_get("last_new_object_at")?,
        last_imported_at: row.try_get("last_imported_at")?,
        next_poll_at: row.try_get("next_poll_at")?,
        list_access_verified,
        object_read_access_verified,
        last_connection_error,
        latest_sync,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    #[test]
    fn safe_error_codes_round_trip_through_str_and_recorded_messages() {
        // Exhaustiveness guard: adding a variant without updating `ALL` fails compilation.
        let assert_all_variants_covered = |code: SafeErrorCode| match code {
            SafeErrorCode::ProfileUnavailable
            | SafeErrorCode::ConnectionFailed
            | SafeErrorCode::ConnectionTimeout
            | SafeErrorCode::ObjectReadFailed
            | SafeErrorCode::ObjectChanged
            | SafeErrorCode::ObjectTooLarge
            | SafeErrorCode::ObjectDecodeFailed
            | SafeErrorCode::DatasetMismatch
            | SafeErrorCode::CorrectionRequired
            | SafeErrorCode::BillingScopeConflict
            | SafeErrorCode::ValidationFailed
            | SafeErrorCode::RowRejections
            | SafeErrorCode::DatabaseFailed
            | SafeErrorCode::ImportInterrupted
            | SafeErrorCode::SourcePaused
            | SafeErrorCode::ProcessingFailed => {}
        };
        let mut seen_messages = std::collections::BTreeSet::new();
        for code in SafeErrorCode::ALL {
            assert_all_variants_covered(code);
            assert_eq!(SafeErrorCode::from_code(code.as_str()), code);
            let error = code.to_safe_error();
            assert_eq!(SafeError::from_code(code.as_str()), error);
            assert!(seen_messages.insert(code.message()));
            assert_eq!(
                SafeError::from_recorded_message(code.message()),
                Some(error)
            );
        }
        assert_eq!(
            SafeErrorCode::from_code("unknown_legacy_code"),
            SafeErrorCode::ProcessingFailed
        );
        assert_eq!(SafeError::from_recorded_message("unknown"), None);
    }

    #[test]
    fn classify_connection_probe_maps_list_and_read_probe_outcomes() {
        let checked_at = Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap();

        let ok = classify_connection_probe(
            Ok(ClientConnectionTest {
                list_access_verified: true,
                object_read_access_verified: None,
            }),
            checked_at,
        );
        assert_eq!(ok.status, "connected");
        assert!(ok.list_access_verified);
        assert_eq!(ok.object_read_access_verified, None);
        assert!(ok.error.is_none());

        let list_storage_err = classify_connection_probe(
            Err(ConnectorError::Storage(object_store::Error::Generic {
                store: "s3",
                source: "denied".into(),
            })),
            checked_at,
        );
        assert_eq!(list_storage_err.status, "failed");
        assert!(!list_storage_err.list_access_verified);
        assert_eq!(list_storage_err.object_read_access_verified, None);
        assert_eq!(
            list_storage_err.error.unwrap().code,
            SafeErrorCode::ConnectionFailed.as_str()
        );

        let read_probe_storage_err = classify_connection_probe(
            Err(ConnectorError::ReadProbe(Box::new(
                ConnectorError::Storage(object_store::Error::Generic {
                    store: "s3",
                    source: "get denied".into(),
                }),
            ))),
            checked_at,
        );
        assert_eq!(read_probe_storage_err.status, "failed");
        assert!(read_probe_storage_err.list_access_verified);
        assert_eq!(
            read_probe_storage_err.object_read_access_verified,
            Some(false)
        );
        assert_eq!(
            read_probe_storage_err.error.unwrap().code,
            SafeErrorCode::ConnectionFailed.as_str()
        );

        let read_probe_timeout = classify_connection_probe(
            Err(ConnectorError::ReadProbe(Box::new(ConnectorError::Timeout))),
            checked_at,
        );
        assert!(read_probe_timeout.list_access_verified);
        assert_eq!(read_probe_timeout.object_read_access_verified, Some(false));
        assert_eq!(
            read_probe_timeout.error.unwrap().code,
            SafeErrorCode::ConnectionTimeout.as_str()
        );
    }
}

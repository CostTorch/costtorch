//! Sanitized source inventory and bounded ingestion-run history.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, types::Json};

/// Failures when listing source inventory or import history.
#[derive(Debug, thiserror::Error)]
pub enum IngestionManagementError {
    /// Cursors must be nonnegative and pages must fit their endpoint's bounds.
    #[error("ingestion pagination requires a nonnegative cursor and a supported page size")]
    InvalidPagination,
    /// The database could not load sanitized ingestion metadata.
    #[error("failed to read ingestion management metadata")]
    Database(#[from] sqlx::Error),
}

/// Safe processing diagnostics, without original cells or internal errors.
#[derive(Debug, Deserialize, Serialize)]
pub struct ProcessingError {
    /// Stable category suitable for grouping failures.
    pub code: String,
    /// Public explanation of the failure.
    pub message: String,
    /// Suggested action before retrying the import.
    pub next_step: String,
}

/// A recorded ingestion attempt, excluding input bytes and secret configuration.
#[derive(Debug, Deserialize, Serialize)]
pub struct ImportSummary {
    /// Exact run identifier, transmitted as a decimal string.
    pub id: String,
    /// S3 key for the immutable revision attempted by this import.
    #[serde(default)]
    pub object_key: Option<String>,
    /// Exact object revision identifier, when tracked.
    #[serde(default)]
    pub source_object_id: Option<String>,
    /// Exact discovery scan identifier, when tracked.
    #[serde(default)]
    pub sync_run_id: Option<String>,
    /// FOCUS dataset when known.
    pub dataset: Option<String>,
    /// Recorded operational outcome, distinct from source configuration status.
    pub status: String,
    /// Number of input records, absent when not reliably known.
    pub records_total: Option<String>,
    /// Number of records inserted by this attempt.
    pub records_ingested: Option<String>,
    /// Number of duplicate records skipped by this attempt.
    pub records_deduped: Option<String>,
    /// Number of rejected records, absent when not reliably known.
    pub records_rejected: Option<String>,
    /// Number of active records removed by a replacement.
    pub records_replaced: Option<String>,
    /// Header-inferred FOCUS version; this is a model hint, not certification.
    pub focus_version_detected: Option<String>,
    /// Caller-declared FOCUS specification when supplied.
    pub focus_version_declared: Option<String>,
    /// Timestamp when the run record was created.
    pub created_at: Option<DateTime<Utc>>,
    /// Timestamp when the attempt began.
    pub started_at: Option<DateTime<Utc>>,
    /// Timestamp when the attempt completed.
    pub completed_at: Option<DateTime<Utc>>,
    /// Cost and Usage delivery linked to this attempt, when supported.
    pub delivery_id: Option<String>,
    /// Whether this attempt reused an immutable completed delivery.
    pub replayed: bool,
    /// Whether the linked delivery currently contributes to the active projection.
    pub active: Option<bool>,
    /// Sanitized failure or row-rejection diagnostics when present.
    #[serde(default)]
    pub processing_error: Option<ProcessingError>,
}

#[derive(Deserialize)]
struct StoredImportSummary {
    #[serde(flatten)]
    summary: ImportSummary,
    error_message: Option<String>,
}

impl StoredImportSummary {
    fn into_summary(mut self) -> ImportSummary {
        self.summary.processing_error =
            processing_error(&self.summary.status, self.error_message.as_deref());
        self.summary
    }
}

fn processing_error(status: &str, stored: Option<&str>) -> Option<ProcessingError> {
    if status == "failed"
        && let Some(error) = connector_processing_error(stored)
    {
        return Some(error);
    }
    let (code, message, next_step) = match (status, stored) {
        ("partial_success" | "partial" | "rejected", _) => (
            "rows_rejected",
            "Input records failed validation.",
            "Check field types, currency, account identity and billing intervals. Accepted records may already be imported; use an explicit correction when required.",
        ),
        ("failed", Some("Delivery identity or billing scope conflict")) => (
            "delivery_conflict",
            "Delivery identity or billing scope conflicts with previously imported data.",
            "Use a new delivery key for a distinct export, or an explicit replacement for corrected data. Do not append overlapping exports.",
        ),
        ("failed", Some("Invalid delivery controls")) => (
            "invalid_delivery",
            "Delivery controls or source metadata were rejected.",
            "Check the source, dataset, FOCUS declaration and correction target before retrying.",
        ),
        ("failed", Some("FOCUS structural validation failed")) => (
            "focus_validation",
            "FOCUS structural validation failed.",
            "Check mandatory columns and field formats against the declared FOCUS specification.",
        ),
        ("failed", Some("Database operation failed")) => (
            "database_operation",
            "The import could not complete a database operation.",
            "Retry after service recovery. Consult server logs using the import ID.",
        ),
        ("failed", Some("Input could not be processed")) => (
            "input_processing",
            "The input could not be parsed or decoded as FOCUS data.",
            "Check the file encoding, format and FOCUS fields before retrying.",
        ),
        ("failed", _) => (
            "processing_failed",
            "The import failed. Detailed diagnostics are unavailable.",
            "Consult server logs using the import ID before retrying.",
        ),
        _ => return None,
    };
    Some(ProcessingError {
        code: code.into(),
        message: message.into(),
        next_step: next_step.into(),
    })
}

fn connector_processing_error(stored: Option<&str>) -> Option<ProcessingError> {
    let (code, message, next_step) = match stored? {
        "The operator storage profile is unavailable." => (
            "profile_unavailable",
            "The operator storage profile is unavailable.",
            "Ask the operator to restore the configured profile and read-only credentials, then sync again.",
        ),
        "The FOCUS object could not be downloaded." => (
            "object_read_failed",
            "The FOCUS object could not be downloaded.",
            "Check GetObject permission and object availability, then request a manual sync.",
        ),
        "The storage operation timed out." => (
            "connection_timeout",
            "The storage operation timed out.",
            "Check storage availability and retry the connection test or sync.",
        ),
        "The object changed between listing and download." => (
            "object_changed",
            "The object changed between listing and download.",
            "Publish a complete immutable file and request a manual sync after it settles.",
        ),
        "The FOCUS object exceeds the 64 MiB processing limit." => (
            "object_too_large",
            "The FOCUS object exceeds the 64 MiB processing limit.",
            "Publish supported files below the processing limit. Files in this connector must have disjoint billing scopes; overlapping chunks require an explicit delivery workflow.",
        ),
        "The object could not be decoded as FOCUS text." => (
            "object_decode_failed",
            "The object could not be decoded as FOCUS text.",
            "Check UTF-8, gzip and CSV or JSON Lines encoding; publish corrected input under a new key.",
        ),
        "The object's detected FOCUS dataset differs from the source declaration." => (
            "dataset_mismatch",
            "The object's detected FOCUS dataset differs from the source declaration.",
            "Publish the declared dataset, or configure a separate source for this dataset.",
        ),
        "An accepted object key was overwritten." => (
            "correction_required",
            "An accepted object key was overwritten.",
            "Restore the accepted object and review an explicit correction; this connector does not replace accepted files.",
        ),
        "The file conflicts with an existing delivery or billing scope." => (
            "billing_scope_conflict",
            "The file conflicts with an existing delivery or billing scope.",
            "Check for cumulative or overlapping exports and review an explicit correction before importing.",
        ),
        "FOCUS structural validation failed." => (
            "validation_failed",
            "FOCUS structural validation failed.",
            "Check the declared FOCUS dataset and specification, then publish corrected input under a new key.",
        ),
        "The file could not be committed to storage." => (
            "database_failed",
            "The file could not be committed to storage.",
            "Ask the operator to check database availability, then request a manual sync.",
        ),
        "The file attempt was interrupted before completion." => (
            "import_interrupted",
            "The file attempt was interrupted before completion.",
            "The next sync will retry the uncommitted object automatically.",
        ),
        _ => return None,
    };
    Some(ProcessingError {
        code: code.into(),
        message: message.into(),
        next_step: next_step.into(),
    })
}

/// Sanitized source configuration and cumulative recorded import activity.
#[derive(Debug, Deserialize, Serialize)]
pub struct SourceSummary {
    /// Exact source identifier.
    pub id: String,
    /// Source namespace supplied during ingestion.
    pub name: String,
    /// Configured connector label, not a claim that the connector is running.
    pub connector: String,
    /// Configured source status, distinct from import health.
    pub status: String,
    /// Configured ingestion watermark, when present.
    pub watermark: Option<DateTime<Utc>>,
    /// Timestamp when the source was created.
    pub created_at: Option<DateTime<Utc>>,
    /// Timestamp when source configuration last changed.
    pub updated_at: Option<DateTime<Utc>>,
    /// Number of recorded ingestion attempts, including failures and replays.
    pub import_count: String,
    /// Cumulative rows inserted by recorded runs, including later replacements.
    pub records_ingested: String,
    /// Most recently recorded ingestion attempt.
    pub last_import: Option<ImportSummary>,
}

#[derive(Deserialize)]
struct StoredSourceSummary {
    #[serde(flatten)]
    summary: SourceSummary,
    last_import: Option<StoredImportSummary>,
}

impl StoredSourceSummary {
    fn into_summary(mut self) -> SourceSummary {
        self.summary.last_import = self.last_import.map(StoredImportSummary::into_summary);
        self.summary
    }
}

/// A source-inventory page in ascending source identifier order.
#[derive(Debug, Serialize)]
pub struct SourcePage {
    /// Sources in this page, including those without imports.
    pub sources: Vec<SourceSummary>,
    /// Exclusive source cursor when another page exists.
    pub next_after: Option<String>,
}

/// A newest-first page of recorded ingestion attempts for one source.
#[derive(Debug, Serialize)]
pub struct ImportPage {
    /// Recorded imports in descending run identifier order.
    pub imports: Vec<ImportSummary>,
    /// Exclusive run cursor when another page exists.
    pub next_before: Option<String>,
}

/// Read a bounded page of all sources without exposing connector configuration.
///
/// # Errors
/// Rejects negative cursors, page sizes outside 1–1000, and database failures.
pub async fn list_sources(
    pool: &PgPool,
    after: i64,
    limit: i64,
) -> Result<SourcePage, IngestionManagementError> {
    let page_size = validate_pagination(after, limit, 1000)?;
    let rows: Vec<Json<StoredSourceSummary>> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id', s.id::text, 'name', s.name, 'connector', s.connector,
            'status', COALESCE(s.status, 'unknown'), 'watermark', s.watermark,
            'created_at', s.created_at, 'updated_at', s.updated_at,
            'import_count', totals.import_count, 'records_ingested', totals.records_ingested,
            'last_import', latest.summary)
         FROM sources s
         LEFT JOIN LATERAL (
             SELECT count(*)::text AS import_count,
                    COALESCE(sum(j.records_ingested), 0)::text AS records_ingested
             FROM ingestion_jobs j WHERE j.source_id = s.id
         ) totals ON TRUE
         LEFT JOIN LATERAL (
             SELECT jsonb_build_object(
                 'id', j.id::text, 'dataset', j.dataset, 'status', j.status,
                 'error_message', j.error_message,
                 'object_key', o.object_key, 'source_object_id', j.object_revision_id::text,
                 'sync_run_id', j.sync_run_id::text,
                 'records_total', j.records_found::text,
                 'records_ingested', j.records_ingested::text,
                 'records_deduped', j.records_deduped::text,
                 'records_rejected', j.records_rejected::text,
                 'records_replaced', j.records_replaced::text,
                 'focus_version_detected', j.focus_version_detected,
                 'focus_version_declared', j.focus_version_declared,
                 'created_at', j.created_at, 'started_at', j.started_at,
                 'completed_at', j.completed_at, 'delivery_id', j.delivery_id::text,
                 'replayed', j.replayed,
                 'active', CASE WHEN d.result IS NULL THEN NULL ELSE
                     COALESCE((d.result->>'records_ingested')::bigint, 0) > 0
                     AND NOT EXISTS (SELECT 1 FROM ingestion_deliveries newer
                         WHERE newer.supersedes_delivery_id = d.id AND newer.result IS NOT NULL)
                     END) AS summary
             FROM ingestion_jobs j LEFT JOIN ingestion_deliveries d ON d.id = j.delivery_id
             LEFT JOIN source_object_revisions o ON o.id = j.object_revision_id
             WHERE j.source_id = s.id ORDER BY j.id DESC LIMIT 1
         ) latest ON TRUE
         WHERE s.id > $1 ORDER BY s.id LIMIT $2",
    )
    .bind(after)
    .bind(limit + 1)
    .fetch_all(pool)
    .await?;
    let mut sources: Vec<_> = rows
        .into_iter()
        .map(|Json(row)| row.into_summary())
        .collect();
    let has_more = sources.len() > page_size;
    sources.truncate(page_size);
    let next_after = has_more
        .then(|| sources.last().map(|source| source.id.clone()))
        .flatten();
    Ok(SourcePage {
        sources,
        next_after,
    })
}

/// Read recorded imports for one source, preserving unknown counts and versions.
///
/// `None` means the source does not exist. Existing idle sources return an empty
/// page. Failed and replayed attempts remain distinct operational records.
///
/// # Errors
/// Rejects negative cursors, page sizes outside 1–100, and database failures.
pub async fn list_imports(
    pool: &PgPool,
    source_id: i64,
    before: i64,
    limit: i64,
) -> Result<Option<ImportPage>, IngestionManagementError> {
    let page_size = validate_pagination(before, limit, 100)?;
    let rows: Vec<Option<Json<StoredImportSummary>>> = sqlx::query_scalar(
        "SELECT history.summary FROM sources s
         LEFT JOIN LATERAL (
             SELECT j.id, jsonb_build_object(
                 'id', j.id::text, 'dataset', j.dataset, 'status', j.status,
                 'error_message', j.error_message,
                 'object_key', o.object_key, 'source_object_id', j.object_revision_id::text,
                 'sync_run_id', j.sync_run_id::text,
                 'records_total', j.records_found::text,
                 'records_ingested', j.records_ingested::text,
                 'records_deduped', j.records_deduped::text,
                 'records_rejected', j.records_rejected::text,
                 'records_replaced', j.records_replaced::text,
                 'focus_version_detected', j.focus_version_detected,
                 'focus_version_declared', j.focus_version_declared,
                 'created_at', j.created_at, 'started_at', j.started_at,
                 'completed_at', j.completed_at, 'delivery_id', j.delivery_id::text,
                 'replayed', j.replayed,
                 'active', CASE WHEN d.result IS NULL THEN NULL ELSE
                     COALESCE((d.result->>'records_ingested')::bigint, 0) > 0
                     AND NOT EXISTS (SELECT 1 FROM ingestion_deliveries newer
                         WHERE newer.supersedes_delivery_id = d.id AND newer.result IS NOT NULL)
                     END) AS summary
             FROM ingestion_jobs j LEFT JOIN ingestion_deliveries d ON d.id = j.delivery_id
             LEFT JOIN source_object_revisions o ON o.id = j.object_revision_id
             WHERE j.source_id = s.id AND ($2 = 0 OR j.id < $2)
             ORDER BY j.id DESC LIMIT $3
         ) history ON TRUE
         WHERE s.id = $1 ORDER BY history.id DESC",
    )
    .bind(source_id)
    .bind(before)
    .bind(limit + 1)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut imports: Vec<_> = rows
        .into_iter()
        .flatten()
        .map(|Json(row)| row.into_summary())
        .collect();
    let has_more = imports.len() > page_size;
    imports.truncate(page_size);
    let next_before = has_more
        .then(|| imports.last().map(|import| import.id.clone()))
        .flatten();
    Ok(Some(ImportPage {
        imports,
        next_before,
    }))
}

fn validate_pagination(
    cursor: i64,
    limit: i64,
    max: i64,
) -> Result<usize, IngestionManagementError> {
    if cursor < 0 || !(1..=max).contains(&limit) {
        return Err(IngestionManagementError::InvalidPagination);
    }
    usize::try_from(limit).map_err(|_| IngestionManagementError::InvalidPagination)
}

/// Read current source metadata, including sources outside the loaded inventory page.
///
/// # Errors
/// Returns sanitized database failures while loading the source.
pub async fn get_source(
    pool: &PgPool,
    source_id: i64,
) -> Result<Option<SourceSummary>, IngestionManagementError> {
    if source_id <= 0 {
        return Ok(None);
    }
    let page = list_sources(pool, source_id - 1, 1).await?;
    Ok(page
        .sources
        .into_iter()
        .find(|source| source.id == source_id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{SourceSummary, processing_error, validate_pagination};

    #[test]
    fn public_source_projection_preserves_safe_processing_diagnostics() {
        let source: SourceSummary = serde_json::from_value(serde_json::json!({
            "id":"1", "name":"export", "connector":"file", "status":"active",
            "import_count":"1", "records_ingested":"0",
            "last_import": { "id":"2", "status":"failed", "replayed":false,
                "processing_error": {"code":"database_operation", "message":"Safe failure", "next_step":"Retry after recovery"} }
        })).unwrap();
        assert_eq!(
            source.last_import.unwrap().processing_error.unwrap().code,
            "database_operation"
        );
    }

    #[test]
    fn processing_diagnostics_use_only_public_categories() {
        let error = processing_error("failed", Some("secret cell or SQL password")).unwrap();
        assert_eq!(error.code, "processing_failed");
        assert!(!serde_json::to_string(&error).unwrap().contains("secret"));
        assert_eq!(
            processing_error(
                "failed",
                Some("Delivery identity or billing scope conflict")
            )
            .unwrap()
            .code,
            "delivery_conflict"
        );
        assert_eq!(
            processing_error("partial_success", None).unwrap().code,
            "rows_rejected"
        );
        assert_eq!(
            processing_error("rejected", None).unwrap().code,
            "rows_rejected"
        );
        assert!(processing_error("success", Some("stale failure")).is_none());
        assert!(processing_error("running", None).is_none());
    }

    #[test]
    fn validates_bounded_cursors_and_page_sizes() {
        assert_eq!(validate_pagination(0, 100, 1000).unwrap(), 100);
        assert_eq!(validate_pagination(i64::MAX, 1, 100).unwrap(), 1);
        for (cursor, limit) in [(-1, 1), (0, 0), (0, 101), (0, i64::MAX)] {
            assert!(validate_pagination(cursor, limit, 100).is_err());
        }
    }
}

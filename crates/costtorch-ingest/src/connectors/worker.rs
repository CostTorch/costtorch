//! Bounded durable scans and atomic per-file processing on one leased connection.

use chrono::Utc;
use sqlx::{Connection, PgConnection, PgPool};
use std::time::Duration;

use super::ConnectorError;
use super::config::S3ConnectionProfiles;
use super::s3::{RemoteObject, S3Client, supported_object};
use super::storage::{
    ManagedSource, RevisionStatus, SafeError, SafeErrorCode, SyncRunStatus, SyncTrigger,
    load_source_on,
};
use crate::{ConformancePolicy, IngestionPipeline};

const SOURCE_LOCK_NAMESPACE: i64 = 0x5343_4653_0000_0000;
const MAX_SCAN_OBJECTS: usize = 100;
const MAX_FILE_ATTEMPTS: usize = 10;

/// Pure terminal state calculation for a completed scan page.
#[derive(Debug, PartialEq, Eq)]
struct ScanCompletion {
    status: SyncRunStatus,
    next_cursor: Option<String>,
    next_poll_seconds: i32,
    enqueue_followup_manual: bool,
}

/// Pure terminal state calculation for a failed scan run.
#[derive(Debug, PartialEq, Eq)]
struct FailureCompletion {
    status: SyncRunStatus,
    clear_cursor: bool,
    next_poll_seconds: i32,
    enqueue_followup_manual: bool,
}

/// Determine whether a discovered object revision should be attempted on this trigger.
const fn should_attempt_revision(status: RevisionStatus, trigger: SyncTrigger) -> bool {
    match status {
        RevisionStatus::Imported | RevisionStatus::CorrectionRequired => false,
        RevisionStatus::Failed | RevisionStatus::Rejected => {
            matches!(trigger, SyncTrigger::Manual)
        }
        RevisionStatus::Discovered | RevisionStatus::Processing => true,
    }
}

/// Classify a committed file ingestion result into its revision status and optional warning.
fn classify_file_ingest_outcome(
    records_total: u64,
    records_rejected: u64,
) -> (RevisionStatus, Option<SafeError>) {
    let status = if records_total > 0 && records_total == records_rejected {
        RevisionStatus::Rejected
    } else {
        RevisionStatus::Imported
    };
    let warning = (records_rejected > 0).then(|| SafeErrorCode::RowRejections.to_safe_error());
    (status, warning)
}

/// Compute terminal sync-run status, scan cursor, poll backoff, and follow-up manual dispatch.
fn compute_scan_completion(
    trigger: SyncTrigger,
    imported: i64,
    failed: i64,
    cursor: Option<String>,
    more: bool,
    manual_requested: bool,
    poll_interval_seconds: u64,
) -> ScanCompletion {
    let status = if failed == 0 {
        SyncRunStatus::Success
    } else if imported > 0 {
        SyncRunStatus::PartialSuccess
    } else {
        SyncRunStatus::Failed
    };
    let next_cursor = if manual_requested { None } else { cursor };
    let next_poll_seconds = if more {
        5_i32
    } else {
        i32::try_from(poll_interval_seconds).unwrap_or(300)
    };
    let enqueue_followup_manual = (more && trigger == SyncTrigger::Manual) || manual_requested;
    ScanCompletion {
        status,
        next_cursor,
        next_poll_seconds,
        enqueue_followup_manual,
    }
}

/// Compute terminal failure status, cursor reset, and follow-up manual dispatch.
fn compute_failure_completion(
    imported: i64,
    manual_requested: bool,
    poll_interval_seconds: u64,
) -> FailureCompletion {
    FailureCompletion {
        status: if imported > 0 {
            SyncRunStatus::PartialSuccess
        } else {
            SyncRunStatus::Failed
        },
        clear_cursor: manual_requested,
        next_poll_seconds: i32::try_from(poll_interval_seconds).unwrap_or(300),
        enqueue_followup_manual: manual_requested,
    }
}

const fn source_lock(id: i64) -> i64 {
    SOURCE_LOCK_NAMESPACE ^ id
}

pub(super) const fn test_lock(id: i64) -> i64 {
    (SOURCE_LOCK_NAMESPACE ^ 0x0001_0000_0000_0000) ^ id
}

/// Execute a queued scan, serializing all workers for this source across replicas.
///
/// A leased connection closes on drop, releasing its session lock even when this
/// future is cancelled. Each file commits its projection, history and object
/// marker together. Scans are bounded; manual scans enqueue durable continuation
/// pages, while scheduled scans make continuation immediately due.
///
/// # Errors
/// Returns persistence failures. Connection and file failures are recorded safely.
pub async fn run_sync(
    pool: &PgPool,
    profiles: &S3ConnectionProfiles,
    sync_id: i64,
) -> Result<(), ConnectorError> {
    let mut conn = pool.acquire().await?;
    conn.close_on_drop();
    let _ = sqlx::query("SET statement_timeout='60s'")
        .execute(&mut *conn)
        .await?;
    let _ = sqlx::query("SET lock_timeout='15s'")
        .execute(&mut *conn)
        .await?;
    let run: Option<(i64,String,String)> = sqlx::query_as("SELECT source_id,trigger,status FROM source_sync_runs WHERE id=$1 AND trigger<>'connection_test'")
        .bind(sync_id).fetch_optional(&mut *conn).await?;
    let (source_id, trigger, status) = run.ok_or(ConnectorError::NotFound)?;
    if SyncRunStatus::parse(&status) != Some(SyncRunStatus::Queued) {
        return Ok(());
    }
    let trigger = SyncTrigger::parse(&trigger)?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(source_lock(source_id))
        .fetch_one(&mut *conn)
        .await?;
    if !locked {
        return Ok(());
    }
    let enabled: bool = sqlx::query_scalar("SELECT status='active' FROM sources WHERE id=$1")
        .bind(source_id)
        .fetch_one(&mut *conn)
        .await?;
    if !enabled && trigger != SyncTrigger::Manual {
        return Ok(());
    }
    let claimed:Option<String> = sqlx::query_scalar("UPDATE source_sync_runs SET status='running',started_at=clock_timestamp(),checked_at=clock_timestamp(),completed_at=NULL WHERE id=$1 AND status='queued' RETURNING trigger")
        .bind(sync_id).fetch_optional(&mut *conn).await?;
    let Some(claimed_trigger) = claimed else {
        return Ok(());
    };
    let mut poll_interval = 300;
    let result = async {
        let trigger = SyncTrigger::parse(&claimed_trigger)?;
        let source = load_source_on(&mut conn, source_id)
            .await?
            .ok_or(ConnectorError::NotFound)?;
        poll_interval = source.config.poll_interval_seconds;
        let client = S3Client::new(&source.config, profiles)?;
        tokio::time::timeout(
            Duration::from_mins(5),
            scan_source(&mut conn, &source, &client, sync_id, trigger),
        )
        .await
        .map_err(|_| ConnectorError::Timeout)?
    }
    .await;
    if let Err(error) = result {
        reset_unfinished(&mut conn, sync_id).await?;
        let safe = match &error {
            ConnectorError::Storage(_) => SafeErrorCode::ConnectionFailed.to_safe_error(),
            _ => SafeError::for_connector(&error),
        };
        finish_scan(
            &mut conn,
            source_id,
            sync_id,
            poll_interval,
            ScanEnd::Failed(safe),
        )
        .await?;
        if matches!(error, ConnectorError::Database(_)) {
            return Err(error);
        }
    }
    Ok(())
}

async fn scan_source(
    conn: &mut PgConnection,
    source: &ManagedSource,
    client: &S3Client,
    sync_id: i64,
    trigger: SyncTrigger,
) -> Result<(), ConnectorError> {
    let cursor: Option<String> = sqlx::query_scalar("SELECT scan_cursor FROM sources WHERE id=$1")
        .bind(source.id)
        .fetch_one(&mut *conn)
        .await?;
    let page = client.list(cursor, MAX_SCAN_OBJECTS).await?;
    let _ = sqlx::query("UPDATE source_sync_runs SET connected_at=clock_timestamp(),list_access_verified=true WHERE id=$1")
        .bind(sync_id).execute(&mut *conn).await?;
    let mut examined = None;
    let mut attempts = 0;
    let mut skipped = 0_i64;
    let mut more = page.next_after.is_some();
    for (index, object) in page.objects.iter().enumerate() {
        if trigger != SyncTrigger::Manual {
            let enabled: bool =
                sqlx::query_scalar("SELECT status='active' FROM sources WHERE id=$1")
                    .bind(source.id)
                    .fetch_one(&mut *conn)
                    .await?;
            if !enabled {
                more = true;
                break;
            }
        }
        examined = Some(object.key.clone());
        if !supported_object(&object.key)
            || !object.is_settled_at(Utc::now(), source.config.settle_delay_seconds)
        {
            skipped += 1;
            continue;
        }
        let (revision_id, status) = discover(conn, source.id, sync_id, object).await?;
        if !should_attempt_revision(status, trigger) {
            skipped += 1;
            continue;
        }
        let attempt = begin_attempt(conn, source, sync_id, revision_id).await?;
        let overwritten: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM source_object_revisions WHERE source_id=$1 AND object_key=$2 AND status='imported' AND id<>$3)")
            .bind(source.id).bind(&object.key).bind(revision_id).fetch_one(&mut *conn).await?;
        if overwritten {
            record_failure(
                conn,
                attempt,
                RevisionStatus::CorrectionRequired,
                &SafeErrorCode::CorrectionRequired.to_safe_error(),
            )
            .await?;
        } else {
            process_file(conn, source, client, attempt, object).await?;
        }
        attempts += 1;
        if attempts >= MAX_FILE_ATTEMPTS {
            more = index + 1 < page.objects.len() || page.next_after.is_some();
            break;
        }
    }
    let next_cursor = if more { examined } else { None };
    finish_scan(
        conn,
        source.id,
        sync_id,
        source.config.poll_interval_seconds,
        ScanEnd::Page {
            trigger,
            cursor: next_cursor,
            more,
            skipped,
        },
    )
    .await
}

async fn discover(
    conn: &mut PgConnection,
    source_id: i64,
    sync_id: i64,
    object: &RemoteObject,
) -> Result<(i64, RevisionStatus), ConnectorError> {
    let size = i64::try_from(object.size).map_err(|_| ConnectorError::ObjectTooLarge)?;
    let mut transaction = conn.begin().await?;
    let inserted: Option<i64> = sqlx::query_scalar("INSERT INTO source_object_revisions (source_id,object_key,revision_key,etag,version_id,size_bytes,last_modified) VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (source_id,object_key,revision_key) DO NOTHING RETURNING id")
        .bind(source_id).bind(&object.key).bind(&object.revision_key).bind(&object.etag).bind(&object.version_id).bind(size).bind(object.last_modified).fetch_optional(&mut *transaction).await?;
    if inserted.is_some() {
        let _ = sqlx::query("UPDATE source_sync_runs SET objects_found=objects_found+1,new_object_at=GREATEST(new_object_at,$2) WHERE id=$1")
            .bind(sync_id).bind(object.last_modified).execute(&mut *transaction).await?;
    }
    let (revision_id, status): (i64, String) = sqlx::query_as("SELECT id,status FROM source_object_revisions WHERE source_id=$1 AND object_key=$2 AND revision_key=$3")
        .bind(source_id).bind(&object.key).bind(&object.revision_key).fetch_one(&mut *transaction).await?;
    transaction.commit().await?;
    let status = RevisionStatus::parse(&status).ok_or(ConnectorError::Configuration(
        "stored revision status is invalid",
    ))?;
    Ok((revision_id, status))
}

struct FileAttemptIds {
    sync: i64,
    revision: i64,
    job: i64,
}

async fn begin_attempt(
    conn: &mut PgConnection,
    source: &ManagedSource,
    sync_id: i64,
    revision_id: i64,
) -> Result<FileAttemptIds, ConnectorError> {
    let mut transaction = conn.begin().await?;
    let job_id = sqlx::query_scalar("INSERT INTO ingestion_jobs (source_id,sync_run_id,object_revision_id,status,dataset,focus_version_declared,records_found,records_rejected,records_replaced,started_at) VALUES ($1,$2,$3,'running',$4,$5,NULL,NULL,0,clock_timestamp()) RETURNING id")
        .bind(source.id).bind(sync_id).bind(revision_id).bind(&source.config.expected_dataset).bind(&source.config.focus_version_declared).fetch_one(&mut *transaction).await?;
    let _ = sqlx::query("UPDATE source_object_revisions SET status='processing',completed_at=NULL,error_code=NULL,error_message=NULL,error_next_step=NULL WHERE id=$1")
        .bind(revision_id).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(FileAttemptIds {
        sync: sync_id,
        revision: revision_id,
        job: job_id,
    })
}

async fn process_file(
    conn: &mut PgConnection,
    source: &ManagedSource,
    client: &S3Client,
    attempt: FileAttemptIds,
    object: &RemoteObject,
) -> Result<(), ConnectorError> {
    let decoded = match client.get(object).await {
        Ok(decoded) => decoded,
        Err(error) => {
            if matches!(
                error,
                ConnectorError::Encoding(_)
                    | ConnectorError::Decompression(_)
                    | ConnectorError::JsonLines(_)
            ) {
                let _ = sqlx::query(
                    "UPDATE source_sync_runs SET object_read_access_verified=true WHERE id=$1",
                )
                .bind(attempt.sync)
                .execute(&mut *conn)
                .await?;
            }
            let safe = SafeError::for_connector(&error);
            return record_failure(conn, attempt, RevisionStatus::Failed, &safe).await;
        }
    };
    let _=sqlx::query("UPDATE source_sync_runs SET connected_at=clock_timestamp(),object_read_access_verified=true WHERE id=$1")
        .bind(attempt.sync).execute(&mut *conn).await?;
    let dataset = decoded.dataset.to_string();
    let _ =
        sqlx::query("UPDATE ingestion_jobs SET dataset=$2,focus_version_detected=$3 WHERE id=$1")
            .bind(attempt.job)
            .bind(&dataset)
            .bind(&decoded.focus_version_detected)
            .execute(&mut *conn)
            .await?;
    let _=sqlx::query("UPDATE source_object_revisions SET raw_sha256=$2,canonical_sha256=$3,dataset=$4,focus_version_detected=$5 WHERE id=$1")
        .bind(attempt.revision).bind(&decoded.raw_sha256).bind(&decoded.canonical_sha256).bind(&dataset).bind(&decoded.focus_version_detected).execute(&mut *conn).await?;
    if source
        .config
        .expected_dataset
        .as_ref()
        .is_some_and(|expected| expected != &dataset)
    {
        let safe = SafeErrorCode::DatasetMismatch.to_safe_error();
        return record_failure(conn, attempt, RevisionStatus::Failed, &safe).await;
    }
    let mut transaction = conn.begin().await?;
    let result = IngestionPipeline::ingest_connector_on(
        &mut transaction,
        &decoded.csv,
        if source.config.strict_mode {
            ConformancePolicy::Strict
        } else {
            ConformancePolicy::Warn
        },
        &source.name,
        &object.revision_key,
        source.config.focus_version_declared.as_deref(),
        attempt.job,
    )
    .await;
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            transaction.rollback().await?;
            let safe = SafeError::for_ingest(&error);
            return record_failure(conn, attempt, RevisionStatus::Failed, &safe).await;
        }
    };
    let (revision_status, safe) =
        classify_file_ingest_outcome(result.records_total, result.records_rejected);
    let rejected = revision_status == RevisionStatus::Rejected;
    let updated = complete_revision(
        &mut transaction,
        attempt.revision,
        revision_status,
        safe.as_ref(),
    )
    .await;
    let committed = if let Err(error) = updated {
        transaction.rollback().await?;
        Err(error)
    } else {
        let _=sqlx::query("UPDATE source_sync_runs SET imported_at=CASE WHEN $2 THEN imported_at ELSE clock_timestamp() END WHERE id=$1")
            .bind(attempt.sync).bind(rejected).execute(&mut *transaction).await?;
        if let Some(error) = &safe {
            let _=sqlx::query("UPDATE source_sync_runs SET error_code=COALESCE(error_code,$2),error_message=COALESCE(error_message,$3),error_next_step=COALESCE(error_next_step,$4) WHERE id=$1")
                .bind(attempt.sync).bind(&error.code).bind(&error.message).bind(&error.next_step).execute(&mut *transaction).await?;
        }
        transaction.commit().await
    };
    if let Err(error) = committed {
        let safe = SafeErrorCode::DatabaseFailed.to_safe_error();
        record_failure(conn, attempt, RevisionStatus::Failed, &safe).await?;
        return Err(ConnectorError::Database(error));
    }
    Ok(())
}

async fn complete_revision(
    conn: &mut PgConnection,
    revision_id: i64,
    status: RevisionStatus,
    error: Option<&SafeError>,
) -> Result<(), sqlx::Error> {
    let _ = sqlx::query(
        "UPDATE source_object_revisions
         SET status=$2, completed_at=clock_timestamp(), error_code=$3, error_message=$4, error_next_step=$5
         WHERE id=$1",
    )
    .bind(revision_id)
    .bind(status.as_str())
    .bind(error.map(|e| &e.code))
    .bind(error.map(|e| &e.message))
    .bind(error.map(|e| &e.next_step))
    .execute(conn)
    .await?;
    Ok(())
}

async fn record_failure(
    conn: &mut PgConnection,
    attempt: FileAttemptIds,
    status: RevisionStatus,
    error: &SafeError,
) -> Result<(), ConnectorError> {
    let mut transaction = conn.begin().await?;
    let _=sqlx::query("UPDATE ingestion_jobs SET status='failed',records_ingested=0,records_deduped=0,records_replaced=0,error_message=$2,completed_at=clock_timestamp() WHERE id=$1")
        .bind(attempt.job).bind(&error.message).execute(&mut *transaction).await?;
    complete_revision(&mut transaction, attempt.revision, status, Some(error)).await?;
    let _=sqlx::query("UPDATE source_sync_runs SET error_code=COALESCE(error_code,$2),error_message=COALESCE(error_message,$3),error_next_step=COALESCE(error_next_step,$4),object_read_access_verified=CASE WHEN $2='object_read_failed' THEN false ELSE object_read_access_verified END WHERE id=$1")
        .bind(attempt.sync).bind(&error.code).bind(&error.message).bind(&error.next_step).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(())
}

enum ScanEnd {
    Page {
        trigger: SyncTrigger,
        cursor: Option<String>,
        more: bool,
        skipped: i64,
    },
    Failed(SafeError),
}

// Both paths lock the source before the run and count only the latest attempt
// per revision. A concurrent manual request must survive either outcome.
async fn finish_scan(
    conn: &mut PgConnection,
    source_id: i64,
    sync_id: i64,
    poll_interval: u64,
    end: ScanEnd,
) -> Result<(), ConnectorError> {
    let mut transaction = conn.begin().await?;
    let _: i64 = sqlx::query_scalar("SELECT id FROM sources WHERE id=$1 FOR UPDATE")
        .bind(source_id)
        .fetch_one(&mut *transaction)
        .await?;
    let manual_requested: bool =
        sqlx::query_scalar("SELECT manual_requested FROM source_sync_runs WHERE id=$1 FOR UPDATE")
            .bind(sync_id)
            .fetch_one(&mut *transaction)
            .await?;
    let (imported, failed): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE status IN ('success', 'partial_success')),
                count(*) FILTER (WHERE status IN ('failed', 'rejected', 'partial_success'))
         FROM (
             SELECT DISTINCT ON (object_revision_id) status
             FROM ingestion_jobs WHERE sync_run_id=$1
             ORDER BY object_revision_id, id DESC
         ) attempts",
    )
    .bind(sync_id)
    .fetch_one(&mut *transaction)
    .await?;
    let enqueue_manual = match end {
        ScanEnd::Page {
            trigger,
            cursor,
            more,
            skipped,
        } => {
            let completion = compute_scan_completion(
                trigger,
                imported,
                failed,
                cursor,
                more,
                manual_requested,
                poll_interval,
            );
            let _=sqlx::query("UPDATE source_sync_runs SET status=$2,objects_imported=$3,objects_failed=$4,objects_skipped=$5,completed_at=clock_timestamp(),manual_requested=false WHERE id=$1")
                .bind(sync_id).bind(completion.status.as_str()).bind(imported).bind(failed).bind(skipped).execute(&mut *transaction).await?;
            let _=sqlx::query("UPDATE sources SET scan_cursor=$2,next_poll_at=CASE WHEN status='active' THEN clock_timestamp()+make_interval(secs=>$3::int) ELSE NULL END,updated_at=clock_timestamp() WHERE id=$1")
                .bind(source_id).bind(completion.next_cursor).bind(completion.next_poll_seconds).execute(&mut *transaction).await?;
            completion.enqueue_followup_manual
        }
        ScanEnd::Failed(error) => {
            let completion = compute_failure_completion(imported, manual_requested, poll_interval);
            let _=sqlx::query("UPDATE source_sync_runs SET status=$2,objects_imported=$3,objects_failed=$4,completed_at=clock_timestamp(),error_code=$5,error_message=$6,error_next_step=$7,manual_requested=false WHERE id=$1")
                .bind(sync_id).bind(completion.status.as_str()).bind(imported).bind(failed).bind(&error.code).bind(&error.message).bind(&error.next_step).execute(&mut *transaction).await?;
            let _=sqlx::query("UPDATE sources SET scan_cursor=CASE WHEN $2 THEN NULL ELSE scan_cursor END,next_poll_at=CASE WHEN status='active' THEN clock_timestamp()+make_interval(secs=>$3::int) ELSE NULL END WHERE id=$1")
                .bind(source_id).bind(completion.clear_cursor).bind(completion.next_poll_seconds).execute(&mut *transaction).await?;
            completion.enqueue_followup_manual
        }
    };
    if enqueue_manual {
        let _ =
            sqlx::query("INSERT INTO source_sync_runs (source_id,trigger) VALUES ($1,'manual')")
                .bind(source_id)
                .execute(&mut *transaction)
                .await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Requeue abandoned runs only after proving no worker holds their source lock.
///
/// Committed objects remain imported. Unfinished attempts become safe interrupted
/// history rows and their revisions return to discovery for a new attempt.
///
/// # Errors
/// Returns database failures; active workers on other replicas are left alone.
pub async fn recover_interrupted(pool: &PgPool) -> Result<u64, ConnectorError> {
    let mut conn = pool.acquire().await?;
    conn.close_on_drop();
    let runs:Vec<(i64,i64,String)>=sqlx::query_as("SELECT id,source_id,trigger FROM source_sync_runs WHERE status='running' ORDER BY id LIMIT 1000")
        .fetch_all(&mut *conn).await?;
    let mut recovered = 0;
    for (id, source_id, trigger) in runs {
        let lock = if trigger == "connection_test" {
            test_lock(source_id)
        } else {
            source_lock(source_id)
        };
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(lock)
            .fetch_one(&mut *conn)
            .await?;
        if !locked {
            continue;
        }
        let mut transaction = conn.begin().await?;
        reset_unfinished(&mut transaction, id).await?;
        let updated=sqlx::query("UPDATE source_sync_runs SET status=$2,started_at=NULL,checked_at=NULL,completed_at=CASE WHEN $2='failed' THEN clock_timestamp() ELSE NULL END,error_code=NULL,error_message=NULL,error_next_step=NULL WHERE id=$1 AND status='running'")
            .bind(id).bind(if trigger=="connection_test"{"failed"}else{"queued"}).execute(&mut *transaction).await?.rows_affected();
        transaction.commit().await?;
        let _: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(lock)
            .fetch_one(&mut *conn)
            .await?;
        recovered += updated;
    }
    Ok(recovered)
}

async fn reset_unfinished(conn: &mut PgConnection, id: i64) -> Result<(), ConnectorError> {
    let safe = SafeErrorCode::ImportInterrupted.to_safe_error();
    let _=sqlx::query("UPDATE source_object_revisions o SET status='discovered',completed_at=NULL,error_code=NULL,error_message=NULL,error_next_step=NULL WHERE status='processing' AND EXISTS(SELECT 1 FROM ingestion_jobs j WHERE j.sync_run_id=$1 AND j.object_revision_id=o.id AND j.status='running')")
        .bind(id).execute(&mut *conn).await?;
    let _=sqlx::query("UPDATE ingestion_jobs SET status='failed',error_message=$2,records_ingested=0,records_deduped=0,records_replaced=0,completed_at=clock_timestamp() WHERE sync_run_id=$1 AND status='running'")
        .bind(id).bind(&safe.message).execute(conn).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_retry_policy_only_retries_failed_or_rejected_on_manual_trigger() {
        assert!(!should_attempt_revision(
            RevisionStatus::Imported,
            SyncTrigger::Manual
        ));
        assert!(!should_attempt_revision(
            RevisionStatus::Imported,
            SyncTrigger::Scheduled
        ));
        assert!(!should_attempt_revision(
            RevisionStatus::CorrectionRequired,
            SyncTrigger::Manual
        ));
        assert!(should_attempt_revision(
            RevisionStatus::Failed,
            SyncTrigger::Manual
        ));
        assert!(!should_attempt_revision(
            RevisionStatus::Failed,
            SyncTrigger::Scheduled
        ));
        assert!(should_attempt_revision(
            RevisionStatus::Rejected,
            SyncTrigger::Manual
        ));
        assert!(!should_attempt_revision(
            RevisionStatus::Rejected,
            SyncTrigger::Scheduled
        ));
        assert!(should_attempt_revision(
            RevisionStatus::Discovered,
            SyncTrigger::Scheduled
        ));
    }

    #[test]
    fn classify_file_ingest_outcome_handles_clean_partial_and_full_rejection() {
        let (status, err) = classify_file_ingest_outcome(10, 0);
        assert_eq!(status, RevisionStatus::Imported);
        assert!(err.is_none());

        let (status, err) = classify_file_ingest_outcome(10, 3);
        assert_eq!(status, RevisionStatus::Imported);
        assert_eq!(err.unwrap().code, SafeErrorCode::RowRejections.as_str());

        let (status, err) = classify_file_ingest_outcome(10, 10);
        assert_eq!(status, RevisionStatus::Rejected);
        assert_eq!(err.unwrap().code, SafeErrorCode::RowRejections.as_str());

        let (status, err) = classify_file_ingest_outcome(0, 0);
        assert_eq!(status, RevisionStatus::Imported);
        assert!(err.is_none());
    }

    #[test]
    fn compute_scan_completion_handles_cursors_polling_and_manual_followups() {
        let scheduled_more = compute_scan_completion(
            SyncTrigger::Scheduled,
            5,
            0,
            Some("focus/0005.csv".to_owned()),
            true,
            false,
            600,
        );
        assert_eq!(
            scheduled_more,
            ScanCompletion {
                status: SyncRunStatus::Success,
                next_cursor: Some("focus/0005.csv".to_owned()),
                next_poll_seconds: 5,
                enqueue_followup_manual: false,
            }
        );

        let manual_continuation = compute_scan_completion(
            SyncTrigger::Manual,
            2,
            1,
            Some("focus/0003.csv".to_owned()),
            true,
            false,
            600,
        );
        assert_eq!(
            manual_continuation,
            ScanCompletion {
                status: SyncRunStatus::PartialSuccess,
                next_cursor: Some("focus/0003.csv".to_owned()),
                next_poll_seconds: 5,
                enqueue_followup_manual: true,
            }
        );

        // Concurrent manual request clears cursor and enqueues fresh manual scan.
        let manual_override = compute_scan_completion(
            SyncTrigger::Scheduled,
            0,
            2,
            Some("focus/0002.csv".to_owned()),
            false,
            true,
            600,
        );
        assert_eq!(
            manual_override,
            ScanCompletion {
                status: SyncRunStatus::Failed,
                next_cursor: None,
                next_poll_seconds: 600,
                enqueue_followup_manual: true,
            }
        );
    }

    #[test]
    fn compute_failure_completion_preserves_partial_success_and_manual_retry() {
        assert_eq!(
            compute_failure_completion(3, true, 900),
            FailureCompletion {
                status: SyncRunStatus::PartialSuccess,
                clear_cursor: true,
                next_poll_seconds: 900,
                enqueue_followup_manual: true,
            }
        );
        assert_eq!(
            compute_failure_completion(0, false, 300),
            FailureCompletion {
                status: SyncRunStatus::Failed,
                clear_cursor: false,
                next_poll_seconds: 300,
                enqueue_followup_manual: false,
            }
        );
    }
}

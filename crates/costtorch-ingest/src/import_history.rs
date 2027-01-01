//! Persist safe operational metadata separately from immutable source evidence.

use costtorch_core::{FocusDataset, FocusVersion};
use sqlx::{Connection, PgConnection};

use crate::{DeliveryOptions, IngestError, IngestResult};

const fn database_error(operation: &'static str, source: sqlx::Error) -> IngestError {
    IngestError::DatabaseError { operation, source }
}

pub async fn start(
    conn: &mut PgConnection,
    dataset: FocusDataset,
    headers: &[String],
    delivery: &DeliveryOptions,
) -> Result<i64, IngestError> {
    let caller_transaction = conn.is_in_transaction();
    let mut transaction = conn
        .begin()
        .await
        .map_err(|source| database_error("begin the import-start transaction", source))?;
    let result = async {
        // In an outer transaction, the job's source FK lock lasts until the
        // caller commits. Preserve the established cost-before-source ordering
        // so concurrent callers cannot deadlock on those retained FK locks.
        // This also covers callers importing several dataset kinds together.
        if caller_transaction {
            let _ = sqlx::query("LOCK TABLE cost_lines IN SHARE ROW EXCLUSIVE MODE")
                .execute(&mut *transaction)
                .await
                .map_err(|source| database_error("lock the caller's cost projection", source))?;
        }
        start_on(&mut transaction, dataset, headers, delivery).await
    }
    .await;
    match result {
        Ok(id) => {
            transaction
                .commit()
                .await
                .map_err(|source| database_error("commit the import start", source))?;
            Ok(id)
        }
        Err(error) => {
            transaction
                .rollback()
                .await
                .map_err(|source| database_error("roll back the import start", source))?;
            Err(error)
        }
    }
}

async fn start_on(
    conn: &mut PgConnection,
    dataset: FocusDataset,
    headers: &[String],
    delivery: &DeliveryOptions,
) -> Result<i64, IngestError> {
    let _ = sqlx::query(
        "INSERT INTO sources (name, connector) VALUES ($1, 'file') ON CONFLICT (name) DO NOTHING",
    )
    .bind(&delivery.source)
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("register the import source", source))?;
    let hint =
        (!headers.is_empty()).then(|| FocusVersion::detect_from_headers(headers).to_string());
    sqlx::query_scalar(
        "INSERT INTO ingestion_jobs (source_id, status, dataset, focus_version_detected, \
         focus_version_declared, records_found, records_rejected, records_replaced, started_at) \
         SELECT id, 'running', $2, $3, $4, NULL, NULL, 0, clock_timestamp() \
         FROM sources WHERE name = $1 RETURNING id",
    )
    .bind(&delivery.source)
    .bind(dataset.to_string())
    .bind(hint)
    .bind(
        delivery
            .profile
            .as_ref()
            .map(|profile| &profile.focus_version),
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|source| database_error("record the import start", source))
}

fn stored_count(count: u64) -> Result<i64, IngestError> {
    i64::try_from(count)
        .map_err(|_| IngestError::ParseError("import count exceeds storage bounds".into()))
}

pub async fn lock_source(
    conn: &mut PgConnection,
    job_id: i64,
    name: &str,
    dataset: FocusDataset,
) -> Result<i64, IngestError> {
    let query = match dataset {
        FocusDataset::CostAndUsage => {
            "SELECT s.id FROM sources s JOIN ingestion_jobs j ON j.source_id = s.id WHERE j.id = $1 AND s.name = $2 FOR UPDATE OF s"
        }
        _ => {
            "SELECT s.id FROM sources s JOIN ingestion_jobs j ON j.source_id = s.id WHERE j.id = $1 AND s.name = $2 FOR KEY SHARE OF s"
        }
    };
    sqlx::query_scalar(query)
        .bind(job_id)
        .bind(name)
        .fetch_optional(conn)
        .await
        .map_err(|source| database_error("lock the import source namespace", source))?
        .ok_or_else(|| {
            IngestError::InvalidDelivery("source namespace changed before the import began".into())
        })
}

pub async fn complete(
    conn: &mut PgConnection,
    id: i64,
    result: &IngestResult,
) -> Result<(), IngestError> {
    let status = if result.records_rejected == 0 {
        "success"
    } else if result.records_ingested + result.records_deduped > 0 {
        "partial_success"
    } else {
        "rejected"
    };
    let replayed = result.delivery.is_some_and(|receipt| receipt.replayed);
    let removed_count = result
        .delivery
        .filter(|receipt| !receipt.replayed)
        .map_or(0, |receipt| receipt.records_replaced);
    let declared = result
        .trust
        .as_ref()
        .and_then(|trust| trust.declaration.as_ref())
        .map(|profile| &profile.focus_version);
    let updated = sqlx::query(
        "UPDATE ingestion_jobs SET status = $2, records_found = $3, records_ingested = $4, \
         records_deduped = $5, records_rejected = $6, records_replaced = $7, \
         focus_version_detected = $8, focus_version_declared = COALESCE($9, focus_version_declared), delivery_id = $10, \
         replayed = $11, completed_at = clock_timestamp() WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(stored_count(result.records_total)?)
    .bind(stored_count(result.records_ingested)?)
    .bind(stored_count(result.records_deduped)?)
    .bind(stored_count(result.records_rejected)?)
    .bind(stored_count(removed_count)?)
    .bind(&result.conformance.version_detected)
    .bind(declared)
    .bind(result.delivery.map(|receipt| receipt.id))
    .bind(replayed)
    .execute(conn)
    .await
    .map_err(|source| database_error("record the completed import", source))?;
    if updated.rows_affected() != 1 {
        return Err(IngestError::ParseError(
            "import history entry could not be completed".into(),
        ));
    }
    Ok(())
}

pub async fn fail(
    conn: &mut PgConnection,
    id: i64,
    error: &IngestError,
) -> Result<(), IngestError> {
    let mut transaction = conn
        .begin()
        .await
        .map_err(|source| database_error("begin the import-failure transaction", source))?;
    let result = fail_on(&mut transaction, id, error).await;
    match result {
        Ok(()) => transaction
            .commit()
            .await
            .map_err(|source| database_error("commit the import failure", source)),
        Err(error) => {
            transaction
                .rollback()
                .await
                .map_err(|source| database_error("roll back the import failure", source))?;
            Err(error)
        }
    }
}

async fn fail_on(conn: &mut PgConnection, id: i64, error: &IngestError) -> Result<(), IngestError> {
    // Error payloads can include original cells, keys, or database details.
    let reason = match error {
        IngestError::IdentityConflict(_) => "Delivery identity or billing scope conflict",
        IngestError::InvalidDelivery(_) => "Invalid delivery controls",
        IngestError::ConformanceViolation(..) => "FOCUS structural validation failed",
        IngestError::DatabaseError { .. } => "Database operation failed",
        _ => "Input could not be processed",
    };
    let _ = sqlx::query(
        "UPDATE ingestion_jobs SET status = 'failed', error_message = $2, \
         records_ingested = 0, records_deduped = 0, records_replaced = 0, \
         completed_at = clock_timestamp() WHERE id = $1 AND status = 'running'",
    )
    .bind(id)
    .bind(reason)
    .execute(conn)
    .await
    .map_err(|source| database_error("record the failed import", source))?;
    Ok(())
}

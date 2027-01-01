//! Orchestrate FOCUS CSV ingestion.
//!
//! `PostgreSQL` `COPY FROM STDIN` loads CSV text into a temporary staging table.
//! A dataset-specific `INSERT ... SELECT` converts and stores the values.
//!
//! The CSV header selects Cost and Usage, Billing Period, Invoice Detail, or
//! Contract Commitment. `PostgreSQL` calculates fingerprints during the typed
//! transformation.

use crate::trust::{AcceptedSource, ExportProfile, RowAmounts};
use costtorch_core::{decimal::PgDecimal, focus::FocusDataset};
use costtorch_focus_spec::columns::{DATETIME_COLUMNS, JSON_COLUMNS, NUMERIC_COLUMNS};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool, types::Json};

use crate::conformance::{
    CONTRACT_COLUMNS, ConformancePolicy, ConformanceVerdict, CsvCheck, parse_focused_datetime,
    parse_focused_datetime_value,
};
use crate::delivery::{DeliveryMode, DeliveryOptions, DeliveryReceipt};
use crate::error::IngestError;
use crate::focus_csv::{KNOWN_FOCUS_COLUMNS, PRICE_ONLY_COLUMNS, RecordParser};
use crate::validator::ValidationWarning;

// Revision 5 recognizes typed requester and consuming-service columns.
// Replays return the original evidence rather than re-normalizing old deliveries.
pub(crate) const VALIDATION_VERSION: &str = "5";
pub(crate) const NORMALIZATION_VERSION: &str = "5";
const INTERNAL_ROW_ORDINAL: &str = "_costtorch_row_ordinal";

/// Summary of an ingestion run.
#[derive(Debug, Clone, Serialize)]
pub struct IngestResult {
    /// Number of input manifests processed.
    pub manifests_processed: usize,
    /// Number of data records read from the input.
    pub records_total: u64,
    /// Number of new records inserted by this attempt.
    pub records_ingested: u64,
    /// Number of accepted records replayed by this attempt.
    pub records_deduped: u64,
    /// Number of records rejected before database insertion.
    pub records_rejected: u64,
    /// Row-level validation issues found while preparing the input.
    pub issues: Vec<IngestIssue>,
    /// Tier-1 FOCUS conformance verdict.
    pub conformance: ConformanceVerdict,
    /// Cost and Usage delivery ledger receipt; absent for other datasets.
    pub delivery: Option<DeliveryReceipt>,
    /// Immutable provider context and accepted-source monetary evidence, when archived.
    pub trust: Option<crate::trust::DeliveryTrust>,
}

/// A row-level issue discovered while preparing an ingestion batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestIssue {
    /// One-based CSV row number, including the header row.
    pub row: usize,
    /// Input column associated with the issue.
    pub column: String,
    /// Original value, suitable for diagnostics.
    pub value: String,
    /// Human-readable reason the value was rejected or warned about.
    pub reason: String,
}

struct PreparedCsv {
    columns: Vec<String>,
    unknown: Vec<String>,
    content: Vec<u8>,
    source: AcceptedSource,
    outcome: StoredOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredOutcome {
    manifests_processed: usize,
    records_total: u64,
    records_ingested: u64,
    records_deduped: u64,
    records_rejected: u64,
    issues: Vec<IngestIssue>,
    conformance: ConformanceVerdict,
    records_replaced: u64,
    #[serde(default)]
    trust: Option<crate::trust::DeliveryTrust>,
}

impl StoredOutcome {
    fn into_result(self, delivery: Option<DeliveryReceipt>) -> IngestResult {
        IngestResult {
            manifests_processed: self.manifests_processed,
            records_total: self.records_total,
            records_ingested: self.records_ingested,
            records_deduped: self.records_deduped,
            records_rejected: self.records_rejected,
            issues: self.issues,
            conformance: self.conformance,
            trust: self.trust,
            delivery,
        }
    }
}

type ExistingDelivery = (
    i64,
    Vec<u8>,
    String,
    String,
    Json<serde_json::Value>,
    Option<Json<serde_json::Value>>,
    bool,
    Option<i64>,
);

const STAGING_TO_PRODUCTION_SQL: &str = include_str!("staging_to_production.sql");
const STAGING_TO_BILLING_PERIODS_SQL: &str = include_str!("staging_to_billing_periods.sql");
const STAGING_TO_INVOICE_DETAILS_SQL: &str = include_str!("staging_to_invoice_details.sql");
const STAGING_TO_CONTRACT_COMMITMENTS_SQL: &str =
    include_str!("staging_to_contract_commitments.sql");
const STAGING_TO_SKU_PRICES_SQL: &str = include_str!("staging_to_sku_prices.sql");

/// Ingest CSV data through a temporary staging table.
#[derive(Debug, Clone, Copy)]
pub struct IngestionPipeline;

impl IngestionPipeline {
    /// Ingest FOCUS CSV content with default policy and delivery identity.
    ///
    /// # Errors
    ///
    /// Returns [`IngestError`] when validation or database work fails.
    pub async fn ingest_csv(pool: &PgPool, csv_content: &str) -> Result<IngestResult, IngestError> {
        Self::ingest_csv_with_delivery(
            pool,
            csv_content,
            ConformancePolicy::default(),
            &DeliveryOptions::default(),
        )
        .await
    }

    /// Ingest FOCUS CSV with an explicit conformance policy and default delivery identity.
    ///
    /// # Errors
    ///
    /// Returns [`IngestError`] when validation or database work fails.
    pub async fn ingest_csv_with_policy(
        pool: &PgPool,
        csv_content: &str,
        policy: ConformancePolicy,
    ) -> Result<IngestResult, IngestError> {
        Self::ingest_csv_with_delivery(pool, csv_content, policy, &DeliveryOptions::default()).await
    }

    /// Ingest FOCUS CSV with explicit delivery identity and correction intent.
    ///
    /// Non-Cost-and-Usage datasets reject nondefault delivery metadata and keep
    /// their existing conflict behavior.
    ///
    /// # Errors
    ///
    /// Returns [`IngestError`] when delivery intent, validation, or database work fails.
    pub async fn ingest_csv_with_delivery(
        pool: &PgPool,
        csv_content: &str,
        policy: ConformancePolicy,
        delivery: &DeliveryOptions,
    ) -> Result<IngestResult, IngestError> {
        let mut conn = pool
            .acquire()
            .await
            .map_err(|source| database_error("acquire an ingestion connection", source))?;
        Self::ingest_csv_on_with_delivery(&mut conn, csv_content, policy, delivery).await
    }

    /// Ingest FOCUS CSV on an existing connection with default policy and identity.
    ///
    /// Every dataset creates a transaction or nested savepoint.
    ///
    /// # Errors
    ///
    /// Returns [`IngestError`] when validation or database work fails.
    pub async fn ingest_csv_on(
        conn: &mut PgConnection,
        csv_content: &str,
    ) -> Result<IngestResult, IngestError> {
        Self::ingest_csv_on_with_delivery(
            conn,
            csv_content,
            ConformancePolicy::default(),
            &DeliveryOptions::default(),
        )
        .await
    }

    /// Ingest FOCUS CSV on an existing connection with policy and default identity.
    ///
    /// # Errors
    ///
    /// Returns [`IngestError`] when validation or database work fails.
    pub async fn ingest_csv_on_with_policy(
        conn: &mut PgConnection,
        csv_content: &str,
        policy: ConformancePolicy,
    ) -> Result<IngestResult, IngestError> {
        Self::ingest_csv_on_with_delivery(conn, csv_content, policy, &DeliveryOptions::default())
            .await
    }

    /// Ingest FOCUS CSV on an existing connection with explicit delivery metadata.
    ///
    /// Ingestion and completed import counts are atomic for every dataset,
    /// including caller-owned transactions through a nested savepoint. Attempt
    /// history participates in an outer transaction when supplied by the caller.
    /// Cancelled attempts can retain an unfinished start; it is not a liveness
    /// signal. Preflight failures before this method are not recorded.
    ///
    /// # Errors
    ///
    /// Returns [`IngestError`] when delivery intent, validation, or database work fails.
    pub async fn ingest_csv_on_with_delivery(
        conn: &mut PgConnection,
        csv_content: &str,
        policy: ConformancePolicy,
        delivery: &DeliveryOptions,
    ) -> Result<IngestResult, IngestError> {
        let mut input = CsvInput::new(csv_content);
        let dataset = input.dataset;
        validate_delivery_options(delivery)?;
        if dataset != FocusDataset::CostAndUsage && delivery != &DeliveryOptions::default() {
            return Err(IngestError::InvalidDelivery(
                "delivery metadata is supported only for Cost and Usage".to_string(),
            ));
        }
        let job_id = crate::import_history::start(conn, dataset, &input.headers, delivery).await?;
        Self::ingest_started_on(conn, &mut input, policy, delivery, job_id).await
    }

    /// Ingest one connector-owned attempt, using its existing durable job.
    /// Caller owns the outer transaction linking projection and object outcome.
    pub(crate) async fn ingest_connector_on(
        conn: &mut PgConnection,
        csv_content: &str,
        policy: ConformancePolicy,
        source: &str,
        revision_key: &str,
        declared_version: Option<&str>,
        job_id: i64,
    ) -> Result<IngestResult, IngestError> {
        let mut input = CsvInput::new(csv_content);
        let dataset = input.dataset;
        let profile = (dataset == FocusDataset::CostAndUsage)
            .then(|| {
                declared_version.map(|version| ExportProfile {
                    id: "generic_focus".to_owned(),
                    version: "1".to_owned(),
                    dataset: "cost_and_usage".to_owned(),
                    focus_version: version.to_owned(),
                })
            })
            .flatten();
        let delivery = DeliveryOptions {
            source: source.to_owned(),
            key: Some(revision_key.to_owned()),
            profile,
            ..DeliveryOptions::default()
        };
        validate_delivery_options(&delivery)?;
        Self::ingest_started_on(conn, &mut input, policy, &delivery, job_id).await
    }

    async fn ingest_started_on(
        conn: &mut PgConnection,
        input: &mut CsvInput<'_>,
        policy: ConformancePolicy,
        delivery: &DeliveryOptions,
        job_id: i64,
    ) -> Result<IngestResult, IngestError> {
        let dataset = input.dataset;
        let mut transaction = conn
            .begin()
            .await
            .map_err(|source| database_error("begin the import transaction", source))?;
        let result = async {
            let result = if dataset == FocusDataset::CostAndUsage {
                ingest_cost_delivery_on(&mut transaction, input, policy, delivery, job_id).await?
            } else {
                let _ = crate::import_history::lock_source(
                    &mut transaction,
                    job_id,
                    &delivery.source,
                    dataset,
                )
                .await?;
                ingest_legacy_dataset_on(&mut transaction, input, policy).await?
            };
            crate::import_history::complete(&mut transaction, job_id, &result).await?;
            Ok::<_, IngestError>(result)
        }
        .await;
        match result {
            Ok(result) => {
                if let Err(source) = transaction.commit().await {
                    let error = database_error("commit the import transaction", source);
                    crate::import_history::fail(conn, job_id, &error).await?;
                    return Err(error);
                }
                Ok(result)
            }
            Err(error) => {
                transaction
                    .rollback()
                    .await
                    .map_err(|source| database_error("roll back the failed import", source))?;
                crate::import_history::fail(conn, job_id, &error).await?;
                Err(error)
            }
        }
    }
}

async fn lookup_existing_delivery_by_source_name(
    conn: &mut PgConnection,
    source_name: &str,
    delivery_key: &str,
) -> Result<Option<ExistingDelivery>, IngestError> {
    sqlx::query_as(
        "SELECT d.id, d.content_sha256, d.raw_csv, d.policy, d.request_mode, d.result, \
                COALESCE((d.result->>'records_ingested')::bigint, 0) > 0 AND NOT EXISTS (SELECT 1 FROM ingestion_deliveries child WHERE child.supersedes_delivery_id = d.id), \
                d.supersedes_delivery_id \
         FROM ingestion_deliveries d \
         JOIN sources s ON s.id = d.source_id \
         WHERE s.name = $1 AND d.delivery_key = $2",
    )
    .bind(source_name)
    .bind(delivery_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|source| database_error("look up a delivery replay", source))
}

async fn lookup_existing_delivery(
    conn: &mut PgConnection,
    source_id: i64,
    delivery_key: &str,
) -> Result<Option<ExistingDelivery>, IngestError> {
    sqlx::query_as(
        "SELECT d.id, d.content_sha256, d.raw_csv, d.policy, d.request_mode, d.result, \
                COALESCE((d.result->>'records_ingested')::bigint, 0) > 0 AND NOT EXISTS (SELECT 1 FROM ingestion_deliveries child WHERE child.supersedes_delivery_id = d.id), \
                d.supersedes_delivery_id \
         FROM ingestion_deliveries d WHERE d.source_id = $1 AND d.delivery_key = $2",
    )
    .bind(source_id)
    .bind(delivery_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|source| database_error("look up a delivery replay", source))
}

fn evaluate_replay(
    existing: ExistingDelivery,
    content_sha256: &[u8],
    csv_content: &str,
    policy: ConformancePolicy,
    request_mode: &serde_json::Value,
    delivery: &DeliveryOptions,
    delivery_key: &str,
) -> Result<IngestResult, IngestError> {
    let (
        id,
        stored_hash,
        stored_csv,
        stored_policy,
        Json(stored_mode),
        stored_result,
        active,
        supersedes,
    ) = existing;
    if stored_hash != content_sha256
        || stored_csv != csv_content
        || stored_policy != policy.level_str()
        || stored_mode != *request_mode
    {
        return Err(IngestError::IdentityConflict(format!(
            "source '{}' already uses key '{}' for different bytes or intent",
            delivery.source, delivery_key
        )));
    }
    let Json(stored_value) = stored_result.ok_or_else(|| {
        IngestError::IdentityConflict("the matching delivery has not completed".to_string())
    })?;
    let mut stored: StoredOutcome = serde_json::from_value(stored_value).map_err(|source| {
        IngestError::InvalidDelivery(format!("stored delivery outcome is unreadable: {source}"))
    })?;
    if stored
        .trust
        .as_ref()
        .and_then(|trust| trust.declaration.as_ref())
        != delivery.profile.as_ref()
    {
        return Err(IngestError::IdentityConflict(
            "the matching delivery used a different export declaration".into(),
        ));
    }
    stored.records_ingested = 0;
    stored.records_deduped = stored.records_total.saturating_sub(stored.records_rejected);
    let receipt = DeliveryReceipt {
        id,
        replayed: true,
        active,
        supersedes_delivery_id: supersedes,
        records_replaced: stored.records_replaced,
    };
    Ok(stored.into_result(Some(receipt)))
}

fn sha256_bytes_and_hex(content: &str) -> (Vec<u8>, String) {
    let digest = Sha256::digest(content.as_bytes());
    (digest.to_vec(), hex::encode(digest))
}

async fn copy_source_row_seeds(
    conn: &mut PgConnection,
    delivery_id: i64,
    outcome: &StoredOutcome,
) -> Result<(), IngestError> {
    const CHUNK_SIZE: usize = 512;
    if outcome.records_total == 0 {
        return Ok(());
    }
    let mut copy = conn
        .copy_in_raw(
            "COPY ingestion_source_rows (delivery_id, row_ordinal, outcome, issues) \
             FROM STDIN WITH (FORMAT csv)",
        )
        .await
        .map_err(|source| database_error("start COPY into ingestion_source_rows", source))?;
    let delivery_str = delivery_id.to_string();
    // Issues are emitted in source order, with the header counted as row one.
    // Consume each row's contiguous slice without cloning issues or indexing all rows.
    let mut rejected = outcome.issues.chunk_by(|a, b| a.row == b.row).peekable();
    let mut ordinals = 1..=outcome.records_total;
    while !ordinals.is_empty() {
        let mut writer = csv::Writer::from_writer(Vec::new());
        for ordinal in ordinals.by_ref().take(CHUNK_SIZE) {
            let row_issues = rejected
                .next_if(|issues| issues[0].row as u64 == ordinal + 1)
                .unwrap_or_default();
            let issues_json = serde_json::to_string(row_issues).map_err(|source| {
                IngestError::InvalidDelivery(format!("cannot encode row issues: {source}"))
            })?;
            writer
                .write_record([
                    delivery_str.as_str(),
                    &ordinal.to_string(),
                    if row_issues.is_empty() {
                        "inserted"
                    } else {
                        "rejected"
                    },
                    issues_json.as_str(),
                ])
                .map_err(|source| {
                    IngestError::InvalidDelivery(format!(
                        "cannot format source row seed for COPY: {source}"
                    ))
                })?;
        }
        let bytes = writer.into_inner().map_err(|source| {
            IngestError::InvalidDelivery(format!("cannot flush source row COPY buffer: {source}"))
        })?;
        let _ = copy
            .send(bytes.as_slice())
            .await
            .map_err(|source| database_error("stream source row seeds to PostgreSQL", source))?;
    }
    let _ = copy
        .finish()
        .await
        .map_err(|source| database_error("finish COPY into ingestion_source_rows", source))?;
    Ok(())
}

async fn ingest_cost_delivery_on(
    conn: &mut PgConnection,
    input: &mut CsvInput<'_>,
    policy: ConformancePolicy,
    delivery: &DeliveryOptions,
    job_id: i64,
) -> Result<IngestResult, IngestError> {
    let csv_content = input.content;
    let (content_sha256, content_key) = sha256_bytes_and_hex(csv_content);
    let delivery_key = delivery.key.clone().unwrap_or(content_key);
    let request_mode = serde_json::to_value(delivery.mode).map_err(|source| {
        IngestError::InvalidDelivery(format!("cannot encode delivery mode: {source}"))
    })?;

    // Fast path: check replay before locking cost_lines or preparing the CSV.
    if let Some(existing) =
        lookup_existing_delivery_by_source_name(conn, &delivery.source, &delivery_key).await?
    {
        return evaluate_replay(
            existing,
            &content_sha256,
            csv_content,
            policy,
            &request_mode,
            delivery,
            &delivery_key,
        );
    }

    // Perform CPU-bound conformance checks, header validation, and CSV preparation
    // before acquiring the table-level serialization lock on cost_lines.
    let prepared = input.prepare(policy, delivery.profile.as_ref())?;

    let _ = sqlx::query("LOCK TABLE cost_lines IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *conn)
        .await
        .map_err(|source| database_error("lock the active cost projection", source))?;

    let source_id = crate::import_history::lock_source(
        conn,
        job_id,
        &delivery.source,
        FocusDataset::CostAndUsage,
    )
    .await?;

    // Re-check replay under the lock in case a concurrent delivery committed the same key.
    if let Some(existing) = lookup_existing_delivery(conn, source_id, &delivery_key).await? {
        return evaluate_replay(
            existing,
            &content_sha256,
            csv_content,
            policy,
            &request_mode,
            delivery,
            &delivery_key,
        );
    }

    let previous: Option<(i64, Json<crate::trust::DeliveryTrust>)> = sqlx::query_as(
        "SELECT id, result->'trust' FROM ingestion_deliveries WHERE source_id=$1 AND completed_at IS NOT NULL AND result->'trust' IS NOT NULL AND result->'trust' <> 'null'::jsonb ORDER BY id DESC LIMIT 1"
    ).bind(source_id).fetch_optional(&mut *conn).await
        .map_err(|source| database_error("load the previous immutable export evidence", source))?;
    let mut trust = crate::trust::observe(
        &input.headers,
        delivery.profile.clone(),
        previous.map(|(id, Json(value))| (id, value)),
        prepared.outcome.records_rejected,
    )?;

    let delivery_id: i64 = sqlx::query_scalar(
        "INSERT INTO ingestion_deliveries \
         (source_id, delivery_key, content_sha256, raw_csv, policy, validation_version, normalization_version, request_mode) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
    )
    .bind(source_id)
    .bind(&delivery_key)
    .bind(&content_sha256)
    .bind(csv_content)
    .bind(policy.level_str())
    .bind(VALIDATION_VERSION)
    .bind(NORMALIZATION_VERSION)
    .bind(Json(request_mode))
    .fetch_one(&mut *conn)
    .await
    .map_err(|source| database_error("create the delivery ledger entry", source))?;

    copy_source_row_seeds(conn, delivery_id, &prepared.outcome).await?;

    let temp_staging = "staging_raw_tmp";
    let candidate = "cost_lines_candidate_tmp";
    for table in [candidate, temp_staging] {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
            .execute(&mut *conn)
            .await
            .map_err(|source| {
                database_error("drop a previous ingestion temporary table", source)
            })?;
    }
    let _ = sqlx::query(
        "CREATE TEMP TABLE staging_raw_tmp ON COMMIT DROP AS SELECT * FROM staging_raw WITH NO DATA",
    )
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("create the Cost and Usage staging table", source))?;
    let _ = sqlx::query(
        "ALTER TABLE staging_raw_tmp ADD COLUMN \"_costtorch_row_ordinal\" BIGINT, ADD COLUMN \"_costtorch_source_row_id\" BIGINT",
    )
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("add source identity to the staging table", source))?;
    copy_prepared_csv(conn, &prepared, temp_staging).await?;
    let _ = sqlx::query(
        "UPDATE staging_raw_tmp staged SET \"_costtorch_source_row_id\" = source_row.id \
         FROM ingestion_source_rows source_row \
         WHERE source_row.delivery_id = $1 AND source_row.row_ordinal = staged.\"_costtorch_row_ordinal\"",
    )
    .bind(delivery_id)
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("link staged rows to source ordinals", source))?;

    let _ = sqlx::query("CREATE TEMP TABLE cost_lines_candidate_tmp ON COMMIT DROP AS SELECT * FROM cost_lines WITH NO DATA")
        .execute(&mut *conn)
        .await
        .map_err(|source| database_error("create the normalized candidate table", source))?;
    let extended_expr = build_extended_attributes_expr(&prepared.unknown);
    let transform = STAGING_TO_PRODUCTION_SQL
        .replace("<CANDIDATE_TABLE>", candidate)
        .replace("staging_raw", temp_staging)
        .replace("<EXTENDED_ATTRIBUTES>", &extended_expr);
    let staged = sqlx::query(sqlx::AssertSqlSafe(transform.as_str()))
        .execute(&mut *conn)
        .await
        .map_err(|source| database_error("normalize Cost and Usage candidates", source))?
        .rows_affected();

    crate::trust::reconcile(conn, prepared.source, &mut trust).await?;

    let invalid_scope: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM cost_lines_candidate_tmp \
         WHERE provider_name IS NULL OR billing_account_id IS NULL \
            OR billing_period_start IS NULL OR billing_period_end IS NULL \
            OR billing_period_end <= billing_period_start)",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|source| database_error("validate the delivery scope", source))?;
    if invalid_scope {
        return Err(IngestError::InvalidDelivery(
            "provider, account, and a positive billing interval are required".to_string(),
        ));
    }

    reject_legacy_overlap(conn).await?;

    let mut supersedes_delivery_id = None;
    match delivery.mode {
        DeliveryMode::RejectOverlap => {
            reject_provenanced_overlap(conn).await?;
        }
        DeliveryMode::Append => {
            // Provenanced overlap is explicitly acknowledged.
        }
        DeliveryMode::Replace {
            delivery_id: target_id,
        } => {
            if target_id <= 0 || staged == 0 || prepared.outcome.records_rejected != 0 {
                return Err(IngestError::InvalidDelivery(
                    "replacement requires a positive active target and a nonempty fully accepted delivery".to_string(),
                ));
            }
            validate_replacement_target(conn, source_id, target_id).await?;
            let _ = sqlx::query(
                "UPDATE ingestion_deliveries SET supersedes_delivery_id = $1 WHERE id = $2",
            )
            .bind(target_id)
            .bind(delivery_id)
            .execute(&mut *conn)
            .await
            .map_err(|source| database_error("claim the replaced delivery", source))?;
            supersedes_delivery_id = Some(target_id);
        }
    }

    let records_replaced = if let Some(target_id) = supersedes_delivery_id {
        sqlx::query(
            "DELETE FROM cost_lines active USING ingestion_source_rows archived \
             WHERE active.source_row_id = archived.id AND archived.delivery_id = $1",
        )
        .bind(target_id)
        .execute(&mut *conn)
        .await
        .map_err(|source| database_error("remove the replaced active projection", source))?
        .rows_affected()
    } else {
        0
    };

    // Ensure target monthly partitions exist for every billing month in this delivery.
    let _ = sqlx::query(
        "SELECT ensure_cost_lines_partition(month_start) \
         FROM (SELECT DISTINCT date_trunc('month', billing_period_start AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' AS month_start \
               FROM cost_lines_candidate_tmp) months",
    )
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("ensure monthly cost_lines partitions", source))?;

    let columns = candidate_insert_columns();
    let insert_sql = format!(
        "INSERT INTO cost_lines ({columns}) SELECT {columns} FROM cost_lines_candidate_tmp"
    );
    let ingested = sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
        .execute(&mut *conn)
        .await
        .map_err(|source| database_error("insert the active Cost and Usage projection", source))?
        .rows_affected();
    if ingested != staged {
        return Err(IngestError::InvalidDelivery(
            "the active projection did not preserve every accepted source row".to_string(),
        ));
    }

    let snapshots = sqlx::query(
        "UPDATE ingestion_source_rows archived SET normalized_record = to_jsonb(active) \
         FROM cost_lines active \
         WHERE archived.delivery_id = $1 AND archived.outcome = 'inserted' \
           AND active.source_row_id = archived.id",
    )
    .bind(delivery_id)
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("archive normalized Cost and Usage records", source))?
    .rows_affected();
    if snapshots != ingested {
        return Err(IngestError::InvalidDelivery(
            "every inserted source row must have one immutable normalized snapshot".to_string(),
        ));
    }

    let mut stored = prepared.outcome;
    stored.records_ingested = ingested;
    stored.records_replaced = records_replaced;
    stored.trust = Some(trust);
    let stored_value = serde_json::to_value(&stored).map_err(|source| {
        IngestError::InvalidDelivery(format!("cannot encode delivery outcome: {source}"))
    })?;
    let _ = sqlx::query(
        "UPDATE ingestion_deliveries SET result = $1, completed_at = now() WHERE id = $2",
    )
    .bind(Json(stored_value))
    .bind(delivery_id)
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("complete the delivery ledger entry", source))?;

    Ok(stored.into_result(Some(DeliveryReceipt {
        id: delivery_id,
        replayed: false,
        active: ingested > 0,
        supersedes_delivery_id,
        records_replaced,
    })))
}

async fn reject_legacy_overlap(conn: &mut PgConnection) -> Result<(), IngestError> {
    let overlap: bool = sqlx::query_scalar(
        "WITH incoming AS (              SELECT DISTINCT provider_name, billing_account_id, billing_period_start, billing_period_end              FROM cost_lines_candidate_tmp          ), legacy AS (              SELECT DISTINCT provider_name, billing_account_id,                     billing_account_id = provider_name AS ambiguous_account,                     billing_period_start, billing_period_end,                     NOT isfinite(billing_period_start) OR NOT isfinite(billing_period_end)                       OR billing_period_end <= billing_period_start AS invalid_interval              FROM cost_lines WHERE source_row_id IS NULL          )          SELECT EXISTS (SELECT 1 FROM incoming JOIN legacy            ON legacy.provider_name = incoming.provider_name           AND (legacy.ambiguous_account OR legacy.billing_account_id = incoming.billing_account_id)           AND (legacy.invalid_interval                OR (incoming.billing_period_start < legacy.billing_period_end                    AND legacy.billing_period_start < incoming.billing_period_end)))",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|source| database_error("check ambiguous legacy delivery overlap", source))?;
    if overlap {
        return Err(IngestError::IdentityConflict(
            "potential legacy overlap requires a reconciled provenance cutover".to_string(),
        ));
    }
    Ok(())
}

async fn reject_provenanced_overlap(conn: &mut PgConnection) -> Result<(), IngestError> {
    let overlap: bool = sqlx::query_scalar(
        "WITH incoming AS (              SELECT DISTINCT provider_name, billing_account_id, billing_period_start, billing_period_end              FROM cost_lines_candidate_tmp          ), active AS (              SELECT DISTINCT provider_name, billing_account_id, billing_period_start, billing_period_end              FROM cost_lines WHERE source_row_id IS NOT NULL          )          SELECT EXISTS (SELECT 1 FROM incoming JOIN active            ON active.provider_name = incoming.provider_name           AND active.billing_account_id = incoming.billing_account_id           AND incoming.billing_period_start < active.billing_period_end           AND active.billing_period_start < incoming.billing_period_end)",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|source| database_error("check active provenanced delivery overlap", source))?;
    if overlap {
        return Err(IngestError::IdentityConflict(
            "delivery overlaps an active provider/account billing interval".to_string(),
        ));
    }
    Ok(())
}

async fn validate_replacement_target(
    conn: &mut PgConnection,
    source_id: i64,
    target_id: i64,
) -> Result<(), IngestError> {
    let active_target: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ingestion_deliveries target \
         WHERE target.id = $1 AND target.source_id = $2 AND target.result IS NOT NULL \
           AND NOT EXISTS (SELECT 1 FROM ingestion_deliveries revision \
                           WHERE revision.supersedes_delivery_id = target.id))",
    )
    .bind(target_id)
    .bind(source_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(|source| database_error("validate the replacement target", source))?;
    if !active_target {
        return Err(IngestError::IdentityConflict(
            "replacement target must be a completed active delivery from the same source"
                .to_string(),
        ));
    }

    let same_scope: bool = sqlx::query_scalar(
        "SELECT \
         NOT EXISTS ((SELECT DISTINCT provider_name, billing_account_id, billing_period_start, billing_period_end FROM cost_lines_candidate_tmp) \
                     EXCEPT \
                     (SELECT DISTINCT active.provider_name, active.billing_account_id, active.billing_period_start, active.billing_period_end \
                      FROM cost_lines active JOIN ingestion_source_rows archived ON archived.id = active.source_row_id \
                      WHERE archived.delivery_id = $1)) \
         AND NOT EXISTS ((SELECT DISTINCT active.provider_name, active.billing_account_id, active.billing_period_start, active.billing_period_end \
                          FROM cost_lines active JOIN ingestion_source_rows archived ON archived.id = active.source_row_id \
                          WHERE archived.delivery_id = $1) \
                         EXCEPT \
                         (SELECT DISTINCT provider_name, billing_account_id, billing_period_start, billing_period_end FROM cost_lines_candidate_tmp))",
    )
    .bind(target_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(|source| database_error("compare replacement scope", source))?;
    if !same_scope {
        return Err(IngestError::InvalidDelivery(
            "replacement scope must exactly match the target provider/account billing scopes"
                .to_string(),
        ));
    }
    Ok(())
}

async fn ingest_legacy_dataset_on(
    conn: &mut PgConnection,
    input: &mut CsvInput<'_>,
    policy: ConformancePolicy,
) -> Result<IngestResult, IngestError> {
    let dataset = input.dataset;
    let mut prepared = input.prepare(policy, None)?;
    if prepared.outcome.records_total > 0
        && prepared.outcome.records_total == prepared.outcome.records_rejected
    {
        return Ok(prepared.outcome.into_result(None));
    }

    let staging_table = dataset.staging_table();
    let temp_staging = format!("{staging_table}_tmp");
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TABLE IF EXISTS {temp_staging}"
    )))
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("drop the previous temporary staging table", source))?;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TEMP TABLE {temp_staging} AS SELECT * FROM {staging_table} WITH NO DATA"
    )))
    .execute(&mut *conn)
    .await
    .map_err(|source| database_error("create the temporary staging table", source))?;
    copy_prepared_csv(conn, &prepared, &temp_staging).await?;
    let staged: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM {temp_staging}"
    )))
    .fetch_one(&mut *conn)
    .await
    .map_err(|source| database_error("count staged records", source))?;
    let transform = transform_sql_for(dataset)
        .replace(staging_table, &temp_staging)
        .replace(
            "<EXTENDED_ATTRIBUTES>",
            &build_extended_attributes_expr(&prepared.unknown),
        );
    let ingested = sqlx::query(sqlx::AssertSqlSafe(transform.as_str()))
        .execute(&mut *conn)
        .await
        .map_err(|source| {
            database_error("transform staged records into production tables", source)
        })?
        .rows_affected();
    prepared.outcome.records_ingested = ingested;
    prepared.outcome.records_deduped = staged.cast_unsigned().saturating_sub(ingested);
    Ok(prepared.outcome.into_result(None))
}

async fn copy_prepared_csv(
    conn: &mut PgConnection,
    prepared: &PreparedCsv,
    staging_table: &str,
) -> Result<(), IngestError> {
    for column in &prepared.unknown {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {staging_table} ADD COLUMN IF NOT EXISTS \"{column}\" TEXT"
        )))
        .execute(&mut *conn)
        .await
        .map_err(|source| {
            database_error("add a provider extension to the staging table", source)
        })?;
    }
    let copy_sql = build_copy_sql(&prepared.columns, staging_table);
    let mut copy = conn
        .copy_in_raw(&copy_sql)
        .await
        .map_err(|source| database_error("start COPY into the temporary staging table", source))?;
    let _ = copy
        .send(prepared.content.as_slice())
        .await
        .map_err(|source| database_error("send CSV bytes to PostgreSQL COPY", source))?;
    let _ = copy
        .finish()
        .await
        .map_err(|source| database_error("finish PostgreSQL COPY", source))?;
    Ok(())
}

fn validate_delivery_options(delivery: &DeliveryOptions) -> Result<(), IngestError> {
    if delivery.source.trim().is_empty() || delivery.source.len() > 512 {
        return Err(IngestError::InvalidDelivery(
            "source must be nonblank and at most 512 UTF-8 bytes".to_string(),
        ));
    }
    if delivery
        .key
        .as_ref()
        .is_some_and(|key| key.trim().is_empty() || key.len() > 512)
    {
        return Err(IngestError::InvalidDelivery(
            "delivery key must be nonblank and at most 512 UTF-8 bytes".to_string(),
        ));
    }
    if matches!(delivery.mode, DeliveryMode::Replace { delivery_id } if delivery_id <= 0) {
        return Err(IngestError::InvalidDelivery(
            "replacement delivery_id must be positive".to_string(),
        ));
    }
    if let Some(profile) = &delivery.profile {
        profile.validate()?;
    }
    Ok(())
}

fn validate_reserved_headers(headers: &[String]) -> Result<(), IngestError> {
    if let Some(header) = headers
        .iter()
        .find(|header| header.starts_with("_costtorch_"))
    {
        return Err(IngestError::InvalidDelivery(format!(
            "CSV header '{header}' uses a reserved internal name"
        )));
    }
    Ok(())
}

fn candidate_insert_columns() -> String {
    let marker = "INSERT INTO <CANDIDATE_TABLE> (";
    let remainder = STAGING_TO_PRODUCTION_SQL
        .strip_prefix(&format!(
            "{}\n",
            "-- Authoritative staging-to-candidate Cost and Usage normalization."
        ))
        .and_then(|sql| {
            sql.find(marker)
                .map(|position| &sql[position + marker.len()..])
        })
        .expect("the trusted Cost and Usage transform must start with its candidate column list");
    remainder
        .split_once(")\nSELECT")
        .map(|(columns, _)| columns.trim().to_string())
        .expect("the trusted Cost and Usage transform must separate columns from SELECT")
}

const fn database_error(operation: &'static str, source: sqlx::Error) -> IngestError {
    IngestError::DatabaseError { operation, source }
}

/// Keep the reader positioned after the header while routing the delivery.
/// Replay needs the original bytes and dataset, but never scans the records.
pub(crate) struct CsvInput<'a> {
    content: &'a str,
    reader: csv::Reader<&'a [u8]>,
    pub(crate) headers: Vec<String>,
    pub(crate) dataset: FocusDataset,
}

enum Scan<'a> {
    Structural,
    Validate(&'a mut Vec<ValidationWarning>),
    Prepare(&'a mut StagingRows, Option<&'a ExportProfile>),
}

struct StagingRows {
    writer: csv::Writer<Vec<u8>>,
    source: AcceptedSource,
    issues: Vec<IngestIssue>,
}

impl<'a> CsvInput<'a> {
    pub(crate) fn new(content: &'a str) -> Self {
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(content.as_bytes());
        // The reader caches header errors; report them during the scan as before.
        let headers: Vec<String> = reader
            .headers()
            .map_or_default(|row| row.iter().map(str::to_owned).collect());
        let dataset = FocusDataset::detect_from_headers(&headers);
        Self {
            content,
            reader,
            headers,
            dataset,
        }
    }

    pub(crate) fn check(&mut self, policy: ConformancePolicy) -> CsvCheck {
        let mut check = CsvCheck::new(self, policy, None);
        self.check_only(&mut check);
        check
    }

    pub(crate) fn validate(&mut self) -> Result<(CsvCheck, Vec<ValidationWarning>), IngestError> {
        let mut check = CsvCheck::new(self, ConformancePolicy::default(), None);
        let mut warnings = Vec::new();
        self.scan(&mut check, Scan::Validate(&mut warnings))?;
        Ok((check, warnings))
    }

    fn check_only(&mut self, check: &mut CsvCheck) {
        if let Err(error) = self.scan(check, Scan::Structural) {
            check.csv_error(&error);
        }
    }

    fn prepare(
        &mut self,
        policy: ConformancePolicy,
        profile: Option<&ExportProfile>,
    ) -> Result<PreparedCsv, IngestError> {
        let mut check = CsvCheck::new(self, policy, profile.map(|p| p.focus_version.as_str()));
        let cost = self.dataset == FocusDataset::CostAndUsage;
        if policy.is_strict() && check.missing_headers() {
            // Strict failures still carry every row deviation, but never build COPY data.
            self.check_only(&mut check);
            let verdict = check.finish();
            return Err(IngestError::ConformanceViolation(
                verdict.mandatory_missing.join(", "),
                Box::new(verdict),
            ));
        }
        if cost {
            validate_reserved_headers(&self.headers)?;
        }
        let unknown = validate_extended_columns(&self.headers)?;
        let mut columns = self.headers.clone();
        if columns.iter().any(|column| column == "ServiceSubcategory") {
            columns.retain(|column| column != "ServiceSubCategory");
            for column in &mut columns {
                if column == "ServiceSubcategory" {
                    "ServiceSubCategory".clone_into(column);
                }
            }
        }
        if cost {
            columns.push(INTERNAL_ROW_ORDINAL.to_owned());
        }
        // A repeated COPY target is invalid in PostgreSQL. Reject it before
        // one large legacy value can expand into many canonical fields.
        let mut seen = std::collections::HashSet::new();
        for column in &columns {
            if !seen.insert(column) {
                return Err(IngestError::ParseError(format!(
                    "duplicate staging column '{column}'"
                )));
            }
        }
        let mut staging = StagingRows {
            writer: csv::Writer::from_writer(Vec::new()),
            source: AcceptedSource::default(),
            issues: Vec::new(),
        };
        staging
            .writer
            .write_record(&columns)
            .map_err(|source| IngestError::CsvError {
                operation: "write prepared CSV headers".to_owned(),
                source,
            })?;
        self.scan(&mut check, Scan::Prepare(&mut staging, profile))?;
        let content = staging
            .writer
            .into_inner()
            .map_err(|error| IngestError::IoError {
                operation: "flush the prepared CSV buffer".to_owned(),
                source: error.into_error(),
            })?;
        Ok(PreparedCsv {
            columns,
            unknown,
            content,
            source: staging.source,
            outcome: StoredOutcome {
                manifests_processed: 1,
                records_total: check.rows_total as u64,
                records_rejected: check.rows_skipped as u64,
                records_ingested: 0,
                records_deduped: 0,
                issues: staging.issues,
                conformance: check.finish(),
                records_replaced: 0,
                trust: None,
            },
        })
    }

    /// Validate each logical row once. Only ingestion retains individual issues
    /// and writes normalized fields to the staging buffer.
    fn scan(&mut self, check: &mut CsvCheck, mut scan: Scan<'_>) -> Result<(), IngestError> {
        let _ = self
            .reader
            .headers()
            .map_err(|source| IngestError::CsvError {
                operation: "read CSV headers".to_owned(),
                source,
            })?;
        let headers = &self.headers;
        // Legacy commitments have only the commitment ID and billing fields.
        let contract = self.dataset == FocusDataset::ContractCommitment
            && headers.iter().any(|column| {
                !matches!(column.as_str(), "BillingCurrency" | "ContractCommitmentId")
                    && CONTRACT_COLUMNS.contains(&column.as_str())
            });
        let canonical = headers.iter().any(|column| column == "ServiceSubcategory");
        let legacy = headers
            .iter()
            .position(|column| column == "ServiceSubCategory");
        let mut parser = matches!(scan, Scan::Validate(_))
            .then(|| RecordParser::new(headers.iter().map(String::as_str)));
        let mut record = csv::StringRecord::new();
        let mut normalized = csv::StringRecord::new();
        let mut issues = Vec::new();
        while self
            .reader
            .read_record(&mut record)
            .map_err(|source| IngestError::CsvError {
                operation: format!("read CSV row {}", check.rows_total + 2),
                source,
            })?
        {
            issues.clear();
            normalized.clear();
            let row = check.rows_total + 2;
            // Semantic warnings are advisory, including for structurally rejected rows.
            if let Some(parser) = &mut parser {
                let _ = parser.parse(&record, row);
            }
            let mut checks = RowChecks {
                dataset: self.dataset,
                headers,
                record: &record,
                row,
                issues: &mut issues,
            };
            let mut amounts = RowAmounts::default();
            if record.len() == headers.len() {
                amounts = checks.check_fields(
                    canonical,
                    legacy,
                    matches!(scan, Scan::Prepare(..)).then_some(&mut normalized),
                );
                if self.dataset == FocusDataset::CostAndUsage {
                    checks.check_cost_scope();
                } else if self.dataset == FocusDataset::SkuPrice {
                    checks.check_sku_price();
                } else if contract {
                    checks.check_contract();
                } else {
                    let _ = checks.require("BillingPeriodStart", "missing timestamp");
                    let _ = checks.require("BillingPeriodEnd", "missing timestamp");
                }
            } else {
                checks.issue(
                    "",
                    &format!("{} fields", record.len()),
                    &format!("wrong number of columns (expected {})", headers.len()),
                );
            }
            if let Scan::Prepare(output, profile) = &mut scan
                && self.dataset == FocusDataset::CostAndUsage
                && checks.issues.is_empty()
            {
                let provider = checks.value("ServiceProviderName").trim();
                let provider = if is_nullish(provider) {
                    checks.value("ProviderName").trim()
                } else {
                    provider
                };
                output.source.record(
                    checks.value("BillingCurrency"),
                    provider,
                    *profile,
                    amounts,
                )?;
                normalized.push_field(&(check.rows_total + 1).to_string());
            }
            check.record(&issues, headers.len());
            let Scan::Prepare(output, _) = &mut scan else {
                continue;
            };
            if !issues.is_empty() {
                output.issues.append(&mut issues);
                continue;
            }
            output
                .writer
                .write_record(&normalized)
                .map_err(|source| IngestError::CsvError {
                    operation: format!("write prepared CSV row {row}"),
                    source,
                })?;
        }
        if let (Scan::Validate(warnings), Some(parser)) = (scan, parser) {
            *warnings = parser.finish();
        }
        Ok(())
    }
}

struct RowChecks<'a> {
    dataset: FocusDataset,
    headers: &'a [String],
    record: &'a csv::StringRecord,
    row: usize,
    issues: &'a mut Vec<IngestIssue>,
}

impl<'a> RowChecks<'a> {
    fn check_fields(
        &mut self,
        canonical: bool,
        legacy: Option<usize>,
        mut normalized: Option<&mut csv::StringRecord>,
    ) -> RowAmounts {
        let mut amounts = RowAmounts::default();
        let (mut lower, mut upper) = (None, None);
        for (column, value) in self.headers.iter().zip(self.record) {
            let column = column.as_str();
            // Only COPY uses the established spelling. Populated canonical values win.
            if canonical && column == "ServiceSubCategory" {
                continue;
            }
            let value =
                if normalized.is_some() && column == "ServiceSubcategory" && is_nullish(value) {
                    legacy
                        .and_then(|index| self.record.get(index))
                        .unwrap_or_default()
                } else {
                    value
                };
            // COPY receives the same decimal lexeme we parsed, without surrounding whitespace.
            let json;
            let field = if is_nullish(value) {
                ""
            } else if self.dataset != FocusDataset::SkuPrice && PRICE_ONLY_COLUMNS.contains(&column)
            {
                value
            } else if DATETIME_COLUMNS.contains(&column) && !parse_focused_datetime(value) {
                self.issue(column, value, "invalid timestamp");
                continue;
            } else if NUMERIC_COLUMNS.contains(&column) {
                let Ok(decimal) = value.trim().parse::<PgDecimal>() else {
                    self.issue(column, value, "invalid numeric");
                    continue;
                };
                if matches!(
                    column,
                    "UnitPrice" | "QuantityTierMinimum" | "QuantityTierMaximum"
                ) && decimal.as_decimal() < &bigdecimal::BigDecimal::default()
                {
                    self.issue(column, value, "negative price or quantity tier");
                    continue;
                }
                match column {
                    "QuantityTierMinimum" => lower = Some(decimal.into_inner()),
                    "QuantityTierMaximum" => upper = Some(decimal.into_inner()),
                    _ => amounts.record(column, decimal),
                }
                value.trim()
            } else if JSON_COLUMNS.contains(&column) {
                let Some(object) = serde_json::from_str::<serde_json::Value>(value.trim())
                    .ok()
                    .filter(|v| {
                        costtorch_focus_spec::columns::matches_json_shape(column, v)
                            && costtorch_core::metric::postgres_json_representable(v)
                    })
                else {
                    self.issue(
                        column,
                        if column == "RequesterDetails" {
                            ""
                        } else {
                            value
                        },
                        if column == "RequesterDetails" {
                            "invalid JSON array or unsupported nested numeric representation"
                        } else {
                            "invalid JSON object or unsupported nested numeric representation"
                        },
                    );
                    continue;
                };
                if normalized.is_none() {
                    continue;
                }
                json = object.to_string();
                &json
            } else {
                value
            };
            if let Some(row) = &mut normalized {
                row.push_field(field);
            }
        }
        if let (Some(minimum), Some(maximum)) = (lower, upper)
            && maximum <= minimum
        {
            self.issue(
                "QuantityTierMaximum",
                self.value("QuantityTierMaximum"),
                "tier maximum must exceed minimum",
            );
        }
        amounts
    }

    fn value(&self, column: &str) -> &'a str {
        self.headers
            .iter()
            .position(|h| h == column)
            .and_then(|idx| self.record.get(idx))
            .unwrap_or_default()
    }

    fn issue(&mut self, column: &str, value: &str, reason: &str) {
        self.issues.push(IngestIssue {
            row: self.row,
            column: column.to_owned(),
            value: value.to_owned(),
            reason: reason.to_owned(),
        });
    }

    fn require(&mut self, column: &str, reason: &str) -> &'a str {
        let value = self.value(column);
        if is_nullish(value) {
            self.issue(column, "", reason);
        }
        value
    }

    // The format pass already reports malformed timestamps. Only report
    // missing boundaries or non-positive intervals here.
    fn check_interval(&mut self, start: &str, end: &str, reason: &str) {
        let start_value = self.require(start, "missing timestamp");
        let end_value = self.require(end, "missing timestamp");
        if let Some(start_time) = parse_focused_datetime_value(start_value)
            && let Some(end_time) = parse_focused_datetime_value(end_value)
            && end_time <= start_time
        {
            self.issue(end, end_value, reason);
        }
    }

    fn check_sku_price(&mut self) {
        for column in [
            "ChargeCategory",
            "PricingCurrency",
            "PricingCurrencyCategory",
            "PricingServiceName",
            "PricingUnit",
            "ServiceProviderName",
            "SkuId",
            "SkuPriceCreated",
            "SkuPriceDescription",
            "SkuPriceEligibility",
            "SkuPriceId",
            "SkuPriceLastUpdated",
            "UnitPrice",
            "UnitPriceType",
        ] {
            let _ = self.require(column, "missing required SKU price value");
        }
        let updated = self.value("SkuPriceLastUpdated");
        if let Some(created) = parse_focused_datetime_value(self.value("SkuPriceCreated"))
            && let Some(last) = parse_focused_datetime_value(updated)
            && last < created
        {
            self.issue("SkuPriceLastUpdated", updated, "update precedes creation");
        }
        // Either endpoint can be open. Do not substitute billing periods.
        let end = self.value("SkuPriceEffectiveEnd");
        if let Some(start) = parse_focused_datetime_value(self.value("SkuPriceEffectiveStart"))
            && let Some(stop) = parse_focused_datetime_value(end)
            && stop <= start
        {
            self.issue(
                "SkuPriceEffectiveEnd",
                end,
                "price interval must be positive",
            );
        }
        if self
            .headers
            .iter()
            .any(|h| h == "QuantityTierMinimum" || h == "QuantityTierMaximum")
        {
            let _ = self.require("QuantityTierMinimum", "missing lower tier bound");
        }
    }

    fn check_contract(&mut self) {
        const MISSING: &str = "missing required contract value";
        for column in [
            "ContractId",
            "ContractCommitmentId",
            "ContractCommitmentType",
        ] {
            let _ = self.require(column, MISSING);
        }
        for (start, end) in [
            ("ContractPeriodStart", "ContractPeriodEnd"),
            (
                "ContractCommitmentPeriodStart",
                "ContractCommitmentPeriodEnd",
            ),
        ] {
            self.check_interval(start, end, "contract interval must be positive");
        }

        match self.value("ContractCommitmentCategory") {
            "Spend" => {
                let _ = self.require("BillingCurrency", MISSING);
                let _ = self.require("ContractCommitmentCost", MISSING);
            }
            "Usage" => {
                let _ = self.require("ContractCommitmentQuantity", MISSING);
            }
            category => self.issue(
                "ContractCommitmentCategory",
                category,
                "expected Spend or Usage",
            ),
        }
        let quantity = self.value("ContractCommitmentQuantity");
        let unit = self.value("ContractCommitmentUnit");
        if is_nullish(quantity) != is_nullish(unit) {
            self.issue(
                "ContractCommitmentUnit",
                unit,
                "unit must be present exactly when quantity is present",
            );
        }
    }

    fn check_cost_scope(&mut self) {
        let currency = self.value("BillingCurrency");
        if currency.trim().is_empty() || currency.trim().eq_ignore_ascii_case("null") {
            self.issue(
                "BillingCurrency",
                currency,
                "missing explicit billing currency",
            );
        }
        if is_nullish(self.value("ServiceProviderName")) {
            let _ = self.require("ProviderName", "missing explicit delivery scope");
        }
        let _ = self.require("BillingAccountId", "missing explicit delivery scope");
        self.check_interval(
            "BillingPeriodStart",
            "BillingPeriodEnd",
            "billing interval must be positive",
        );
    }
}

fn is_nullish(value: &str) -> bool {
    let value = value.trim();
    value.is_empty() || value == "NULL"
}

/// Use the validated staging header in exactly the order written to COPY.
/// Quoting preserves FOCUS casing; omitted columns remain NULL.
fn build_copy_sql(columns: &[String], staging_table: &str) -> String {
    if columns.is_empty() {
        return format!(
            r#"COPY {staging_table} FROM STDIN WITH (FORMAT csv, HEADER true, QUOTE '"')"#
        );
    }

    let quoted_cols: String = columns
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");

    format!(
        r#"COPY {staging_table}({quoted_cols}) FROM STDIN WITH (FORMAT csv, HEADER true, QUOTE '"')"#
    )
}

/// Provider-extended (unknown) CSV headers: validate names and return them.
///
/// Unknown = headers not in [`KNOWN_FOCUS_COLUMNS`]. Each name must match
/// `^[A-Za-z_][A-Za-z0-9_]*$` and be ≤63 chars — this is the DDL-injection
/// guard for the temp-table `ALTER TABLE ADD COLUMN` path (a money path).
///
/// # Errors
///
/// Returns [`IngestError::ParseError`] on the first invalid name.
fn validate_extended_columns(headers: &[String]) -> Result<Vec<String>, IngestError> {
    let prices = FocusDataset::detect_from_headers(headers) == FocusDataset::SkuPrice;
    headers
        .iter()
        .filter(|h| !KNOWN_FOCUS_COLUMNS.contains(&h.as_str()))
        .filter(|h| !prices || !PRICE_ONLY_COLUMNS.contains(&h.as_str()))
        .map(|h| {
            if is_valid_extended_column(h) {
                Ok(h.clone())
            } else {
                Err(IngestError::ParseError(format!(
                    "invalid provider-extended column name '{h}': must match \
                     ^[A-Za-z_][A-Za-z0-9_]*$ and be at most 63 characters"
                )))
            }
        })
        .collect()
}

/// `true` iff `name` is a safe bare identifier: ASCII alpha/underscore first,
/// then ASCII alphanumeric/underscore, at most 63 chars. ASCII-only because FOCUS
/// headers are ASCII `PascalCase` and provider-extended columns are `x_team` style.
fn is_valid_extended_column(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        // Double quotes make SQL keywords safe as identifiers.
        Some(b) if b.is_ascii_alphabetic() || b == b'_' => {}
        _ => return false,
    }
    name.len() <= 63 && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Build the `extended_attributes` SQL expression for the `cost_lines` transform.
///
/// No unknowns → `'{}'::jsonb`. Otherwise a `jsonb_strip_nulls(jsonb_build_object(...))`
/// capturing each unknown column (empty/NULL values stripped via `nullif_text`).
/// Column names are validated identifiers, so single-quoting the keys is safe.
fn build_extended_attributes_expr(unknown: &[String]) -> String {
    if unknown.is_empty() {
        return "'{}'::jsonb".to_string();
    }
    let pairs: Vec<String> = unknown
        .iter()
        .map(|c| format!("'{c}', nullif_text(\"{c}\")"))
        .collect();
    format!(
        "jsonb_strip_nulls(jsonb_build_object({}))",
        pairs.join(", ")
    )
}

/// Transform SQL (staging → production table) for a dataset.
///
/// A free function rather than an inherent method: `FocusDataset` is defined in
/// `costtorch-core` but this SQL is an ingestion concern, and a free function is
/// simpler than an extension trait.
const fn transform_sql_for(dataset: FocusDataset) -> &'static str {
    match dataset {
        FocusDataset::CostAndUsage => STAGING_TO_PRODUCTION_SQL,
        FocusDataset::BillingPeriod => STAGING_TO_BILLING_PERIODS_SQL,
        FocusDataset::InvoiceDetail => STAGING_TO_INVOICE_DETAILS_SQL,
        FocusDataset::ContractCommitment => STAGING_TO_CONTRACT_COMMITMENTS_SQL,
        FocusDataset::SkuPrice => STAGING_TO_SKU_PRICES_SQL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTRACT_V13_CSV: &str =
        include_str!("../../costtorch-test-utils/fixtures/focus_v13_contract_commitment.csv");

    #[test]
    fn canonical_service_subcategory_maps_to_existing_column_without_duplicate_targets() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ServiceSubCategory,ServiceSubcategory\nAWS,account,USD,2026-01-01,2026-02-01,Legacy,Canonical\nAWS,account,USD,2026-01-01,2026-02-01,Legacy,NULL\n";
        let prepared = CsvInput::new(csv)
            .prepare(ConformancePolicy::Warn, None)
            .unwrap();
        let mut reader = csv::Reader::from_reader(prepared.content.as_slice());
        let headers = reader.headers().unwrap().clone();
        assert_eq!(
            headers
                .iter()
                .filter(|column| *column == "ServiceSubCategory")
                .count(),
            1
        );
        assert!(!headers.iter().any(|column| column == "ServiceSubcategory"));
        let records: Vec<_> = reader.records().map(Result::unwrap).collect();
        let index = headers
            .iter()
            .position(|name| name == "ServiceSubCategory")
            .unwrap();
        assert_eq!(&records[0][index], "Canonical");
        assert_eq!(&records[1][index], "Legacy");
    }

    #[test]
    fn duplicate_aliases_cannot_expand_a_rejected_row() {
        let csv =
            "ServiceSubCategory,ServiceSubcategory,ServiceSubcategory,BilledCost\nLegacy,,,bad\n";
        let mut input = CsvInput::new(csv);
        assert!(
            matches!(input.prepare(ConformancePolicy::Warn, None), Err(IngestError::ParseError(reason)) if reason.contains("duplicate staging column"))
        );
        let report = crate::conformance::validate_csv(csv).unwrap();
        assert_eq!(report.rows_skipped, 1);
        assert!(
            report
                .errors()
                .iter()
                .any(|deviation| deviation.column == "BilledCost")
        );
    }

    #[test]
    fn cost_copy_preserves_column_order_and_source_ordinals_across_rejections() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,BilledCost\n\
                   AWS,first,USD,2026-01-01,2026-02-01,1.20\n\
                   AWS,bad,USD,2026-01-01,2026-02-01,invalid\n\
                   AWS,last,USD,2026-01-01,2026-02-01,9007199254740993.1234567890123456789\n";
        let prepared = CsvInput::new(csv)
            .prepare(ConformancePolicy::Warn, None)
            .unwrap();
        assert_eq!(prepared.outcome.records_rejected, 1);
        assert_eq!(prepared.outcome.issues[0].row, 3);
        assert_eq!(
            std::str::from_utf8(&prepared.content).unwrap(),
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,BilledCost,_costtorch_row_ordinal\n\
             AWS,first,USD,2026-01-01,2026-02-01,1.20,1\n\
             AWS,last,USD,2026-01-01,2026-02-01,9007199254740993.1234567890123456789,3\n"
        );
    }

    #[test]
    fn contract_v13_accepts_contract_periods_without_billing_periods() {
        let prepared = CsvInput::new(CONTRACT_V13_CSV)
            .prepare(ConformancePolicy::Warn, None)
            .unwrap();
        assert_eq!(
            prepared.outcome.records_rejected, 0,
            "{:?}",
            prepared.outcome.issues
        );
        assert_eq!(prepared.outcome.records_total, 3);
    }

    #[test]
    fn contract_v13_rejects_invalid_period_and_required_spend_cost() {
        for (csv, column) in [
            (
                CONTRACT_V13_CSV.replace("9007199254740993.1234567890123456789", ""),
                "ContractCommitmentCost",
            ),
            (
                CONTRACT_V13_CSV.replace("2026-04-01T00:00:00Z", "2027-04-01T00:00:00Z"),
                "ContractCommitmentPeriodEnd",
            ),
            (
                CONTRACT_V13_CSV.replace("123.4567890123456789", "NaN"),
                "ContractCommitmentQuantity",
            ),
            (
                CONTRACT_V13_CSV.replace("Reserved capacity,Hours", "Reserved capacity,"),
                "ContractCommitmentUnit",
            ),
            (CONTRACT_V13_CSV.replace("contract-2026", ""), "ContractId"),
        ] {
            let prepared = CsvInput::new(&csv)
                .prepare(ConformancePolicy::Warn, None)
                .unwrap();
            assert!(
                prepared
                    .outcome
                    .issues
                    .iter()
                    .any(|issue| issue.column == column),
                "{column}: {:?}",
                prepared.outcome.issues
            );
        }
    }

    #[test]
    fn test_parse_csv_headers_standard() {
        let csv = "ProviderName,BillingAccountId,EffectiveCost\nAWS,123,100.00\n";
        let headers = CsvInput::new(csv).headers;
        assert_eq!(
            headers,
            vec!["ProviderName", "BillingAccountId", "EffectiveCost"]
        );
    }

    #[test]
    fn test_parse_csv_headers_empty() {
        let headers = CsvInput::new("").headers;
        assert!(headers.is_empty());
    }

    #[test]
    fn test_parse_csv_headers_quoted() {
        let csv = "\"ProviderName\",\"BillingAccountId\"\nAWS,123\n";
        let headers = CsvInput::new(csv).headers;
        assert_eq!(headers, vec!["ProviderName", "BillingAccountId"]);
    }

    #[test]
    fn test_build_copy_sql_with_columns() {
        let csv = "ProviderName,BillingAccountId,EffectiveCost\nAWS,123,100.00\n";
        let sql = build_copy_sql(&CsvInput::new(csv).headers, "staging_raw");
        assert!(sql.contains(r#""ProviderName", "BillingAccountId", "EffectiveCost""#));
        assert!(sql.starts_with("COPY staging_raw("));
    }

    #[test]
    fn test_build_copy_sql_custom_staging_table() {
        let csv = "BillingPeriodStart,BillingPeriodStatus\n2024-01-01,Open\n";
        let sql = build_copy_sql(&CsvInput::new(csv).headers, "staging_billing_periods");
        assert!(sql.contains("COPY staging_billing_periods("));
        assert!(sql.contains(r#""BillingPeriodStart", "BillingPeriodStatus""#));
    }

    #[test]
    fn test_build_copy_sql_empty() {
        let sql = build_copy_sql(&[], "staging_raw");
        assert!(sql.contains("COPY staging_raw FROM STDIN"));
        // No column list — falls back to bare COPY
        assert!(!sql.contains("COPY staging_raw("));
    }

    #[test]
    fn preparation_drops_bad_rows_and_reports_issues() {
        let csv = r#"ProviderName,BillingAccountId,BillingPeriodStart,BillingPeriodEnd,EffectiveCost,Tags,BillingCurrency
AWS,account,2024-09-01 00:00:00,2024-10-01 00:00:00,10.00,"{ ""team"": ""a"" }",USD
AWS,account,not-a-date,2024-10-01 00:00:00,10.00,"{""team"":""b""}",USD
AWS,account,2024-09-01 00:00:00,2024-10-01 00:00:00,oops,"{""team"":""c""}",USD
"#;
        let prepared = CsvInput::new(csv)
            .prepare(ConformancePolicy::Warn, None)
            .unwrap();

        assert_eq!(prepared.outcome.records_total, 3);
        assert_eq!(prepared.outcome.records_rejected, 2);
        assert_eq!(prepared.outcome.issues.len(), 2);
        assert_eq!(prepared.outcome.issues[0].row, 3);
        assert_eq!(prepared.outcome.issues[0].column, "BillingPeriodStart");
        assert_eq!(prepared.outcome.issues[0].reason, "invalid timestamp");
        assert_eq!(prepared.outcome.issues[1].column, "EffectiveCost");

        let mut reader = csv::Reader::from_reader(prepared.content.as_slice());
        let kept: Vec<_> = reader.records().map(Result::unwrap).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(&kept[0][5], r#"{"team":"a"}"#);
    }

    #[test]
    fn strict_missing_headers_include_row_diagnostics_before_extension_validation() {
        let csv = "BilledCost,_costtorch_reserved\ninvalid,x\n1\ninvalid,y\n";
        let Err(IngestError::ConformanceViolation(_, verdict)) =
            CsvInput::new(csv).prepare(ConformancePolicy::Strict, None)
        else {
            panic!("missing mandatory headers should take precedence");
        };
        let first = &verdict.deviations[0];
        assert_eq!(first.column, "BilledCost");
        assert_eq!(first.count, 2);
        assert_eq!(first.sample_row, 1);
        assert_eq!(first.sample_value, "invalid");
        let last = verdict.deviations.last().unwrap();
        assert_eq!(last.kind, "column_count");
        assert_eq!(last.sample_row, 2);
        assert!(matches!(
            CsvInput::new(csv).prepare(ConformancePolicy::Warn, None),
            Err(IngestError::InvalidDelivery(_))
        ));
    }

    #[test]
    fn test_build_copy_sql_single_column() {
        let csv = "ProviderName\nAWS\n";
        let sql = build_copy_sql(&CsvInput::new(csv).headers, "staging_raw");
        assert!(sql.contains(r#""ProviderName""#));
    }

    #[test]
    fn test_build_copy_sql_quoted_header() {
        let csv = "\"ProviderName\",\"BillingAccountId\"\nAWS,123\n";
        let sql = build_copy_sql(&CsvInput::new(csv).headers, "staging_raw");
        assert!(sql.contains(r#""ProviderName", "BillingAccountId""#));
    }

    #[test]
    fn test_dataset_detection_from_csv_content() {
        // Billing Period
        let csv = "BillingPeriodStart,BillingPeriodEnd,BillingPeriodStatus,InvoiceIssuerName\n2024-01-01,2024-02-01,Open,AWS\n";
        assert_eq!(CsvInput::new(csv).dataset, FocusDataset::BillingPeriod);

        // Invoice Detail
        let csv = "InvoiceDetailId,InvoiceDetailGrain,BilledCost\nINV-001,Summary,100.00\n";
        assert_eq!(CsvInput::new(csv).dataset, FocusDataset::InvoiceDetail);

        // Contract Commitment
        let csv =
            "ContractCommitmentId,CommitmentCost,BillingPeriodStart\nRI-123,500.00,2024-01-01\n";
        assert_eq!(CsvInput::new(csv).dataset, FocusDataset::ContractCommitment);

        // Cost & Usage (default)
        let csv = "ProviderName,BillingAccountId,EffectiveCost\nAWS,123,100.00\n";
        assert_eq!(CsvInput::new(csv).dataset, FocusDataset::CostAndUsage);
    }

    #[test]
    fn test_transform_sql_matches() {
        // Verify each dataset gets the right transform SQL
        let ds = FocusDataset::CostAndUsage;
        assert!(transform_sql_for(ds).contains("FROM staging_raw"));

        let ds = FocusDataset::BillingPeriod;
        assert!(transform_sql_for(ds).contains("FROM staging_billing_periods"));

        let ds = FocusDataset::InvoiceDetail;
        assert!(transform_sql_for(ds).contains("FROM staging_invoice_details"));

        let ds = FocusDataset::ContractCommitment;
        assert!(transform_sql_for(ds).contains("FROM staging_contract_commitments"));
    }

    // ── Provider-extended column validation ──────────────────────────

    #[test]
    fn test_validate_rejects_sql_injection_attempt() {
        let headers = &["x".to_string(), "; DROP TABLE cost_lines".to_string()];
        let err = validate_extended_columns(headers).unwrap_err();
        assert!(matches!(err, IngestError::ParseError(_)));
    }

    #[test]
    fn test_validate_rejects_embedded_quotes() {
        // A header crafted to break out of a double-quoted identifier.
        let err = validate_extended_columns(&["\"col\"".to_string()]).unwrap_err();
        assert!(matches!(err, IngestError::ParseError(_)));
    }

    #[test]
    fn test_validate_rejects_leading_digit() {
        let err = validate_extended_columns(&["1col".to_string()]).unwrap_err();
        assert!(matches!(err, IngestError::ParseError(_)));
    }

    #[test]
    fn test_validate_rejects_too_long() {
        let err = validate_extended_columns(&["a".repeat(64)]).unwrap_err();
        assert!(matches!(err, IngestError::ParseError(_)));
    }

    #[test]
    fn test_validate_rejects_space_and_special_chars() {
        for bad in ["x y", "x-y", "x.y", "x;y", "col("] {
            let err = validate_extended_columns(&[bad.to_string()]).unwrap_err();
            assert!(
                matches!(err, IngestError::ParseError(_)),
                "should reject '{bad}'"
            );
        }
    }

    #[test]
    fn test_validate_accepts_sql_keyword_when_quoted() {
        // `drop` is a SQL keyword but a valid double-quoted identifier.
        let unknown = validate_extended_columns(&["drop".to_string()]).unwrap();
        assert_eq!(unknown, vec!["drop"]);
    }

    #[test]
    fn test_validate_accepts_max_length_and_underscore() {
        let max = "_".to_string() + &"a".repeat(62);
        let unknown = validate_extended_columns(std::slice::from_ref(&max)).unwrap();
        assert_eq!(unknown, vec![max]);
    }

    #[test]
    fn test_validate_splits_known_and_unknown() {
        let headers = vec![
            "ProviderName".to_string(),
            "x_team".to_string(),
            "EffectiveCost".to_string(),
            "y_env".to_string(),
        ];
        let unknown = validate_extended_columns(&headers).unwrap();
        assert_eq!(unknown, vec!["x_team", "y_env"]);
    }

    #[test]
    fn test_validate_known_only_yields_empty() {
        let headers = vec!["ProviderName".to_string(), "EffectiveCost".to_string()];
        let unknown = validate_extended_columns(&headers).unwrap();
        assert!(unknown.is_empty());
    }

    #[test]
    fn test_build_extended_attributes_expr_empty() {
        let expr = build_extended_attributes_expr(&[]);
        assert_eq!(expr, "'{}'::jsonb");
    }

    #[test]
    fn test_build_extended_attributes_expr_with_columns() {
        let unknown = vec!["x_team".to_string(), "y_env".to_string()];
        let expr = build_extended_attributes_expr(&unknown);
        assert!(expr.starts_with("jsonb_strip_nulls(jsonb_build_object("));
        assert!(expr.contains("'x_team', nullif_text(\"x_team\")"));
        assert!(expr.contains("'y_env', nullif_text(\"y_env\")"));
        assert!(expr.ends_with("))"));
    }
}

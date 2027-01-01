mod delivery_fixture;

use costtorch_ingest::{ConformancePolicy, DeliveryMode, DeliveryOptions, IngestionPipeline};
use costtorch_test_utils::setup_pool;
use delivery_fixture::deliver;
use serde_json::Value;

const COST: &str = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,EffectiveCost,BilledCost\nAWS,tracking-account,USD,2026-01-01,2026-02-01,10,10\n";

const BILLING: &str = "BillingPeriodStart,BillingPeriodEnd,BillingPeriodStatus,BillingPeriodCreated,BillingPeriodLastUpdated,InvoiceIssuerName\n2026-04-01,2026-05-01,Open,2026-04-01,2026-04-30,Tracking issuer\n";

async fn jobs(pool: &sqlx::PgPool) -> Vec<Value> {
    sqlx::query_scalar("SELECT to_jsonb(j) FROM ingestion_jobs j ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn imports_and_replays_record_each_attempt_without_recounting_insertions() {
    let pool = setup_pool("import_tracking_replay").await;
    let options = DeliveryOptions {
        source: "tracking-source".into(),
        profile: Some(costtorch_ingest::trust::ExportProfile {
            id: "aws_focus".into(),
            version: "1".into(),
            dataset: "cost_and_usage".into(),
            focus_version: "1.3".into(),
        }),
        ..DeliveryOptions::default()
    };
    for _ in 0..2 {
        let _ = deliver(&pool, COST, &options).await.unwrap();
    }
    let jobs = jobs(&pool).await;
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0]["dataset"], "cost_and_usage");
    assert_eq!(jobs[0]["focus_version_declared"], "1.3");
    assert_eq!(jobs[0]["focus_version_detected"], "1.0");
    assert_eq!(jobs[0]["records_ingested"], 1);
    assert_eq!(jobs[1]["records_ingested"], 0);
    assert_eq!(jobs[1]["records_deduped"], 1);
    assert_eq!(jobs[1]["records_replaced"], 0);
    assert_eq!(jobs[1]["replayed"], true);
    assert_eq!(jobs[0]["delivery_id"], jobs[1]["delivery_id"]);
    assert_eq!(jobs[1]["status"], "success");
    assert!(!jobs[1]["completed_at"].is_null());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn structural_and_identity_failures_have_history_and_leave_connection_usable() {
    let pool = setup_pool("import_tracking_failed").await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        IngestionPipeline::ingest_csv_on_with_policy(&mut conn, COST, ConformancePolicy::Strict)
            .await
            .is_err()
    );
    let _ = IngestionPipeline::ingest_csv_on(&mut conn, COST)
        .await
        .unwrap();
    let changed = COST.replace(",10,10", ",20,20");
    assert!(
        IngestionPipeline::ingest_csv_on(&mut conn, &changed)
            .await
            .is_err()
    );
    drop(conn);
    let jobs = jobs(&pool).await;
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0]["status"], "failed");
    assert_eq!(jobs[2]["status"], "failed");
    assert_eq!(jobs[2]["records_ingested"], 0);
    assert!(!jobs[2]["completed_at"].is_null());
    assert!(
        !jobs[2]["error_message"]
            .as_str()
            .unwrap()
            .contains("tracking-account")
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM cost_lines")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn replacement_replay_does_not_report_another_removal() {
    let pool = setup_pool("import_tracking_replacement").await;
    let first = IngestionPipeline::ingest_csv(&pool, COST).await.unwrap();
    let changed = COST.replace(",10,10", ",20,20");
    let options = DeliveryOptions {
        mode: DeliveryMode::Replace {
            delivery_id: first.delivery.unwrap().id,
        },
        ..DeliveryOptions::default()
    };
    for _ in 0..2 {
        let _ = deliver(&pool, &changed, &options).await.unwrap();
    }
    let jobs = jobs(&pool).await;
    assert_eq!(jobs[1]["records_replaced"], 1);
    assert_eq!(jobs[2]["records_replaced"], 0);
    assert_eq!(jobs[2]["records_ingested"], 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn all_focus_datasets_have_durable_counts_and_header_model_hints() {
    let pool = setup_pool("import_tracking_all_datasets").await;
    let invoice = "InvoiceDetailId,InvoiceId,InvoiceIssuerName,BillingAccountId,BillingCurrency,BilledCost,InvoiceDetailGrain,BillingPeriodStart,BillingPeriodEnd\ndetail-1,invoice-1,Tracking issuer,tracking-account,USD,10,Summary,2026-04-01,2026-05-01\n";
    let commitment =
        include_str!("../../costtorch-test-utils/fixtures/focus_v13_contract_commitment.csv");
    for csv in [COST, BILLING, invoice, commitment] {
        let result = IngestionPipeline::ingest_csv(&pool, csv).await.unwrap();
        assert!(result.records_ingested > 0);
    }
    let jobs = jobs(&pool).await;
    assert_eq!(jobs.len(), 4);
    for (index, dataset, hint) in [
        (0, "cost_and_usage", "1.0"),
        (1, "billing_period", "1.4"),
        (2, "invoice_detail", "1.4"),
        (3, "contract_commitment", "1.3"),
    ] {
        assert_eq!(jobs[index]["dataset"], dataset);
        assert_eq!(jobs[index]["focus_version_detected"], hint);
        assert!(jobs[index]["focus_version_declared"].is_null());
        assert_eq!(jobs[index]["status"], "success");
        assert!(!jobs[index]["completed_at"].is_null());
    }
    assert_eq!(jobs[3]["records_ingested"], 3);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn tracking_failure_rolls_back_financial_changes_for_every_dataset() {
    let pool = setup_pool("import_tracking_atomic").await;
    let _ = sqlx::raw_sql(
        "CREATE FUNCTION reject_import_completion() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN IF NEW.status = 'success' THEN RAISE EXCEPTION 'completion unavailable'; END IF; \
         RETURN NEW; END $$; \
         CREATE TRIGGER reject_import_completion BEFORE UPDATE ON ingestion_jobs \
         FOR EACH ROW EXECUTE FUNCTION reject_import_completion();",
    )
    .execute(&pool)
    .await
    .unwrap();
    for csv in [COST, BILLING] {
        assert!(IngestionPipeline::ingest_csv(&pool, csv).await.is_err());
    }
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM cost_lines), (SELECT count(*) FROM billing_periods), \
         (SELECT count(*) FROM ingestion_deliveries)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 0));
    assert!(
        jobs(&pool)
            .await
            .iter()
            .all(|job| job["status"] == "failed")
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn failed_attempt_tracking_works_with_a_single_connection_pool() {
    let setup = setup_pool("import_tracking_single_connection").await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(setup.connect_options().as_ref().clone())
        .await
        .unwrap();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        assert!(
            IngestionPipeline::ingest_csv_with_policy(&pool, COST, ConformancePolicy::Strict)
                .await
                .is_err()
        );
        let _ = IngestionPipeline::ingest_csv(&pool, COST).await.unwrap();
        assert_eq!(jobs(&pool).await.len(), 2);
    })
    .await;
    assert!(
        outcome.is_ok(),
        "tracking must not acquire a second connection"
    );
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn failed_tracking_start_preserves_a_callers_transaction() {
    let pool = setup_pool("import_tracking_start_failure").await;
    let _ = sqlx::raw_sql(
        "CREATE FUNCTION reject_import_start() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'start unavailable'; END $$; \
         CREATE TRIGGER reject_import_start BEFORE INSERT ON ingestion_jobs \
         FOR EACH ROW EXECUTE FUNCTION reject_import_start();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut caller = pool.begin().await.unwrap();
    assert!(
        IngestionPipeline::ingest_csv_on(&mut caller, COST)
            .await
            .is_err()
    );
    let usable: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&mut *caller)
        .await
        .unwrap();
    assert_eq!(usable, 1);
    caller.rollback().await.unwrap();
    assert!(jobs(&pool).await.is_empty());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn failed_tracking_finalization_preserves_a_callers_transaction() {
    let pool = setup_pool("import_tracking_failure_update").await;
    let _ = sqlx::raw_sql(
        "CREATE FUNCTION reject_failed_import_update() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'failure update unavailable'; END $$; \
         CREATE TRIGGER reject_failed_import_update BEFORE UPDATE ON ingestion_jobs \
         FOR EACH ROW EXECUTE FUNCTION reject_failed_import_update();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut caller = pool.begin().await.unwrap();
    assert!(
        IngestionPipeline::ingest_csv_on_with_policy(&mut caller, COST, ConformancePolicy::Strict)
            .await
            .is_err()
    );
    let usable: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&mut *caller)
        .await
        .unwrap();
    assert_eq!(usable, 1);
    caller.rollback().await.unwrap();
    assert!(jobs(&pool).await.is_empty());
}

async fn blocked_import(
    pool: &sqlx::PgPool,
) -> (
    sqlx::Transaction<'static, sqlx::Postgres>,
    tokio::task::JoinHandle<Result<costtorch_ingest::IngestResult, costtorch_ingest::IngestError>>,
) {
    let mut blocker = pool.begin().await.unwrap();
    let _ = sqlx::query("LOCK TABLE cost_lines IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let task_pool = pool.clone();
    let task = tokio::spawn(async move { IngestionPipeline::ingest_csv(&task_pool, COST).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        // The job commits before the import transaction even starts. Wait until
        // this transaction actually blocks the importer before cancelling or renaming.
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM ingestion_jobs WHERE status = 'running')
                    AND EXISTS (
                        SELECT 1 FROM pg_locks
                        WHERE relation = 'cost_lines'::regclass
                          AND mode = 'ShareRowExclusiveLock' AND NOT granted
                          AND pg_backend_pid() = ANY(pg_blocking_pids(pid))
                    )",
            )
            .fetch_one(&mut *blocker)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("running import must wait on the test's cost lock");
    (blocker, task)
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn cancelled_import_retains_an_unfinished_attempt_without_financial_mutations() {
    let pool = setup_pool("import_tracking_cancelled").await;
    let (blocker, task) = blocked_import(&pool).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    blocker.rollback().await.unwrap();
    let jobs = jobs(&pool).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["status"], "running");
    assert!(jobs[0]["completed_at"].is_null());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM cost_lines")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn pending_import_cannot_attach_its_delivery_to_a_different_source_after_rename() {
    let pool = setup_pool("import_tracking_pending_rename").await;
    let (blocker, task) = blocked_import(&pool).await;
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        sqlx::query(
            "UPDATE sources SET name = 'renamed-before-first-delivery' WHERE name = 'file-upload'",
        )
        .execute(&pool),
    )
    .await
    .expect("rename must finish while the import waits on cost_lines")
    .unwrap();
    blocker.rollback().await.unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        result,
        Err(costtorch_ingest::IngestError::InvalidDelivery(_))
    ));
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM cost_lines), (SELECT count(*) FROM ingestion_deliveries)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0));
    let jobs = jobs(&pool).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["status"], "failed");
    assert!(jobs[0]["delivery_id"].is_null());
}

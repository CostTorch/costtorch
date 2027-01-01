//! Adversarial delivery interleavings, synchronized through `PostgreSQL` locks.

mod delivery_fixture;

use std::time::Duration;

use bigdecimal::BigDecimal;
use costtorch_ingest::conformance::ConformancePolicy;
use costtorch_ingest::delivery::{DeliveryMode, DeliveryOptions};
use costtorch_ingest::pipeline::IngestResult;
use costtorch_ingest::{IngestError, IngestionPipeline};
use costtorch_test_utils::setup_pool;
use delivery_fixture::deliver;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(15);
const INSERT_GATE: i64 = 617_492_001;

fn cost_csv(amount: u32) -> String {
    format!(
        "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargePeriodStart,ChargePeriodEnd,EffectiveCost,BilledCost\n\
         AWS,concurrency-account,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,2024-09-01T00:00:00Z,2024-09-02T00:00:00Z,{amount},{amount}\n"
    )
}

fn options(key: &str, mode: DeliveryMode) -> DeliveryOptions {
    DeliveryOptions {
        source: "concurrency-source".to_owned(),
        key: Some(key.to_owned()),
        mode,
        profile: None,
    }
}

fn replacement(key: &str, delivery_id: i64) -> DeliveryOptions {
    options(key, DeliveryMode::Replace { delivery_id })
}

async fn client(pool: &PgPool) -> (PgConnection, i32) {
    // Detaching makes cancellation drop the socket rather than return a blocked
    // connection to the pool. Controller session locks also release on unwind.
    let mut connection = pool.acquire().await.expect("acquire test client").detach();
    let _ = sqlx::query("SET statement_timeout = '30s'")
        .execute(&mut connection)
        .await
        .expect("bound test client statements");
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut connection)
        .await
        .expect("identify test client");
    (connection, pid)
}

async fn seed_target(pool: &PgPool) -> i64 {
    let result = deliver(
        pool,
        &cost_csv(10),
        &options("original", DeliveryMode::RejectOverlap),
    )
    .await
    .expect("seed completed target");
    result.delivery.expect("target receipt").id
}

async fn install_insert_gate(pool: &PgPool) {
    // This trigger checks the writer's own snapshot: observing its advisory wait
    // proves replacement has deleted the target, not merely reached the lock.
    let _ = sqlx::raw_sql(
        "CREATE FUNCTION pause_delivery_insert() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF EXISTS (
                 SELECT 1 FROM cost_lines c
                 JOIN ingestion_source_rows r ON r.id = c.source_row_id
                 JOIN ingestion_deliveries d ON d.id = r.delivery_id
                 WHERE d.delivery_key = 'original'
             ) THEN
                 RAISE EXCEPTION 'replacement reached INSERT before deleting its target';
             END IF;
             PERFORM pg_advisory_xact_lock(617492001::bigint);
             RETURN NEW;
         END $$;
         CREATE TRIGGER pause_delivery_insert BEFORE INSERT ON cost_lines
         FOR EACH ROW EXECUTE FUNCTION pause_delivery_insert();",
    )
    .execute(pool)
    .await
    .expect("install test-only insert gate");
}

async fn gated_controller(pool: &PgPool) -> (PgConnection, i32) {
    install_insert_gate(pool).await;
    let (mut controller, pid) = client(pool).await;
    hold_insert_gate(&mut controller).await;
    (controller, pid)
}

async fn hold_insert_gate(controller: &mut PgConnection) {
    let _ = sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(INSERT_GATE)
        .execute(controller)
        .await
        .expect("hold insert gate");
}

async fn release_insert_gate(controller: &mut PgConnection) {
    let released: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
        .bind(INSERT_GATE)
        .fetch_one(controller)
        .await
        .expect("release insert gate");
    assert!(released, "controller must own the insert gate");
}

async fn wait_for_lock(pool: &PgPool, waiter: i32, blocker: i32, lock_type: &str) {
    timeout(WAIT, async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
                     WHERE l.pid = $1 AND NOT l.granted AND l.locktype = $3
                       AND a.wait_event_type = 'Lock'
                       AND $2 = ANY(pg_blocking_pids(l.pid))
                 )",
            )
            .bind(waiter)
            .bind(blocker)
            .bind(lock_type)
            .fetch_one(pool)
            .await
            .expect("inspect PostgreSQL lock wait");
            if waiting {
                break;
            }
            // Polling cadence only; progress is established by PostgreSQL state.
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("backend {waiter} never waited for {blocker} on {lock_type}"));
}

async fn wait_for_backend_exit(pool: &PgPool, pid: i32) {
    timeout(WAIT, async {
        loop {
            let gone: bool = sqlx::query_scalar(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1)
                    AND NOT EXISTS (SELECT 1 FROM pg_locks WHERE pid = $1)",
            )
            .bind(pid)
            .fetch_one(pool)
            .await
            .expect("inspect cancelled backend cleanup");
            if gone {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelled backend must exit and release its locks");
}

fn spawn_ingest(
    tasks: &mut JoinSet<Result<IngestResult, IngestError>>,
    mut connection: PgConnection,
    amount: u32,
    delivery: DeliveryOptions,
) {
    let _ = tasks.spawn(async move {
        IngestionPipeline::ingest_csv_on_with_delivery(
            &mut connection,
            &cost_csv(amount),
            ConformancePolicy::Warn,
            &delivery,
        )
        .await
    });
}

async fn finish_ingest(
    tasks: &mut JoinSet<Result<IngestResult, IngestError>>,
) -> Result<IngestResult, IngestError> {
    timeout(WAIT, tasks.join_next())
        .await
        .expect("ingestion must settle after releasing its gate")
        .expect("ingestion task exists")
        .expect("ingestion task must not panic")
}

async fn database_state(pool: &PgPool) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
             'deliveries', (SELECT jsonb_agg(to_jsonb(d) ORDER BY d.id) FROM ingestion_deliveries d),
             'rows', (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.id) FROM ingestion_source_rows r),
             'active', (SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM cost_lines c))",
    )
    .fetch_one(pool)
    .await
    .expect("read history and projection in one snapshot")
}

async fn assert_replacement_state(pool: &PgPool, target: i64, winner: i64, amount: u32) {
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM ingestion_deliveries),
                (SELECT COUNT(*) FROM ingestion_source_rows),
                (SELECT COUNT(*) FROM cost_lines)",
    )
    .fetch_one(pool)
    .await
    .expect("count committed replacement state");
    assert_eq!(counts, (2, 2, 1));
    let active: (i64, BigDecimal) = sqlx::query_as(
        "SELECT r.delivery_id, c.effective_cost FROM cost_lines c
         JOIN ingestion_source_rows r ON r.id = c.source_row_id",
    )
    .fetch_one(pool)
    .await
    .expect("read active revision");
    assert_eq!(active, (winner, BigDecimal::from(amount)));
    let superseders: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM ingestion_deliveries WHERE supersedes_delivery_id = $1")
            .bind(target)
            .fetch_all(pool)
            .await
            .expect("read successful supersession edge");
    assert_eq!(superseders, vec![winner]);
    let archived: BigDecimal = sqlx::query_scalar(
        "SELECT (normalized_record->>'effective_cost')::numeric
         FROM ingestion_source_rows WHERE delivery_id = $1",
    )
    .bind(target)
    .fetch_one(pool)
    .await
    .expect("read original normalized amount");
    assert_eq!(archived, BigDecimal::from(10));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn competing_replacements_of_one_active_target_commit_exactly_once() {
    let pool = setup_pool("delivery_competing_replacements").await;
    let target = seed_target(&pool).await;
    let (mut controller, controller_pid) = gated_controller(&pool).await;
    let (first, first_pid) = client(&pool).await;
    let (second, second_pid) = client(&pool).await;
    assert_ne!(first_pid, second_pid);
    let mut tasks = JoinSet::new();

    spawn_ingest(&mut tasks, first, 20, replacement("replacement-a", target));
    wait_for_lock(&pool, first_pid, controller_pid, "advisory").await;
    spawn_ingest(&mut tasks, second, 30, replacement("replacement-b", target));
    // The durable attempt start checks its source FK before taking the cost
    // table lock, so the first writer's source transaction blocks the rival.
    wait_for_lock(&pool, second_pid, first_pid, "transactionid").await;
    release_insert_gate(&mut controller).await;

    let results = [
        finish_ingest(&mut tasks).await,
        finish_ingest(&mut tasks).await,
    ];
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let mut winner = None;
    for result in results {
        match result {
            Ok(result) => {
                assert_eq!(result.records_ingested, 1);
                let receipt = result.delivery.expect("winner receipt");
                assert!(!receipt.replayed);
                assert_eq!(receipt.records_replaced, 1);
                winner = Some(receipt.id);
            }
            Err(IngestError::IdentityConflict(message)) => {
                assert!(message.contains("target"), "{message}");
            }
            Err(other) => panic!("losing replacement must reject its stale target: {other:?}"),
        }
    }
    let winner = winner.expect("one replacement committed");
    let key: String =
        sqlx::query_scalar("SELECT delivery_key FROM ingestion_deliveries WHERE id = $1")
            .bind(winner)
            .fetch_one(&pool)
            .await
            .expect("read winner key");
    // The observed first writer owns the lock before the competing writer starts.
    assert_eq!(key, "replacement-a");
    assert_replacement_state(&pool, target, winner, 20).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn cancelling_blocked_replacement_rolls_back_and_leaves_key_retryable() {
    let pool = setup_pool("delivery_cancelled_replacement").await;
    let target = seed_target(&pool).await;
    let before = database_state(&pool).await;
    let (mut controller, controller_pid) = gated_controller(&pool).await;
    let (writer, writer_pid) = client(&pool).await;
    let mut tasks = JoinSet::new();
    let delivery = replacement("retryable-correction", target);

    spawn_ingest(&mut tasks, writer, 20, delivery.clone());
    wait_for_lock(&pool, writer_pid, controller_pid, "advisory").await;
    assert_eq!(
        database_state(&pool).await,
        before,
        "readers see the old committed projection while replacement is paused"
    );
    tasks.abort_all();
    let cancelled = timeout(WAIT, tasks.join_next())
        .await
        .expect("abort settles")
        .expect("cancelled task exists")
        .expect_err("aborted ingestion cannot return success");
    assert!(cancelled.is_cancelled());
    release_insert_gate(&mut controller).await;
    wait_for_backend_exit(&pool, writer_pid).await;
    assert_eq!(
        database_state(&pool).await,
        before,
        "cancelled deletion, ledger entry, source rows, and supersession all roll back"
    );

    // Different bytes with the same key prove the aborted attempt reserved nothing.
    let retry = timeout(WAIT, deliver(&pool, &cost_csv(25), &delivery))
        .await
        .expect("retry cannot inherit leaked locks")
        .expect("retry commits");
    assert_eq!(retry.records_ingested, 1);
    let receipt = retry.delivery.expect("retry receipt");
    assert!(!receipt.replayed);
    assert_eq!(receipt.records_replaced, 1);
    assert_replacement_state(&pool, target, receipt.id, 25).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn pooled_cancellation_recovers_connection_and_leaves_replacement_key_retryable() {
    let pool = setup_pool("delivery_pooled_cancellation").await;
    let target = seed_target(&pool).await;
    let before = database_state(&pool).await;
    install_insert_gate(&pool).await;
    let writer_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(WAIT)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .expect("create a dedicated single-connection writer pool in the same database");
    let mut lease = writer_pool.acquire().await.expect("identify pooled writer");
    let writer_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *lease)
        .await
        .expect("record pooled writer backend");
    drop(lease);

    let (mut controller, controller_pid) = client(&pool).await;
    assert_ne!(controller_pid, writer_pid);
    hold_insert_gate(&mut controller).await;
    let delivery = replacement("pooled-retryable-correction", target);
    let task_pool = writer_pool.clone();
    let task_options = delivery.clone();
    let mut tasks = JoinSet::new();
    let _ = tasks.spawn(async move { deliver(&task_pool, &cost_csv(20), &task_options).await });
    wait_for_lock(&pool, writer_pid, controller_pid, "advisory").await;
    assert_eq!(database_state(&pool).await, before);

    tasks.abort_all();
    let cancelled = timeout(WAIT, tasks.join_next())
        .await
        .expect("abort of public pooled ingest settles")
        .expect("pooled ingestion task exists")
        .expect_err("cancelled pooled ingestion cannot return success");
    assert!(cancelled.is_cancelled());
    release_insert_gate(&mut controller).await;

    // SQLx may clean and reuse the connection or discard it and reconnect. Both
    // are valid, provided the only pool slot becomes healthy and transactional
    // writes from the cancelled request are no longer visible to its next user.
    let mut recovered = timeout(WAIT, writer_pool.acquire())
        .await
        .expect("cancellation must not strand the writer pool's only slot")
        .expect("reacquire a healthy writer connection");
    let recovered_state: (i64, i64, i64, BigDecimal) = timeout(
        WAIT,
        sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM ingestion_deliveries),
                    (SELECT COUNT(*) FROM ingestion_source_rows),
                    (SELECT COUNT(*) FROM cost_lines),
                    (SELECT SUM(effective_cost) FROM cost_lines)",
        )
        .fetch_one(&mut *recovered),
    )
    .await
    .expect("recovered pooled connection must execute queries")
    .expect("read replacement state through the recovered pooled connection");
    assert_eq!(recovered_state, (1, 1, 1, BigDecimal::from(10)));
    drop(recovered);
    assert_eq!(
        database_state(&pool).await,
        before,
        "pooled cancellation preserves the exact committed history and projection"
    );

    let retry = timeout(WAIT, deliver(&writer_pool, &cost_csv(25), &delivery))
        .await
        .expect("same-pool retry must not inherit transaction locks")
        .expect("changed bytes with the cancelled attempt's key must commit");
    assert_eq!(retry.records_ingested, 1);
    let receipt = retry.delivery.expect("pooled retry receipt");
    assert!(!receipt.replayed);
    assert_eq!(receipt.records_replaced, 1);
    assert_replacement_state(&pool, target, receipt.id, 25).await;
    timeout(WAIT, writer_pool.close())
        .await
        .expect("writer pool closes without pending borrowers");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn source_rename_waits_for_first_delivery_then_rejects_mutation() {
    let pool = setup_pool("delivery_first_source_rename").await;
    let source: i64 = sqlx::query_scalar(
        "INSERT INTO sources (name, connector) VALUES ('concurrency-source', 'file') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("create an unused source");
    let (mut controller, controller_pid) = gated_controller(&pool).await;
    let (writer, writer_pid) = client(&pool).await;
    let (mut renamer, renamer_pid) = client(&pool).await;
    assert_ne!(writer_pid, renamer_pid);
    let mut ingestions = JoinSet::new();
    let mut updates = JoinSet::new();

    spawn_ingest(
        &mut ingestions,
        writer,
        10,
        options("first", DeliveryMode::RejectOverlap),
    );
    wait_for_lock(&pool, writer_pid, controller_pid, "advisory").await;
    let _ = updates.spawn(async move {
        sqlx::query("UPDATE sources SET name = 'renamed-source' WHERE id = $1")
            .bind(source)
            .execute(&mut renamer)
            .await
    });
    wait_for_lock(&pool, renamer_pid, writer_pid, "transactionid").await;
    release_insert_gate(&mut controller).await;

    let first = finish_ingest(&mut ingestions)
        .await
        .expect("first delivery commits");
    let rename_error = timeout(WAIT, updates.join_next())
        .await
        .expect("rename settles after commit")
        .expect("rename task exists")
        .expect("rename task must not panic")
        .expect_err("committed provenance freezes the source name");
    let database_error = rename_error
        .as_database_error()
        .expect("rename rejected by PostgreSQL guard");
    assert_eq!(database_error.code().as_deref(), Some("P0001"));
    assert!(
        database_error
            .message()
            .contains("source names cannot be changed"),
        "{database_error}"
    );
    let name: String = sqlx::query_scalar("SELECT name FROM sources WHERE id = $1")
        .bind(source)
        .fetch_one(&pool)
        .await
        .expect("source remains addressable");
    assert_eq!(name, "concurrency-source");
    let receipt = first.delivery.expect("first receipt");
    let archived_source: i64 =
        sqlx::query_scalar("SELECT source_id FROM ingestion_deliveries WHERE id = $1")
            .bind(receipt.id)
            .fetch_one(&pool)
            .await
            .expect("read delivery source identity");
    assert_eq!(archived_source, source);
    let replay = deliver(
        &pool,
        &cost_csv(10),
        &options("first", DeliveryMode::RejectOverlap),
    )
    .await
    .expect("original source namespace still replays");
    let replay_receipt = replay.delivery.expect("replay receipt");
    assert_eq!(replay_receipt.id, receipt.id);
    assert!(replay_receipt.replayed);
    assert_eq!(replay.records_ingested, 0);
}

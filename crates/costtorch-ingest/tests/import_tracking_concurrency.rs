//! Caller-owned transactions keep cost locks ahead of source foreign-key locks.

use std::time::Duration;

use costtorch_ingest::{ConformancePolicy, DeliveryMode, DeliveryOptions, IngestionPipeline};
use costtorch_test_utils::setup_pool;
use sqlx::{Connection, PgConnection, PgPool};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(15);
const COST: &str = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,EffectiveCost,BilledCost\nAWS,outer-tracking-account,USD,2026-01-01,2026-02-01,10,10\n";

fn options(key: &str) -> DeliveryOptions {
    DeliveryOptions {
        source: "outer-tracking-source".to_owned(),
        key: Some(key.to_owned()),
        mode: DeliveryMode::Append,
        profile: None,
    }
}

async fn client(pool: &PgPool) -> (PgConnection, i32) {
    // Detached clients close their sockets on cancellation instead of returning
    // a connection with an unfinished transaction to the pool.
    let mut connection = pool.acquire().await.unwrap().detach();
    let _ = sqlx::query("SET statement_timeout = '20s'")
        .execute(&mut connection)
        .await
        .unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    (connection, pid)
}

async fn wait_for_cost_lock(pool: &PgPool, waiter: i32, blocker: i32) {
    timeout(WAIT, async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                    SELECT 1 FROM pg_locks l
                    WHERE l.pid = $1 AND l.relation = 'cost_lines'::regclass
                      AND NOT l.granted AND l.mode = 'ShareRowExclusiveLock'
                      AND $2 = ANY(pg_blocking_pids(l.pid))
                )",
            )
            .bind(waiter)
            .bind(blocker)
            .fetch_one(pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            // PostgreSQL lock state establishes progress; this is only cadence.
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("second caller must wait on the first caller's cost lock");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn same_source_outer_transactions_wait_for_cost_before_taking_source_locks() {
    let pool = setup_pool("import_tracking_outer_concurrency").await;
    let _ =
        sqlx::query("INSERT INTO sources(name,connector) VALUES ('outer-tracking-source','file')")
            .execute(&pool)
            .await
            .unwrap();
    let (mut first_connection, first_pid) = client(&pool).await;
    let (mut second_connection, second_pid) = client(&pool).await;
    let mut first_caller = first_connection.begin().await.unwrap();
    let _ = sqlx::query("LOCK TABLE cost_lines IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *first_caller)
        .await
        .unwrap();

    let mut tasks = JoinSet::new();
    let _ = tasks.spawn(async move {
        let mut second_caller = second_connection.begin().await.unwrap();
        let result = IngestionPipeline::ingest_csv_on_with_delivery(
            &mut second_caller,
            COST,
            ConformancePolicy::Warn,
            &options("second"),
        )
        .await;
        if result.is_ok() {
            second_caller.commit().await.unwrap();
        } else {
            second_caller.rollback().await.unwrap();
        }
        result
    });
    wait_for_cost_lock(&pool, second_pid, first_pid).await;
    let source_untouched: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (
            SELECT 1 FROM pg_locks
            WHERE pid = $1 AND granted
              AND relation IN ('sources'::regclass, 'ingestion_jobs'::regclass)
        )",
    )
    .bind(second_pid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        source_untouched,
        "waiting caller must take the cost lock before registering a job or retaining its source FK lock"
    );

    let first = timeout(
        WAIT,
        IngestionPipeline::ingest_csv_on_with_delivery(
            &mut first_caller,
            COST,
            ConformancePolicy::Warn,
            &options("first"),
        ),
    )
    .await
    .expect("first caller must complete without a source/cost deadlock")
    .expect("first caller ingests its record");
    assert_eq!(first.records_ingested, 1);
    first_caller.commit().await.unwrap();
    let second = timeout(WAIT, tasks.join_next())
        .await
        .expect("second caller completes after the cost lock is released")
        .unwrap()
        .expect("second caller must not panic")
        .expect("second caller appends its record");
    assert_eq!(second.records_ingested, 1);
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM cost_lines),
                (SELECT count(*) FROM ingestion_jobs WHERE status='success' AND completed_at IS NOT NULL)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (2, 2));
}

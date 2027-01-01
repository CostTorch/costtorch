//! Signed S3 HTTP fixtures exercise durable scans against an isolated real database.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Datelike;
use costtorch_ingest::connectors::ConnectorError;
use costtorch_ingest::connectors::config::{S3ConnectionProfiles, S3SourceConfig};
use costtorch_ingest::connectors::storage::{
    SourceConnectionMetadata, create_source, enqueue_due, enqueue_sync, load_source_metadata,
    pending_syncs, recover_interrupted, run_sync, test_connection, update_source,
};
use costtorch_test_utils::setup_pool;
use flate2::{Compression, write::GzEncoder};
use serde_json::json;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const COST: &str = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,EffectiveCost,BilledCost\nAWS,storage-account,USD,2026-01-01,2026-02-01,10,10\n";
const BILLING: &str = "BillingPeriodStart,BillingPeriodEnd,BillingPeriodStatus,BillingPeriodCreated,BillingPeriodLastUpdated,InvoiceIssuerName\n2026-04-01,2026-05-01,Open,2026-04-01,2026-04-30,Storage issuer\n";
const INVOICE_JSONL: &str = "{\"InvoiceDetailId\":\"storage-detail\",\"InvoiceId\":\"storage-invoice\",\"InvoiceIssuerName\":\"Storage issuer\",\"BillingAccountId\":\"storage-account\",\"BillingCurrency\":\"USD\",\"BilledCost\":9007199254740993.123456789,\"InvoiceDetailGrain\":\"Summary\",\"BillingPeriodStart\":\"2026-04-01\",\"BillingPeriodEnd\":\"2026-05-01\"}\n";

#[derive(Clone)]
struct FixtureObject {
    bytes: Vec<u8>,
    etag: String,
}

struct GetGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
}

#[derive(Default)]
struct StorageState {
    objects: Mutex<BTreeMap<String, FixtureObject>>,
    deny_reads: Mutex<bool>,
    gate: Mutex<Option<Arc<GetGate>>>,
    gets: AtomicUsize,
}

struct StorageFixture {
    profiles: S3ConnectionProfiles,
    config: S3SourceConfig,
    state: Arc<StorageState>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for StorageFixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl StorageFixture {
    async fn new() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        // Reuse a public, existing process value as this local fixture's fake
        // credential; no process-global environment mutation or real secret.
        let variable = ["USER", "USERNAME", "CARGO_PKG_NAME", "HOME"]
            .into_iter()
            .find(|name| std::env::var(name).is_ok_and(|value| !value.is_empty()))
            .unwrap();
        let profiles = S3ConnectionProfiles::from_json(&json!([{
            "id":"fixture", "label":"Signed fixture", "endpoint":endpoint,
            "region":"us-east-1", "allow_http":true, "path_style":true,
            "allowed_buckets":["focus-exports"],
            "credentials":{"type":"environment","access_key_id_env":variable,"secret_access_key_env":variable}
        }]).to_string()).unwrap();
        let config = serde_json::from_value(json!({
            "profile_id":"fixture", "bucket":"focus-exports", "prefix":"focus/",
            "settle_delay_seconds":0, "focus_version_declared":"1.4"
        }))
        .unwrap();
        let state = Arc::new(StorageState::default());
        let server_state = Arc::clone(&state);
        let server = tokio::spawn(async move {
            let mut handlers = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (stream, _) = accepted.unwrap();
                        let _ = handlers.spawn(handle_request(stream, Arc::clone(&server_state)));
                    }
                    completed = handlers.join_next(), if !handlers.is_empty() => {
                        completed.unwrap().unwrap();
                    }
                }
            }
        });
        Self {
            profiles,
            config,
            state,
            server,
        }
    }

    fn put(&self, key: &str, bytes: &[u8], etag: &str) {
        let _ = self.state.objects.lock().unwrap().insert(
            key.to_owned(),
            FixtureObject {
                bytes: bytes.to_vec(),
                etag: etag.to_owned(),
            },
        );
    }

    async fn run_until_get(
        &self,
        pool: &PgPool,
        run: i64,
    ) -> (
        Arc<GetGate>,
        tokio::task::JoinHandle<Result<(), ConnectorError>>,
    ) {
        let gate = Arc::new(GetGate {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
        });
        *self.state.gate.lock().unwrap() = Some(Arc::clone(&gate));
        let pool = pool.clone();
        let profiles = self.profiles.clone();
        let worker = tokio::spawn(async move { run_sync(&pool, &profiles, run).await });
        tokio::time::timeout(Duration::from_secs(15), gate.entered.notified())
            .await
            .expect("worker must reach the gated GET");
        (gate, worker)
    }

    async fn register(&self, pool: &PgPool, name: &str, enabled: bool) -> i64 {
        create_source(pool, &self.profiles, name, enabled, &self.config)
            .await
            .unwrap()
    }

    async fn sync(&self, pool: &PgPool, id: i64, trigger: &str) -> i64 {
        let receipt = enqueue_sync(pool, id, trigger).await.unwrap();
        let run = receipt.sync_id.parse().unwrap();
        run_sync(pool, &self.profiles, run).await.unwrap();
        run
    }
}

async fn handle_request(mut stream: tokio::net::TcpStream, state: Arc<StorageState>) {
    let StorageState {
        objects,
        deny_reads,
        gate,
        gets,
    } = &*state;
    let mut request = Vec::new();
    loop {
        let mut chunk = [0; 2048];
        let Ok(count) = stream.read(&mut chunk).await else {
            return;
        };
        if count == 0 {
            return;
        }
        request.extend_from_slice(&chunk[..count]);
        if request.windows(4).any(|part| part == b"\r\n\r\n") {
            break;
        }
        assert!(request.len() < 16384);
    }
    let request = String::from_utf8(request).unwrap();
    assert!(
        request.contains("AWS4-HMAC-SHA256"),
        "all fixture requests are signed"
    );
    let path = request
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap();
    let url = url::Url::parse(&format!("http://localhost{path}")).unwrap();
    let params = url.query_pairs().into_owned().collect::<BTreeMap<_, _>>();
    let (status, headers, body) = if params.get("list-type").is_some_and(|value| value == "2") {
        let prefix = params.get("prefix").cloned().unwrap_or_default();
        let after = params.get("start-after");
        let mut body = String::from(
            "<?xml version=\"1.0\"?><ListBucketResult><Name>focus-exports</Name><IsTruncated>false</IsTruncated>",
        );
        for (key, object) in
            objects.lock().unwrap().iter().filter(|(key, _)| {
                key.starts_with(&prefix) && after.is_none_or(|after| *key > after)
            })
        {
            write!(body,"<Contents><Key>{key}</Key><LastModified>2020-01-01T00:00:00.000Z</LastModified><ETag>&quot;{}&quot;</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>",object.etag,object.bytes.len()).unwrap();
        }
        body.push_str("</ListBucketResult>");
        ("200 OK", String::new(), body.into_bytes())
    } else {
        let _ = gets.fetch_add(1, Ordering::SeqCst);
        let waiting = gate.lock().unwrap().take();
        if let Some(gate) = waiting {
            gate.entered.notify_one();
            let permit = gate.release.acquire().await.unwrap();
            permit.forget();
        }
        let object = objects
            .lock()
            .unwrap()
            .get(url.path().strip_prefix("/focus-exports/").unwrap())
            .cloned();
        if *deny_reads.lock().unwrap() {
            (
                "403 Forbidden",
                String::new(),
                b"<Error><Code>AccessDenied</Code></Error>".to_vec(),
            )
        } else if let Some(object) = object {
            let ranged = request.to_ascii_lowercase().contains("range: bytes=0-0");
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains(&format!("if-match: \"{}\"", object.etag)),
                "reads pin the listed immutable ETag"
            );
            let headers = format!(
                "ETag: \"{}\"\r\nLast-Modified: Wed, 01 Jan 2020 00:00:00 GMT\r\n{}",
                object.etag,
                if ranged {
                    format!("Content-Range: bytes 0-0/{}\r\n", object.bytes.len())
                } else {
                    String::new()
                }
            );
            let body = if ranged {
                object.bytes[..1].to_vec()
            } else {
                object.bytes
            };
            (
                if ranged {
                    "206 Partial Content"
                } else {
                    "200 OK"
                },
                headers,
                body,
            )
        } else {
            (
                "404 Not Found",
                String::new(),
                b"<Error><Code>NoSuchKey</Code></Error>".to_vec(),
            )
        }
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n",
        body.len()
    );
    // Cancelled readers may close their fixture socket before the response.
    if stream.write_all(header.as_bytes()).await.is_ok() {
        let _ = stream.write_all(&body).await;
    }
}

async fn source_metadata(pool: &PgPool, id: i64) -> SourceConnectionMetadata {
    load_source_metadata(pool, id)
        .await
        .unwrap()
        .expect("registered source")
}

async fn cost_line_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM cost_lines")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn job_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ingestion_jobs")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn value(pool: &PgPool, sql: &'static str) -> serde_json::Value {
    sqlx::query_scalar::<_, Option<serde_json::Value>>(sql)
        .fetch_one(pool)
        .await
        .unwrap()
        .unwrap_or(serde_json::Value::Null)
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn all_focus_datasets_use_the_source_namespace_and_accepted_keys_are_immutable() {
    let pool = setup_pool("storage_all_datasets").await;
    let fixture = StorageFixture::new().await;
    fixture.put("focus/00-cost.csv", COST.as_bytes(), "cost1");
    fixture.put("focus/01-period.csv", BILLING.as_bytes(), "period1");
    fixture.put(
        "focus/02-invoice.jsonl",
        INVOICE_JSONL.as_bytes(),
        "invoice1",
    );
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(include_bytes!(
        "../../costtorch-test-utils/fixtures/focus_v13_contract_commitment.csv"
    ))
    .unwrap();
    fixture.put(
        "focus/03-contract.csv.gz",
        &gzip.finish().unwrap(),
        "contract1",
    );
    let id = fixture.register(&pool, "immutable-storage", false).await;
    assert!(enqueue_due(&pool, 10).await.unwrap().is_empty());
    let run = fixture.sync(&pool, id, "manual").await;
    let jobs:Vec<(i64,String,String,i64)>=sqlx::query_as("SELECT source_id,dataset,focus_version_declared,records_ingested FROM ingestion_jobs ORDER BY id").fetch_all(&pool).await.unwrap();
    assert_eq!(jobs.len(), 4);
    assert_eq!(
        jobs.iter().map(|job| job.1.as_str()).collect::<Vec<_>>(),
        vec![
            "cost_and_usage",
            "billing_period",
            "invoice_detail",
            "contract_commitment"
        ]
    );
    assert!(
        jobs.iter()
            .all(|job| job.0 == id && job.2 == "1.4" && job.3 > 0)
    );
    assert_eq!(
        value(
            &pool,
            "SELECT to_jsonb(count(*)) FROM source_object_revisions WHERE status='imported'"
        )
        .await,
        4
    );
    let metadata = source_metadata(&pool, id).await;
    assert_eq!(metadata.latest_sync.unwrap().id, run.to_string());
    assert_eq!(metadata.last_new_object_at.unwrap().year(), 2020);
    assert!(metadata.last_imported_at.unwrap() > metadata.last_new_object_at.unwrap());
    assert!(metadata.next_poll_at.is_none());
    let invoice: String = sqlx::query_scalar("SELECT billed_cost::text FROM invoice_details")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        invoice.parse::<bigdecimal::BigDecimal>().unwrap(),
        "9007199254740993.123456789"
            .parse::<bigdecimal::BigDecimal>()
            .unwrap()
    );
    let _ = fixture.sync(&pool, id, "manual").await;
    assert_eq!(job_count(&pool).await, 4);
    let before = fixture.state.gets.load(Ordering::SeqCst);
    fixture.put(
        "focus/00-cost.csv",
        COST.replace(",10,10", ",20,20").as_bytes(),
        "cost2",
    );
    let _ = fixture.sync(&pool, id, "manual").await;
    assert_eq!(
        fixture.state.gets.load(Ordering::SeqCst),
        before,
        "overwrites are blocked before downloading"
    );
    assert_eq!(cost_line_count(&pool).await, 1);
    assert_eq!(value(&pool,"SELECT to_jsonb(error_code) FROM source_object_revisions WHERE status='correction_required'").await,"correction_required");
    fixture.put(
        "focus/04-overlap.csv",
        COST.replace(",10,10", ",30,30").as_bytes(),
        "overlap1",
    );
    let _ = fixture.sync(&pool, id, "manual").await;
    assert_eq!(cost_line_count(&pool).await, 1);
    assert_eq!(value(&pool,"SELECT to_jsonb(error_code) FROM source_object_revisions WHERE object_key='focus/04-overlap.csv'").await,"billing_scope_conflict");
    assert!(
        sqlx::query(
            "UPDATE source_object_revisions SET object_key='renamed' WHERE status='imported'"
        )
        .execute(&pool)
        .await
        .is_err()
    );
    assert!(
        sqlx::query("TRUNCATE source_object_revisions CASCADE")
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(sqlx::query("UPDATE sources SET config=jsonb_set(config,'{bucket}','\"another-bucket\"') WHERE connector='s3'").execute(&pool).await.is_err());
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn dataset_declarations_reject_mismatches_and_partial_files_commit_only_accepted_records() {
    let pool = setup_pool("storage_declarations_partial").await;
    let mut fixture = StorageFixture::new().await;
    fixture.put("focus/period.csv", BILLING.as_bytes(), "period1");
    fixture.config.expected_dataset = Some("cost_and_usage".to_owned());
    let id = fixture.register(&pool, "declared-storage", true).await;
    let _ = fixture.sync(&pool, id, "manual").await;
    assert_eq!(
        value(&pool, "SELECT to_jsonb(count(*)) FROM billing_periods").await,
        0
    );
    assert_eq!(
        value(
            &pool,
            "SELECT to_jsonb(error_code) FROM source_object_revisions"
        )
        .await,
        "dataset_mismatch"
    );
    assert_eq!(
        value(&pool, "SELECT to_jsonb(dataset) FROM ingestion_jobs").await,
        "billing_period"
    );
    fixture.put(
        "focus/partial.csv",
        format!("{COST}AWS,partial-account,,2026-01-01,2026-02-01,5,5\n").as_bytes(),
        "partial1",
    );
    let _ = fixture.sync(&pool, id, "manual").await;
    assert_eq!(cost_line_count(&pool).await, 1);
    let result:serde_json::Value=sqlx::query_scalar("SELECT jsonb_build_object('total',j.records_found,'imported',j.records_ingested,'rejected',j.records_rejected,'status',j.status) FROM ingestion_jobs j JOIN source_object_revisions o ON o.id=j.object_revision_id WHERE o.object_key='focus/partial.csv'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(
        result,
        json!({"total":2,"imported":1,"rejected":1,"status":"partial_success"})
    );
    assert_eq!(
        source_metadata(&pool, id).await.latest_sync.unwrap().status,
        "partial_success"
    );
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn connection_evidence_is_separate_from_decode_failures_and_unchanged_failures_need_manual_retry()
 {
    let pool = setup_pool("storage_decode_retry").await;
    let fixture = StorageFixture::new().await;
    fixture.put("focus/broken.csv", b"\xff", "broken1");
    let id = fixture.register(&pool, "decode-storage", true).await;
    let probe = test_connection(&pool, &fixture.profiles, id).await.unwrap();
    assert_eq!(probe.status, "connected");
    assert!(probe.list_access_verified);
    assert_eq!(probe.object_read_access_verified, Some(true));
    let _ = fixture.sync(&pool, id, "manual").await;
    let metadata = source_metadata(&pool, id).await;
    assert_eq!(metadata.latest_sync.unwrap().status, "failed");
    assert_eq!(metadata.object_read_access_verified, Some(true));
    assert!(metadata.last_connection_error.is_none());
    assert_eq!(
        value(
            &pool,
            "SELECT to_jsonb(error_code) FROM source_object_revisions"
        )
        .await,
        "object_decode_failed"
    );
    assert_eq!(
        value(&pool, "SELECT to_jsonb(records_found) FROM ingestion_jobs").await,
        serde_json::Value::Null
    );
    let _ = fixture.sync(&pool, id, "scheduled").await;
    assert_eq!(job_count(&pool).await, 1);
    let _ = fixture.sync(&pool, id, "manual").await;
    assert_eq!(job_count(&pool).await, 2);
    *fixture.state.deny_reads.lock().unwrap() = true;
    let probe = test_connection(&pool, &fixture.profiles, id).await.unwrap();
    assert_eq!(probe.status, "failed");
    assert!(probe.list_access_verified);
    assert_eq!(probe.object_read_access_verified, Some(false));
    let metadata = source_metadata(&pool, id).await;
    assert_eq!(
        metadata.last_connection_error.unwrap().code,
        "connection_failed"
    );
    assert_eq!(
        metadata.latest_sync.unwrap().trigger,
        "manual",
        "connection tests never replace latest file scan"
    );
    *fixture.state.deny_reads.lock().unwrap() = false;
    assert_eq!(
        test_connection(&pool, &fixture.profiles, id)
            .await
            .unwrap()
            .status,
        "connected"
    );
    assert!(
        source_metadata(&pool, id)
            .await
            .last_connection_error
            .is_none()
    );
    fixture.put("focus/broken.csv", COST.as_bytes(), "fixed2");
    let _ = fixture.sync(&pool, id, "manual").await;
    assert_eq!(cost_line_count(&pool).await, 1);
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn one_source_lock_survives_concurrent_dispatch_and_cancelled_attempts_recover_without_duplicates()
 {
    let pool = setup_pool("storage_cancellation").await;
    let fixture = StorageFixture::new().await;
    fixture.put("focus/cost.csv", COST.as_bytes(), "cost1");
    let id = fixture.register(&pool, "cancel-storage", true).await;
    let receipt = enqueue_sync(&pool, id, "manual").await.unwrap();
    let run: i64 = receipt.sync_id.parse().unwrap();
    assert_eq!(
        enqueue_sync(&pool, id, "manual").await.unwrap().sync_id,
        receipt.sync_id
    );
    let (gate, worker) = fixture.run_until_get(&pool, run).await;
    run_sync(&pool, &fixture.profiles, run).await.unwrap();
    assert_eq!(
        recover_interrupted(&pool).await.unwrap(),
        0,
        "active worker lock prevents recovery"
    );
    assert_eq!(fixture.state.gets.load(Ordering::SeqCst), 1);
    assert_eq!(cost_line_count(&pool).await, 0);
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    gate.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if recover_interrupted(&pool).await.unwrap() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(pending_syncs(&pool, 10).await.unwrap(), vec![run]);
    assert_eq!(
        value(&pool, "SELECT to_jsonb(error_message) FROM ingestion_jobs").await,
        "The file attempt was interrupted before completion."
    );
    run_sync(&pool, &fixture.profiles, run).await.unwrap();
    assert_eq!(cost_line_count(&pool).await, 1);
    assert_eq!(job_count(&pool).await, 2);
    assert_eq!(
        value(
            &pool,
            "SELECT to_jsonb(count(*)) FROM source_object_revisions"
        )
        .await,
        1
    );
    assert_eq!(
        source_metadata(&pool, id).await.latest_sync.unwrap().status,
        "success"
    );
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn object_commit_failure_rolls_back_financial_rows_and_history_before_manual_retry() {
    let pool = setup_pool("storage_atomic_marker").await;
    let fixture = StorageFixture::new().await;
    fixture.put("focus/cost.csv", COST.as_bytes(), "cost1");
    let id = fixture.register(&pool, "atomic-storage", true).await;
    let _=sqlx::raw_sql("CREATE FUNCTION reject_import_marker() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.status='imported' THEN RAISE EXCEPTION 'fixture rejects marker'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_import_marker BEFORE UPDATE ON source_object_revisions FOR EACH ROW EXECUTE FUNCTION reject_import_marker();").execute(&pool).await.unwrap();
    let run: i64 = enqueue_sync(&pool, id, "manual")
        .await
        .unwrap()
        .sync_id
        .parse()
        .unwrap();
    assert!(run_sync(&pool, &fixture.profiles, run).await.is_err());
    assert_eq!(cost_line_count(&pool).await, 0);
    assert_eq!(
        value(&pool, "SELECT to_jsonb(count(*)) FROM ingestion_deliveries").await,
        0
    );
    assert_eq!(
        value(&pool, "SELECT to_jsonb(status) FROM ingestion_jobs").await,
        "failed"
    );
    assert_eq!(
        value(
            &pool,
            "SELECT to_jsonb(records_ingested) FROM ingestion_jobs"
        )
        .await,
        0
    );
    let _ = sqlx::query("DROP TRIGGER reject_import_marker ON source_object_revisions")
        .execute(&pool)
        .await
        .unwrap();
    let _ = fixture.sync(&pool, id, "manual").await;
    assert_eq!(cost_line_count(&pool).await, 1);
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn bounded_manual_continuations_cover_full_prefix_and_rescan_finds_lower_key_backfills() {
    let pool = setup_pool("storage_bounded_pages").await;
    let fixture = StorageFixture::new().await;
    for index in 0..105 {
        fixture.put(
            &format!("focus/{index:04}.csv"),
            COST.replace("storage-account", &format!("storage-account-{index}"))
                .as_bytes(),
            &format!("etag-{index}"),
        );
    }
    let id = fixture.register(&pool, "paged-storage", false).await;
    let _ = enqueue_sync(&pool, id, "manual").await.unwrap();
    for _ in 0..20 {
        let pending = pending_syncs(&pool, 100).await.unwrap();
        if pending.is_empty() {
            break;
        }
        for run in pending {
            run_sync(&pool, &fixture.profiles, run).await.unwrap();
        }
    }
    assert!(pending_syncs(&pool, 100).await.unwrap().is_empty());
    assert_eq!(cost_line_count(&pool).await, 105);
    assert_eq!(
        value(
            &pool,
            "SELECT to_jsonb(scan_cursor) FROM sources WHERE connector='s3'"
        )
        .await,
        serde_json::Value::Null
    );
    assert_eq!(
        value(
            &pool,
            "SELECT to_jsonb(max(objects_imported)) FROM source_sync_runs"
        )
        .await,
        10
    );
    fixture.put(
        "focus/0000-backfill.csv",
        COST.replace("storage-account", "backfill-account")
            .as_bytes(),
        "backfill1",
    );
    update_source(&pool, id, true, &fixture.config)
        .await
        .unwrap();
    let due = enqueue_due(&pool, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    run_sync(&pool, &fixture.profiles, due[0]).await.unwrap();
    assert_eq!(cost_line_count(&pool).await, 106);
    assert_eq!(job_count(&pool).await, 106);
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn paused_scheduled_queue_upgrades_to_manual_and_running_manual_requests_have_durable_followup()
 {
    let pool = setup_pool("storage_manual_intent").await;
    let fixture = StorageFixture::new().await;
    fixture.put("focus/cost.csv", COST.as_bytes(), "cost1");
    let id = fixture.register(&pool, "manual-intent-storage", true).await;
    let scheduled = pending_syncs(&pool, 10).await.unwrap()[0];
    assert_eq!(
        source_metadata(&pool, id).await.latest_sync.unwrap().status,
        "queued",
        "enabled creation includes a durable initial scan"
    );
    update_source(&pool, id, false, &fixture.config)
        .await
        .unwrap();
    assert!(pending_syncs(&pool, 10).await.unwrap().is_empty());
    assert_eq!(
        enqueue_sync(&pool, id, "manual").await.unwrap().sync_id,
        scheduled.to_string()
    );
    assert_eq!(pending_syncs(&pool, 10).await.unwrap(), vec![scheduled]);
    run_sync(&pool, &fixture.profiles, scheduled).await.unwrap();
    update_source(&pool, id, true, &fixture.config)
        .await
        .unwrap();
    fixture.put(
        "focus/second.csv",
        COST.replace("storage-account", "second-account").as_bytes(),
        "second1",
    );
    let scheduled = enqueue_due(&pool, 10).await.unwrap()[0];
    let (gate, worker) = fixture.run_until_get(&pool, scheduled).await;
    let receipt = enqueue_sync(&pool, id, "manual").await.unwrap();
    assert_eq!(receipt.sync_id, scheduled.to_string());
    assert_eq!(receipt.status, "running");
    gate.release.add_permits(1);
    worker.await.unwrap().unwrap();
    let pending = pending_syncs(&pool, 10).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        source_metadata(&pool, id)
            .await
            .latest_sync
            .unwrap()
            .trigger,
        "manual"
    );
    run_sync(&pool, &fixture.profiles, pending[0])
        .await
        .unwrap();
    assert_eq!(cost_line_count(&pool).await, 2);
    pool.close().await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn late_commit_failure_preserves_committed_counts_and_requested_manual_followup() {
    let pool = setup_pool("storage_late_failure_followup").await;
    let mut fixture = StorageFixture::new().await;
    fixture.config.poll_interval_seconds = 60;
    fixture.put("focus/first.csv", COST.as_bytes(), "first1");
    fixture.put(
        "focus/second.csv",
        COST.replace("storage-account", "second-account").as_bytes(),
        "second1",
    );
    let id = fixture.register(&pool, "late-failure-storage", true).await;
    let _=sqlx::raw_sql("CREATE FUNCTION reject_second_marker() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.status='imported' AND NEW.object_key='focus/second.csv' THEN RAISE EXCEPTION 'fixture rejects second marker'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_second_marker BEFORE UPDATE ON source_object_revisions FOR EACH ROW EXECUTE FUNCTION reject_second_marker();").execute(&pool).await.unwrap();
    let run = pending_syncs(&pool, 10).await.unwrap()[0];
    let (gate, worker) = fixture.run_until_get(&pool, run).await;
    assert_eq!(
        enqueue_sync(&pool, id, "manual").await.unwrap().sync_id,
        run.to_string()
    );
    gate.release.add_permits(1);
    assert!(worker.await.unwrap().is_err());
    assert_eq!(cost_line_count(&pool).await, 1);
    let outcome:serde_json::Value=sqlx::query_scalar("SELECT jsonb_build_object('status',status,'imported',objects_imported,'failed',objects_failed) FROM source_sync_runs WHERE id=$1")
        .bind(run).fetch_one(&pool).await.unwrap();
    assert_eq!(
        outcome,
        json!({"status":"partial_success","imported":1,"failed":1})
    );
    let configured:bool=sqlx::query_scalar("SELECT (s.next_poll_at-r.completed_at) BETWEEN interval '59 seconds' AND interval '61 seconds' FROM sources s JOIN source_sync_runs r ON r.source_id=s.id WHERE r.id=$1").bind(run).fetch_one(&pool).await.unwrap();
    assert!(
        configured,
        "failed scans honor the configured polling interval"
    );
    let pending = pending_syncs(&pool, 10).await.unwrap();
    assert_eq!(
        pending.len(),
        1,
        "manual followup is queued in the same failure transaction"
    );
    let _ = sqlx::query("DROP TRIGGER reject_second_marker ON source_object_revisions")
        .execute(&pool)
        .await
        .unwrap();
    run_sync(&pool, &fixture.profiles, pending[0])
        .await
        .unwrap();
    assert_eq!(cost_line_count(&pool).await, 2);
    pool.close().await;
}

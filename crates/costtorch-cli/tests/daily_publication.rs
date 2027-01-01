//! Signed storage fixtures and real `PostgreSQL` cover daily publication and ingestion.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::{Child, Command};

use bigdecimal::BigDecimal;
use chrono::{DateTime, NaiveDate, Utc};
use costtorch_generate::demo::{
    DEFAULT_GENERATION_VERSION, DemoConfig, EnrichmentPlan, HistoricalMonth, HistorySnapshot,
    MonthPlan, build_initial_plans, build_next_plan,
};
use costtorch_ingest::connectors::config::{S3ConnectionProfiles, S3SourceConfig};
use costtorch_ingest::connectors::storage::{
    create_source, enqueue_due, load_source_metadata, pending_syncs, run_sync,
};
use costtorch_test_utils::setup_pool;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ACCESS: &str = "disposable-daily-access";
const SECRET: &str = "disposable-daily-secret-never-log";

struct PutGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
    committed: tokio::sync::Notify,
}

// Drain both pipes concurrently while waiting. A failed assertion or timeout
// must not leave a publisher holding the stream lock.
fn spawn_publisher(mut command: Command) -> Child {
    command
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

struct Fixture {
    endpoint: String,
    objects: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    puts: Arc<AtomicUsize>,
    failure: Arc<AtomicUsize>,
    gate: Arc<Mutex<Option<Arc<PutGate>>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let objects = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
        let puts = Arc::new(AtomicUsize::new(0));
        let failure = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(Mutex::new(None));
        let server_objects = Arc::clone(&objects);
        let server_puts = Arc::clone(&puts);
        let server_failure = Arc::clone(&failure);
        let server_gate = Arc::clone(&gate);
        let server = tokio::spawn(async move {
            let mut handlers = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (stream, _) = accepted.unwrap();
                        let objects = Arc::clone(&server_objects);
                        let puts = Arc::clone(&server_puts);
                        let failure = Arc::clone(&server_failure);
                        let gate = Arc::clone(&server_gate);
                        let _ = handlers.spawn(handle(stream, objects, puts, failure, gate));
                    }
                    completed = handlers.join_next(), if !handlers.is_empty() => {
                        completed.unwrap().unwrap();
                    }
                }
            }
        });
        Self {
            endpoint,
            objects,
            puts,
            failure,
            gate,
            server,
        }
    }

    async fn command(&self, pool: &PgPool, days: u8, scale: u32) -> Command {
        self.command_at(pool, days, scale, "2026-10-12T00:17:00Z", "daily/")
            .await
    }

    async fn command_at(
        &self,
        pool: &PgPool,
        days: u8,
        scale: u32,
        as_of: &str,
        prefix: &str,
    ) -> Command {
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(pool)
            .await
            .unwrap();
        let profiles = json!([{
            "id":"daily-writer", "label":"Disposable daily writer", "endpoint":self.endpoint,
            "region":"garage", "allow_http":true, "path_style":true,
            "allowed_buckets":["focus-exports"],
            "credentials":{"type":"environment","access_key_id_env":"DAILY_TEST_ACCESS","secret_access_key_env":"DAILY_TEST_SECRET"}
        }]);
        let mut command = Command::new(env!("CARGO_BIN_EXE_costtorch"));
        let _ = command
            .env(
                "DATABASE_URL",
                costtorch_test_utils::test_database_url(&database),
            )
            .env("COSTTORCH_S3_CONNECTION_PROFILES", profiles.to_string())
            .env("DAILY_TEST_ACCESS", ACCESS)
            .env("DAILY_TEST_SECRET", SECRET)
            // Don't inherit verbose logging that can fill the pipe before the PUT gate.
            .env_remove("RUST_LOG")
            .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
            .args([
                "demo-data",
                "publish-daily",
                "--profile-id",
                "daily-writer",
                "--bucket",
                "focus-exports",
                "--prefix",
                prefix,
                "--as-of",
                as_of,
                "--days",
            ])
            .arg(days.to_string())
            .arg("--scale-bps")
            .arg(scale.to_string());
        command
    }

    async fn full_command(
        &self,
        pool: &PgPool,
        days: u8,
        as_of: &str,
        start: &str,
        prefix: &str,
    ) -> Command {
        let mut command = self.command_at(pool, days, 10_000, as_of, prefix).await;
        let _ = command.args(["--stream", "full", "--start-date", start]);
        command
    }

    async fn run(&self, pool: &PgPool, days: u8, scale: u32) -> Output {
        run_owned(self.command(pool, days, scale).await).await
    }
}

async fn handle(
    mut stream: tokio::net::TcpStream,
    objects: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    puts: Arc<AtomicUsize>,
    failure: Arc<AtomicUsize>,
    gate: Arc<Mutex<Option<Arc<PutGate>>>>,
) {
    let mut bytes = Vec::new();
    let header_end = loop {
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
        let mut chunk = [0; 4096];
        let count = stream.read(&mut chunk).await.unwrap();
        if count == 0 {
            return;
        }
        bytes.extend_from_slice(&chunk[..count]);
    };
    let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    let mut request = headers.lines().next().unwrap().split_whitespace();
    let method = request.next().unwrap();
    let target = request.next().unwrap();
    let url = url::Url::parse(&format!("http://localhost{target}")).unwrap();
    let key = url.path();
    let length = headers
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map(|(_, value)| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while bytes.len() - header_end < length {
        let mut chunk = [0; 4096];
        let count = stream.read(&mut chunk).await.unwrap();
        if count == 0 {
            return;
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    if method == "PUT" {
        let _ = puts.fetch_add(1, Ordering::SeqCst);
        let gate = gate.lock().unwrap().clone();
        if let Some(gate) = &gate {
            gate.entered.notify_one();
            let permit = gate.release.acquire().await.unwrap();
            permit.forget();
        }
        let fail = failure.swap(0, Ordering::SeqCst);
        if fail != 2 {
            let _ = objects.lock().unwrap().insert(
                key.to_owned(),
                bytes[header_end..header_end + length].to_vec(),
            );
            if let Some(gate) = gate {
                gate.committed.notify_one();
            }
        }
        if fail != 0 {
            return;
        }
        let response = "HTTP/1.1 200 OK\r\nETag: \"fixture-etag\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        // An abandoned request can still commit after its publisher is killed.
        let _ = stream.write_all(response.as_bytes()).await;
        return;
    }
    assert_eq!(method, "GET");
    if failure.load(Ordering::SeqCst) == 3 {
        let body = format!("<Error><Code>AccessDenied</Code><Message>{SECRET}</Message></Error>");
        let headers = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(headers.as_bytes()).await.unwrap();
        stream.write_all(body.as_bytes()).await.unwrap();
        return;
    }
    let params: BTreeMap<_, _> = url.query_pairs().collect();
    if params.get("list-type").is_some_and(|value| value == "2") {
        let body = list_objects(&objects.lock().unwrap(), &params);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        return;
    }
    let object = objects.lock().unwrap().get(key).cloned();
    let (status, content_type, body) = object.map_or_else(
        || {
            (
                "404 Not Found",
                "application/xml",
                b"<Error><Code>NoSuchKey</Code><Message>Fixture missing object</Message></Error>"
                    .to_vec(),
            )
        },
        |body| ("200 OK", "text/csv", body),
    );
    let headers = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nETag: \"fixture-etag\"\r\nLast-Modified: Mon, 12 Oct 2026 00:00:00 GMT\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await.unwrap();
    stream.write_all(&body).await.unwrap();
}

fn list_objects(
    objects: &BTreeMap<String, Vec<u8>>,
    params: &BTreeMap<std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>>,
) -> String {
    let prefix = params.get("prefix").map_or("", AsRef::as_ref);
    let after = params.get("start-after").map_or("", AsRef::as_ref);
    let mut body = String::from(
        "<?xml version=\"1.0\"?><ListBucketResult><Name>focus-exports</Name><IsTruncated>false</IsTruncated>",
    );
    // This fixture lists only fixed test paths and dates, which contain no XML reserved characters.
    for (path, bytes) in objects {
        let key = path.strip_prefix("/focus-exports/").unwrap();
        if key.starts_with(prefix) && key > after {
            write!(body, "<Contents><Key>{key}</Key><LastModified>2026-10-12T00:00:00Z</LastModified><ETag>&quot;fixture-etag&quot;</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>", bytes.len()).unwrap();
        }
    }
    body.push_str("</ListBucketResult>");
    body
}

async fn plans(pool: &PgPool) {
    let config = DemoConfig {
        months: 2,
        annual_run_rate: BigDecimal::from(2_000_000),
        as_of: DateTime::parse_from_rfc3339("2026-10-12T00:17:00Z")
            .unwrap()
            .with_timezone(&Utc),
        seed: 1,
        generation_version: DEFAULT_GENERATION_VERSION.to_owned(),
    };
    for plan in build_initial_plans(&config, &EnrichmentPlan::fallback()).unwrap() {
        let _ = sqlx::query(
            "INSERT INTO demo_generation_state(generation_version,billing_period_start,plan,enrichment_source) VALUES($1,$2,$3,'fallback')",
        )
        .bind(DEFAULT_GENERATION_VERSION)
        .bind(plan.billing_period_start)
        .bind(sqlx::types::Json(plan))
        .execute(pool)
        .await
        .unwrap();
    }
}

fn plan_config(as_of: &str, months: usize) -> DemoConfig {
    DemoConfig {
        months,
        annual_run_rate: BigDecimal::from(2_000_000),
        as_of: DateTime::parse_from_rfc3339(as_of)
            .unwrap()
            .with_timezone(&Utc),
        seed: 1,
        generation_version: DEFAULT_GENERATION_VERSION.to_owned(),
    }
}

async fn save_plans(pool: &PgPool, plans: &[MonthPlan]) {
    for plan in plans {
        let _ = sqlx::query("INSERT INTO demo_generation_state(generation_version,billing_period_start,plan,enrichment_source) VALUES($1,$2,$3,'fallback')")
.bind(DEFAULT_GENERATION_VERSION)
            .bind(plan.billing_period_start)
            .bind(sqlx::types::Json(plan))
            .execute(pool)
            .await
            .unwrap();
    }
}

async fn stored_plans(pool: &PgPool) -> Vec<MonthPlan> {
    sqlx::query_scalar::<_, sqlx::types::Json<MonthPlan>>(
        "SELECT plan FROM demo_generation_state WHERE generation_version=$1 ORDER BY billing_period_start",
    )
    .bind(DEFAULT_GENERATION_VERSION)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|plan| plan.0)
    .collect()
}

async fn publisher_output(child: Child, limit: Duration) -> Output {
    tokio::time::timeout(limit, child.wait_with_output())
        .await
        .expect("publisher did not finish before its deadline")
        .expect("collect publisher output")
}

async fn run_owned(command: Command) -> Output {
    publisher_output(spawn_publisher(command), Duration::from_mins(2)).await
}

async fn prohibit_financial_writes(pool: &PgPool) {
    let _ = sqlx::query("CREATE FUNCTION reject_publisher_financial_write() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'publisher must only write metadata'; END $$")
        .execute(pool).await.unwrap();
    for table in [
        "cost_lines",
        "billing_periods",
        "contract_commitments",
        "invoice_details",
        "ingestion_jobs",
        "ingestion_deliveries",
    ] {
        // Table names come exclusively from the fixed fixture list above.
        let sql = format!(
            "CREATE TRIGGER reject_publisher_financial_write BEFORE INSERT OR UPDATE OR DELETE ON {table} FOR EACH STATEMENT EXECUTE FUNCTION reject_publisher_financial_write()"
        );
        let _ = sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn full_daily_bootstraps_only_plans_and_replays_four_immutable_files() {
    let pool = setup_pool("daily_full_bootstrap").await;
    prohibit_financial_writes(&pool).await;
    let fixture = Fixture::new().await;
    let command = fixture
        .full_command(&pool, 7, "2026-10-02T00:17:00Z", "2026-10-01", "full/")
        .await;
    let first = reports(&run_owned(command).await);
    assert_eq!(first.len(), 4);
    let names = [
        "01-billing-periods.csv",
        "02-contract-commitments.csv",
        "03-invoice-details.csv",
        "04-cost-and-usage.csv",
    ];
    for (report, name) in first.iter().zip(names) {
        assert_eq!(
            report["object_key"],
            format!("full/garage-daily-v2/2026-10-01/{name}")
        );
        assert_eq!(report["generation_version"], "garage-daily-v3");
        assert_eq!(report["outcome"], "uploaded");
        assert!(report["row_count"].as_u64().unwrap() > 0);
    }
    let config = plan_config("2026-10-02T00:17:00Z", 38);
    let expected = build_initial_plans(&config, &EnrichmentPlan::fallback()).unwrap();
    assert_eq!(
        serde_json::to_value(stored_plans(&pool).await).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM demo_generation_state WHERE materialized_at IS NOT NULL"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    let objects = fixture.objects.lock().unwrap().clone();
    let command = fixture
        .full_command(&pool, 7, "2026-10-02T00:17:00Z", "2026-10-01", "full/")
        .await;
    assert!(
        reports(&run_owned(command).await)
            .iter()
            .all(|row| row["outcome"] == "existing")
    );
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 4);
    assert_eq!(*fixture.objects.lock().unwrap(), objects);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn staggered_full_daily_replays_due_files_and_catches_up_before_yesterday() {
    let pool = setup_pool("daily_full_staggered").await;
    let fixture = Fixture::new().await;
    let files = [
        "2026-10-14/01-billing-periods.csv",
        "2026-10-14/02-contract-commitments.csv",
        "2026-10-14/03-invoice-details.csv",
        "2026-10-14/04-cost-and-usage.csv",
        "2026-10-15/01-billing-periods.csv",
    ];
    let publish = async |prefix: &str, as_of: &str, days: u8, existing: usize, due: usize| {
        let mut command = fixture.command_at(&pool, days, 10_000, as_of, prefix).await;
        let _ = command.args([
            "--stream",
            "full",
            "--start-at",
            "2026-10-13T19:00:00Z",
            "--staggered",
        ]);
        let before = fixture.puts.load(Ordering::SeqCst);
        let rows = reports(&run_owned(command).await);
        assert_eq!(rows.len(), due, "{as_of}");
        assert_eq!(fixture.puts.load(Ordering::SeqCst), before + due - existing);
        for (i, row) in rows.iter().enumerate() {
            let key = format!("{prefix}garage-daily-v2/{}", files[i]);
            assert_eq!(row["object_key"], key);
            assert_eq!(
                row["outcome"],
                if i < existing { "existing" } else { "uploaded" }
            );
            assert!(
                fixture
                    .objects
                    .lock()
                    .unwrap()
                    .contains_key(&format!("/focus-exports/{key}"))
            );
        }
    };

    publish("full/", "2026-10-15T00:47:00Z", 1, 0, 1).await;
    let reserved: i64 =
        sqlx::query_scalar("SELECT count(*) FROM demo_s3_publications WHERE state = 'prepared'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reserved, 3);
    publish("full/", "2026-10-15T01:47:00Z", 1, 1, 2).await;
    publish("full/", "2026-10-15T02:47:00Z", 1, 2, 4).await;
    publish("full/", "2026-10-15T06:47:00Z", 1, 4, 4).await;

    // A second stream misses both later slots. Finish Oct 14 before starting Oct 15.
    publish("missed/", "2026-10-15T00:47:00Z", 1, 0, 1).await;
    publish("missed/", "2026-10-16T00:47:00Z", 2, 1, 5).await;
    publish("missed/", "2026-10-16T00:47:00Z", 2, 5, 5).await;

    let mut legacy = fixture.command(&pool, 1, 100).await;
    let _ = legacy.arg("--staggered");
    assert!(!run_owned(legacy).await.status.success());
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 9);
    pool.close().await;
}

async fn demo_reader(pool: &PgPool, fixture: &Fixture) -> (S3ConnectionProfiles, i64) {
    let source_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/k8s/garage-demo-source.json");
    let source: Value = serde_json::from_slice(&std::fs::read(source_path).unwrap()).unwrap();
    let mut config: S3SourceConfig = serde_json::from_value(source["config"].clone()).unwrap();
    "focus-exports".clone_into(&mut config.bucket);
    // Cargo supplies the package name when executing this test. It is a non-secret fixture identity.
    let profiles = S3ConnectionProfiles::from_json(
        &json!([{
            "id": config.profile_id, "label": "Fixture reader", "endpoint": fixture.endpoint,
            "region": "garage", "allow_http": true, "path_style": true,
            "allowed_buckets": [config.bucket],
            "credentials": {
                "type": "environment", "access_key_id_env": "CARGO_PKG_NAME",
                "secret_access_key_env": "CARGO_PKG_NAME"
            }
        }])
        .to_string(),
    )
    .unwrap();
    let source_id = create_source(
        pool,
        &profiles,
        source["name"].as_str().unwrap(),
        source["enabled"].as_bool().unwrap(),
        &config,
    )
    .await
    .unwrap();
    (profiles, source_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn july_gap_requires_materialized_history_and_recovers_exactly_once() {
    july_recovery(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn july_retry_stops_if_legacy_spend_arrives_after_reservation() {
    july_recovery(true).await;
}

async fn july_recovery(late_import: bool) {
    let pool = setup_pool(if late_import {
        "daily_late"
    } else {
        "daily_july_gap"
    })
    .await;
    let fixture = Fixture::new().await;
    // At cutover no regular day is due. Only the reviewed gap may produce objects.
    let recover = async |first: &str, last: &str| {
        let mut command = fixture
            .command_at(&pool, 7, 10_000, "2026-10-13T20:00:00Z", "focus/demo-v2/")
            .await;
        let _ = command.args([
            "--stream",
            "full",
            "--start-at",
            "2026-10-13T19:00:00Z",
            "--staggered",
            "--recover-gap",
            first,
            last,
        ]);
        run_owned(command).await
    };
    let july = async || recover("2026-07-24", "2026-07-31").await;
    assert!(!july().await.status.success());
    assert!(stored_plans(&pool).await.is_empty());
    let mut plans = build_initial_plans(
        &plan_config("2026-08-03T00:00:00Z", 38),
        &EnrichmentPlan::fallback(),
    )
    .unwrap();
    // Match the five-provider saved footprint, not the current 19-provider catalog.
    for plan in &mut plans {
        plan.providers.retain(|p| {
            matches!(
                p.provider_id.as_str(),
                "aws" | "azure" | "gcp" | "databricks" | "vercel"
            )
        });
    }
    save_plans(&pool, &plans).await;
    let _ = sqlx::query("UPDATE demo_generation_state SET materialized_at='2026-08-03T00:00:00Z'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!july().await.status.success()); // no adjacent historical days
    let _ = sqlx::query(
        "INSERT INTO cost_lines(fingerprint,provider_name,billing_account_id,billing_period_start,
         billing_period_end,charge_period_start,charge_period_end,billed_cost,effective_cost)
         SELECT decode(md5(d::text || provider),'hex'),provider,'legacy-1000',
                date_trunc('month',d),date_trunc('month',d)+interval '1 month',d,d+interval '2 hours',1,1
         FROM unnest(ARRAY['2026-07-21 23:00Z','2026-07-23 22:00Z','2026-08-01 00:00Z']::timestamptz[]) t(d)
         CROSS JOIN unnest(ARRAY['Amazon Web Services','Microsoft','Google Cloud','Databricks','Vercel']) p(provider)")
        .execute(&pool).await.unwrap();
    // July 22 has no starts but an existing charge crosses midnight.
    assert!(!recover("2026-07-22", "2026-07-22").await.status.success());
    assert!(!recover("2026-07-31", "2026-08-01").await.status.success());
    assert!(!recover("2026-10-13", "2026-10-13").await.status.success());
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 0);
    // Simulate unavailable storage after the atomic reservation but before PUT.
    fixture.failure.store(3, Ordering::SeqCst);
    assert!(!july().await.status.success());
    fixture.failure.store(0, Ordering::SeqCst);
    let reserved: i64 =
        sqlx::query_scalar("SELECT count(*) FROM demo_s3_publications WHERE state='prepared'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reserved, 32);
    if late_import {
        let _ = sqlx::query("INSERT INTO cost_lines(fingerprint,provider_name,billing_account_id,billing_period_start,
                billing_period_end,charge_period_start,charge_period_end,billed_cost)
                VALUES ('late','Microsoft','legacy','2026-07-01','2026-08-01','2026-07-29','2026-07-30',0.000001)")
            .execute(&pool).await.unwrap();
        let retry = july().await;
        assert!(!retry.status.success());
        assert!(String::from_utf8_lossy(&retry.stderr).contains("Overlapping or ambiguous"));
        assert_eq!(fixture.puts.load(Ordering::SeqCst), 0);
        pool.close().await;
        return;
    }
    let output = july().await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 32);
    let (profiles, source) = demo_reader(&pool, &fixture).await;
    // Four bounded connector pages (10 + 10 + 10 + 2), then a clean rescan.
    for expected in [10_i64, 20, 30, 32, 32] {
        let scans = if expected == 10 {
            pending_syncs(&pool, 20).await.unwrap()
        } else {
            let _ = sqlx::query("UPDATE sources SET next_poll_at=clock_timestamp() WHERE id=$1")
                .bind(source)
                .execute(&pool)
                .await
                .unwrap();
            enqueue_due(&pool, 20).await.unwrap()
        };
        assert_eq!(scans.len(), 1);
        run_sync(&pool, &profiles, scans[0]).await.unwrap();
        let imported: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ingestion_jobs j JOIN source_object_revisions r ON r.id=j.object_revision_id
             JOIN demo_s3_publications p ON p.object_key=r.object_key AND r.raw_sha256=p.content_sha256
             WHERE j.status='success' AND j.records_rejected=0 AND j.records_ingested=p.row_count
               AND p.stream_version='garage-daily-v2' AND j.focus_version_declared='1.4'")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(imported, expected);
    }
    let (days, matched, providers): (i64,i64,i64) = sqlx::query_as(
        "WITH costs AS (
           SELECT billing_period_start,provider_name,invoice_id,billing_currency,sum(billed_cost) AS total
           FROM cost_lines WHERE billing_period_start >= '2026-07-24' AND billing_period_start < '2026-08-01'
           GROUP BY 1,2,3,4)
         SELECT count(DISTINCT billing_period_start),count(*) FILTER(WHERE total=billed_cost),
                count(DISTINCT (billing_period_start, provider_name))
         FROM costs FULL JOIN (
            SELECT billing_period_start,invoice_id,billing_currency,sum(billed_cost) AS billed_cost
            FROM invoice_details GROUP BY 1,2,3
         ) invoices USING(billing_period_start,invoice_id,billing_currency)")
        .fetch_one(&pool).await.unwrap();
    assert_eq!((days, matched, providers), (8, 40, 40));
    let before = daily_projection_counts(&pool).await;
    assert!(july().await.status.success());
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 32);
    assert_eq!(daily_projection_counts(&pool).await, before);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn scheduled_demo_publications_flow_through_strict_ingestion_once() {
    let pool = setup_pool("daily_scheduled_ingestion").await;
    let fixture = Fixture::new().await;
    let (profiles, source_id) = demo_reader(&pool, &fixture).await;

    let publish = async |as_of: &str| {
        let mut command = fixture
            .command_at(&pool, 7, 10_000, as_of, "focus/demo-v2/")
            .await;
        let _ = command.args(["--stream", "full", "--start-at", "2026-10-13T19:00:00Z"]);
        let mut by_key = BTreeMap::new();
        for report in reports(&run_owned(command).await) {
            let key = report["object_key"].as_str().unwrap().to_owned();
            assert!(by_key.insert(key, report).is_none());
        }
        by_key
    };
    let sync = async |imported: usize, skipped: usize| {
        let scans = if skipped == 0 {
            // Creating the source queues the first scheduled scan.
            pending_syncs(&pool, 20).await.unwrap()
        } else {
            let _ =
                sqlx::query("UPDATE sources SET next_poll_at = clock_timestamp() WHERE id = $1")
                    .bind(source_id)
                    .execute(&pool)
                    .await
                    .unwrap();
            enqueue_due(&pool, 20).await.unwrap()
        };
        let [scan] = scans.as_slice() else {
            panic!("expected one scheduled scan, got {scans:?}");
        };
        run_sync(&pool, &profiles, *scan).await.unwrap();
        let metadata = load_source_metadata(&pool, source_id)
            .await
            .unwrap()
            .unwrap();
        assert!(metadata.config.strict_mode);
        assert_eq!(
            metadata.config.focus_version_declared.as_deref(),
            Some("1.4")
        );
        assert_eq!(metadata.list_access_verified, Some(true));
        if imported > 0 {
            assert_eq!(metadata.object_read_access_verified, Some(true));
        }
        let summary = metadata.latest_sync.unwrap();
        assert_eq!(summary.trigger, "scheduled");
        assert_eq!(summary.status, "success", "{summary:?}");
        assert_eq!(summary.objects_imported, imported.to_string());
        assert_eq!(summary.objects_skipped, skipped.to_string());
        *scan
    };

    let mut existing = BTreeMap::new();
    let mut counts = [0; 4];
    let mut portfolio = None;
    let last_run = "2026-10-16T00:47:00Z";
    for (day, as_of) in [
        ("2026-10-13", "2026-10-14T00:47:00Z"),
        ("2026-10-14", "2026-10-15T00:47:00Z"),
        ("2026-10-15", last_run),
    ] {
        let mut uploads = publish(as_of).await;
        for (key, report) in &existing {
            assert_eq!(uploads.remove(key).as_ref(), Some(report));
        }
        assert_eq!(uploads.len(), 4);
        for report in uploads.values() {
            assert_eq!(report["billing_day"], day);
            assert_eq!(report["generation_version"], "garage-daily-v3");
            assert_eq!(report["outcome"], "uploaded");
        }
        assert_eq!(daily_projection_counts(&pool).await, counts);

        let day: NaiveDate = day.parse().unwrap();
        let scan = sync(4, existing.len()).await;
        let after = daily_projection_counts(&pool).await;
        let deltas = std::array::from_fn(|i| after[i] - counts[i]);
        assert_daily_imports(&pool, source_id, scan, day, &uploads, deltas).await;
        counts = after;
        // The initial five-hour cutover contains only a subset of resources.
        if !existing.is_empty() {
            let accounts = assert_ec2_spend(&pool, day).await;
            if let Some(first) = &portfolio {
                assert_eq!(first, &accounts);
            } else {
                portfolio = Some(accounts);
            }
        }

        for (key, mut report) in uploads {
            report["outcome"] = json!("existing");
            assert!(existing.insert(key, report).is_none());
        }
    }
    assert_eq!(publish(last_run).await, existing);
    assert_eq!(fixture.puts.load(Ordering::SeqCst), existing.len());
    let _ = sync(0, existing.len()).await;
    assert_eq!(daily_projection_counts(&pool).await, counts);
    let attempts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ingestion_jobs WHERE source_id=$1")
            .bind(source_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(attempts, i64::try_from(existing.len()).unwrap());
    pool.close().await;
}

async fn assert_daily_imports(
    pool: &PgPool,
    source_id: i64,
    scan: i64,
    day: NaiveDate,
    reports: &BTreeMap<String, Value>,
    deltas: [i64; 4],
) {
    let imports: Vec<(String, String, i64, Option<i64>)> = sqlx::query_as(
        "SELECT r.object_key, j.dataset, j.records_ingested, j.delivery_id
         FROM ingestion_jobs j
         JOIN source_object_revisions r ON r.id = j.object_revision_id
         JOIN demo_s3_publications p ON p.object_key = r.object_key
         WHERE j.source_id = $1 AND j.sync_run_id = $2 AND j.status = 'success'
           AND j.focus_version_declared = '1.4' AND j.records_rejected = 0
           AND r.status = 'imported' AND r.raw_sha256 = p.content_sha256
           AND p.state = 'published' AND p.row_count = j.records_ingested
           AND p.billing_day = $3",
    )
    .bind(source_id)
    .bind(scan)
    .bind(day)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(imports.len(), 4);
    let datasets = [
        ("billing_period", "01-billing-periods.csv"),
        ("contract_commitment", "02-contract-commitments.csv"),
        ("invoice_detail", "03-invoice-details.csv"),
        ("cost_and_usage", "04-cost-and-usage.csv"),
    ];
    for ((dataset, filename), delta) in datasets.into_iter().zip(deltas) {
        let key = format!("focus/demo-v2/garage-daily-v2/{day}/{filename}");
        let (_, actual, records, delivery) = imports.iter().find(|row| row.0 == key).unwrap();
        assert_eq!(actual, dataset);
        assert_eq!(*records, reports[&key]["row_count"].as_i64().unwrap());
        assert!(*records > 0);
        assert_eq!(*records, delta);
        assert_eq!(delivery.is_some(), dataset == "cost_and_usage");
    }
}

async fn assert_ec2_spend(pool: &PgPool, day: NaiveDate) -> BTreeSet<(String, String)> {
    let csv: String = sqlx::query_scalar(
        "SELECT content_csv FROM demo_s3_publications WHERE object_key = $1 AND state = 'published'",
    )
    .bind(format!("focus/demo-v2/garage-daily-v2/{day}/04-cost-and-usage.csv"))
    .fetch_one(pool)
    .await
    .unwrap();
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader.headers().unwrap();
    let column = |name| headers.iter().position(|h| h == name).unwrap();
    let [provider, service, billing, sub, billed, effective] = [
        "ServiceProviderName",
        "ServiceName",
        "BillingAccountId",
        "SubAccountId",
        "BilledCost",
        "EffectiveCost",
    ]
    .map(column);
    let mut expected = BTreeMap::<_, (BigDecimal, BigDecimal)>::new();
    for row in reader.records().map(Result::unwrap) {
        if &row[provider] == "Amazon Web Services" && &row[service] == "Amazon EC2" {
            let key = (row[billing].to_owned(), row[sub].to_owned());
            let totals = expected.entry(key).or_default();
            totals.0 += row[billed].parse::<BigDecimal>().unwrap();
            totals.1 += row[effective].parse::<BigDecimal>().unwrap();
        }
    }

    let rows: Vec<(String, String, BigDecimal, BigDecimal, bool, bool)> = sqlx::query_as(
        "SELECT c.billing_account_id, c.sub_account_id, sum(c.billed_cost), sum(c.effective_cost),
                bool_and(i.id IS NOT NULL AND (c.commitment_discount_id IS NULL OR k.id IS NOT NULL)),
                bool_or(k.id IS NOT NULL)
         FROM cost_lines c
         LEFT JOIN invoice_details i USING (billing_account_id, billing_period_start, invoice_id, invoice_detail_id)
         LEFT JOIN contract_commitments k ON k.contract_commitment_id = c.commitment_discount_id
             AND k.billing_account_id = c.billing_account_id AND k.billing_period_start = c.billing_period_start
         WHERE c.provider_name = 'Amazon Web Services' AND c.service_name = 'Amazon EC2'
           AND c.billing_period_start = $1
         GROUP BY c.billing_account_id, c.sub_account_id",
    )
    .bind(day.and_hms_opt(0, 0, 0).unwrap().and_utc())
    .fetch_all(pool)
    .await
    .unwrap();
    let mut accounts = BTreeSet::new();
    assert!(
        rows.iter().any(|row| row.5),
        "no linked EC2 commitment on {day}"
    );
    let mut total = BigDecimal::default();
    for (billing, sub, billed, effective, linked, _) in rows {
        assert!(linked, "unlinked invoice or commitment for {billing}/{sub}");
        total += &billed;
        let key = (billing, sub);
        assert_eq!(expected.remove(&key), Some((billed, effective)), "{key:?}");
        assert!(accounts.insert(key));
    }
    assert!(expected.is_empty());
    assert!(total > BigDecimal::default(), "no EC2 spend on {day}");
    let billing: BTreeSet<_> = accounts.iter().map(|(id, _)| id).collect();
    let subs: BTreeSet<_> = accounts.iter().map(|(_, id)| id).collect();
    assert!(billing.len() >= 3, "{day}: {billing:?}");
    assert!(subs.len() >= 5, "{day}: {subs:?}");
    accounts
}

async fn daily_projection_counts(pool: &PgPool) -> [i64; 4] {
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM billing_periods),
                (SELECT count(*) FROM contract_commitments),
                (SELECT count(*) FROM invoice_details),
                (SELECT count(*) FROM cost_lines)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    counts.into()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn full_daily_fills_outage_months_through_december_january_from_saved_targets() {
    let pool = setup_pool("daily_full_outage").await;
    prohibit_financial_writes(&pool).await;
    let config = plan_config("2026-01-03T00:17:00Z", 38);
    let mut expected = build_initial_plans(
        &plan_config("2025-10-12T00:17:00Z", 2),
        &EnrichmentPlan::fallback(),
    )
    .unwrap();
    save_plans(&pool, &expected).await;
    let original = serde_json::to_value(&expected).unwrap();
    for month in [11, 12, 1] {
        let year = if month == 1 { 2026 } else { 2025 };
        let history = HistorySnapshot {
            months: expected
                .iter()
                .map(|plan| HistoricalMonth {
                    billing_period_start: plan.billing_period_start,
                    provider_costs: plan
                        .providers
                        .iter()
                        .map(|provider| {
                            (provider.provider_id.clone(), provider.target_cost.clone())
                        })
                        .collect(),
                })
                .collect(),
        };
        let next = build_next_plan(
            &config,
            NaiveDate::from_ymd_opt(year, month, 1).unwrap(),
            &history,
            &expected.last().unwrap().enrichment,
        )
        .unwrap();
        expected.push(next);
    }
    let fixture = Fixture::new().await;
    let command = fixture
        .full_command(&pool, 7, "2026-01-03T00:17:00Z", "2026-01-01", "full/")
        .await;
    let output = reports(&run_owned(command).await);
    assert_eq!(output.len(), 8);
    assert_eq!(output.first().unwrap()["billing_day"], "2026-01-01");
    assert_eq!(output.last().unwrap()["billing_day"], "2026-01-02");
    let stored = stored_plans(&pool).await;
    assert_eq!(serde_json::to_value(&stored[..2]).unwrap(), original);
    assert_eq!(
        serde_json::to_value(stored).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM demo_generation_state WHERE materialized_at IS NOT NULL"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires PostgreSQL database"]
async fn concurrent_full_streams_share_one_saved_plan_winner() {
    let pool = setup_pool("daily_full_plan_rivals").await;
    prohibit_financial_writes(&pool).await;
    let fixture = Fixture::new().await;
    let first = fixture
        .full_command(&pool, 1, "2026-01-03T00:17:00Z", "2026-01-02", "rival-a/")
        .await;
    let mut second = fixture
        .full_command(&pool, 1, "2026-01-03T00:17:00Z", "2026-01-02", "rival-b/")
        .await;
    let _ = second.args(["--annual-run-rate", "3000000"]);
    let (first, second) = tokio::join!(run_owned(first), run_owned(second));
    let first = reports(&first);
    let second = reports(&second);
    assert_eq!(first.len(), 4);
    assert_eq!(second.len(), 4);
    assert_eq!(
        first[0]["baseline_plan_sha256"],
        second[0]["baseline_plan_sha256"]
    );
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 8);
    assert_eq!(stored_plans(&pool).await.len(), 38);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn full_daily_validates_start_scale_and_future_time_before_creating_plans_or_objects() {
    let pool = setup_pool("daily_full_bounds").await;
    let fixture = Fixture::new().await;
    let mut missing_start = fixture.command(&pool, 1, 10_000).await;
    let _ = missing_start.args(["--stream", "full"]);
    assert!(!run_owned(missing_start).await.status.success());
    let mut wrong_scale = fixture.command(&pool, 1, 100).await;
    let _ = wrong_scale.args(["--stream", "full", "--start-date", "2026-10-11"]);
    assert!(!run_owned(wrong_scale).await.status.success());
    for (as_of, start) in [
        ("2026-10-12T00:17:00Z", "2026-10-13"),
        ("2026-10-12T00:17:00Z", "not-a-date"),
        ("2099-01-03T00:17:00Z", "2099-01-01"),
    ] {
        let command = fixture.full_command(&pool, 1, as_of, start, "full/").await;
        assert!(!run_owned(command).await.status.success());
    }
    for budget in ["0", "not-decimal", "1e9223372036854775807", "1000000000001"] {
        let mut command = fixture
            .full_command(&pool, 1, "2026-10-12T00:17:00Z", "2026-10-11", "full/")
            .await;
        let _ = command.args(["--annual-run-rate", budget]);
        assert!(!run_owned(command).await.status.success());
    }
    let command = fixture
        .full_command(&pool, 7, "2026-10-12T00:17:00Z", "2026-10-12", "full/")
        .await;
    assert!(reports(&run_owned(command).await).is_empty());
    assert!(stored_plans(&pool).await.is_empty());
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 0);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn full_planning_rejects_unsafe_saved_decimal_before_forecasting_or_writing() {
    let pool = setup_pool("daily_full_unsafe_history").await;
    let plan = build_initial_plans(
        &plan_config("2025-10-12T00:17:00Z", 1),
        &EnrichmentPlan::fallback(),
    )
    .unwrap()
    .pop()
    .unwrap();
    let mut value = serde_json::to_value(&plan).unwrap();
    value["providers"][0]["target_cost"] = json!("1e9223372036854775807");
    let _ = sqlx::query("INSERT INTO demo_generation_state(generation_version,billing_period_start,plan,enrichment_source) VALUES($1,$2,$3,'fallback')")
.bind(DEFAULT_GENERATION_VERSION)
            .bind(plan.billing_period_start)
            .bind(sqlx::types::Json(&value))
            .execute(&pool)
            .await
            .unwrap();
    prohibit_financial_writes(&pool).await;
    let fixture = Fixture::new().await;
    let command = fixture
        .full_command(&pool, 1, "2026-01-03T00:17:00Z", "2026-01-02", "full/")
        .await;
    let output = run_owned(command).await;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("supported exact decimal bounds"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("panicked"));
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM demo_generation_state")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    let saved: sqlx::types::Json<Value> =
        sqlx::query_scalar("SELECT plan FROM demo_generation_state")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(saved.0, value);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn full_daily_partial_cutover_is_immutable_and_excludes_prior_charge_scopes() {
    let pool = setup_pool("daily_full_cutover").await;
    prohibit_financial_writes(&pool).await;
    let fixture = Fixture::new().await;
    let mut command = fixture
        .command_at(&pool, 7, 10_000, "2026-10-14T00:17:00Z", "full/")
        .await;
    let _ = command.args(["--stream", "full", "--start-at", "2026-10-13T19:00:00Z"]);
    let first = reports(&run_owned(command).await);
    assert_eq!(first.len(), 4);
    let objects = fixture.objects.lock().unwrap().clone();
    let cost_key = "/focus-exports/full/garage-daily-v2/2026-10-13/04-cost-and-usage.csv";
    let mut reader = csv::Reader::from_reader(objects.get(cost_key).unwrap().as_slice());
    let headers = reader.headers().unwrap().clone();
    let charge_start = headers
        .iter()
        .position(|header| header == "ChargePeriodStart")
        .unwrap();
    let cutover = DateTime::parse_from_rfc3339("2026-10-13T19:00:00Z").unwrap();
    assert!(
        reader
            .records()
            .map(Result::unwrap)
            .all(|record| DateTime::parse_from_rfc3339(&record[charge_start]).unwrap() >= cutover)
    );
    let periods_key = "/focus-exports/full/garage-daily-v2/2026-10-13/01-billing-periods.csv";
    let mut periods = csv::Reader::from_reader(objects.get(periods_key).unwrap().as_slice());
    let headers = periods.headers().unwrap().clone();
    let start_index = headers
        .iter()
        .position(|header| header == "BillingPeriodStart")
        .unwrap();
    assert!(
        periods
            .records()
            .map(Result::unwrap)
            .all(|record| DateTime::parse_from_rfc3339(&record[start_index]).unwrap() == cutover)
    );
    let mut command = fixture
        .command_at(&pool, 7, 10_000, "2026-10-14T00:17:00Z", "full/")
        .await;
    let _ = command.args(["--stream", "full", "--start-at", "2026-10-13T19:00:00Z"]);
    assert!(
        reports(&run_owned(command).await)
            .iter()
            .all(|row| row["outcome"] == "existing")
    );
    let mut changed = fixture
        .command_at(&pool, 7, 10_000, "2026-10-14T00:17:00Z", "full/")
        .await;
    let _ = changed.args(["--stream", "full", "--start-at", "2026-10-13T20:00:00Z"]);
    assert!(!run_owned(changed).await.status.success());
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 4);
    assert_eq!(*fixture.objects.lock().unwrap(), objects);
    pool.close().await;
}

fn reports(output: &Output) -> Vec<Value> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stderr).contains(SECRET));
    assert!(!String::from_utf8_lossy(&output.stdout).contains(ACCESS));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(ACCESS));
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn daily_uploads_are_immutable_replays_and_never_ingest_financial_rows() {
    let pool = setup_pool("daily_publish_replay").await;
    plans(&pool).await;
    let fixture = Fixture::new().await;
    let first = reports(&fixture.run(&pool, 2, 100).await);
    assert_eq!(first.len(), 2);
    assert!(
        first
            .iter()
            .all(|report| report["outcome"] == "uploaded"
                && report["row_count"].as_u64().unwrap() > 0)
    );
    let before = fixture.objects.lock().unwrap().clone();
    let second = reports(&fixture.run(&pool, 2, 100).await);
    assert!(second.iter().all(|report| report["outcome"] == "existing"));
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 2);
    assert_eq!(*fixture.objects.lock().unwrap(), before);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM demo_s3_publications WHERE state='published'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM cost_lines")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ingestion_jobs")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let changed = fixture.run(&pool, 2, 101).await;
    assert!(!changed.status.success());
    assert!(!String::from_utf8_lossy(&changed.stderr).contains(SECRET));
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 2);
    assert_eq!(*fixture.objects.lock().unwrap(), before);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn lost_successful_put_response_recovers_without_another_put() {
    let pool = setup_pool("daily_publish_lost_success").await;
    plans(&pool).await;
    let fixture = Fixture::new().await;
    fixture.failure.store(1, Ordering::SeqCst);
    let report = reports(&fixture.run(&pool, 1, 100).await);
    assert_eq!(report[0]["outcome"], "recovered");
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    assert_eq!(
        reports(&fixture.run(&pool, 1, 100).await)[0]["outcome"],
        "existing"
    );
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn absent_ambiguous_upload_fails_closed_across_process_restarts() {
    let pool = setup_pool("daily_publish_ambiguous").await;
    plans(&pool).await;
    let fixture = Fixture::new().await;
    fixture.failure.store(2, Ordering::SeqCst);
    let failed = fixture.run(&pool, 1, 100).await;
    assert!(!failed.status.success());
    let report: Vec<Value> = String::from_utf8(failed.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        report.len(),
        1,
        "failed publication reports its known per-key evidence"
    );
    assert_eq!(report[0]["outcome"], "failed");
    assert_eq!(report[0]["content_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM demo_s3_publications")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "uploading"
    );
    assert!(!fixture.run(&pool, 1, 100).await.status.success());
    assert_eq!(
        fixture.puts.load(Ordering::SeqCst),
        1,
        "a restarted producer cannot blindly retry an unknown write"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn missing_published_objects_are_not_recreated() {
    let pool = setup_pool("daily_publish_missing").await;
    plans(&pool).await;
    let fixture = Fixture::new().await;
    let _ = reports(&fixture.run(&pool, 1, 100).await);
    fixture.objects.lock().unwrap().clear();
    assert!(!fixture.run(&pool, 1, 100).await.status.success());
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM demo_s3_publications")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "published"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn concurrent_cron_and_manual_processes_share_one_stream_lock() {
    let pool = setup_pool("daily_publish_concurrent").await;
    plans(&pool).await;
    let fixture = Fixture::new().await;
    let gate = Arc::new(PutGate {
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Semaphore::new(0),
        committed: tokio::sync::Notify::new(),
    });
    *fixture.gate.lock().unwrap() = Some(Arc::clone(&gate));
    let publisher = spawn_publisher(fixture.command(&pool, 1, 100).await);
    tokio::time::timeout(Duration::from_secs(30), gate.entered.notified())
        .await
        .unwrap();
    let second = fixture.run(&pool, 1, 100).await;
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    gate.release.add_permits(1);
    let first = publisher_output(publisher, Duration::from_secs(30)).await;
    assert_eq!(reports(&first)[0]["outcome"], "uploaded");
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn killed_publisher_cannot_resend_a_put_that_can_still_commit() {
    let pool = setup_pool("daily_publish_killed").await;
    plans(&pool).await;
    let fixture = Fixture::new().await;
    let gate = Arc::new(PutGate {
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Semaphore::new(0),
        committed: tokio::sync::Notify::new(),
    });
    *fixture.gate.lock().unwrap() = Some(Arc::clone(&gate));
    let mut publisher = spawn_publisher(fixture.command(&pool, 1, 100).await);
    tokio::time::timeout(Duration::from_secs(30), gate.entered.notified())
        .await
        .unwrap();
    assert!(fixture.objects.lock().unwrap().is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM demo_s3_publications")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "uploading",
        "the durable marker precedes the in-flight PUT"
    );
    publisher.start_kill().unwrap();
    let killed = publisher_output(publisher, Duration::from_secs(10)).await;
    assert!(!killed.status.success());
    // Wait for the killed process's session to close, rather than merely testing
    // rejection by a lock that its database backend has not released yet.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let locked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND database=(SELECT oid FROM pg_database WHERE datname=current_database()) AND granted)",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if !locked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let restart = spawn_publisher(fixture.command(&pool, 1, 100).await);
    let failed = publisher_output(restart, Duration::from_secs(30)).await;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("cannot be verified"));
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    assert!(fixture.objects.lock().unwrap().is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM demo_s3_publications")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "uploading"
    );

    gate.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(10), gate.committed.notified())
        .await
        .unwrap();
    let content: String = sqlx::query_scalar("SELECT content_csv FROM demo_s3_publications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        fixture.objects.lock().unwrap().values().next().unwrap(),
        content.as_bytes()
    );
    let recovery = spawn_publisher(fixture.command(&pool, 1, 100).await);
    let recovered = publisher_output(recovery, Duration::from_secs(30)).await;
    assert_eq!(reports(&recovered)[0]["outcome"], "recovered");
    assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM demo_s3_publications")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "published"
    );
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires PostgreSQL database"]
async fn unreadable_remote_never_rewrites_published_or_uncertain_receipts_or_logs_secrets() {
    for ambiguous in [false, true] {
        let pool = setup_pool("daily_publish_unreadable").await;
        plans(&pool).await;
        let fixture = Fixture::new().await;
        if ambiguous {
            fixture.failure.store(2, Ordering::SeqCst);
            assert!(!fixture.run(&pool, 1, 100).await.status.success());
        } else {
            let _ = reports(&fixture.run(&pool, 1, 100).await);
        }
        fixture.failure.store(3, Ordering::SeqCst);
        let result = fixture.run(&pool, 1, 100).await;
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains(SECRET));
        assert!(!String::from_utf8_lossy(&result.stderr).contains(ACCESS));
        assert_eq!(fixture.puts.load(Ordering::SeqCst), 1);
        let state: String = sqlx::query_scalar("SELECT state FROM demo_s3_publications")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(state, if ambiguous { "uploading" } else { "published" });
        pool.close().await;
    }
}

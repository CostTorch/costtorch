//! CLI financial-ingestion outcomes must be honest and machine-readable.

use std::process::{Command, Output};

use costtorch_test_utils::setup_pool;
use serde_json::Value;
use sqlx::PgPool;

async fn attempt(pool: &PgPool, csv: &str, allow_rejected: bool) -> Output {
    attempt_encoded(pool, csv.as_bytes(), "csv", allow_rejected).await
}

async fn attempt_encoded(
    pool: &PgPool,
    bytes: &[u8],
    extension: &str,
    allow_rejected: bool,
) -> Output {
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(pool)
        .await
        .unwrap();
    let url = costtorch_test_utils::test_database_url(&database);
    let path = std::env::temp_dir().join(format!("{database}.{extension}"));
    std::fs::write(&path, bytes).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_costtorch"));
    let _ = command
        .env("DATABASE_URL", url)
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .args(["ingest", "--json"])
        .arg(&path);
    if allow_rejected {
        let _ = command.arg("--allow-rejected");
    }
    let output = command.output().unwrap();
    std::fs::remove_file(path).unwrap();
    output
}

const HEADER: &str = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,EffectiveCost,BilledCost\n";
const BAD: &str = "CLIReview,account,USD,2024-09-01,2024-10-01,not-a-decimal,1\n";
const GOOD: &str = "CLIReview,account,USD,2024-09-01,2024-10-01,12.34,12.34\n";

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn concatenated_gzip_json_lines_ingest_all_members_with_one_decoded_budget() {
    use std::io::{Read, Write};

    let pool = setup_pool("cli_focus_gzip_members").await;
    let first = concat!(
        "{\"ServiceProviderName\":\"Vercel\",\"BillingAccountId\":\"gzip-members-account\",",
        "\"BillingCurrency\":\"USD\",\"BillingPeriodStart\":\"2024-09-01\",",
        "\"BillingPeriodEnd\":\"2024-10-01\",\"EffectiveCost\":12.34,\"BilledCost\":12.34}\n"
    );
    let second = first.replace("12.34", "56.78");
    let mut compressed = Vec::new();
    for record in [first, second.as_str()] {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(record.as_bytes()).unwrap();
        compressed.extend(encoder.finish().unwrap());
    }
    let output = attempt_encoded(&pool, &compressed, "jsonl.gz", false).await;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["outcome"], "complete");
    assert_eq!(report["records_total"], 2);
    assert_eq!(report["records_ingested"], 2);

    // The limit applies to the complete decoded stream, not separately to each member.
    let mut oversized_member =
        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let copied = std::io::copy(
        &mut std::io::repeat(b' ').take(64 * 1024 * 1024),
        &mut oversized_member,
    )
    .unwrap();
    assert_eq!(copied, 64 * 1024 * 1024);
    compressed.extend(oversized_member.finish().unwrap());
    let output = attempt_encoded(&pool, &compressed, "jsonl.gz", false).await;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("64 MiB"));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["records_ingested"], 0);

    let (count, cost): (i64, String) = sqlx::query_as(
        "SELECT COUNT(*), SUM(billed_cost)::text FROM cost_lines WHERE billing_account_id = 'gzip-members-account'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 2);
    assert_eq!(cost, "69.12");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn focus_json_lines_and_gzip_keep_exact_money_and_share_replay_identity() {
    use std::io::Write;

    let pool = setup_pool("cli_focus_json_lines").await;
    let jsonl = concat!(
        "{\"ServiceProviderName\":\"Vercel\",\"BillingAccountId\":\"jsonl-account\",",
        "\"BillingCurrency\":\"USD\",\"BillingPeriodStart\":\"2024-09-01\",",
        "\"BillingPeriodEnd\":\"2024-10-01\",\"EffectiveCost\":9007199254740993.123,",
        "\"BilledCost\":9007199254740993.123,\"Tags\":{\"team\":\"finops\"}}\n"
    );
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(jsonl.as_bytes()).unwrap();
    let compressed = gzip.finish().unwrap();
    for (index, extension) in ["jsonl", "ndjson", "jsonl.gz", "ndjson.gz"]
        .iter()
        .enumerate()
    {
        let bytes = if std::path::Path::new(extension)
            .extension()
            .is_some_and(|ext| ext == "gz")
        {
            &compressed
        } else {
            jsonl.as_bytes()
        };
        let output = attempt_encoded(&pool, bytes, extension, false).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["outcome"], "complete");
        assert_eq!(report["records_ingested"], usize::from(index == 0));
    }
    let (count, cost): (i64, String) = sqlx::query_as(
        "SELECT COUNT(*), SUM(billed_cost)::text FROM cost_lines WHERE billing_account_id = 'jsonl-account'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
    assert_eq!(cost, "9007199254740993.123");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn wholly_rejected_file_is_not_success_and_json_stdout_is_clean() {
    let pool = setup_pool("cli_rejected_outcome").await;
    let csv = format!("{HEADER}{BAD}");
    let output = attempt(&pool, &csv, false).await;
    assert!(!output.status.success());
    assert!(
        !output.stdout.is_empty(),
        "CLI stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value =
        serde_json::from_slice(&output.stdout).expect("stdout contains only the JSON report");
    assert_eq!(report["outcome"], "rejected");
    assert_eq!(report["records_rejected"], 1);
    assert_eq!(report["records_ingested"], 0);
    assert!(
        !report["files"][0]["result"]["issues"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!String::from_utf8_lossy(&output.stderr).contains("Ingestion complete"));
    let explicit = attempt(&pool, &csv, true).await;
    assert!(
        explicit.status.success(),
        "{}",
        String::from_utf8_lossy(&explicit.stderr)
    );
    let report: Value = serde_json::from_slice(&explicit.stdout).unwrap();
    assert_eq!(report["outcome"], "rejected");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn partial_ingestion_reports_committed_rows_and_rejections() {
    let pool = setup_pool("cli_partial_outcome").await;
    let output = attempt(&pool, &format!("{HEADER}{GOOD}{BAD}"), false).await;
    assert!(!output.status.success());
    assert!(
        !output.stdout.is_empty(),
        "CLI stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON report");
    assert_eq!(report["outcome"], "partial");
    assert_eq!(report["records_ingested"], 1);
    assert_eq!(report["records_rejected"], 1);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        count, 1,
        "accepted rows are committed, not silently rolled back"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn later_file_failure_reports_earlier_committed_work() {
    let pool = setup_pool("cli_later_file_failure").await;
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    let directory = std::env::temp_dir().join(&database);
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("a.csv"), format!("{HEADER}{GOOD}")).unwrap();
    std::fs::write(directory.join("z.csv.gz"), "not a gzip stream").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_costtorch"))
        .env(
            "DATABASE_URL",
            costtorch_test_utils::test_database_url(&database),
        )
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
        .args(["ingest", "--json"])
        .arg(&directory)
        .output()
        .unwrap();
    std::fs::remove_dir_all(directory).unwrap();
    assert!(!output.status.success());
    let report: Value =
        serde_json::from_slice(&output.stdout).expect("fatal error still reports committed work");
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["records_ingested"], 1);
    assert_eq!(report["files"].as_array().unwrap().len(), 2);
    assert!(report["files"][1]["error"].is_string());
}

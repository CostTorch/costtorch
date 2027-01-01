//! End-to-end integration tests for the COPY FROM + staging ingestion pipeline.
//!
//! Requires a running `PostgreSQL` instance. Set `DATABASE_URL` to connect.
//! Default: `postgres://costtorch:costtorch@localhost:5433/costtorch_test`
//!
//! Each test uses a transaction that rolls back in a per-binary test database.
//!
//! Tests cover:
//! - Standard FOCUS 1.0 ingestion (AWS, Azure) with `BillingAccountId`
//! - Missing account-scope rejection and explicitly scoped FOCUS 1.3 provider ingestion
//! - Multi-provider mixed ingestion
//! - FOCUS 1.3 fields: commitment discounts, capacity reservations, allocation,
//!   host provider, sub-accounts, SKU price details
//! - Real data file ingestion (Vercel, Databricks samples)

use bigdecimal::BigDecimal;
use costtorch_ingest::pipeline::IngestionPipeline;
use costtorch_ingest::{ConformancePolicy, DeliveryMode, DeliveryOptions};

use costtorch_test_utils::fixtures::{BILLING_PERIODS_CSV, INVOICE_DETAILS_CSV};
use costtorch_test_utils::fixtures::{
    DATABRICKS_SAMPLE_CSV, VERCEL_SAMPLE_ACCOUNT, VERCEL_SAMPLE_CSV, scoped_vercel_sample_csv,
};
use costtorch_test_utils::test_pool;

async fn begin_test() -> sqlx::Transaction<'static, sqlx::Postgres> {
    test_pool().await.begin().await.expect("begin tx")
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn typed_focus_tags_preserve_scalar_types_and_exact_numbers_through_storage() {
    let tags = r#"{"env":"prod","enabled":true,"owner":null,"budget":9007199254740993.1234567890123456789}"#;
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer
        .write_record([
            "ProviderName",
            "BillingAccountId",
            "BillingCurrency",
            "BillingPeriodStart",
            "BillingPeriodEnd",
            "EffectiveCost",
            "BilledCost",
            "Tags",
        ])
        .unwrap();
    writer
        .write_record([
            "typed-tags",
            "tags-account",
            "USD",
            "2026-01-01T00:00:00Z",
            "2026-02-01T00:00:00Z",
            "1",
            "1",
            tags,
        ])
        .unwrap();
    let csv = String::from_utf8(writer.into_inner().unwrap()).unwrap();
    let parsed = costtorch_ingest::focus_csv::parse_focus_csv_from_string(&csv).unwrap();
    let expected: serde_json::Value = serde_json::from_str(tags).unwrap();
    assert_eq!(
        serde_json::to_value(&parsed.records[0].tags).unwrap(),
        expected
    );

    let mut transaction = begin_test().await;
    let result = IngestionPipeline::ingest_csv_on(&mut transaction, &csv)
        .await
        .unwrap();
    assert_eq!(result.records_ingested, 1);
    let stored: serde_json::Value =
        sqlx::query_scalar("SELECT tags FROM cost_lines WHERE provider_name = 'typed-tags'")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
    assert_eq!(stored, expected);
    transaction.rollback().await.unwrap();
}

// All e2e tests are marked #[ignore] to avoid running during `cargo test`
// without a database. Run with `cargo test -- --ignored` or via CI.

const AWS_AZURE_CSV: &str = include_str!("fixtures/aws_azure.csv");

fn create_invoice_link_cost_line(invoice_id: &str, invoice_detail_id: &str) -> String {
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "ProviderName",
        "BillingAccountId",
        "BillingCurrency",
        "BillingPeriodStart",
        "BillingPeriodEnd",
        "ChargeCategory",
        "ChargeFrequency",
        "EffectiveCost",
        "BilledCost",
        "ServiceName",
        "ResourceId",
        "ChargePeriodStart",
        "ChargePeriodEnd",
        "InvoiceId",
        "InvoiceDetailId",
    ])
    .unwrap();
    wtr.write_record([
        "AWS",
        "123456789012",
        "USD",
        "2026-04-01T00:00:00Z",
        "2026-05-01T00:00:00Z",
        "Usage",
        "Usage-Based",
        "10.50",
        "10.50",
        "Amazon EC2",
        "i-demo-closed-period",
        "2026-04-15T10:00:00Z",
        "2026-04-15T11:00:00Z",
        invoice_id,
        invoice_detail_id,
    ])
    .unwrap();
    String::from_utf8(wtr.into_inner().unwrap()).unwrap()
}

async fn count(conn: &mut sqlx::PgConnection, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(conn).await.unwrap()
}

async fn total_effective_cost(conn: &mut sqlx::PgConnection) -> BigDecimal {
    sqlx::query_scalar("SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// Seed the database with raw FOCUS CSV content via the real COPY → staging → production pipeline.
async fn seed_csv(
    conn: &mut sqlx::PgConnection,
    csv_content: &str,
) -> costtorch_ingest::IngestResult {
    IngestionPipeline::ingest_csv_on(conn, csv_content)
        .await
        .expect("seed failed")
}

// ═══════════════════════════════════════════════════════════════════════
// Original FOCUS 1.0 tests
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_copy_and_insert() {
    let mut tx = begin_test().await;

    let result = seed_csv(&mut tx, AWS_AZURE_CSV).await;

    assert_eq!(result.records_ingested, 2);
    assert_eq!(result.records_deduped, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_deduplication_is_idempotent() {
    let mut tx = begin_test().await;

    let result1 = seed_csv(&mut tx, AWS_AZURE_CSV).await;
    assert_eq!(result1.records_ingested, 2);

    let result2 = seed_csv(&mut tx, AWS_AZURE_CSV).await;
    assert_eq!(result2.records_ingested, 0);
    assert_eq!(result2.records_deduped, 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_closed_period_adds_invoice_links_to_existing_cost_line() {
    let mut tx = begin_test().await;

    let open = seed_csv(&mut tx, &create_invoice_link_cost_line("", "")).await;
    assert_eq!(open.records_ingested, 1);
    let original_id = open.delivery.expect("original delivery receipt").id;
    let replacement = DeliveryOptions {
        mode: DeliveryMode::Replace {
            delivery_id: original_id,
        },
        ..DeliveryOptions::default()
    };
    let closed_csv = create_invoice_link_cost_line("AWS-2026-04", "AWS-2026-04-Usage");
    let closed = IngestionPipeline::ingest_csv_on_with_delivery(
        &mut tx,
        &closed_csv,
        ConformancePolicy::Warn,
        &replacement,
    )
    .await
    .expect("replace open-period delivery");
    assert_eq!(closed.records_ingested, 1);

    let rows: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT invoice_id, invoice_detail_id FROM cost_lines \
         WHERE resource_id = 'i-demo-closed-period'",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![(
            Some("AWS-2026-04".to_string()),
            Some("AWS-2026-04-Usage".to_string()),
        )]
    );

    let retry = IngestionPipeline::ingest_csv_on_with_delivery(
        &mut tx,
        &closed_csv,
        ConformancePolicy::Warn,
        &replacement,
    )
    .await
    .expect("replay closed-period delivery");
    assert_eq!(retry.records_ingested, 0);
    assert_eq!(retry.records_deduped, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_query_inserted_data() {
    let mut tx = begin_test().await;

    let _result = seed_csv(&mut tx, AWS_AZURE_CSV).await;

    let aws_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE provider_name = 'AWS'",
    )
    .await;
    assert_eq!(aws_count, 1);

    let prod_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE tags->>'env' = 'prod'",
    )
    .await;
    assert_eq!(prod_count, 1);

    let compute_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE service_category = 'Compute'",
    )
    .await;
    assert_eq!(compute_count, 2);

    assert_eq!(
        total_effective_cost(&mut tx).await,
        "35.50".parse::<BigDecimal>().unwrap()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_bundled_multi_provider_sample() {
    // Replace obsolete optional AWS/Azure paths with the bundled mixed sample.
    let csv_content = costtorch_test_utils::fixtures::MULTI_PROVIDER_SAMPLE_CSV;
    let mut tx = begin_test().await;
    let result = seed_csv(&mut tx, csv_content).await;
    assert_eq!(result.records_total, 1_000);
    assert_eq!(result.records_ingested, 1_000);
    assert_eq!(result.records_rejected, 0);

    let counts: (i64, i64) =
        sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT provider_name) FROM cost_lines")
            .fetch_one(&mut *tx)
            .await
            .expect("count bundled sample");
    assert_eq!(counts, (1_000, 3));
}

// ═══════════════════════════════════════════════════════════════════════
// FOCUS 1.3 — Vercel (no BillingAccountId)
// ═══════════════════════════════════════════════════════════════════════

/// Minimal Vercel-style CSV: uses `ServiceProviderName` instead of `ProviderName`,
/// no `BillingAccountId` column at all.
/// Row 1: Vercel Build (Compute)
/// Row 2: Vercel AI Gateway (AI and Machine Learning)
/// Row 3: Vercel Postgres (Database) — Credit
const VERCEL_UNSCOPED_CSV: &str = include_str!("fixtures/vercel_unscoped.csv");

fn create_scoped_vercel_csv() -> String {
    costtorch_test_utils::fixtures::with_billing_account(VERCEL_UNSCOPED_CSV, "vercel-account")
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_vercel_ingestion_without_billing_account_id_is_rejected() {
    let mut tx = begin_test().await;
    let result = seed_csv(&mut tx, VERCEL_UNSCOPED_CSV).await;
    assert_eq!(result.records_ingested, 0);
    assert_eq!(result.records_rejected, 3);
    assert!(!result.delivery.expect("delivery receipt").active);
    let cost_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(&mut *tx)
        .await
        .expect("count active costs");
    assert_eq!(cost_count, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_vercel_deduplication_is_idempotent() {
    let mut tx = begin_test().await;

    let csv = create_scoped_vercel_csv();
    let r1 = seed_csv(&mut tx, &csv).await;
    assert_eq!(r1.records_ingested, 3);

    let r2 = seed_csv(&mut tx, &csv).await;
    assert_eq!(r2.records_ingested, 0);
    assert_eq!(r2.records_deduped, 3);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_vercel_data_integrity() {
    let mut tx = begin_test().await;

    let csv = create_scoped_vercel_csv();
    let _result = seed_csv(&mut tx, &csv).await;

    // Verify total effective cost: 91.08 + 147.32 + 50.00 = 288.40
    assert_eq!(
        total_effective_cost(&mut tx).await,
        "288.40".parse::<BigDecimal>().unwrap()
    );

    // Verify charge_category filter works
    let credits: (BigDecimal,) = sqlx::query_as(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines WHERE charge_category = 'Credit'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(credits.0, "50.00".parse::<BigDecimal>().unwrap());

    // Verify tags were parsed correctly
    let prod_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE tags->>'env' = 'prod'",
    )
    .await;
    assert_eq!(prod_count, 2); // Vercel Build + Vercel Postgres

    // Verify charge_period was populated (Vercel provides ChargePeriodStart/End)
    let charge_period = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE charge_period_start IS NOT NULL",
    )
    .await;
    assert_eq!(charge_period, 3);
}

// ═══════════════════════════════════════════════════════════════════════
// FOCUS 1.3 — Databricks (HostProviderName, SubAccounts, SkuPriceDetails)
// ═══════════════════════════════════════════════════════════════════════

/// Minimal Databricks-style CSV with v1.3 fields.
/// Row 1: Databricks Interactive on AWS
/// Row 2: Databricks Storage on Azure
const DATABRICKS_CSV: &str = include_str!("fixtures/databricks.csv");

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_databricks_ingestion_with_v13_fields() {
    let mut tx = begin_test().await;

    let result = seed_csv(&mut tx, DATABRICKS_CSV).await;
    assert_eq!(result.records_ingested, 2);

    // Verify host_provider_name
    let host: (String,) =
        sqlx::query_as("SELECT host_provider_name FROM cost_lines WHERE resource_id = 'cl-001'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(host.0, "Amazon Web Services");

    // Verify sub_account_name
    let sub: (String,) =
        sqlx::query_as("SELECT sub_account_name FROM cost_lines WHERE resource_id = 'cl-001'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(sub.0, "dev-workspace");

    // Verify sku_price_details was parsed as JSON
    let details: (serde_json::Value,) =
        sqlx::query_as("SELECT sku_price_details FROM cost_lines WHERE resource_id = 'cl-001'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(details.0["x_photon_enabled"], "true");
    assert_eq!(details.0["x_serverless"], "false");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_databricks_multi_host_provider() {
    let mut tx = begin_test().await;

    let _result = seed_csv(&mut tx, DATABRICKS_CSV).await;

    // Verify we can filter by host provider
    let aws_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE host_provider_name = 'Amazon Web Services'",
    )
    .await;
    assert_eq!(aws_count, 1);

    let azure_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE host_provider_name = 'Microsoft Azure'",
    )
    .await;
    assert_eq!(azure_count, 1);

    // Verify total cost
    assert_eq!(
        total_effective_cost(&mut tx).await,
        "92.73".parse::<BigDecimal>().unwrap()
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Multi-provider mixed ingestion
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_multi_provider_ingestion() {
    let mut tx = begin_test().await;

    // Ingest AWS/Azure data first
    let r1 = seed_csv(&mut tx, AWS_AZURE_CSV).await;
    assert_eq!(r1.records_ingested, 2);

    // Ingest Vercel data (different column set)
    let csv2 = create_scoped_vercel_csv();
    let r2 = seed_csv(&mut tx, &csv2).await;
    assert_eq!(r2.records_ingested, 3);

    // Ingest Databricks data (yet another column set)
    let r3 = seed_csv(&mut tx, DATABRICKS_CSV).await;
    assert_eq!(r3.records_ingested, 2);

    // Total: 7 rows across 4 providers
    let total = count(&mut tx, "SELECT COUNT(*) FROM cost_lines").await;
    assert_eq!(total, 7);

    // Verify distinct providers
    let providers: Vec<(String,)> =
        sqlx::query_as("SELECT DISTINCT provider_name FROM cost_lines ORDER BY provider_name")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    let names: Vec<&str> = providers.iter().map(|(s,)| s.as_str()).collect();
    assert_eq!(names, vec!["AWS", "Azure", "Databricks", "Vercel"]);

    // Total cost: AWS(10.50) + Azure(25.00) + Vercel(91.08+147.32+50.00) + Databricks(68.22+24.51)
    //           = 35.50 + 288.40 + 92.73 = 416.63
    assert_eq!(
        total_effective_cost(&mut tx).await,
        "416.63".parse::<BigDecimal>().unwrap()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_multi_provider_dedup_does_not_cross_contaminate() {
    let mut tx = begin_test().await;

    // Ingest Vercel data twice — second time should dedupe
    let csv = create_scoped_vercel_csv();
    let r1 = seed_csv(&mut tx, &csv).await;
    assert_eq!(r1.records_ingested, 3);

    let r2 = seed_csv(&mut tx, &csv).await;
    assert_eq!(r2.records_ingested, 0);
    assert_eq!(r2.records_deduped, 3);

    // Now ingest Databricks — should not be affected by Vercel dedup
    let r3 = seed_csv(&mut tx, DATABRICKS_CSV).await;
    assert_eq!(r3.records_ingested, 2);
}

// ═══════════════════════════════════════════════════════════════════════
// Real data file ingestion tests
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_real_vercel_sample_rejects_missing_account_scope() {
    let mut tx = begin_test().await;
    let result = seed_csv(&mut tx, VERCEL_SAMPLE_CSV).await;
    assert_eq!(result.records_total, 2_000);
    assert_eq!(result.records_ingested, 0);
    assert_eq!(result.records_deduped, 0);
    assert_eq!(result.records_rejected, 2_000);
    assert_eq!(
        result
            .issues
            .iter()
            .filter(|issue| {
                issue.column == "BillingAccountId"
                    && issue.reason == "missing explicit delivery scope"
            })
            .count(),
        2_000
    );
    let receipt = result.delivery.expect("rejected delivery receipt");
    assert!(!receipt.active);
    assert!(!receipt.replayed);
    let active_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(&mut *tx)
        .await
        .expect("no invented account scope");
    assert_eq!(active_count, 0);

    let archived: (String, i64) = sqlx::query_as(
        "SELECT raw_csv, (SELECT COUNT(*) FROM ingestion_source_rows \
         WHERE delivery_id = $1 AND outcome = 'rejected' AND normalized_record IS NULL) \
         FROM ingestion_deliveries WHERE id = $1",
    )
    .bind(receipt.id)
    .fetch_one(&mut *tx)
    .await
    .expect("rejected input remains auditable");
    assert_eq!(archived, (VERCEL_SAMPLE_CSV.to_string(), 2_000));

    let replay = seed_csv(&mut tx, VERCEL_SAMPLE_CSV).await;
    assert_eq!(replay.records_ingested, 0);
    assert_eq!(replay.records_deduped, 0);
    assert_eq!(replay.records_rejected, 2_000);
    let replay_receipt = replay.delivery.expect("replayed rejection receipt");
    assert_eq!(replay_receipt.id, receipt.id);
    assert!(replay_receipt.replayed);
    assert!(!replay_receipt.active);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_scoped_vercel_sample_preserves_explicit_account_and_provenance() {
    let mut tx = begin_test().await;
    let csv_content = scoped_vercel_sample_csv();
    let result = seed_csv(&mut tx, &csv_content).await;
    assert_eq!(result.records_total, 2_000);
    assert_eq!(result.records_ingested, 2_000);
    assert_eq!(result.records_rejected, 0);
    let receipt = result.delivery.expect("scoped delivery receipt");
    assert!(receipt.active);
    let linked: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cost_lines active \
         JOIN ingestion_source_rows archived ON archived.id = active.source_row_id \
         WHERE archived.delivery_id = $1 AND active.provider_name = 'Vercel' \
         AND active.billing_account_id = $2 AND archived.normalized_record = to_jsonb(active)",
    )
    .bind(receipt.id)
    .bind(VERCEL_SAMPLE_ACCOUNT)
    .fetch_one(&mut *tx)
    .await
    .expect("explicit account and exact provenance snapshots");
    assert_eq!(linked, 2_000);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_real_databricks_sample() {
    let mut tx = begin_test().await;
    let result = seed_csv(&mut tx, DATABRICKS_SAMPLE_CSV).await;
    assert!(
        result.records_ingested > 0,
        "Databricks sample should ingest records"
    );

    // Verify host_provider_name is populated
    let with_host = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE host_provider_name IS NOT NULL",
    )
    .await;
    assert_eq!(with_host, result.records_ingested.cast_signed());

    // Verify sub_account_name is populated
    let with_sub = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE sub_account_name IS NOT NULL",
    )
    .await;
    assert_eq!(with_sub, result.records_ingested.cast_signed());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_scoped_vercel_and_databricks_cross_ingestion() {
    let mut tx = begin_test().await;
    let vercel_csv = scoped_vercel_sample_csv();
    let r1 = seed_csv(&mut tx, &vercel_csv).await;
    let r2 = seed_csv(&mut tx, DATABRICKS_SAMPLE_CSV).await;

    assert!(r1.records_ingested > 0);
    assert!(r2.records_ingested > 0);

    // Total rows should be sum of both
    let total = count(&mut tx, "SELECT COUNT(*) FROM cost_lines").await;
    assert_eq!(
        total,
        (r1.records_ingested + r2.records_ingested).cast_signed()
    );

    // Verify distinct providers
    let providers: Vec<(String,)> =
        sqlx::query_as("SELECT DISTINCT provider_name FROM cost_lines ORDER BY provider_name")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    let names: Vec<&str> = providers.iter().map(|(s,)| s.as_str()).collect();
    assert!(names.contains(&"Databricks"));
    assert!(names.contains(&"Vercel"));
}

// ═══════════════════════════════════════════════════════════════════════
// FOCUS 1.3 — Commitment discounts, capacity reservations, allocation
// ═══════════════════════════════════════════════════════════════════════

/// CSV with commitment discount data (Reserved Instances, Savings Plans).
/// Row 1: AWS Reserved Instance usage
/// Row 2: AWS Savings Plan
/// Row 3: AWS on-demand (no commitment)
const COMMITMENT_DISCOUNTS_CSV: &str = include_str!("fixtures/commitment_discounts.csv");

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_commitment_discount_ingestion() {
    let mut tx = begin_test().await;

    let result = seed_csv(&mut tx, COMMITMENT_DISCOUNTS_CSV).await;
    assert_eq!(result.records_ingested, 3);

    // Verify commitment fields were stored
    let ri: (String, String, String) = sqlx::query_as(
        "SELECT commitment_discount_type, commitment_discount_category, commitment_discount_status \
         FROM cost_lines WHERE resource_id = 'i-ri-001'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(ri.0, "Reserved Instance");
    assert_eq!(ri.1, "Committed");
    assert_eq!(ri.2, "Active");

    // Verify commitment_discount_quantity
    let qty: (BigDecimal,) = sqlx::query_as(
        "SELECT commitment_discount_quantity FROM cost_lines WHERE resource_id = 'i-ri-001'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(qty.0, "730".parse::<BigDecimal>().unwrap());

    // Verify on-demand row has NULL commitment fields
    let od_commit: (Option<String>,) = sqlx::query_as(
        "SELECT commitment_discount_id FROM cost_lines WHERE resource_id = 'i-od-001'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(od_commit.0.is_none());
}

/// CSV with capacity reservation and allocation data.
/// Row 1: Azure VM with utilized capacity reservation + proportional allocation
/// Row 2: Azure VM with unused capacity reservation (waste)
/// Row 3: Azure VM with utilized capacity reservation + even allocation
const CAPACITY_ALLOCATIONS_CSV: &str = include_str!("fixtures/capacity_allocations.csv");

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_capacity_reservation_ingestion() {
    let mut tx = begin_test().await;

    let result = seed_csv(&mut tx, CAPACITY_ALLOCATIONS_CSV).await;
    assert_eq!(result.records_ingested, 3);

    // Both reservations are utilized; verify the mapping independently of insertion order.
    let utilized: Vec<(String, String)> = sqlx::query_as(
        "SELECT resource_id, capacity_reservation_name FROM cost_lines \
         WHERE capacity_reservation_status = 'Utilized' ORDER BY resource_id",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        utilized,
        [
            ("/vm-001".to_owned(), "Prod East Capacity".to_owned()),
            ("/vm-002".to_owned(), "Prod WE Capacity".to_owned()),
        ]
    );

    // Verify unused reservation
    let unused_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE capacity_reservation_status = 'Unused'",
    )
    .await;
    assert_eq!(unused_count, 1);

    // Verify waste cost
    let waste: (BigDecimal,) = sqlx::query_as(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines \
         WHERE capacity_reservation_status = 'Unused'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(waste.0, "80.00".parse::<BigDecimal>().unwrap());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_allocation_ingestion() {
    let mut tx = begin_test().await;

    let _result = seed_csv(&mut tx, CAPACITY_ALLOCATIONS_CSV).await;

    let allocated: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT allocated_resource_id, allocated_resource_name, allocated_method_id \
         FROM cost_lines WHERE allocated_resource_id IS NOT NULL ORDER BY allocated_resource_id",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        allocated,
        [
            (
                "alloc-001".into(),
                "Web Frontend".into(),
                "proportional".into()
            ),
            ("alloc-002".into(), "API Backend".into(), "even".into()),
        ]
    );

    let unallocated = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines WHERE allocated_resource_id IS NULL",
    )
    .await;
    assert_eq!(unallocated, 1); // row 2 (unused capres)

    // Allocated cost: 120 + 100 = 220
    let alloc_cost: (BigDecimal,) = sqlx::query_as(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines \
         WHERE allocated_resource_id IS NOT NULL",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(alloc_cost.0, "220.00".parse::<BigDecimal>().unwrap());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_combined_commitment_and_allocation() {
    let mut tx = begin_test().await;

    // Ingest commitment data
    let r1 = seed_csv(&mut tx, COMMITMENT_DISCOUNTS_CSV).await;
    assert_eq!(r1.records_ingested, 3);

    // Ingest allocation data
    let r2 = seed_csv(&mut tx, CAPACITY_ALLOCATIONS_CSV).await;
    assert_eq!(r2.records_ingested, 3);

    // Total: 6 rows
    let total = count(&mut tx, "SELECT COUNT(*) FROM cost_lines").await;
    assert_eq!(total, 6);

    // Total cost: 85.50 + 200 + 300 + 120 + 80 + 100 = 885.50
    assert_eq!(
        total_effective_cost(&mut tx).await,
        "885.50".parse::<BigDecimal>().unwrap()
    );

    // Verify we can query committed AND allocated simultaneously
    let committed_allocated = count(
        &mut tx,
        "SELECT COUNT(*) FROM cost_lines \
         WHERE commitment_discount_category = 'Committed' \
         AND allocated_resource_id IS NOT NULL",
    )
    .await;
    // No rows have both commitment and allocation in our test data
    assert_eq!(committed_allocated, 0);
}

// ═══════════════════════════════════════════════════════════════════════
// FOCUS 1.4 — Billing Periods
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_billing_period_ingestion() {
    let mut tx = begin_test().await;

    let result = seed_csv(&mut tx, BILLING_PERIODS_CSV).await;

    assert_eq!(result.records_ingested, 3);
    assert_eq!(result.records_deduped, 0);

    // Verify data integrity
    let open_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM billing_periods WHERE billing_period_status = 'Open'",
    )
    .await;
    assert_eq!(open_count, 1);

    let closed_count = count(
        &mut tx,
        "SELECT COUNT(*) FROM billing_periods WHERE billing_period_status = 'Closed'",
    )
    .await;
    assert_eq!(closed_count, 2);

    // Verify issuer names
    let aws: (String,) = sqlx::query_as(
        "SELECT invoice_issuer_name FROM billing_periods WHERE billing_period_status = 'Open'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(aws.0, "Amazon Web Services");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_billing_period_deduplication() {
    let mut tx = begin_test().await;

    let r1 = seed_csv(&mut tx, BILLING_PERIODS_CSV).await;
    assert_eq!(r1.records_ingested, 3);

    let r2 = seed_csv(&mut tx, BILLING_PERIODS_CSV).await;
    assert_eq!(r2.records_ingested, 0);
    assert_eq!(r2.records_deduped, 3);

    // Total still 3
    let total = count(&mut tx, "SELECT COUNT(*) FROM billing_periods").await;
    assert_eq!(total, 3);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_billing_period_open_to_closed_updates_in_place() {
    let mut tx = begin_test().await;

    let open = "BillingPeriodStart,BillingPeriodEnd,BillingPeriodStatus,BillingPeriodCreated,BillingPeriodLastUpdated,InvoiceIssuerName\n\
2026-04-01T00:00:00Z,2026-05-01T00:00:00Z,Open,2026-04-01T00:00:00Z,2026-04-30T20:00:00Z,Amazon Web Services\n";
    let closed = "BillingPeriodStart,BillingPeriodEnd,BillingPeriodStatus,BillingPeriodCreated,BillingPeriodLastUpdated,InvoiceIssuerName\n\
2026-04-01T00:00:00Z,2026-05-01T00:00:00Z,Closed,2026-04-01T00:00:00Z,2026-05-01T08:00:00Z,Amazon Web Services\n";

    let first = seed_csv(&mut tx, open).await;
    assert_eq!(first.records_ingested, 1);
    let second = seed_csv(&mut tx, closed).await;
    assert_eq!(second.records_ingested, 1);

    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT billing_period_status FROM billing_periods \
         WHERE billing_period_start = '2026-04-01' \
           AND invoice_issuer_name = 'Amazon Web Services'",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(rows, vec![("Closed".to_string(),)]);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_billing_period_does_not_affect_cost_lines() {
    let mut tx = begin_test().await;

    // Ingest cost lines first
    let r1 = seed_csv(&mut tx, AWS_AZURE_CSV).await;
    assert_eq!(r1.records_ingested, 2);

    // Ingest billing periods — should go to different table
    let r2 = seed_csv(&mut tx, BILLING_PERIODS_CSV).await;
    assert_eq!(r2.records_ingested, 3);

    // Verify isolation
    let cost_count = count(&mut tx, "SELECT COUNT(*) FROM cost_lines").await;
    assert_eq!(cost_count, 2);

    let bp_count = count(&mut tx, "SELECT COUNT(*) FROM billing_periods").await;
    assert_eq!(bp_count, 3);
}

// ═══════════════════════════════════════════════════════════════════════
// FOCUS 1.4 — Invoice Details
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_invoice_detail_ingestion() {
    let mut tx = begin_test().await;

    let result = seed_csv(&mut tx, INVOICE_DETAILS_CSV).await;

    assert_eq!(result.records_ingested, 2);
    assert_eq!(result.records_deduped, 0);

    // Verify data
    let total_cost: (BigDecimal,) =
        sqlx::query_as("SELECT COALESCE(SUM(billed_cost), 0) FROM invoice_details")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(total_cost.0, "2140.50".parse::<BigDecimal>().unwrap());

    // Verify issuer
    let issuers: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT invoice_issuer_name FROM invoice_details ORDER BY invoice_issuer_name",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(issuers.len(), 2);
    assert_eq!(issuers[0].0, "Amazon Web Services");
    assert_eq!(issuers[1].0, "Microsoft Azure");

    // Verify purchase order
    let po: (Option<String>,) = sqlx::query_as(
        "SELECT purchase_order_number FROM invoice_details WHERE invoice_detail_id = 'INV-DET-001'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(po.0.as_deref(), Some("PO-98765"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_invoice_detail_deduplication() {
    let mut tx = begin_test().await;

    let r1 = seed_csv(&mut tx, INVOICE_DETAILS_CSV).await;
    assert_eq!(r1.records_ingested, 2);

    let r2 = seed_csv(&mut tx, INVOICE_DETAILS_CSV).await;
    assert_eq!(r2.records_ingested, 0);
    assert_eq!(r2.records_deduped, 2);
}

// ═══════════════════════════════════════════════════════════════════════
// FOCUS 1.4 — Contract Commitments
// ═══════════════════════════════════════════════════════════════════════

/// Historical CostTorch commitment shape, retained as a compatibility fixture.
/// Official FOCUS 1.3 uses `ContractCommitmentCost` and contract periods instead.
/// Row 1: AWS Reserved Instance
/// Row 2: Azure Savings Plan
const LEGACY_COMMITMENTS_CSV: &str = include_str!("fixtures/legacy_commitments.csv");

/// Contract Commitment CSV with v1.4 additional columns.
const CONTRACT_COMMITMENTS_V14_CSV: &str = include_str!("fixtures/contract_commitments_v14.csv");

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_contract_commitment_ingestion() {
    let mut tx = begin_test().await;

    let result = seed_csv(&mut tx, LEGACY_COMMITMENTS_CSV).await;

    assert_eq!(result.records_ingested, 2);
    assert_eq!(result.records_deduped, 0);

    // Verify total commitment cost
    let total: (BigDecimal,) =
        sqlx::query_as("SELECT COALESCE(SUM(commitment_cost), 0) FROM contract_commitments")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(total.0, "800.00".parse::<BigDecimal>().unwrap());

    // Verify provider_name (from ProviderName column)
    let providers: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT provider_name FROM contract_commitments ORDER BY provider_name",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(providers.len(), 2);
    assert_eq!(providers[0].0, "AWS");
    assert_eq!(providers[1].0, "Azure");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_contract_commitment_deduplication() {
    let mut tx = begin_test().await;

    let r1 = seed_csv(&mut tx, LEGACY_COMMITMENTS_CSV).await;
    assert_eq!(r1.records_ingested, 2);

    let r2 = seed_csv(&mut tx, LEGACY_COMMITMENTS_CSV).await;
    assert_eq!(r2.records_ingested, 0);
    assert_eq!(r2.records_deduped, 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_contract_commitment_v14_columns() {
    let mut tx = begin_test().await;

    let result = seed_csv(&mut tx, CONTRACT_COMMITMENTS_V14_CSV).await;

    assert_eq!(result.records_ingested, 1);

    // Verify v1.4 fields
    let row: (String, String, serde_json::Value) = sqlx::query_as(
        "SELECT contract_commitment_lifecycle_status, service_provider_name, \
         contract_commitment_applicability \
         FROM contract_commitments WHERE contract_commitment_id = 'RI-COMPUTE-3YR-001'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(row.0, "Active");
    assert_eq!(row.1, "AWS"); // ServiceProviderName
    assert_eq!(row.2["scope"], "Regional");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_contract_commitment_service_provider_coalesce() {
    let mut tx = begin_test().await;

    // v1.4 CSV: has ServiceProviderName but empty ProviderName
    let _result = seed_csv(&mut tx, CONTRACT_COMMITMENTS_V14_CSV).await;

    // provider_name should use ServiceProviderName when ProviderName is empty
    let provider: (String,) =
        sqlx::query_as("SELECT provider_name FROM contract_commitments LIMIT 1")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(provider.0, "AWS"); // from ServiceProviderName via COALESCE
}

// ═══════════════════════════════════════════════════════════════════════
// Cross-dataset integration
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_multi_dataset_ingestion() {
    let mut tx = begin_test().await;

    // Ingest cost lines
    let r1 = seed_csv(&mut tx, AWS_AZURE_CSV).await;
    assert_eq!(r1.records_ingested, 2);

    // Ingest billing periods
    let r2 = seed_csv(&mut tx, BILLING_PERIODS_CSV).await;
    assert_eq!(r2.records_ingested, 3);

    // Ingest invoice details
    let r3 = seed_csv(&mut tx, INVOICE_DETAILS_CSV).await;
    assert_eq!(r3.records_ingested, 2);

    // Ingest contract commitments
    let r4 = seed_csv(&mut tx, LEGACY_COMMITMENTS_CSV).await;
    assert_eq!(r4.records_ingested, 2);

    // Verify each table has the right count
    let cost_count = count(&mut tx, "SELECT COUNT(*) FROM cost_lines").await;
    assert_eq!(cost_count, 2);

    let bp_count = count(&mut tx, "SELECT COUNT(*) FROM billing_periods").await;
    assert_eq!(bp_count, 3);

    let inv_count = count(&mut tx, "SELECT COUNT(*) FROM invoice_details").await;
    assert_eq!(inv_count, 2);

    let cc_count = count(&mut tx, "SELECT COUNT(*) FROM contract_commitments").await;
    assert_eq!(cc_count, 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_e2e_cost_lines_link_to_invoice_details() {
    let mut tx = begin_test().await;

    // Ingest cost lines with InvoiceDetailId (v1.4)
    let mut wtr = csv::Writer::from_writer(Vec::new());
    wtr.write_record([
        "ProviderName",
        "BillingAccountId",
        "BillingCurrency",
        "BillingPeriodStart",
        "BillingPeriodEnd",
        "ChargeCategory",
        "ChargeFrequency",
        "EffectiveCost",
        "BilledCost",
        "InvoiceDetailId",
    ])
    .unwrap();
    wtr.write_record([
        "AWS",
        "123456789012",
        "USD",
        "2026-04-01T00:00:00Z",
        "2026-05-01T00:00:00Z",
        "Usage",
        "Usage-Based",
        "100.00",
        "100.00",
        "INV-DET-001",
    ])
    .unwrap();
    let cost_csv = String::from_utf8(wtr.into_inner().unwrap()).unwrap();
    let r1 = seed_csv(&mut tx, &cost_csv).await;
    assert_eq!(r1.records_ingested, 1);

    // Ingest invoice details
    let r2 = seed_csv(&mut tx, INVOICE_DETAILS_CSV).await;
    assert_eq!(r2.records_ingested, 2);

    // Verify cross-dataset link
    let linked: (String,) = sqlx::query_as(
        "SELECT cl.invoice_detail_id \
         FROM cost_lines cl \
         WHERE cl.invoice_detail_id IS NOT NULL",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(linked.0, "INV-DET-001");

    // Verify the matching invoice detail exists
    let inv: (BigDecimal,) = sqlx::query_as(
        "SELECT id.billed_cost \
         FROM invoice_details id \
         WHERE id.invoice_detail_id = 'INV-DET-001'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(inv.0, "1250.00".parse::<BigDecimal>().unwrap());
}

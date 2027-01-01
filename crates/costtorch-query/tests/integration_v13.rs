//! Integration tests for FOCUS 1.3 features: commitment discounts, capacity reservations,
//! cost allocation, and custom dimensions across multi-provider data.
//!
//! Tests the full query pipeline: dimension resolution → SQL compilation → `PostgreSQL` execution.
//! Each fixture uses the COPY → staging → production ingestion pipeline with realistic FOCUS 1.3 data.
//!
//! Run the ignored database tests with:
//!
//! ```sh
//! DATABASE_URL=postgres://costtorch:costtorch@localhost:5433/costtorch_test \
//!   cargo test -p costtorch-query --test integration_v13 -- --ignored
//! ```

pub mod support;

use bigdecimal::BigDecimal;
use costtorch_core::dimension::{QuerySpec, RuleOp};
use costtorch_core::filter::{FilterOp, FilterTree};
use costtorch_ingest::pipeline::IngestionPipeline;
use costtorch_test_utils::fixtures::{
    CostLineRecord, DATABRICKS_SAMPLE_CSV, records_to_csv, scoped_vercel_sample_csv,
};
use costtorch_test_utils::helpers::*;
use costtorch_test_utils::setup_pool;
use serde_json::json;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use support::*;
use tokio::sync::OnceCell;

// Test infrastructure

fn cost_spec(dimensions: &[&str]) -> QuerySpec {
    QuerySpec {
        limit: 10,
        ..monthly_spec(APRIL_2026, dimensions, &["effective_cost"])
    }
}

/// Compare grouped spend with an independent sum over the entire fixture.
async fn assert_reconciles(conn: &mut PgConnection, rows: &[Row]) {
    let expected: BigDecimal =
        sqlx::query_scalar("SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines")
            .fetch_one(conn)
            .await
            .unwrap();
    assert_eq!(total_cost(rows), expected, "grouped spend: {rows:?}");
}

fn commitment_type() -> costtorch_core::dimension::Dimension {
    custom_dim(
        "commitment_type",
        vec![
            when(
                "Reserved Instance",
                "commitment_discount_type",
                RuleOp::Eq,
                "Reserved Instance",
            ),
            when(
                "Savings Plan",
                "commitment_discount_type",
                RuleOp::Eq,
                "Savings Plan",
            ),
        ],
        "On-Demand",
    )
}

/// Comprehensive FOCUS 1.3 dataset with 9 rows:
/// - AWS with Reserved Instances and Savings Plans
/// - Azure with Capacity Reservations and Allocation
/// - Databricks with `HostProviderName`, `SubAccounts`, `SkuPriceDetails`
///
/// | # | Provider    | Service          | CommitmentType  | CapResStatus | AllocatedResource | EffCost |
/// |---|-------------|------------------|-----------------|-------------|--------------------|---------|
/// | 1 | AWS         | Amazon EC2       | Reserved Inst.  |             |                    |  85.50  |
/// | 2 | AWS         | Amazon EC2       | Savings Plan    |             |                    | 200.00  |
/// | 3 | AWS         | Amazon EC2       | (none)          |             |                    | 300.00  |
/// | 4 | AWS         | Amazon RDS       | (none)          |             |                    | 150.00  |
/// | 5 | Azure       | Virtual Machines | (none)          | Utilized    | vm-prod-web        | 120.00  |
/// | 6 | Azure       | Virtual Machines | (none)          | Unused      |                    |  80.00  |
/// | 7 | Azure       | Virtual Machines | (none)          | Utilized    | vm-prod-api        | 100.00  |
/// | 8 | Databricks  | INTERACTIVE      | (none)          |             |                    |  68.22  |
/// | 9 | Databricks  | DEFAULT_STORAGE  | (none)          |             |                    |  24.51  |
fn create_v13_rich_csv() -> String {
    let usage = || {
        CostLineRecord::new()
            .charge_period("2026-04-01 00:00:00", "2026-05-01 00:00:00")
            .charge_category("Usage")
            .charge_frequency("Usage-Based")
    };
    let aws = || {
        usage()
            .provider("AWS")
            .account("aws-prod")
            .account_name("AWS Production")
    };
    let azure = || {
        usage()
            .provider("Azure")
            .account("az-prod")
            .account_name("Azure Production")
            .service("Virtual Machines")
            .service_category("Compute")
    };

    records_to_csv(&[
        // Row 1: AWS RI usage
        aws()
            .effective_cost("85.50")
            .effective_unit_price("0.11712")
            .billed_cost("85.50")
            .service("Amazon EC2")
            .service_category("Compute")
            .region("us-east-1")
            .region_name("US East (N. Virginia)")
            .resource_id("i-ri-001")
            .resource_name("ri-instance-01")
            .resource_type("t3.micro")
            .commitment_id("RI-12345")
            .commitment_name("3yr Compute RI")
            .commitment_type("Reserved Instance")
            .commitment_category("Committed")
            .commitment_status("Active")
            .commitment_quantity("730")
            .commitment_unit("Hours")
            .tags(r#"{"env": "prod", "team": "platform"}"#),
        // Row 2: AWS Savings Plan purchase
        aws()
            .charge_category("Purchase")
            .charge_frequency("Recurring")
            .effective_cost("200.00")
            .effective_unit_price("2.00")
            .billed_cost("200.00")
            .service("Amazon EC2")
            .service_category("Compute")
            .region("us-east-1")
            .region_name("US East (N. Virginia)")
            .commitment_id("SP-67890")
            .commitment_name("1yr Compute SP")
            .commitment_type("Savings Plan")
            .commitment_category("Committed")
            .commitment_status("Active")
            .commitment_quantity("100")
            .commitment_unit("USD/Hour")
            .tags(r#"{"env": "prod", "team": "infra"}"#),
        // Row 3: AWS on-demand (no commitment)
        aws()
            .effective_cost("300.00")
            .effective_unit_price("0.04")
            .billed_cost("300.00")
            .service("Amazon EC2")
            .service_category("Compute")
            .region("eu-west-1")
            .region_name("EU (Ireland)")
            .resource_id("i-ondemand-001")
            .resource_name("ondemand-instance")
            .resource_type("m5.large")
            .tags(r#"{"env": "staging", "team": "backend"}"#),
        // Row 4: AWS RDS (no commitment, Database category)
        aws()
            .effective_cost("150.00")
            .effective_unit_price("0.205")
            .billed_cost("150.00")
            .service("Amazon RDS")
            .service_category("Database")
            .region("us-east-1")
            .region_name("US East (N. Virginia)")
            .resource_id("db-001")
            .resource_name("prod-database")
            .resource_type("db.r5.large")
            .tags(r#"{"env": "prod", "team": "data"}"#),
        // Row 5: Azure VM with utilized capacity reservation + proportional allocation
        azure()
            .effective_cost("120.00")
            .effective_unit_price("0.164")
            .billed_cost("120.00")
            .region("eastus")
            .region_name("East US")
            .resource_id("/vm/capres-web-01")
            .resource_name("vm-capres-web")
            .resource_type("Standard_D2s_v3")
            .capacity_reservation_id("capres-prod-east")
            .capacity_reservation_name("Prod East Capacity")
            .capacity_reservation_status("Utilized")
            .allocated_resource_id("alloc-vm-prod-web")
            .allocated_resource_name("Web Frontend")
            .allocated_method("proportional")
            .tags(r#"{"env": "prod", "team": "frontend"}"#),
        // Row 6: Azure VM with unused capacity reservation (wasted spend)
        azure()
            .effective_cost("80.00")
            .effective_unit_price("0.109")
            .billed_cost("80.00")
            .region("eastus")
            .region_name("East US")
            .capacity_reservation_id("capres-prod-east")
            .capacity_reservation_name("Prod East Capacity")
            .capacity_reservation_status("Unused")
            .tags(r#"{"env": "prod", "team": "infra"}"#),
        // Row 7: Azure VM with utilized capacity reservation + even allocation
        azure()
            .effective_cost("100.00")
            .effective_unit_price("0.137")
            .billed_cost("100.00")
            .region("westeurope")
            .region_name("West Europe")
            .resource_id("/vm/capres-api-01")
            .resource_name("vm-capres-api")
            .resource_type("Standard_D4s_v3")
            .capacity_reservation_id("capres-prod-we")
            .capacity_reservation_name("Prod WE Capacity")
            .capacity_reservation_status("Utilized")
            .allocated_resource_id("alloc-vm-prod-api")
            .allocated_resource_name("API Backend")
            .allocated_method("even")
            .tags(r#"{"env": "prod", "team": "backend"}"#),
        // Row 8: Databricks Interactive Cluster on AWS
        usage()
            .provider("Databricks")
            .account("dbx-account-983")
            .account_name("dbx-account-517")
            .effective_cost("68.22")
            .effective_unit_price("2.53504")
            .billed_cost("68.22")
            .service("INTERACTIVE")
            .service_category("Compute")
            .region("us-east-1")
            .region_name("US East (N. Virginia)")
            .resource_id("cl-b6673745c418")
            .resource_name("cluster-ml-10")
            .resource_type("Cluster")
            .host_provider("Amazon Web Services")
            .sub_account_id("8730621279819718")
            .sub_account_name("dev-workspace")
            .sub_account_type("Workspace")
            .sku_price_details(r#"{"x_photon_enabled": "true", "x_serverless": "false"}"#)
            .tags(r#"{"env": "staging", "team": "data"}"#),
        // Row 9: Databricks Storage on Azure
        usage()
            .provider("Databricks")
            .account("dbx-account-909")
            .account_name("dbx-account-566")
            .effective_cost("24.51")
            .effective_unit_price("0.25707")
            .billed_cost("24.51")
            .service("DEFAULT_STORAGE")
            .service_category("Storage")
            .region("westeurope")
            .region_name("West Europe")
            .resource_id("res-1b11a7e483")
            .resource_name("default-storage-26")
            .resource_type("default-storage")
            .host_provider("Microsoft Azure")
            .sub_account_id("7067346925476418")
            .sub_account_name("analytics-workspace")
            .sub_account_type("Workspace")
            .sku_price_details(r#"{"x_photon_enabled": "false", "x_serverless": "false"}"#)
            .tags(r#"{"env": "prod", "team": "data"}"#),
    ])
}

#[test]
fn rich_fixture_preserves_april_charge_periods_and_exact_costs() {
    let csv = create_v13_rich_csv();
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader.headers().unwrap().clone();
    let index = |field: &str| headers.iter().position(|name| name == field).unwrap();
    let records = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(records.len(), 9);
    let mut total = BigDecimal::from(0);
    for row in records {
        for period in ["BillingPeriod", "ChargePeriod"] {
            assert_eq!(
                &row[index(&format!("{period}Start"))],
                "2026-04-01 00:00:00"
            );
            assert_eq!(&row[index(&format!("{period}End"))], "2026-05-01 00:00:00");
        }
        assert_eq!(row[index("EffectiveCost")], row[index("BilledCost")]);
        total += row[index("EffectiveCost")].parse::<BigDecimal>().unwrap();
    }
    assert_eq!(total, "1128.23".parse::<BigDecimal>().unwrap());
}

enum Fixture {
    Rich,
    Databricks,
    Vercel,
    BothProviders,
}

async fn ingest_fixture(conn: &mut PgConnection, csv: &str, expected: u64) {
    let result = IngestionPipeline::ingest_csv_on(conn, csv)
        .await
        .expect("seed failed");
    assert_eq!(result.records_ingested, expected);
}

/// Query tests read a committed fixture. Each dataset has its own database,
/// and a read-only transaction keeps one test from changing another's inputs.
async fn fixture_tx(fixture: Fixture) -> Transaction<'static, Postgres> {
    static RICH: OnceCell<PgPool> = OnceCell::const_new();
    static DATABRICKS: OnceCell<PgPool> = OnceCell::const_new();
    static VERCEL: OnceCell<PgPool> = OnceCell::const_new();
    static BOTH: OnceCell<PgPool> = OnceCell::const_new();

    let cache = match fixture {
        Fixture::Rich => &RICH,
        Fixture::Databricks => &DATABRICKS,
        Fixture::Vercel => &VERCEL,
        Fixture::BothProviders => &BOTH,
    };
    let pool = cache
        .get_or_init(|| async {
            let pool = setup_pool("query_v13_fixture").await;
            let mut tx = pool.begin().await.unwrap();
            if matches!(fixture, Fixture::Rich) {
                ingest_fixture(&mut tx, &create_v13_rich_csv(), 9).await;
            }
            if matches!(fixture, Fixture::Vercel | Fixture::BothProviders) {
                ingest_fixture(&mut tx, &scoped_vercel_sample_csv(), 2_000).await;
            }
            if matches!(fixture, Fixture::Databricks | Fixture::BothProviders) {
                ingest_fixture(&mut tx, DATABRICKS_SAMPLE_CSV, 2_000).await;
            }
            tx.commit().await.unwrap();
            pool
        })
        .await;
    let mut tx = pool.begin().await.unwrap();
    let _ = sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

// Commitment Discount Dimensions

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_commitment_type_custom_dimension() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![builtin("provider", "provider_name"), commitment_type()];

    let spec = cost_spec(&["commitment_type"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 3);

    // On-Demand: rows 3(300) + 4(150) + 5(120) + 6(80) + 7(100) + 8(68.22) + 9(24.51) = 842.73
    assert_cost(&rows, "commitment_type", "On-Demand", "842.73");

    // Reserved Instance: row 1 = 85.50
    assert_cost(&rows, "commitment_type", "Reserved Instance", "85.50");

    // Savings Plan: row 2 = 200.00
    assert_cost(&rows, "commitment_type", "Savings Plan", "200.00");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_committed_vs_on_demand_spend() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![custom_dim(
        "commitment_status",
        vec![when(
            "Committed",
            "commitment_discount_category",
            RuleOp::Eq,
            "Committed",
        )],
        "On-Demand",
    )];

    let spec = cost_spec(&["commitment_status"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2);

    assert_cost(&rows, "commitment_status", "Committed", "285.50"); // 85.50 + 200

    assert_cost(&rows, "commitment_status", "On-Demand", "842.73");
}

// Capacity Reservation Dimensions

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_capacity_reservation_utilization() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![custom_dim(
        "capres_utilization",
        vec![
            when(
                "Utilized",
                "capacity_reservation_status",
                RuleOp::Eq,
                "Utilized",
            ),
            when(
                "Unused",
                "capacity_reservation_status",
                RuleOp::Eq,
                "Unused",
            ),
        ],
        "No Reservation",
    )];

    let spec = cost_spec(&["capres_utilization"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 3);

    // Utilized: rows 5(120) + 7(100) = 220
    assert_cost(&rows, "capres_utilization", "Utilized", "220.00");

    // Unused: row 6 = 80
    assert_cost(&rows, "capres_utilization", "Unused", "80.00");

    // No Reservation: rows 1(85.50) + 2(200) + 3(300) + 4(150) + 8(68.22) + 9(24.51) = 828.23
    assert_cost(&rows, "capres_utilization", "No Reservation", "828.23");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_capacity_reservation_waste_filter() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![];

    // Filter for unused capacity reservations only
    let filter = cond("capacity_reservation_status", FilterOp::Eq, json!("Unused"));

    let spec = QuerySpec {
        filters: Some(filter),
        sort: vec![],
        ..cost_spec(&[])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        json_cost(&rows[0], "effective_cost"),
        "80.00".parse::<BigDecimal>().unwrap()
    );
}

// Allocation Dimensions

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_allocation_method_dimension() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![custom_dim(
        "allocation_method",
        vec![
            when(
                "Proportional",
                "allocated_method_id",
                RuleOp::Eq,
                "proportional",
            ),
            when("Even", "allocated_method_id", RuleOp::Eq, "even"),
        ],
        "Unallocated",
    )];

    let spec = cost_spec(&["allocation_method"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 3);

    // Proportional: row 5 = 120
    assert_cost(&rows, "allocation_method", "Proportional", "120.00");

    // Even: row 7 = 100
    assert_cost(&rows, "allocation_method", "Even", "100.00");

    // Unallocated: everything else
    assert_cost(&rows, "allocation_method", "Unallocated", "908.23");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_allocated_vs_unallocated_filter() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![builtin("provider", "provider_name")];

    // Filter for allocated resources only
    let filter = cond("allocated_resource_id", FilterOp::IsNotNull, json!(null));

    let spec = QuerySpec {
        filters: Some(filter),
        ..cost_spec(&["provider"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    // Only Azure rows have allocation
    assert_eq!(rows.len(), 1);
    assert_eq!(str_val(&rows[0], "provider"), Some("Azure"));
    assert_eq!(
        json_cost(&rows[0], "effective_cost"),
        "220.00".parse::<BigDecimal>().unwrap()
    ); // 120 + 100
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_unallocated_resources_filter() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![];

    // Filter for UNALLOCATED resources only
    let filter = cond("allocated_resource_id", FilterOp::IsNull, json!(null));

    let spec = QuerySpec {
        filters: Some(filter),
        sort: vec![],
        ..cost_spec(&[])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 1);
    // 7 unallocated rows: 85.50 + 200 + 300 + 150 + 80 + 68.22 + 24.51 = 908.23
    assert_eq!(
        json_cost(&rows[0], "effective_cost"),
        "908.23".parse::<BigDecimal>().unwrap()
    );
}

// Cross-dimension queries (commitment × provider, allocation × service)

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_commitment_type_by_provider() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![builtin("provider", "provider_name"), commitment_type()];

    let spec = QuerySpec {
        limit: 20,
        ..cost_spec(&["commitment_type", "provider"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert!(rows.len() >= 4);

    for (provider, expected) in [("AWS", "450.00"), ("Azure", "300.00")] {
        assert_cost_at(
            &rows,
            &[("commitment_type", "On-Demand"), ("provider", provider)],
            expected,
        );
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_allocation_by_service_category() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![
        builtin("service_category", "service_category"),
        custom_dim(
            "allocated",
            vec![when("Allocated", "allocated_resource_id", RuleOp::Neq, "")],
            "Unallocated",
        ),
    ];

    let spec = QuerySpec {
        limit: 20,
        ..cost_spec(&["allocated", "service_category"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;

    for (allocation, expected) in [("Allocated", "220.00"), ("Unallocated", "733.72")] {
        assert_cost_at(
            &rows,
            &[("allocated", allocation), ("service_category", "Compute")],
            expected,
        );
    }
}

// Databricks-specific: host provider & sub-account dimensions

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_databricks_host_provider_dimension() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![builtin("host_provider", "host_provider_name")];

    // Filter for Databricks only
    let filter = cond("provider_name", FilterOp::Eq, json!("Databricks"));

    let spec = QuerySpec {
        filters: Some(filter),
        ..cost_spec(&["host_provider"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2);

    let total = sum_cost(&rows, "effective_cost");
    assert_eq!(total, "92.73".parse::<BigDecimal>().unwrap());
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_databricks_workspace_dimension() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![builtin("sub_account_name", "sub_account_name")];

    let filter = cond("provider_name", FilterOp::Eq, json!("Databricks"));

    let spec = QuerySpec {
        filters: Some(filter),
        ..cost_spec(&["sub_account_name"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2);

    assert_cost(&rows, "sub_account_name", "dev-workspace", "68.22");

    assert_cost(&rows, "sub_account_name", "analytics-workspace", "24.51");
}

// Complex cross-cutting dimensions

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_infrastructure_classification() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    // Complex dimension: classify spend as Committed Compute, On-Demand Compute, Storage, Database
    let dims = vec![custom_dim(
        "spend_class",
        vec![
            // Committed Compute: has commitment AND is Compute
            rule(
                "Committed Compute",
                vec![
                    rule_cond("commitment_discount_id", RuleOp::Neq, json!("")),
                    rule_cond("service_category", RuleOp::Eq, json!("Compute")),
                ],
            ),
            // Storage
            when("Storage", "service_category", RuleOp::Eq, "Storage"),
            // Database
            when("Database", "service_category", RuleOp::Eq, "Database"),
        ],
        "On-Demand Compute",
    )];

    let spec = cost_spec(&["spend_class"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 4);

    // Committed Compute: 85.50 + 200 = 285.50
    assert_cost(&rows, "spend_class", "Committed Compute", "285.50");

    // On-Demand Compute: 300 + 120 + 80 + 100 + 68.22 = 668.22
    assert_cost(&rows, "spend_class", "On-Demand Compute", "668.22");

    // Storage: 24.51
    assert_cost(&rows, "spend_class", "Storage", "24.51");

    // Database: 150.00
    assert_cost(&rows, "spend_class", "Database", "150.00");
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_savings_analysis_with_filters() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![builtin("resource_name", "resource_name")];

    // Find committed spend with effective_unit_price < 1.0 (discounted)
    let filter = FilterTree::And {
        filters: vec![
            cond("commitment_discount_id", FilterOp::IsNotNull, json!(null)),
            cond("effective_unit_price::numeric", FilterOp::Lt, json!("1.00")),
        ],
    };

    let spec = QuerySpec {
        filters: Some(filter),
        ..cost_spec(&["resource_name"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    // Only the RI row (unit price 0.11712) matches; SP row has unit price 2.00
    assert_eq!(rows.len(), 1);
    assert_eq!(str_val(&rows[0], "resource_name"), Some("ri-instance-01"));
    assert_eq!(
        json_cost(&rows[0], "effective_cost"),
        "85.50".parse::<BigDecimal>().unwrap()
    );
}

// Real data file integration tests

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_real_databricks_with_custom_dimension() {
    let mut tx = fixture_tx(Fixture::Databricks).await;

    // Custom dimension: Databricks compute type based on SkuPriceDetails
    let dims = vec![custom_dim(
        "dbx_compute_type",
        vec![
            when(
                "Photon",
                "sku_price_details::text",
                RuleOp::Like,
                "%x_photon_enabled\": \"true%",
            ),
            when(
                "Serverless",
                "sku_price_details::text",
                RuleOp::Like,
                "%x_serverless\": \"true%",
            ),
        ],
        "Standard",
    )];

    let spec = cost_spec(&["dbx_compute_type"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert!(
        rows.len() >= 2,
        "Should have at least 2 compute type groups"
    );
    assert!(
        rows.iter()
            .filter_map(|r| str_val(r, "dbx_compute_type"))
            .any(|x| x == "Standard"),
        "Should have Standard compute"
    );

    assert_reconciles(&mut tx, &rows).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_real_databricks_by_host_provider() {
    let mut tx = fixture_tx(Fixture::Databricks).await;

    let dims = vec![builtin("host_provider", "host_provider_name")];

    let spec = cost_spec(&["host_provider"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert!(rows.len() >= 3, "Should have at least 3 host providers");
    for host in [
        "Microsoft Azure",
        "Amazon Web Services",
        "Google Cloud Platform",
    ] {
        let _ = find_row_unwrap(&rows, "host_provider", host);
    }
}

// Explicitly scoped Vercel sample — custom dimensions and queries

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_scoped_vercel_service_category_dimension() {
    let mut tx = fixture_tx(Fixture::Vercel).await;

    let dims = vec![builtin("service_category", "service_category")];

    let spec = QuerySpec {
        limit: 20,
        ..cost_spec(&["service_category"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    // Vercel data has: Compute, AI and Machine Learning, Storage, Database
    assert!(rows.len() >= 4, "Should have at least 4 service categories");

    assert_reconciles(&mut tx, &rows).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_scoped_vercel_custom_environment_dimension() {
    let mut tx = fixture_tx(Fixture::Vercel).await;

    // Custom dimension: environment from tags, with "Unknown" for untagged
    let dims = vec![custom_dim(
        "environment",
        vec![
            when("Production", "tag:env", RuleOp::Eq, "prod"),
            when("Staging", "tag:env", RuleOp::Eq, "staging"),
            when("Development", "tag:env", RuleOp::Eq, "dev"),
        ],
        "Untagged",
    )];

    let spec = cost_spec(&["environment"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 4);
    assert_eq!(
        dim_values(&rows, "environment"),
        ["Development", "Production", "Staging", "Untagged"]
    );
    assert_reconciles(&mut tx, &rows).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_scoped_vercel_team_allocation_dimension() {
    let mut tx = fixture_tx(Fixture::Vercel).await;

    // Team allocation dimension from tags
    let dims = vec![custom_dim(
        "team",
        vec![
            when("Platform", "tag:team", RuleOp::Eq, "platform"),
            when("Backend", "tag:team", RuleOp::Eq, "backend"),
            when("Data", "tag:team", RuleOp::Eq, "data"),
            when("Frontend", "tag:team", RuleOp::Eq, "frontend"),
        ],
        "Shared Infrastructure",
    )];

    let spec = cost_spec(&["team"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 5);
    assert_eq!(
        dim_values(&rows, "team"),
        [
            "Backend",
            "Data",
            "Frontend",
            "Platform",
            "Shared Infrastructure"
        ]
    );
    assert_reconciles(&mut tx, &rows).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_scoped_vercel_pricing_category_commitment_dimension() {
    let mut tx = fixture_tx(Fixture::Vercel).await;

    // Use pricing_category as a builtin dimension to analyze Committed vs Standard spend
    let dims = vec![builtin("pricing_category", "pricing_category")];

    let spec = cost_spec(&["pricing_category"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2, "Should have Committed and Standard");

    for category in ["Committed", "Standard"] {
        let row = find_row_unwrap(&rows, "pricing_category", category);
        assert!(json_cost(row, "effective_cost") > 0, "{category}: {row:?}");
    }
}

// Cross-provider scoped Vercel + Databricks custom dimensions

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_cross_provider_saas_classification() {
    let mut tx = fixture_tx(Fixture::BothProviders).await;

    // Custom dimension: classify SaaS providers into categories
    let dims = vec![custom_dim(
        "provider_type",
        vec![
            when("Serverless Platform", "provider_name", RuleOp::Eq, "Vercel"),
            when("Data Platform", "provider_name", RuleOp::Eq, "Databricks"),
        ],
        "Direct Cloud",
    )];

    let spec = cost_spec(&["provider_type"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        dim_values(&rows, "provider_type"),
        ["Data Platform", "Serverless Platform"]
    );
    assert_reconciles(&mut tx, &rows).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_cross_provider_service_category_with_team_tag() {
    let mut tx = fixture_tx(Fixture::BothProviders).await;

    // Two dimensions: provider + team from tags
    let dims = vec![
        builtin("provider", "provider_name"),
        custom_dim(
            "team",
            vec![when(
                "Tagged",
                "tag:team",
                RuleOp::In,
                json!(["platform", "backend", "data", "frontend"]),
            )],
            "Untagged",
        ),
    ];

    let spec = QuerySpec {
        limit: 20,
        ..cost_spec(&["provider", "team"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;

    for provider in ["Vercel", "Databricks"] {
        for team in ["Tagged", "Untagged"] {
            assert!(
                rows.iter().any(|row| {
                    str_val(row, "provider") == Some(provider) && str_val(row, "team") == Some(team)
                }),
                "missing {provider}/{team}: {rows:?}"
            );
        }
    }
    assert_reconciles(&mut tx, &rows).await;
}

// FOCUS 1.2 — Charge period queries

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_charge_period_is_populated() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    // Verify charge_period columns are populated for the test data
    let count: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM cost_lines WHERE charge_period_start IS NOT NULL")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    // All rows in our v13 test data have ChargePeriodStart/End
    assert_eq!(count.0, 9);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_charge_period_filter_range() {
    let mut tx = fixture_tx(Fixture::Rich).await;

    let dims = vec![builtin("provider", "provider_name")];

    // Filter: charge_period_start within April 2026
    let filter = FilterTree::And {
        filters: vec![
            cond(
                "charge_period_start::timestamptz",
                FilterOp::Gte,
                json!("2026-04-01T00:00:00Z"),
            ),
            cond(
                "charge_period_start::timestamptz",
                FilterOp::Lt,
                json!("2026-05-01T00:00:00Z"),
            ),
        ],
    };

    let spec = QuerySpec {
        filters: Some(filter),
        ..cost_spec(&["provider"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    // All 9 rows have charge periods within April 2026
    assert_eq!(rows.len(), 3); // AWS, Azure, Databricks

    let total = sum_cost(&rows, "effective_cost");
    // Total: 85.50 + 200 + 300 + 150 + 120 + 80 + 100 + 68.22 + 24.51 = 1128.23
    assert_eq!(total, "1128.23".parse::<BigDecimal>().unwrap());
}

// Explicitly scoped Vercel sample — charge period (FOCUS 1.2) queries

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_scoped_vercel_charge_period_analysis() {
    let mut tx = fixture_tx(Fixture::Vercel).await;

    // Verify charge_period is populated for all Vercel data
    let with_cp: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM cost_lines WHERE charge_period_start IS NOT NULL")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(with_cp, (2_000,));

    // Group by charge_category (Usage, Credit, Adjustment)
    let dims = vec![builtin("charge_category", "charge_category")];

    let spec = cost_spec(&["charge_category"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert!(rows.len() >= 3, "Should have Usage, Credit, and Adjustment");

    for category in ["Usage", "Credit", "Adjustment"] {
        let _ = find_row_unwrap(&rows, "charge_category", category);
    }

    assert_reconciles(&mut tx, &rows).await;
}

// Real Databricks — service category and host provider cross-analysis

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_real_databricks_service_by_host_provider() {
    let mut tx = fixture_tx(Fixture::Databricks).await;

    let dims = vec![
        builtin("service_category", "service_category"),
        builtin("host_provider", "host_provider_name"),
    ];

    let spec = QuerySpec {
        limit: 50,
        ..cost_spec(&["service_category", "host_provider"])
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;
    // Should have cross-product of categories × host providers
    assert!(
        rows.len() >= 10,
        "Should have multiple service_category × host_provider groups"
    );

    assert_reconciles(&mut tx, &rows).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v13_real_databricks_custom_spend_class() {
    let mut tx = fixture_tx(Fixture::Databricks).await;

    // Custom dimension: classify Databricks spend into "Data & AI" vs "Infrastructure"
    let dims = vec![custom_dim(
        "spend_class",
        vec![
            when(
                "Infrastructure",
                "service_category",
                RuleOp::In,
                json!(["Compute", "Storage", "Databases"]),
            ),
            when(
                "Data & AI",
                "service_category",
                RuleOp::In,
                json!(["Analytics", "AI and Machine Learning"]),
            ),
        ],
        "Other",
    )];

    let spec = cost_spec(&["spend_class"]);

    let rows = execute_query(&mut tx, &spec, &dims).await;
    assert_eq!(rows.len(), 2, "Should have Infrastructure and Data & AI");

    for class in ["Infrastructure", "Data & AI"] {
        let row = find_row_unwrap(&rows, "spend_class", class);
        assert!(json_cost(row, "effective_cost") > 0, "{class}: {row:?}");
    }

    assert_reconciles(&mut tx, &rows).await;
}

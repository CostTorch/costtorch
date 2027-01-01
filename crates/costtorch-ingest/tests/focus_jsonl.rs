//! JSON Lines transport preserves FOCUS values through parsing and `PostgreSQL` ingestion.

use bigdecimal::BigDecimal;
use costtorch_core::{FocusDataset, FocusRecord, FocusVersion};
use costtorch_ingest::focus_csv::parse_focus_csv_from_string;
use costtorch_ingest::focus_jsonl::focus_json_lines_to_csv;
use costtorch_ingest::{IngestionPipeline, validate_csv};
use std::str::FromStr;

#[test]
fn csv_and_jsonl_preserve_cost_and_usage_versions_and_values() {
    type Field = fn(&FocusRecord) -> Option<&str>;
    let cases: [(&str, &str, Field); 6] = [
        ("1.0", "ServiceName", |r| r.service_name.as_deref()),
        ("1.1", "CapacityReservationId", |r| {
            r.capacity_reservation_id.as_deref()
        }),
        ("1.2", "InvoiceId", |r| r.invoice_id.as_deref()),
        ("1.3", "AllocatedResourceId", |r| {
            r.allocated_resource_id.as_deref()
        }),
        ("1.4", "InvoiceDetailId", |r| r.invoice_detail_id.as_deref()),
        ("1.5", "AllocatedServiceName", |r| {
            r.allocated_service_name.as_deref()
        }),
    ];
    let cost = "-9007199254740993.000000000000000001";
    let expected_cost = Some(BigDecimal::from_str(cost).unwrap());
    let extensions = serde_json::json!({"x_team": "ops,west"});
    let scope = "Example,a,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z";
    let fields = r#""ProviderName":"Example","BillingAccountId":"a","BillingCurrency":"USD","BillingPeriodStart":"2024-09-01T00:00:00Z","BillingPeriodEnd":"2024-10-01T00:00:00Z""#;

    for (version, column, field) in cases {
        // Only the second JSON object supplies the version hint.
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,\
             EffectiveCost,BilledCost,{column},x_team\n\
             {scope},0,0,,\n\
             {scope},{cost},,value-2,\"ops,west\"\n"
        );
        let jsonl = format!(
            r#"{{{fields},"EffectiveCost":0,"BilledCost":0}}
{{{fields},"EffectiveCost":{cost},"{column}":"value-2","x_team":"ops,west"}}"#
        );
        let converted = focus_json_lines_to_csv(&jsonl, 4096).unwrap();
        for (source, input) in [("CSV", csv), ("JSONL", converted)] {
            let case = format!("{source} {column}");
            let report = validate_csv(&input).unwrap();
            assert_eq!(report.focus_version, version, "{case}");
            assert_eq!(report.rows_valid, 2, "{case}");

            let rows = parse_focus_csv_from_string(&input).unwrap().records;
            assert_eq!(rows.len(), 2, "{case}");
            let (first, second) = (&rows[0], &rows[1]);
            assert_eq!(first.effective_cost, Some(BigDecimal::from(0)), "{case}");
            assert_eq!(first.billed_cost, Some(BigDecimal::from(0)), "{case}");
            assert_eq!(second.billed_cost, None, "{case}");
            assert_eq!(second.effective_cost, expected_cost, "{case}");
            assert_eq!(field(first), None, "{case}");
            assert_eq!(field(second), Some("value-2"), "{case}");
            assert_eq!(first.extended_attributes, serde_json::json!({}), "{case}");
            assert_eq!(second.extended_attributes, extensions, "{case}");
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn old_usage_extensions_are_not_reclassified_as_catalog_prices() {
    let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,EffectiveCost,InvoiceDetailId,ContractId,UnitPrice,UnitPriceType,SkuPriceDescription\n\
        Example,legacy,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,1,line,c-1,variable,custom,legacy\n";
    let extensions = serde_json::json!({
        "ContractId": "c-1", "UnitPrice": "variable",
        "UnitPriceType": "custom", "SkuPriceDescription": "legacy"
    });
    let parsed = parse_focus_csv_from_string(csv).unwrap();
    assert_eq!(parsed.records.len(), 1);
    assert_eq!(parsed.records[0].extended_attributes, extensions);
    let mut tx = costtorch_test_utils::test_pool()
        .await
        .begin()
        .await
        .unwrap();
    let result = IngestionPipeline::ingest_csv_on(&mut tx, csv)
        .await
        .unwrap();
    assert_eq!(result.records_ingested, 1);
    assert_eq!(result.conformance.version_detected, "1.4");
    let stored: serde_json::Value =
        sqlx::query_scalar("SELECT extended_attributes FROM cost_lines")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(stored, extensions);
}

#[test]
fn shared_price_and_invoice_ids_do_not_promote_cost_and_usage() {
    let cost = [
        "EffectiveCost",
        "SkuPriceId",
        "InvoiceId",
        "InvoiceDetailId",
    ];
    assert_eq!(
        FocusDataset::detect_from_headers(&cost),
        FocusDataset::CostAndUsage
    );
    assert_eq!(FocusVersion::detect_from_headers(&cost), FocusVersion::V1_4);

    let prices = [
        "SkuPriceId",
        "SkuPriceCreated",
        "SkuPriceEffectiveStart",
        "SkuPriceEligibility",
        "UnitPrice",
    ];
    assert_eq!(
        FocusDataset::detect_from_headers(&prices),
        FocusDataset::SkuPrice
    );
    assert_eq!(
        FocusVersion::detect_from_headers(&prices),
        FocusVersion::V1_5
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn focus_jsonl_ingests_exact_cost_objects_and_replays_without_duplicates() {
    let pool = costtorch_test_utils::test_pool().await;
    let mut tx = pool.begin().await.unwrap();
    let input = concat!(
        "{\"ServiceProviderName\":\"Vercel\",\"HostProviderName\":\"Vercel\",",
        "\"BillingAccountId\":\"jsonl-test-account\",\"BillingCurrency\":\"USD\",",
        "\"BillingPeriodStart\":\"2024-09-01T00:00:00Z\",\"BillingPeriodEnd\":\"2024-10-01T00:00:00Z\",",
        "\"BilledCost\":9007199254740993.1234567890123456789,",
        "\"EffectiveCost\":9007199254740993.1234567890123456789,",
        "\"Tags\":{\"team\":\"finops\"},\"ContractApplied\":{\"Elements\":[]},\"x_source\":\"jsonl\"}\n"
    );
    let csv = focus_json_lines_to_csv(input, 4096).unwrap();
    let result = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .unwrap();
    assert_eq!(result.records_ingested, 1);
    assert_eq!(result.conformance.version_detected, "1.3");
    let (cost, tags, contract, extensions): (
        BigDecimal,
        serde_json::Value,
        serde_json::Value,
        serde_json::Value,
    ) = sqlx::query_as(
        "SELECT billed_cost, tags, contract_applied, extended_attributes FROM cost_lines
         WHERE billing_account_id = 'jsonl-test-account'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        cost,
        BigDecimal::from_str("9007199254740993.1234567890123456789").unwrap()
    );
    assert_eq!(tags, serde_json::json!({"team": "finops"}));
    assert_eq!(contract, serde_json::json!({"Elements": []}));
    assert_eq!(extensions["x_source"], "jsonl");
    let replay = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .unwrap();
    assert_eq!(replay.records_ingested, 0);
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn focus_v15_requester_and_allocation_survive_staging_and_replay() {
    let details = serde_json::json!([
        {"key": "Principal", "value": {"Type": "Service Account", "Name": "Batch, West"}},
        {"key": "Credential", "value": {"Type": "Session"}}
    ]);
    let cost = "-9007199254740993.1234567890123456789";
    let account = "jsonl-v15-requester";
    let input = serde_json::json!({
        "ServiceProviderName": "Example",
        "HostProviderName": "Example",
        "BillingAccountId": account,
        "BillingCurrency": "USD",
        "BillingPeriodStart": "2024-09-01T00:00:00Z",
        "BillingPeriodEnd": "2024-10-01T00:00:00Z",
        "EffectiveCost": serde_json::Number::from_str(cost).unwrap(),
        "AllocatedServiceName": "Compute",
        "PrincipalId": "000123",
        "CredentialId": "AbC:07/X",
        "RequesterDetails": details,
    })
    .to_string();
    let csv = focus_json_lines_to_csv(&input, 4096).unwrap();
    let pool = costtorch_test_utils::test_pool().await;
    let mut tx = pool.begin().await.unwrap();
    for (expected, replayed) in [(1, false), (0, true)] {
        let result = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
            .await
            .unwrap();
        assert_eq!(result.conformance.version_detected, "1.5");
        assert_eq!(result.records_rejected, 0);
        assert_eq!(result.records_ingested, expected);
        assert_eq!(result.delivery.unwrap().replayed, replayed);

        let rows: Vec<(String, String, String, serde_json::Value, BigDecimal)> = sqlx::query_as(
            "SELECT allocated_service_name, principal_id, credential_id, requester_details, effective_cost
             FROM cost_lines WHERE billing_account_id = $1",
        )
        .bind(account)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        let (service, principal, credential, requester, stored_cost) = &rows[0];
        assert_eq!(service, "Compute");
        assert_eq!(principal, "000123");
        assert_eq!(credential, "AbC:07/X");
        assert_eq!(requester, &details);
        assert_eq!(stored_cost, &BigDecimal::from_str(cost).unwrap());
    }
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn focus_jsonl_does_not_invent_missing_billing_scope() {
    let pool = costtorch_test_utils::test_pool().await;
    let mut tx = pool.begin().await.unwrap();
    let input = "{\"ServiceProviderName\":\"Vercel\",\"BillingCurrency\":\"USD\",\"BillingPeriodStart\":\"2024-09-01T00:00:00Z\",\"BillingPeriodEnd\":\"2024-10-01T00:00:00Z\",\"EffectiveCost\":1}";
    let csv = focus_json_lines_to_csv(input, 4096).unwrap();
    let result = IngestionPipeline::ingest_csv_on(&mut tx, &csv)
        .await
        .unwrap();
    assert_eq!(result.records_ingested, 0);
    assert_eq!(result.records_rejected, 1);
    assert!(
        result
            .issues
            .iter()
            .any(|issue| issue.column == "BillingAccountId")
    );
    tx.rollback().await.unwrap();
}

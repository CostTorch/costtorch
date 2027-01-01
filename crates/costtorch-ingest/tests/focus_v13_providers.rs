//! Synthetic Cost and Usage fixtures through validation, storage, and queries.
//! The FOCUS directory supplies the target versions, not the data. Passing
//! these checks does not establish provider conformance.

use std::collections::BTreeMap;

use bigdecimal::BigDecimal;
use costtorch_core::dimension::{Granularity, QuerySpec, TimeRange};
use costtorch_core::focus::FocusVersion;
use costtorch_ingest::{ConformancePolicy, IngestionPipeline, validate_csv};
use costtorch_test_utils::fixtures::PROVIDER_SAMPLES;
use costtorch_test_utils::helpers::{builtin, execute_query, json_cost};
use costtorch_test_utils::test_pool;

const ROWS_PER_SAMPLE: usize = 4;

#[test]
fn provider_fixtures_pass_header_and_row_checks_at_their_directory_version() {
    for sample in PROVIDER_SAMPLES {
        let report = validate_csv(sample.csv).expect("fixture parses");
        assert_eq!(
            report.focus_version, sample.focus_version,
            "{}",
            sample.provider
        );
        assert_eq!(report.rows_total, ROWS_PER_SAMPLE, "{}", sample.provider);
        assert_eq!(report.rows_valid, ROWS_PER_SAMPLE, "{}", sample.provider);
        assert!(report.valid, "{report:?}");
    }
}

#[test]
fn provider_identity_header_follows_the_detected_focus_version() {
    for sample in PROVIDER_SAMPLES {
        let mut reader = csv::Reader::from_reader(sample.csv.as_bytes());
        let headers = reader.headers().expect("headers");
        let detected = FocusVersion::detect_from_headers(&headers.iter().collect::<Vec<_>>());
        assert_eq!(
            detected.to_string(),
            sample.focus_version,
            "{}",
            sample.provider
        );
        let expected = if detected >= FocusVersion::V1_3 {
            "ServiceProviderName"
        } else {
            "ProviderName"
        };
        assert_eq!(sample.provider_header, expected, "{}", sample.provider);
        assert!(
            headers.iter().any(|header| header == expected),
            "{} lacks {expected}",
            sample.provider
        );
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn provider_datasets_preserve_amounts_context_and_replay() {
    let pool = test_pool().await;
    let expected_rows = u64::try_from(ROWS_PER_SAMPLE).expect("row count fits");
    for sample in PROVIDER_SAMPLES {
        let csv = sample.csv;
        let mut tx = pool.begin().await.expect("transaction");
        let result =
            IngestionPipeline::ingest_csv_on_with_policy(&mut tx, csv, ConformancePolicy::Strict)
                .await
                .unwrap_or_else(|error| panic!("ingest {} fixture: {error}", sample.provider));
        assert_eq!(
            result.records_ingested, expected_rows,
            "{}",
            sample.provider
        );
        assert_eq!(result.records_rejected, 0, "{}", sample.provider);
        assert!(
            result.conformance.is_clean(),
            "{}: {:?}",
            sample.provider,
            result.conformance.deviations
        );

        let mut reader = csv::Reader::from_reader(csv.as_bytes());
        let headers = reader.headers().expect("headers").clone();
        let source: Vec<_> = reader.records().map(Result::unwrap).collect();
        let stored: Vec<(serde_json::Value, BigDecimal, BigDecimal)> = sqlx::query_as(
            "SELECT to_jsonb(c), billed_cost, effective_cost
             FROM cost_lines c ORDER BY source_row_id",
        )
        .fetch_all(&mut *tx)
        .await
        .expect("stored rows");
        assert_eq!(stored.len(), source.len(), "{}", sample.provider);
        let mut expected: BTreeMap<String, (BigDecimal, BigDecimal)> = BTreeMap::new();
        for (source, (stored, billed, effective)) in source.iter().zip(&stored) {
            let value = |name: &str| {
                source
                    .get(
                        headers
                            .iter()
                            .position(|header| header == name)
                            .expect(name),
                    )
                    .expect("field")
            };
            let currency = value("BillingCurrency");
            assert_eq!(stored["billing_currency"], currency, "{}", sample.provider);
            let totals = expected.entry(currency.to_owned()).or_default();
            for (header, actual, total) in [
                ("BilledCost", billed, &mut totals.0),
                ("EffectiveCost", effective, &mut totals.1),
            ] {
                let amount = value(header)
                    .parse::<BigDecimal>()
                    .unwrap_or_else(|error| panic!("{}: {header}: {error}", sample.provider));
                assert_eq!(actual, &amount, "{}: {header}", sample.provider);
                *total += amount;
            }
            assert_eq!(stored["provider_name"], value(sample.provider_header));
            assert_eq!(stored["billing_account_id"], value("BillingAccountId"));
            for (header, column) in [
                ("ConsumedUnit", "consumed_unit"),
                ("PricingUnit", "pricing_unit"),
                ("RegionId", "region_id"),
                ("ResourceId", "resource_id"),
                ("InvoiceIssuerName", "invoice_issuer_name"),
            ] {
                // Documented-empty cells are stored as NULL, never invented values.
                let cell = value(header);
                let actual = stored.get(column).expect(column);
                if cell.is_empty() {
                    assert!(actual.is_null(), "{}: {header}", sample.provider);
                } else {
                    assert_eq!(actual, cell, "{}: {header}", sample.provider);
                }
            }
            for (header, value) in headers.iter().zip(source) {
                if header.starts_with("x_") && !value.is_empty() {
                    assert_eq!(stored["extended_attributes"][header], value);
                }
            }
        }

        let spec = QuerySpec {
            dimensions: vec!["billing_currency".into()],
            metrics: vec!["billed_cost".into(), "effective_cost".into()],
            filters: None,
            time_range: TimeRange {
                start: "2026-04-01".into(),
                end: "2026-05-01".into(),
                granularity: Granularity::Monthly,
            },
            sort: vec![],
            limit: 100,
            include_time_series: false,
            distinct: false,
            comparison: None,
        };
        let queried = execute_query(
            &mut tx,
            &spec,
            &[builtin("billing_currency", "billing_currency")],
        )
        .await;
        assert_eq!(queried.len(), expected.len(), "{}", sample.provider);
        for row in queried {
            let currency = row["billing_currency"].as_str().expect("currency");
            assert_eq!(json_cost(&row, "billed_cost"), expected[currency].0);
            assert_eq!(json_cost(&row, "effective_cost"), expected[currency].1);
        }

        let replay =
            IngestionPipeline::ingest_csv_on_with_policy(&mut tx, csv, ConformancePolicy::Strict)
                .await
                .expect("same delivery replay");
        assert_eq!(replay.records_ingested, 0);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM cost_lines")
            .fetch_one(&mut *tx)
            .await
            .expect("row count");
        assert_eq!(
            count,
            i64::try_from(ROWS_PER_SAMPLE).expect("row count fits")
        );
        tx.rollback().await.expect("rollback fixture");
    }
}

use std::collections::BTreeSet;
use std::str::FromStr;

use bigdecimal::BigDecimal;
use chrono::{TimeZone, Utc};
use costtorch_generate::demo::{
    DemoConfig, EnrichmentPlan, build_initial_plans, materialize_plans,
};

fn config(months: usize) -> DemoConfig {
    DemoConfig {
        months,
        annual_run_rate: BigDecimal::from(2_000_000),
        as_of: Utc
            .with_ymd_and_hms(2026, 7, 11, 12, 0, 0)
            .single()
            .expect("timestamp"),
        seed: 42,
        generation_version: costtorch_generate::demo::DEFAULT_GENERATION_VERSION.to_string(),
    }
}

#[test]
fn monthly_exports_validate_and_parse_with_invoice_and_commitment_references() {
    let config = config(6);
    let mut plans = build_initial_plans(&config, &EnrichmentPlan::fallback()).expect("plans");
    // The last closed month has mature commitments and invoice references.
    // Keep a credit-producing batch there and all provider watermarks in the open month.
    let periods = plans.last_chunk_mut::<2>().expect("closed and open months");
    for provider in &mut periods[0].providers {
        provider.rows = provider.rows.min(256);
    }
    let datasets = materialize_plans(&config, periods).expect("datasets");

    let conformance = costtorch_ingest::validate_csv(&datasets.cost_and_usage)
        .expect("generated cost and usage validates");
    assert!(
        conformance.valid,
        "missing headers: {:?}; skipped rows: {}; deviations: {:?}",
        conformance.conformance.mandatory_missing,
        conformance.rows_skipped,
        conformance.conformance.deviations,
    );
    let commitments = costtorch_ingest::validate_csv(&datasets.contract_commitments)
        .expect("generated contract commitments validate");
    assert!(commitments.rows_total > 0);
    assert!(
        commitments.valid,
        "missing contract headers: {:?}; rejected rows: {}",
        commitments.conformance.mandatory_missing, commitments.rows_skipped,
    );
    let parsed = costtorch_ingest::focus_csv::parse_focus_csv_from_string(&datasets.cost_and_usage)
        .expect("generated cost and usage parses");
    let providers: BTreeSet<String> = parsed
        .records
        .iter()
        .map(|record| record.provider_name.clone())
        .collect();
    assert_eq!(providers.len(), costtorch_generate::demo::PROVIDER_COUNT);
    assert!(providers.contains("CoreWeave") && providers.contains("OVHcloud"));
    assert!(
        parsed.records.iter().any(|row| {
            row.charge_category.as_deref() == Some("Credit") && row.invoice_detail_id.is_some()
        }),
        "closed period must exercise credit invoice references"
    );
    assert!(
        parsed.records.iter().any(|row| {
            row.billing_period_start.date_naive() == periods[1].billing_period_start
                && row.commitment_discount_id.is_some()
        }),
        "open period must exercise commitment references"
    );
}

#[test]
fn parser_preserves_hourly_charge_periods_workload_tags_and_exact_costs() {
    let mut config = config(1);
    config.as_of = Utc
        .with_ymd_and_hms(2026, 8, 5, 0, 0, 0)
        .single()
        .expect("timestamp");
    let plans = build_initial_plans(&config, &EnrichmentPlan::fallback()).expect("plans");
    config.as_of = Utc
        .with_ymd_and_hms(2026, 9, 5, 0, 0, 0)
        .single()
        .expect("timestamp");
    let datasets = materialize_plans(&config, &plans).expect("datasets");
    let parsed = costtorch_ingest::focus_csv::parse_focus_csv_from_string(&datasets.cost_and_usage)
        .expect("generated cost and usage parses");

    let mut csv = csv::Reader::from_reader(datasets.cost_and_usage.as_bytes());
    let headers = csv.headers().expect("headers");
    let column = |name: &str| {
        headers
            .iter()
            .position(|field| field == name)
            .expect("cost column")
    };
    let start_column = column("ChargePeriodStart");
    let end_column = column("ChargePeriodEnd");
    let tags_column = column("Tags");
    let cost_column = column("EffectiveCost");
    let mut rows = csv.records();
    for record in parsed.records {
        let row = rows
            .next()
            .expect("corresponding CSV row")
            .expect("cost row");
        let start = record.charge_period_start.expect("charge start");
        let end = record.charge_period_end.expect("charge end");
        assert_eq!(
            start.format("%Y-%m-%d %H:%M:%S").to_string(),
            &row[start_column]
        );
        assert_eq!(
            end.format("%Y-%m-%d %H:%M:%S").to_string(),
            &row[end_column]
        );
        let tags: serde_json::Value = serde_json::from_str(&row[tags_column]).expect("tags");
        for key in ["Environment", "Workload"] {
            assert_eq!(record.tags.get(key), tags.get(key));
        }
        assert_eq!(
            record.effective_cost.expect("effective cost"),
            BigDecimal::from_str(&row[cost_column]).expect("CSV effective cost")
        );
    }
    assert!(rows.next().is_none(), "parser skipped cost rows");
}

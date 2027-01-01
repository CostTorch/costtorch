//! CostTorch catalog rules and period manifest parsing.

use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::catalog_evidence::{self, CatalogEvidence};
use costtorch_ingest::focus13::period_manifest::PeriodEvidenceManifest;
use serde_json::Value;

#[test]
fn reference_catalog_facts_are_typed_bound_and_check_the_export() {
    let bundle = costtorch_generate::reference13::build().unwrap();
    let files = bundle.files();
    let facts: Value = serde_json::from_str(&files["catalog-evidence.json"]).unwrap();
    let raw = files["cost_and_usage.csv"].as_bytes();
    let artifact = super::original("cost_and_usage.csv", raw);
    let evidence = CatalogEvidence {
        artifacts: vec![artifact],
        prices: serde_json::from_value(facts["prices"].clone()).unwrap(),
        rates: serde_json::from_value(facts["rates"].clone()).unwrap(),
        units: serde_json::from_value(facts["units"].clone()).unwrap(),
        policies: serde_json::from_value(facts["policies"].clone()).unwrap(),
        charges: serde_json::from_value(facts["charges"].clone()).unwrap(),
    };
    let report = catalog_evidence::evaluate(&evidence);
    let failures: Vec<_> = report
        .outcomes
        .iter()
        .filter(|outcome| outcome.result.status == RuleStatus::Failed)
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
    for id in [
        "COSTTORCH-CatalogEvidenceShape",
        "COSTTORCH-CatalogRateValues",
        "CAU-SkuPriceId-C-013-M",
        "CAU-SkuPriceId-C-014-C",
        "CAU-PricingUnit-C-008-M",
        "CAU-SkuPriceDetails-C-022-C",
    ] {
        assert_eq!(
            report
                .outcomes
                .iter()
                .find(|outcome| outcome.result.rule_id == id)
                .unwrap()
                .result
                .status,
            RuleStatus::Passed,
            "{id}"
        );
    }
    assert!(
        report
            .outcomes
            .iter()
            .any(|outcome| outcome.result.status == RuleStatus::Unknown)
    );
}

#[test]
fn reference_period_evidence_parses_as_a_manifest() {
    let bundle = costtorch_generate::reference13::build().unwrap();
    let files = bundle.files();
    let raw = &files["period-evidence.json"];
    let _manifest = PeriodEvidenceManifest::from_json(raw).unwrap();
}

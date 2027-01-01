//! Generated source facts must reach the CLI's normative leaf evaluation.

use super::reference::{run, status};
use serde_json::Value;

#[test]
fn generated_invoice_evidence_resolves_invoice_totals_without_hiding_unknowns() {
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    let report = run(directory.path());
    assert_eq!(report["status"], "incomplete");
    let artifacts = report["artifacts"].as_array().unwrap();
    let cost = artifacts
        .iter()
        .find(|artifact| artifact["report"]["dataset"] == "CostAndUsage")
        .unwrap();
    for id in [
        "CAU-BilledCost-C-007-M",
        "CAU-InvoiceId-C-008-M",
        "CAU-BillingCurrency-C-005-M",
    ] {
        assert_eq!(
            cost["report"]["results"]
                .as_array()
                .unwrap()
                .iter()
                .find(|rule| rule["rule_id"] == id)
                .unwrap()["status"],
            "passed",
            "{id}"
        );
    }
    assert_eq!(
        report["invoice_evidence"]["report"]["invoices"][0]["actual"],
        "6.25"
    );
    assert_eq!(
        report["invoice_evidence"]["report"]["invoices"][0]["variance"]
            .as_str()
            .unwrap()
            .parse::<bigdecimal::BigDecimal>()
            .unwrap(),
        bigdecimal::BigDecimal::from(0)
    );
    for artifact in artifacts {
        assert!(
            artifact["report"]["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|rule| rule["status"] != "failed")
        );
    }
    let path = directory.path().join("invoice-evidence.json");
    let mut evidence: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    evidence["invoices"][0]["payable_amount"] = Value::String("7.25".to_owned());
    std::fs::write(path, serde_json::to_string(&evidence).unwrap()).unwrap();
    let changed = run(directory.path());
    assert_eq!(changed["status"], "non_conformant");
}

fn assert_rule(report: &Value, dataset: &str, id: &str, expected: &str) {
    assert_eq!(status(report, dataset, id), expected, "{dataset} rule {id}");
}

#[test]
fn generated_catalog_and_period_evidence_checks_source_disagreements() {
    let directory = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(directory.path()).unwrap();
    let report = run(directory.path());
    for id in [
        "CAU-BillingPeriodStart-C-004-M",
        "CAU-BillingPeriodEnd-C-004-M",
        "CAU-ChargePeriodStart-C-004-M",
        "CAU-ChargePeriodEnd-C-004-M",
        "CAU-PricingUnit-C-008-M",
        "CAU-SkuPriceId-C-013-M",
        "CAU-SkuPriceId-C-014-C",
        "CAU-SkuPriceDetails-C-018-C",
        "CAU-SkuPriceDetails-C-022-C",
    ] {
        assert_rule(&report, "CostAndUsage", id, "passed");
    }
    for id in [
        "CCT-ContractPeriodStart-C-004-M",
        "CCT-ContractPeriodEnd-C-004-M",
        "CCT-ContractCommitmentPeriodStart-C-004-M",
        "CCT-ContractCommitmentPeriodEnd-C-004-M",
    ] {
        assert_rule(&report, "ContractCommitment", id, "passed");
    }
    assert_rule(&report, "CostAndUsage", "CAU-SkuPriceId-C-009-M", "unknown");

    let path = directory.path().join("catalog-evidence.json");
    let mut evidence: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    evidence["rates"][0]["quotes"][0]["amount"] = Value::String("1.250000000000000001".to_owned());
    std::fs::write(path, serde_json::to_string(&evidence).unwrap()).unwrap();
    let changed = run(directory.path());
    assert_eq!(changed["status"], "non_conformant");
    assert_rule(&changed, "CostAndUsage", "CAU-SkuPriceId-C-014-C", "failed");

    costtorch_generate::reference13::generate(directory.path()).unwrap();
    let path = directory.path().join("period-evidence.json");
    let mut evidence: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    evidence["periods"][0]["period"]["exclusive_end"] =
        Value::String("2026-04-01T02:00:00.000000000001Z".to_owned());
    std::fs::write(path, serde_json::to_string(&evidence).unwrap()).unwrap();
    let changed = run(directory.path());
    assert_eq!(changed["status"], "non_conformant");
    assert_rule(
        &changed,
        "CostAndUsage",
        "CAU-ChargePeriodEnd-C-004-M",
        "failed",
    );
}

//! The real CLI binds catalog source facts to original bytes and explicit scope.
use super::{report, status};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn fixture() -> (tempfile::TempDir, Value, Value) {
    let directory = tempfile::tempdir().unwrap();
    let raw = "BillingAccountId,ServiceProviderName,ServiceName,ResourceId,ChargeCategory,SkuId,SkuPriceId,PricingUnit,BillingCurrency,PricingCurrency,ListUnitPrice,ContractedUnitPrice,PricingCurrencyListUnitPrice,PricingCurrencyContractedUnitPrice,ChargePeriodStart,ChargePeriodEnd,SkuPriceDetails\naccount,Provider,Compute,resource,Usage,sku,price,Hours,USD,USD,1.25,1.25,1.25,1.25,2026-04-01T00:00:00Z,2026-04-01T01:00:00Z,{}\n";
    std::fs::write(directory.path().join("usage.csv"), raw).unwrap();
    let hash = hex::encode(Sha256::digest(raw.as_bytes()));
    let artifact = json!({"reference":"usage.csv","sha256":hash});
    let scope = json!({"generator_id":"generator","scope_id":"availability"});
    let source = json!({"reference":"source-catalog.json","sha256":"a".repeat(64)});
    let key = json!({"provider":"Provider","sku_price_id":"price"});
    let period = json!({"start":"2026-04-01T00:00:00Z","end":"2026-04-01T01:00:00Z"});
    let collection = json!({"focus_version":"1.3","scope":scope,"completeness":"complete","contract_commitments_supported":false,
        "instances":[{"dataset":"cost-and-usage","dataset_instance_id":"cau","artifact":"usage.csv","artifact_sha256":hash}],"catalog_evidence":"catalog-evidence.json"});
    let catalog = json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":"cau","artifact":artifact}],
        "prices":[{"key":key,"sku_id":"sku","service_name":"Compute","pricing_unit":"Hours","properties":{},"property_coverage":{"coverage":"complete","basis":source},"document":source}],
        "rates":[{"price":key,"revision_id":"april","validity":period,"applicability":{"kind":"public_list"},"quotes":[{"amount":"1.25","currency":"USD","unit":"Hours"}],"document":source}],
        "units":[{"provider":"Provider","label":"Hours","dimension":"time","scale_to_base":"3600","document":source}],
        "policies":[{"provider":"Provider","publishes_discount_exclusive_unit_prices":true,"negotiated_pricing":true,"document":source}],
        "charges":[{"artifact":artifact,"row":1,"price":key,"billing_account_id":"account","contract_id":null,"resource_id":"resource","service_name":"Compute","period":period,"billing_currency":"USD","pricing_currency":"USD","list_rate_revision":"april","contracted_rate":{"kind":"no_negotiated_discount_uses_list","revision_id":"april"}}]});
    (directory, collection, catalog)
}
fn run(directory: &std::path::Path, collection: &Value, catalog: &str) -> std::process::Output {
    std::fs::write(directory.join("collection.json"), collection.to_string()).unwrap();
    std::fs::write(directory.join("catalog-evidence.json"), catalog).unwrap();
    super::run_collection(directory)
}
#[test]
fn catalog_sidecar_resolves_specific_rules_without_certifying_history() {
    let (directory, collection, catalog) = fixture();
    let output = run(directory.path(), &collection, &catalog.to_string());
    assert!(!output.status.success());
    let report = report(&output);
    assert_eq!(status(&report, 0, "CAU-PricingUnit-C-008-M"), "passed");
    assert_eq!(status(&report, 0, "CAU-SkuPriceId-C-013-M"), "passed");
    assert_eq!(status(&report, 0, "CAU-SkuPriceId-C-009-M"), "unknown");
    assert!(
        report["catalog_evidence"]["report"]["evidence_boundary"]
            .as_str()
            .unwrap()
            .contains("not independently verified")
    );
}
#[test]
fn wrong_scope_does_not_resolve_catalog_requirements() {
    let (directory, collection, mut catalog) = fixture();
    catalog["collection_scope"]["scope_id"] = json!("other");
    let report = report(&run(directory.path(), &collection, &catalog.to_string()));
    assert_eq!(status(&report, 0, "CAU-SkuPriceId-C-013-M"), "unknown");
    assert!(
        report["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |rule| rule["rule_id"] == "COSTTORCH-CatalogCollectionBinding"
                    && rule["status"] == "failed"
            )
    );
}
#[test]
fn changed_hash_duplicate_keys_and_forged_decimal_objects_are_input_errors() {
    let (directory, collection, catalog) = fixture();
    let mut bad_hash = catalog.clone();
    bad_hash["instances"][0]["artifact"]["sha256"] = json!("0".repeat(64));
    let mut forged = catalog.clone();
    forged["rates"][0]["quotes"][0]["amount"] = json!({"$serde_json::private::Number":"1.25"});
    let duplicate = catalog.to_string().replace(
        "\"focus_version\":\"1.3\"",
        "\"focus_version\":\"1.3\",\"focus_version\":\"1.3\"",
    );
    for (bad, diagnostic) in [
        (bad_hash.to_string(), "verified original artifact"),
        (forged.to_string(), "decimal strings or JSON numbers"),
        (duplicate, "duplicate"),
    ] {
        let output = run(directory.path(), &collection, &bad);
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(diagnostic),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
#[test]
fn source_rate_disagreement_is_visible_with_original_row_location() {
    let (directory, collection, mut catalog) = fixture();
    catalog["rates"][0]["quotes"][0]["amount"] = json!("2");
    let report = report(&run(directory.path(), &collection, &catalog.to_string()));
    let rate = report["catalog_evidence"]["report"]["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|outcome| outcome["result"]["rule_id"] == "COSTTORCH-CatalogRateValues")
        .unwrap();
    assert_eq!(rate["result"]["status"], "failed");
    assert_eq!(report["status"], "non_conformant");
}

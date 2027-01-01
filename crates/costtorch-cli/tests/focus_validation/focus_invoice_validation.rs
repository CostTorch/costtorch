//! Strict invoice evidence is available on the real database-independent CLI.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn fixture() -> (tempfile::TempDir, Value, Value) {
    let directory = tempfile::tempdir().unwrap();
    let raw = "InvoiceId,BillingAccountId,InvoiceIssuerName,BillingCurrency,BilledCost\na,Account,Issuer,USD,10\n";
    std::fs::write(directory.path().join("usage.csv"), raw).unwrap();
    let hash = hex::encode(Sha256::digest(raw.as_bytes()));
    let scope = json!({"generator_id":"generator","scope_id":"availability"});
    let identity = json!({"reference":"usage.csv","sha256":hash});
    let key = json!({"issuer":"Issuer","billing_account_id":"Account","invoice_id":"a","billing_currency":"USD"});
    let doc = json!({"reference":"invoice.pdf","sha256":"a".repeat(64)});
    let complete = json!({"coverage":"complete","basis":doc});
    let collection = json!({"focus_version":"1.3","scope":scope,"completeness":"complete","contract_commitments_supported":false,
        "instances":[{"dataset":"cost-and-usage","dataset_instance_id":"cau1","artifact":"usage.csv","artifact_sha256":hash}],"invoice_evidence":"invoice-evidence.json"});
    let evidence = json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":"cau1","artifact":identity}],
        "invoices":[{"key":key,"state":"issued","payable_amount":"10","document":doc,"monetary_lines":[{"id":"line","amount":"10"}]}],
        "coverage":[{"invoice_key":key,"artifacts":[identity],"completeness":complete}],
        "charges":[{"artifact":identity,"row":1,"invoice":{"association":"invoice","key":key,"line_allocations":[{"line_id":"line","amount":"10"}],"line_allocation_completeness":complete},"payment_recipient":"invoice_issuer"}],
        "inventory":{"scope_reference":"issuer statement","accounts":[{"issuer":"Issuer","billing_account_id":"Account"}],"invoice_keys":[key],"completeness":complete}});
    (directory, collection, evidence)
}
fn run(directory: &std::path::Path, collection: &Value, evidence: &str) -> std::process::Output {
    std::fs::write(directory.join("collection.json"), collection.to_string()).unwrap();
    std::fs::write(directory.join("invoice-evidence.json"), evidence).unwrap();
    super::run_collection(directory)
}
#[test]
fn real_cli_resolves_invoice_leaves_without_claiming_full_conformance() {
    let (directory, collection, evidence) = fixture();
    let output = run(directory.path(), &collection, &evidence.to_string());
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    let rules = report["artifacts"][0]["report"]["results"]
        .as_array()
        .unwrap();
    assert!(
        rules
            .iter()
            .any(|rule| rule["rule_id"] == "CAU-BilledCost-C-007-M" && rule["status"] == "passed")
    );
    assert_eq!(
        report["invoice_evidence"]["report"]["invoices"][0]["actual"],
        "10"
    );
    assert_eq!(report["status"], "non_conformant");
}
#[test]
fn changed_sidecar_hash_and_duplicate_json_keys_are_input_errors() {
    let (directory, collection, mut evidence) = fixture();
    evidence["instances"][0]["artifact"]["sha256"] = json!("0".repeat(64));
    let output = run(directory.path(), &collection, &evidence.to_string());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("verified original artifact"));
    let (directory, collection, evidence) = fixture();
    let raw = evidence.to_string().replace(
        "\"focus_version\":\"1.3\"",
        "\"focus_version\":\"1.3\",\"focus_version\":\"1.3\"",
    );
    let output = run(directory.path(), &collection, &raw);
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("duplicate"));
}
#[test]
fn wrong_generator_scope_is_a_reported_binding_failure() {
    let (directory, collection, mut evidence) = fixture();
    evidence["collection_scope"]["generator_id"] = json!("other generator");
    let output = run(directory.path(), &collection, &evidence.to_string());
    let report: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    assert!(
        report["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |rule| rule["rule_id"] == "COSTTORCH-InvoiceCollectionBinding"
                    && rule["status"] == "failed"
            )
    );
}

#[test]
fn gzip_ndjson_invoice_binding_preserves_original_numeric_spelling() {
    use std::io::Write;
    for (number, expected) in [("1E1", "passed"), ("1e+1", "unknown")] {
        let (directory, mut collection, evidence) = fixture();
        let raw = format!(
            "{{\"InvoiceId\":\"a\",\"BillingAccountId\":\"Account\",\"InvoiceIssuerName\":\"Issuer\",\"BillingCurrency\":\"USD\",\"BilledCost\":{number}}}\n"
        );
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(raw.as_bytes()).unwrap();
        let bytes = encoder.finish().unwrap();
        let hash = hex::encode(Sha256::digest(&bytes));
        let old_hash = collection["instances"][0]["artifact_sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        std::fs::write(directory.path().join("usage.ndjson.gz"), bytes).unwrap();
        collection["instances"][0]["artifact"] = json!("usage.ndjson.gz");
        collection["instances"][0]["artifact_sha256"] = json!(hash);
        let evidence = evidence
            .to_string()
            .replace("usage.csv", "usage.ndjson.gz")
            .replace(&old_hash, &hash);
        let output = run(directory.path(), &collection, &evidence);
        let report: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        assert!(
            report["artifacts"][0]["report"]["results"]
                .as_array()
                .unwrap()
                .iter()
                .any(|rule| rule["rule_id"] == "CAU-BilledCost-C-007-M"
                    && rule["status"] == expected)
        );
        assert_eq!(
            report["invoice_evidence"]["report"]["invoices"][0]["locations"][0]["artifact"]["sha256"],
            hash
        );
        if number == "1e+1" {
            assert!(
                report["artifacts"][0]["report"]["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|rule| rule["rule_id"] == "CAU-BilledCost-C-002-M"
                        && rule["status"] == "failed")
            );
        }
    }
}

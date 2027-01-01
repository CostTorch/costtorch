//! Entity source sidecars retain exact original identities and declared scope.
use super::report;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn fixture() -> (tempfile::TempDir, Value, Value) {
    let dir = tempfile::tempdir().unwrap();
    let raw = "BillingAccountId,InvoiceIssuerName,ServiceProviderName,ServiceName\naccount,Issuer,Provider,Compute\n";
    std::fs::write(dir.path().join("usage.csv"), raw).unwrap();
    let hash = hex::encode(Sha256::digest(raw.as_bytes()));
    let artifact = json!({"reference":"usage.csv","sha256":hash});
    let scope = json!({"generator_id":"generator","scope_id":"availability"});
    let issuer = json!({"kind":"invoice_issuer","source_id":"original-issuer"});
    let provider = json!({"kind":"service_provider","source_id":"original-provider"});
    let account =
        json!({"kind":"billing_account","namespace":issuer,"source_id":"original-account"});
    let document = json!({"reference":"source-identities.json","sha256":"a".repeat(64)});
    let unknown = json!({"relationship":"unknown"});
    let name = json!({"assignment":"unknown"});
    let collection = json!({"focus_version":"1.3","scope":scope,"completeness":"complete","contract_commitments_supported":false,
        "instances":[{"dataset":"cost-and-usage","dataset_instance_id":"cau","artifact":"usage.csv","artifact_sha256":hash}],"entity_evidence":"entity-evidence.json"});
    let source = json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":"cau","artifact":artifact}],
        "namespaces":[{"key":issuer,"exported_name":"Issuer","document":document},{"key":provider,"exported_name":"Provider","document":document}],
        "entities":[{"key":account,"exported_ids":["account"],"document":document}],
        "inventories":[{"namespace":issuer,"kind":"billing_account","coverage":{"coverage":"complete_namespace_history","basis":document}}],
        "charges":[{"location":{"artifact":artifact,"row":1},"invoice_issuer":issuer,"service_provider":provider,"service_name":"Compute","billing_account":account,"billing_account_name":name,"resource":unknown,"resource_properties":null,"subaccount":unknown,"subaccount_name":name,"region":unknown,"hosting":{"infrastructure":{"infrastructure":"unknown"},"customer_selected":null,"provider_exposed":null},"document":document}]});
    (dir, collection, source)
}
fn run(path: &std::path::Path, collection: &Value, source: &str) -> std::process::Output {
    std::fs::write(path.join("collection.json"), collection.to_string()).unwrap();
    std::fs::write(path.join("entity-evidence.json"), source).unwrap();
    super::run_collection(path)
}
fn unique_status(report: &Value) -> &Value {
    &report["artifacts"][0]["report"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["rule_id"] == "CAU-BillingAccountId-C-004-M")
        .unwrap()["status"]
}
#[test]
fn entity_namespace_evidence_resolves_uniqueness_without_full_certification() {
    let (dir, collection, source) = fixture();
    let output = run(dir.path(), &collection, &source.to_string());
    assert!(!output.status.success());
    let report = report(&output);
    assert_eq!(unique_status(&report), "passed");
    assert_ne!(report["status"], "conformant");
    assert!(
        report["entity_evidence"]["evidence_boundary"]
            .as_str()
            .unwrap()
            .contains("not independently")
    );
}

#[test]
fn generated_entity_sidecar_resolves_closed_leaves_with_other_source_adapters() {
    let dir = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(dir.path()).unwrap();
    let collection: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("collection.json")).unwrap())
            .unwrap();
    let source = std::fs::read_to_string(dir.path().join("entity-evidence.json")).unwrap();
    let report = report(&run(dir.path(), &collection, &source));
    assert_eq!(report["status"], "incomplete");
    let usage = report["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|artifact| artifact["report"]["dataset"] == "CostAndUsage")
        .unwrap();
    for id in [
        "CAU-BillingAccountId-C-004-M",
        "CAU-ResourceId-C-007-M",
        "CAU-ResourceName-C-006-C",
        "CAU-RegionId-C-004-C",
        "CAU-HostProviderName-C-008-C",
        "CAU-HostProviderName-C-009-C",
    ] {
        let rule = usage["report"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|rule| rule["rule_id"] == id)
            .unwrap();
        assert_eq!(rule["status"], "passed", "{id}");
    }
}
#[test]
fn missing_namespace_history_and_wrong_scope_never_promote_uniqueness() {
    for mode in 0..2 {
        let (dir, collection, mut source) = fixture();
        if mode == 0 {
            source["inventories"] = json!([]);
        } else {
            source["collection_scope"]["scope_id"] = json!("other");
        }
        let report = report(&run(dir.path(), &collection, &source.to_string()));
        assert_eq!(unique_status(&report), "unknown");
        if mode == 1 {
            assert!(
                report["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(
                        |rule| rule["rule_id"] == "COSTTORCH-EntityCollectionBinding"
                            && rule["status"] == "failed"
                    )
            );
        }
    }
}
#[test]
fn entity_hash_substitution_and_duplicate_fields_are_input_errors() {
    let (dir, collection, source) = fixture();
    let mut changed = source.clone();
    changed["instances"][0]["artifact"]["sha256"] = json!("0".repeat(64));
    for (raw, operation) in [
        (changed.to_string(), "Bind entity evidence"),
        (
            source.to_string().replace(
                "\"focus_version\":\"1.3\"",
                "\"focus_version\":\"1.3\",\"focus_version\":\"1.3\"",
            ),
            "Read scoped entity evidence manifest",
        ),
    ] {
        let output = run(dir.path(), &collection, &raw);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(operation));
    }
}

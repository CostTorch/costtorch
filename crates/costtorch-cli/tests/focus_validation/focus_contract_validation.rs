//! Contract sidecars resolve both original datasets without database access.
use super::{run_collection, status};
use costtorch_ingest::focus13::collection::CollectionScope;
use costtorch_ingest::focus13::contract_evidence::*;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
fn proof(name: &str, value: &Value) -> EvidenceArtifact {
    let raw = value.to_string();
    let hash = hex::encode(Sha256::digest(raw.as_bytes()));
    EvidenceArtifact::from_bytes(
        name.to_owned(),
        ArtifactEncoding::JsonLines,
        raw.as_bytes(),
        &hash,
    )
    .unwrap()
}
fn fixture(
    path: &std::path::Path,
    usage_changes: &[(&str, Value)],
    commitment_changes: &[(&str, Value)],
) -> ContractEvidence {
    let mut usage = json!({"ServiceProviderName":"Service","InvoiceIssuerName":"Separate Issuer","BillingAccountId":"account","BillingCurrency":"USD","x_Event":"source-event","ContractApplied":{"Elements":[{"ContractId":"contract","ContractCommitmentId":"commitment","ContractCommitmentAppliedCost":1.25,"ContractCommitmentAppliedQuantity":null,"ContractCommitmentAppliedUnit":null}]}});
    let mut commitment = json!({"ContractId":"contract","ContractCommitmentId":"commitment","ContractCommitmentCategory":"Spend","ContractCommitmentType":"Monthly spend obligation","ContractCommitmentCost":10,"ContractCommitmentQuantity":null,"ContractCommitmentUnit":null,"BillingCurrency":"USD","ContractPeriodStart":"2026-04-01T00:00:00Z","ContractPeriodEnd":"2026-05-01T00:00:00Z","ContractCommitmentPeriodStart":"2026-04-01T00:00:00Z","ContractCommitmentPeriodEnd":"2026-05-01T00:00:00Z"});
    for (key, value) in usage_changes {
        usage[*key] = value.clone();
    }
    for (key, value) in commitment_changes {
        commitment[*key] = value.clone();
    }
    write(path, "usage.jsonl", &usage);
    write(path, "commitments.jsonl", &commitment);
    let usage = proof("usage.jsonl", &usage);
    let commitment = proof("commitments.jsonl", &commitment);
    let document = json!({"reference":"original-source","sha256":"a".repeat(64)});
    let contract_key = json!({"provider":"true-provider","source_id":"true-contract"});
    let commitment_key = json!({"provider":"true-provider","source_id":"true-commitment"});
    let customer = json!({"invoice_issuer":"Separate Issuer","billing_account_id":"account"});
    let period = json!({"start":"2026-04-01T00:00:00Z","end":"2026-05-01T00:00:00Z"});
    let complete = json!({"coverage":"complete_namespace_history","basis":document});
    ContractEvidence {
        scope:CollectionScope { generator_id:"generator".to_owned(),scope_id:"all fictional history".to_owned() },
        providers:serde_json::from_value(json!([{"source_id":"true-provider","name":"Service","document":document}])).unwrap(),
        contracts:serde_json::from_value(json!([{"key":contract_key,"exported_ids":["contract","contract-alias"],"customer":customer,"period":period,"document":document}])).unwrap(),
        commitments:serde_json::from_value(json!([{"key":commitment_key,"parent":contract_key,"exported_ids":["commitment","commitment-alias"],"period":period,"category":"spend","cost":{"amount":"10","currency":"USD"},"quantity":null,"commitment_type":{"source_id":"monthly-spend","display_name":"Monthly spend obligation"},"snapshot_id":"snapshot-April","document":document}])).unwrap(),
        inventories:serde_json::from_value(json!([{"provider":"true-provider","kind":"contract","coverage":complete},{"provider":"true-provider","kind":"commitment","coverage":complete}])).unwrap(),
        charges:serde_json::from_value(json!([{"location":{"artifact":usage.identity(),"row":1},"provider":"true-provider","customer":customer,"source_charge_id":"source-event","source_id_column":"x_Event","relationship":{"relationship":"related","commitments":[commitment_key]},"applications":[{"source_id":"application","commitment":commitment_key,"cost":{"amount":"1.25","currency":"USD"},"quantity":null,"document":document}],"application_coverage":{"coverage":"complete","basis":document},"elements":[{"element":1,"commitment":commitment_key,"application":"application"}],"document":document}])).unwrap(),
        commitment_rows:serde_json::from_value(json!([{"location":{"artifact":commitment.identity(),"row":1},"commitment":commitment_key,"snapshot_id":"snapshot-April","document":document}])).unwrap(),
        cost_and_usage:vec![usage],contract_commitments:vec![commitment],
    }
}

fn write(path: &std::path::Path, name: &str, value: &Value) {
    std::fs::write(path.join(name), value.to_string()).unwrap();
}
fn read(path: &std::path::Path, name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(path.join(name)).unwrap()).unwrap()
}
fn input(path: &std::path::Path, wrong_currency: bool) {
    let changes = if wrong_currency {
        vec![("BillingCurrency", json!("EUR"))]
    } else {
        Vec::new()
    };
    let evidence = fixture(path, &[], &changes);
    let instances:Vec<_>=[(&evidence.cost_and_usage[0],"cost-and-usage","usage"),(&evidence.contract_commitments[0],"contract-commitment","commitments")].into_iter().map(|(artifact,dataset,id)| json!({"dataset":dataset,"dataset_instance_id":id,"artifact":artifact.identity().reference,"artifact_sha256":artifact.identity().sha256,"context":"context.json"})).collect();
    write(
        path,
        "context.json",
        &json!({"capabilities":{"CONTRACT_COMMITMENTS_SUPPORTED":true}}),
    );
    write(
        path,
        "contracts.json",
        &json!({"focus_version":"1.3","collection_scope":evidence.scope,
        "instances":[{"dataset":"cost-and-usage","dataset_instance_id":"usage","artifact":evidence.cost_and_usage[0].identity()},{"dataset":"contract-commitment","dataset_instance_id":"commitments","artifact":evidence.contract_commitments[0].identity()}],
        "providers":evidence.providers,"contracts":evidence.contracts,"commitments":evidence.commitments,"inventories":evidence.inventories,"charges":evidence.charges,"commitment_rows":evidence.commitment_rows}),
    );
    write(
        path,
        "collection.json",
        &json!({"focus_version":"1.3","scope":evidence.scope,"completeness":"complete","contract_commitments_supported":true,"instances":instances,"contract_evidence":"contracts.json"}),
    );
}
fn report(path: &std::path::Path) -> Value {
    super::report(&run_collection(path))
}
#[test]
fn contract_sidecar_keeps_scope_and_missing_evidence_visible() {
    let dir = tempfile::tempdir().unwrap();
    input(dir.path(), false);
    let output = report(dir.path());
    assert_eq!(
        status(&output, 0, "CAU-ContractAppliedObject-O-049-M"),
        "passed"
    );
    assert_eq!(
        status(&output, 1, "CCT-ContractCommitmentCost-C-007-M"),
        "passed"
    );
    assert_ne!(output["status"], "conformant");
    assert!(
        output["contract_evidence"]["evidence_boundary"]
            .as_str()
            .unwrap()
            .contains("not independently verified")
    );
    let mut collection = read(dir.path(), "collection.json");
    let _ = collection
        .as_object_mut()
        .unwrap()
        .remove("contract_evidence");
    write(dir.path(), "collection.json", &collection);
    assert_eq!(
        status(&report(dir.path()), 1, "CCT-ContractCommitmentCost-C-007-M"),
        "unknown"
    );
}
#[test]
fn wrong_cct_currency_and_unrelated_source_scope_cannot_pass() {
    let dir = tempfile::tempdir().unwrap();
    input(dir.path(), true);
    let output = report(dir.path());
    assert_eq!(
        status(&output, 1, "CCT-ContractCommitmentCost-C-007-M"),
        "failed"
    );
    let mut source = read(dir.path(), "contracts.json");
    source["collection_scope"]["scope_id"] = json!("other");
    write(dir.path(), "contracts.json", &source);
    let output = report(dir.path());
    assert_eq!(
        status(&output, 1, "CCT-ContractCommitmentCost-C-007-M"),
        "unknown"
    );
    assert!(
        output["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |rule| rule["rule_id"] == "COSTTORCH-ContractCollectionBinding"
                    && rule["status"] == "failed"
            )
    );
}
#[test]
fn original_hash_unknown_source_fields_and_wrong_dataset_fail_before_reporting() {
    for mode in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        input(dir.path(), false);
        let mut source = read(dir.path(), "contracts.json");
        match mode {
            0 => source["instances"][1]["artifact"]["sha256"] = json!("0".repeat(64)),
            1 => source["inventories"][0]["coverage"]["passed"] = json!(true),
            _ => source["instances"][1]["dataset"] = json!("cost-and-usage"),
        }
        write(dir.path(), "contracts.json", &source);
        let output = run_collection(dir.path());
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("contract evidence"));
    }
}

//! Charge facts use the strict original-file boundary without a database connection.
use super::{run_collection, status};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn write(path: &std::path::Path, name: &str, value: &Value) {
    std::fs::write(path.join(name), value.to_string()).unwrap();
}
fn read(path: &std::path::Path, name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(path.join(name)).unwrap()).unwrap()
}
fn input(path: &std::path::Path) {
    let row = json!({"ServiceProviderName":"Provider","InvoiceIssuerName":"Issuer","BillingAccountId":"Account","BillingCurrency":"USD","PricingCurrency":"USD","ChargeCategory":"Usage","x_SourceChargeId":"event","BillingPeriodStart":"2026-04-01T00:00:00Z","BillingPeriodEnd":"2026-05-01T00:00:00Z","ChargePeriodStart":"2026-04-01T00:00:00Z","ChargePeriodEnd":"2026-05-01T00:00:00Z","AllocatedMethodId":null,"AllocatedMethodDetails":null,"AllocatedResourceId":null,"AllocatedTags":null,"AvailabilityZone":null,"CapacityReservationId":null,"ChargeClass":null,"CommitmentDiscountId":null,"PricingCategory":"Standard","PricingCurrencyEffectiveCost":10});
    write(path, "usage.jsonl", &row);
    let hash = hex::encode(Sha256::digest(row.to_string().as_bytes()));
    let artifact = json!({"reference":"usage.jsonl","sha256":hash});
    let scope = json!({"generator_id":"generator","scope_id":"account"});
    let document = json!({"reference":"events.json","sha256":"a".repeat(64)});
    let period = json!({"start":"2026-04-01T00:00:00Z","end":"2026-05-01T00:00:00Z"});
    write(
        path,
        "charges.json",
        &json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":"usage","artifact":artifact}],"charges":[{
            "location":{"artifact":artifact,"row":1},"source":{"provider":"Provider","invoice_issuer":"Issuer","billing_account_id":"Account","event_id":"event"},"source_id_column":"x_SourceChargeId","document":document,"kind":"usage","billing_period":period,"charge_period":period,"billing_currency":"USD","pricing_currency":"USD","allocation":{"allocation":"not_split"},"availability_zone":{"relationship":"none"},"capacity_reservation":{"relationship":"none"},"commitment":{"commitment":"none"},"correction":{"correction":"none"},"purchase":{"purchase":"not_purchase"},"pricing":{"mechanism":"predetermined_agreement","basis":{"id":"agreement","provider":"Provider","billing_account_id":"Account","validity":period,"pricing_currency":"USD","document":document}}
        }]}),
    );
    write(
        path,
        "context.json",
        &json!({"capabilities":{"MULTIPLE_PRICING_CATEGORIES_SUPPORTED":true}}),
    );
    write(
        path,
        "collection.json",
        &json!({"focus_version":"1.3","scope":scope,"completeness":"complete","contract_commitments_supported":false,"instances":[{"dataset":"cost-and-usage","dataset_instance_id":"usage","artifact":"usage.jsonl","artifact_sha256":hash,"context":"context.json"}],"charge_evidence":"charges.json"}),
    );
}
fn output_report(path: &std::path::Path) -> Value {
    super::report(&run_collection(path))
}

#[test]
fn charge_sidecar_emits_scoped_row_results_and_keeps_missing_evidence_visible() {
    let dir = tempfile::tempdir().unwrap();
    input(dir.path());
    let report = output_report(dir.path());
    assert_eq!(status(&report, 0, "CAU-PricingCategory-C-008-C"), "passed");
    assert_eq!(report["charge_evidence"]["rows"][0]["location"]["row"], 1);
    assert!(
        report["charge_evidence"]["evidence_boundary"]
            .as_str()
            .unwrap()
            .contains("not independently verified")
    );
    assert_ne!(report["status"], "conformant");
    let mut collection = read(dir.path(), "collection.json");
    let _ = collection
        .as_object_mut()
        .unwrap()
        .remove("charge_evidence");
    write(dir.path(), "collection.json", &collection);
    assert_eq!(
        status(&output_report(dir.path()), 0, "CAU-PricingCategory-C-008-C"),
        "unknown"
    );
}

#[test]
fn charge_sidecar_rejects_changed_hashes_and_unknown_source_fields_before_reporting() {
    for mode in 0..2 {
        let dir = tempfile::tempdir().unwrap();
        input(dir.path());
        let mut source = read(dir.path(), "charges.json");
        if mode == 0 {
            source["instances"][0]["artifact"]["sha256"] = json!("0".repeat(64));
        } else {
            source["charges"][0]["pricing"]["passed"] = json!(true);
        }
        write(dir.path(), "charges.json", &source);
        let output = run_collection(dir.path());
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("charge evidence"));
    }
}

#[test]
fn changed_export_and_unrelated_source_scope_do_not_become_passes() {
    for mode in 0..2 {
        let dir = tempfile::tempdir().unwrap();
        input(dir.path());
        let mut source = read(dir.path(), "charges.json");
        if mode == 0 {
            let mut row = read(dir.path(), "usage.jsonl");
            row["PricingCategory"] = json!("Dynamic");
            write(dir.path(), "usage.jsonl", &row);
            let hash = json!(hex::encode(Sha256::digest(row.to_string().as_bytes())));
            let mut collection = read(dir.path(), "collection.json");
            collection["instances"][0]["artifact_sha256"] = hash.clone();
            write(dir.path(), "collection.json", &collection);
            source["instances"][0]["artifact"]["sha256"] = hash.clone();
            source["charges"][0]["location"]["artifact"]["sha256"] = hash;
        } else {
            source["collection_scope"]["scope_id"] = json!("unrelated");
        }
        write(dir.path(), "charges.json", &source);
        let report = output_report(dir.path());
        assert_eq!(
            status(&report, 0, "CAU-PricingCategory-C-008-C"),
            if mode == 0 { "failed" } else { "unknown" }
        );
        if mode == 0 {
            assert_eq!(status(&report, 0, "CAU-PricingCategory-C-000-C"), "failed");
        } else {
            assert!(
                report["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(
                        |rule| rule["rule_id"] == "COSTTORCH-ChargeCollectionBinding"
                            && rule["status"] == "failed"
                    )
            );
        }
    }
}

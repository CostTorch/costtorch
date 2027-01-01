//! Entity source manifests bind scoped facts to immutable original artifacts.
use super::fixtures::{duplicated_first, manifest_with};
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::collection::DatasetAvailabilityInventory;
use costtorch_ingest::focus13::entity_evidence::evaluate;
use costtorch_ingest::focus13::entity_manifest::EntityEvidenceManifest;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use costtorch_ingest::focus13::{RuleStatus, WireType};
use serde_json::{Value, json};

fn input() -> (Value, EvidenceArtifact, DatasetAvailabilityInventory) {
    let raw=br#"{"InvoiceIssuerName":"Issuer","ServiceProviderName":"Provider","ServiceName":"Service","BillingAccountId":"account","BillingAccountName":"Account","ResourceId":null,"SubAccountId":null,"HostProviderName":null}"#;
    let artifact = super::fixtures::artifact("usage.jsonl", ArtifactEncoding::JsonLines, raw);
    let identity = artifact.identity();
    let scope = super::fixtures::scope("all provider identities");
    let issuer = json!({"kind":"invoice_issuer","source_id":"true issuer"});
    let provider = json!({"kind":"service_provider","source_id":"true provider"});
    let account = json!({"kind":"billing_account","namespace":issuer,"source_id":"true account"});
    let document = json!({"reference":"source.json","sha256":"a".repeat(64)});
    let namespace = |key: Value, name: &str| json!({"key":key,"exported_name":name,"billing_account_display_names":true,"provisioned_resources":false,"subaccounts":false,"regions":false,"document":document});
    let fields = json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":"usage","artifact":identity}],"namespaces":[namespace(issuer.clone(),"Issuer"),namespace(provider.clone(),"Provider")],"entities":[{"key":account,"exported_ids":["account"],"document":document}],"inventories":[{"namespace":issuer,"kind":"billing_account","coverage":{"coverage":"complete_namespace_history","basis":document}}],"charges":[{"location":{"artifact":identity,"row":1},"invoice_issuer":issuer,"service_provider":provider,"service_name":"Service","billing_account":account,"billing_account_name":{"assignment":"assigned","value":"Account"},"resource":{"relationship":"not_related"},"resource_properties":null,"subaccount":{"relationship":"not_related"},"subaccount_name":{"assignment":"unassigned"},"region":{"relationship":"non_regional"},"hosting":{"infrastructure":{"infrastructure":"none"},"customer_selected":false,"provider_exposed":false},"document":document}]});
    let inventory = super::fixtures::usage_inventory(scope, "usage", &artifact, &[]);
    (fields, artifact, inventory)
}
#[test]
fn entity_manifest_preserves_true_identity_and_shared_original_table() {
    let (fields, artifact, inventory) = input();
    let shared = artifact.clone();
    let bound = EntityEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    bound.validate_inventory(&inventory).unwrap();
    assert!(std::ptr::eq(
        shared.table(),
        bound.evidence().artifacts[0].table()
    ));
    assert_eq!(bound.evidence().entities[0].key.source_id, "true account");
    assert_eq!(bound.evidence().entities[0].exported_ids, ["account"]);
    assert_eq!(
        super::fixtures::outcome(
            &evaluate(bound.evidence()).outcomes,
            "CAU-BillingAccountId-C-004-M"
        )
        .status,
        RuleStatus::Passed
    );
}
#[test]
fn entity_manifest_rejects_unknown_fields_in_objects_and_enum_payloads() {
    let (fields, _, _) = input();
    for pointer in [
        "",
        "/collection_scope",
        "/namespaces/0",
        "/namespaces/0/key",
        "/entities/0",
        "/entities/0/key",
        "/inventories/0",
        "/inventories/0/coverage",
        "/charges/0",
        "/charges/0/location",
        "/charges/0/location/artifact",
        "/charges/0/resource",
        "/charges/0/billing_account_name",
        "/charges/0/hosting/infrastructure",
    ] {
        let mut changed = fields.clone();
        changed.pointer_mut(pointer).unwrap()["rule_passes"] = json!(true);
        assert!(
            EntityEvidenceManifest::from_json(&changed.to_string()).is_err(),
            "{pointer}"
        );
    }
    let duplicate = fields
        .to_string()
        .replace("\"row\":1", "\"row\":1,\"row\":2");
    assert!(EntityEvidenceManifest::from_json(&duplicate).is_err());
}
#[test]
fn entity_manifest_closes_every_enum_variant_payload() {
    let (fields, _, _) = input();
    for (pointer, variants) in [
        (
            "/charges/0/resource",
            vec![
                json!({"relationship":"unknown"}),
                json!({"relationship":"not_related"}),
                json!({"relationship":"related","entity":fields["entities"][0]["key"]}),
            ],
        ),
        (
            "/charges/0/region",
            vec![
                json!({"relationship":"unknown"}),
                json!({"relationship":"non_regional"}),
                json!({"relationship":"distinct","entity":fields["entities"][0]["key"],"name":{"assignment":"unassigned"}}),
            ],
        ),
        (
            "/charges/0/billing_account_name",
            vec![
                json!({"assignment":"unknown"}),
                json!({"assignment":"unassigned"}),
                json!({"assignment":"assigned","value":"Account"}),
            ],
        ),
        (
            "/charges/0/hosting/infrastructure",
            vec![
                json!({"infrastructure":"unknown"}),
                json!({"infrastructure":"none"}),
                json!({"infrastructure":"provider_undetermined"}),
                json!({"infrastructure":"identified","provider":fields["namespaces"][1]["key"]}),
            ],
        ),
        (
            "/inventories/0/coverage",
            vec![
                json!({"coverage":"partial"}),
                fields["inventories"][0]["coverage"].clone(),
            ],
        ),
    ] {
        for variant in variants {
            let mut changed = fields.clone();
            *changed.pointer_mut(pointer).unwrap() = variant;
            assert!(
                EntityEvidenceManifest::from_json(&changed.to_string()).is_ok(),
                "{pointer}"
            );
            changed.pointer_mut(pointer).unwrap()["rule_passes"] = json!(true);
            assert!(
                EntityEvidenceManifest::from_json(&changed.to_string()).is_err(),
                "{pointer}"
            );
        }
    }
}

#[test]
fn entity_manifest_limits_identifier_bytes_and_collection_size_before_indexes() {
    let (fields, _, _) = input();
    let mut huge = fields.clone();
    huge["entities"][0]["key"]["source_id"] = json!("x".repeat(65_537));
    assert!(EntityEvidenceManifest::from_json(&huge.to_string()).is_err());
    let mut many = fields;
    many["entities"][0]["exported_ids"] = json!(vec!["id"; 100_001]);
    assert!(EntityEvidenceManifest::from_json(&many.to_string()).is_err());
}
#[test]
fn entity_scope_instances_and_original_rows_cannot_be_substituted() {
    let (fields, artifact, _) = input();
    for (pointer, value) in [
        ("/focus_version", json!("1.4")),
        ("/collection_scope/scope_id", json!("")),
        ("/instances", json!([])),
        ("/instances", duplicated_first(&fields["instances"])),
        ("/instances/0/artifact/sha256", json!("b".repeat(64))),
        ("/charges/0/location/row", json!(0)),
        ("/charges/0/location/row", json!(2)),
        ("/charges/0/location/artifact/reference", json!("elsewhere")),
        ("/charges", duplicated_first(&fields["charges"])),
    ] {
        let raw = manifest_with(&fields, pointer, value);
        assert!(
            EntityEvidenceManifest::from_json(&raw)
                .and_then(|manifest| manifest.bind(vec![artifact.clone()]))
                .is_err(),
            "{pointer}: {raw}"
        );
    }
    assert!(
        EntityEvidenceManifest::from_json(&fields.to_string())
            .unwrap()
            .bind(vec![])
            .is_err()
    );
}
#[test]
fn entity_inventory_requires_all_cost_usage_instances_and_exact_original_types() {
    let (fields, artifact, inventory) = input();
    let bound = EntityEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    for mode in 0..8 {
        let mut changed = inventory.clone();
        match mode {
            0 => changed.scope.generator_id = "other".to_owned(),
            1 => changed.instances[0].dataset_instance_id = "other".to_owned(),
            2 => changed.instances[0].artifact_reference = "other".to_owned(),
            3 => changed.instances[0].table.rows[0][0] = "other".to_owned(),
            4 => {
                changed.instances[0].table.wire_types =
                    Some(vec![vec![
                        WireType::String;
                        changed.instances[0].table.headers.len()
                    ]]);
            }
            5 => changed.instances[0].dataset = FocusDataset::ContractCommitment,
            6 => changed.instances.clear(),
            _ => changed.instances.push(changed.instances[0].clone()),
        }
        assert!(bound.validate_inventory(&changed).is_err(), "{mode}");
    }
}
#[test]
fn uppercase_hashes_are_normalized_without_replacing_original_byte_proofs() {
    let (mut fields, artifact, inventory) = input();
    let upper = artifact.identity().sha256.to_ascii_uppercase();
    fields["instances"][0]["artifact"]["sha256"] = json!(upper);
    fields["charges"][0]["location"]["artifact"]["sha256"] = json!(upper);
    let bound = EntityEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifact.clone()])
        .unwrap();
    bound.validate_inventory(&inventory).unwrap();
    assert_eq!(
        bound.instances()["usage"].sha256,
        artifact.identity().sha256
    );
}

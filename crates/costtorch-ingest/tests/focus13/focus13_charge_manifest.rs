//! Source manifest decoding must not drop facts or substitute original FOCUS rows.

use super::fixtures::{duplicated_first, manifest_with};
use costtorch_ingest::focus13::WireType;
use costtorch_ingest::focus13::charge_manifest::ChargeEvidenceManifest;
use costtorch_ingest::focus13::collection::DatasetAvailabilityInventory;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use serde_json::{Value, json};

fn input() -> (Value, EvidenceArtifact, DatasetAvailabilityInventory) {
    let bytes = b"x_EventId\nevent\n";
    let artifact = super::fixtures::artifact("usage.csv", ArtifactEncoding::Csv, bytes);
    let scope = super::fixtures::scope("account");
    let fields = json!({
        "focus_version":"1.3", "collection_scope":scope,
        "instances":[{"dataset_instance_id":"cau", "artifact":artifact.identity()}],
        "charges":[{
            "location":{"artifact":artifact.identity(), "row":1},
            "source":{"provider":"Provider","invoice_issuer":"Issuer","billing_account_id":"Account","event_id":"event"},
            "source_id_column":"x_EventId", "document":{"reference":"source-events.json","sha256":"a".repeat(64)},
            "kind":"usage", "billing_period":{"start":"2026-04-01T00:00:00Z","end":"2026-05-01T00:00:00Z"},
            "charge_period":{"start":"2026-04-01T00:00:00.000000000001Z","end":"2026-04-01T00:00:00.000000000002Z"},
            "billing_currency":"USD", "pricing_currency":null,
            "allocation":{"allocation":"not_split"},
            "availability_zone":{"relationship":"none"},"capacity_reservation":{"relationship":"unknown"},
            "commitment":{"commitment":"none"},"correction":{"correction":"none"},
            "purchase":{"purchase":"not_purchase"},"pricing":{"mechanism":"unknown"}
        }]
    });
    let inventory = super::fixtures::usage_inventory(scope, "cau", &artifact, &[]);
    (fields, artifact, inventory)
}

#[test]
fn source_facts_bind_original_bytes_scope_and_exact_timestamp_spelling() {
    let (mut fields, artifact, inventory) = input();
    fields["instances"][0]["artifact"]["sha256"] =
        json!(artifact.identity().sha256.to_ascii_uppercase());
    fields["charges"][0]["location"]["artifact"]["sha256"] =
        json!(artifact.identity().sha256.to_ascii_uppercase());
    let evidence = ChargeEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifact.clone()])
        .unwrap();
    assert_eq!(evidence.scope(), &inventory.scope);
    assert_eq!(evidence.instances()["cau"], *artifact.identity());
    assert!(std::ptr::eq(
        evidence.evidence().artifacts[0].table(),
        artifact.table()
    ));
    assert_eq!(
        evidence.evidence().charges[0].charge_period.start,
        "2026-04-01T00:00:00.000000000001Z"
    );
    assert!(evidence.validate_inventory(&inventory).is_ok());
}

#[test]
fn unknown_fields_are_rejected_including_report_location_and_empty_variants() {
    let (fields, _, _) = input();
    for pointer in [
        "",
        "/collection_scope",
        "/instances/0",
        "/charges/0",
        "/charges/0/location",
        "/charges/0/source",
        "/charges/0/allocation",
        "/charges/0/availability_zone",
        "/charges/0/capacity_reservation",
        "/charges/0/commitment",
        "/charges/0/correction",
        "/charges/0/purchase",
        "/charges/0/pricing",
    ] {
        let mut changed = fields.clone();
        changed.pointer_mut(pointer).unwrap()["passed"] = json!(true);
        assert!(
            ChargeEvidenceManifest::from_json(&changed.to_string()).is_err(),
            "{pointer}"
        );
    }
    let duplicate = fields.to_string().replace(
        "\"focus_version\":\"1.3\"",
        "\"focus_version\":\"1.3\",\"focus_version\":\"1.3\"",
    );
    assert!(ChargeEvidenceManifest::from_json(&duplicate).is_err());
}

#[test]
fn original_row_bindings_reject_missing_changed_or_duplicate_sources() {
    let (fields, artifact, _) = input();
    for (pointer, value) in [
        ("/charges/0/location/row", json!(0)),
        ("/charges/0/location/row", json!(2)),
        ("/charges/0/location/artifact/sha256", json!("b".repeat(64))),
        ("/charges", duplicated_first(&fields["charges"])),
        ("/instances/0/artifact/reference", json!("other.csv")),
    ] {
        let raw = manifest_with(&fields, pointer, value);
        assert!(
            ChargeEvidenceManifest::from_json(&raw)
                .unwrap()
                .bind(vec![artifact.clone()])
                .is_err(),
            "{pointer}: {raw}"
        );
    }
    assert!(
        ChargeEvidenceManifest::from_json(&fields.to_string())
            .unwrap()
            .bind(Vec::new())
            .is_err()
    );
}

#[test]
fn inventory_binding_covers_all_cost_instances_and_preserves_native_types() {
    let (fields, artifact, inventory) = input();
    let evidence = ChargeEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    for mode in 0..7 {
        let mut changed = inventory.clone();
        match mode {
            0 => changed.scope.scope_id = "other".to_owned(),
            1 => changed.instances[0].dataset_instance_id = "other".to_owned(),
            2 => changed.instances[0].artifact_reference = "other.csv".to_owned(),
            3 => changed.instances[0].table.rows[0][0] = "other".to_owned(),
            4 => changed.instances[0].table.wire_types = Some(vec![vec![WireType::Number]]),
            5 => changed.instances.push(changed.instances[0].clone()),
            _ => changed.instances.clear(),
        }
        assert!(evidence.validate_inventory(&changed).is_err(), "mode{mode}");
    }
}

#[test]
fn explicit_version_scope_and_unique_instances_are_required() {
    let (fields, _, _) = input();
    for (pointer, value) in [
        ("/focus_version", json!("1.4")),
        ("/collection_scope/generator_id", json!(" ")),
        ("/instances", json!([])),
        ("/instances", duplicated_first(&fields["instances"])),
        ("/instances/0/artifact/sha256", json!("bad")),
    ] {
        let raw = manifest_with(&fields, pointer, value);
        assert!(
            ChargeEvidenceManifest::from_json(&raw).is_err(),
            "{pointer}: {raw}"
        );
    }
}

#[test]
fn excessive_source_literals_fail_at_the_input_boundary() {
    let (mut fields, _, _) = input();
    fields["charges"][0]["source"]["event_id"] = json!("x".repeat(65_537));
    let error = ChargeEvidenceManifest::from_json(&fields.to_string()).unwrap_err();
    assert!(error.to_string().contains("resource"));
}

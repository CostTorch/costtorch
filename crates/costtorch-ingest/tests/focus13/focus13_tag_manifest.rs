//! Tag source manifests cannot substitute unrelated original tables or scope.
use super::fixtures::{duplicated_first, manifest_with};
use std::io::Write;

use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::collection::DatasetAvailabilityInventory;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use costtorch_ingest::focus13::tag_evidence::{TagValue, evaluate};
use costtorch_ingest::focus13::tag_manifest::TagEvidenceManifest;
use costtorch_ingest::focus13::{RuleStatus, WireType};
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn input() -> (Value, EvidenceArtifact, DatasetAvailabilityInventory) {
    let raw = b"{\"Tags\":{\"x\":1.00}}\n";
    let artifact = super::fixtures::artifact("usage.jsonl", ArtifactEncoding::JsonLines, raw);
    let identity = artifact.identity();
    let scope = super::fixtures::scope("account exports");
    let doc = json!({"reference":"source.json","sha256":"a".repeat(64)});
    let complete = json!({"coverage":"complete","basis":doc});
    let fields = json!({
        "focus_version":"1.3", "collection_scope":scope,
        "instances":[{"dataset_instance_id":"cau","artifact":identity}],
        "registry":{"scope":scope,"schemes":[{"id":"user","owner":"user","prefix":null}],"completeness":complete,"document":doc,"reserved_prefix_policy":null},
        "charges":[{"artifact":identity,"row":1,"layers":[{"priority":1,"document":doc,"tags":[{"scheme_id":"user","key":"x","value":{"kind":"number","value":"1E0"}}]}],"completeness":complete,"finalization":{"precedence":"higher_priority_wins","document":doc}}]
    });
    let inventory = super::fixtures::usage_inventory(scope, "cau", &artifact, &[]);
    (fields, artifact, inventory)
}

#[test]
fn strict_tag_manifest_binds_shared_original_table_and_exact_source_scalar() {
    let (raw, artifact, inventory) = input();
    let shared = artifact.clone();
    let bound = TagEvidenceManifest::from_json(&raw.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    bound.validate_inventory(&inventory).unwrap();
    assert!(std::ptr::eq(
        shared.table(),
        bound.evidence().artifacts[0].table()
    ));
    assert_eq!(
        bound.evidence().charges[0].layers[0].tags[0].value,
        TagValue::Number("1E0".to_owned())
    );
    let report = evaluate(bound.evidence());
    assert_eq!(
        report.rows()[0].status("CAU-Tags-C-005-M"),
        Some(RuleStatus::Passed)
    );
}

#[test]
fn tag_wire_decoder_rejects_duplicates_unknown_fields_and_forged_pass_flags() {
    let (fields, _, _) = input();
    let raw = fields.to_string();
    let duplicate = raw.replace("\"priority\":1", "\"priority\":1,\"priority\":2");
    assert!(TagEvidenceManifest::from_json(&duplicate).is_err());
    for path in [
        "",
        "/collection_scope",
        "/registry",
        "/charges/0/layers/0/tags/0",
    ] {
        let mut changed = fields.clone();
        changed.pointer_mut(path).unwrap()["rule_passes"] = json!({"CAU-Tags-C-005-M":true});
        assert!(
            TagEvidenceManifest::from_json(&changed.to_string()).is_err(),
            "{path}"
        );
    }
}

#[test]
fn tag_manifest_requires_unique_original_bindings_and_explicit_generator_scope() {
    let (fields, artifact, _) = input();
    let mut other = fields["instances"][0].clone();
    other["dataset_instance_id"] = json!("other");
    other["artifact"]["sha256"] = json!("b".repeat(64));
    for (pointer, value) in [
        ("/collection_scope/generator_id", json!(" ")),
        ("/registry/scope/scope_id", json!("another scope")),
        ("/instances/0/artifact/sha256", json!("invalid")),
        ("/instances", duplicated_first(&fields["instances"])),
        ("/instances", json!([])),
        ("/instances/0/dataset_instance_id", json!("")),
        ("/instances", json!([fields["instances"][0], other])),
    ] {
        let raw = manifest_with(&fields, pointer, value);
        assert!(
            TagEvidenceManifest::from_json(&raw).is_err(),
            "{pointer}: {raw}"
        );
    }
    for artifacts in [vec![], vec![artifact.clone(), artifact]] {
        assert!(
            TagEvidenceManifest::from_json(&fields.to_string())
                .unwrap()
                .bind(artifacts)
                .is_err()
        );
    }
}

#[test]
fn source_rows_and_original_hashes_are_checked_during_binding() {
    let (fields, artifact, _) = input();
    for (pointer, value) in [
        ("/charges/0/row", json!(0)),
        ("/charges/0/row", json!(2)),
        ("/charges/0/artifact/reference", json!("other.jsonl")),
        ("/instances/0/artifact/sha256", json!("b".repeat(64))),
        ("/charges", duplicated_first(&fields["charges"])),
    ] {
        let raw = manifest_with(&fields, pointer, value);
        assert!(
            TagEvidenceManifest::from_json(&raw)
                .and_then(|m| m.bind(vec![artifact.clone()]))
                .is_err(),
            "{pointer}: {raw}"
        );
    }
}

#[test]
fn collection_binding_requires_all_cost_usage_instances_and_exact_wire_types() {
    let (fields, artifact, inventory) = input();
    let bound = TagEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    for mode in 0..9 {
        let mut changed = inventory.clone();
        match mode {
            0 => changed.scope.generator_id = "other".to_owned(),
            1 => changed.instances[0].dataset_instance_id = "other".to_owned(),
            2 => changed.instances[0].artifact_reference = "other.jsonl".to_owned(),
            3 => changed.instances[0].table.rows[0][0] = "{}".to_owned(),
            4 => changed.instances[0].table.wire_types = Some(vec![vec![WireType::String]]),
            5 => changed.instances[0].dataset = FocusDataset::ContractCommitment,
            6 => changed.instances.clear(),
            7 => {
                let mut extra = changed.instances[0].clone();
                extra.dataset_instance_id = "extra".to_owned();
                changed.instances.push(extra);
            }
            _ => changed.instances.push(changed.instances[0].clone()),
        }
        assert!(bound.validate_inventory(&changed).is_err(), "mode {mode}");
    }
    let mut with_companion = inventory;
    let mut companion = with_companion.instances[0].clone();
    companion.dataset = FocusDataset::ContractCommitment;
    companion.dataset_instance_id = "cct".to_owned();
    companion.artifact_reference = "cct.csv".to_owned();
    with_companion.instances.push(companion);
    bound.validate_inventory(&with_companion).unwrap();
}

#[test]
fn numeric_tag_literals_are_preflighted_without_rounding_or_object_coercion() {
    let (fields, artifact, _) = input();
    for literal in [
        json!("1".repeat(65_537)),
        json!("NaN"),
        json!("01"),
        json!({"$serde_json::private::Number":"1"}),
        json!(1),
    ] {
        let mut changed = fields.clone();
        changed["charges"][0]["layers"][0]["tags"][0]["value"]["value"] = literal;
        assert!(TagEvidenceManifest::from_json(&changed.to_string()).is_err());
    }
    let mut bounded = fields;
    bounded["charges"][0]["layers"][0]["tags"][0]["value"]["value"] = json!("1E99999999999");
    let bound = TagEvidenceManifest::from_json(&bounded.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    assert_eq!(
        evaluate(bound.evidence()).rows()[0].status("CAU-Tags-C-005-M"),
        Some(RuleStatus::Unknown)
    );
}

#[test]
fn gzip_binding_uses_original_compressed_bytes_and_normalizes_hash_case() {
    let (mut fields, _, mut inventory) = input();
    let raw = b"{\"Tags\":{\"x\":1.00}}\n";
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(raw).unwrap();
    let bytes = encoder.finish().unwrap();
    let hash = hex::encode_upper(Sha256::digest(&bytes));
    let source = json!({"reference":"usage.jsonl.gz","sha256":hash});
    fields["instances"][0]["artifact"] = source.clone();
    fields["charges"][0]["artifact"] = source;
    inventory.instances[0].artifact_reference = "usage.jsonl.gz".to_owned();
    let artifact = EvidenceArtifact::from_bytes(
        "usage.jsonl.gz".to_owned(),
        ArtifactEncoding::JsonLinesGzip,
        &bytes,
        &hash,
    )
    .unwrap();
    let bound = TagEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    bound.validate_inventory(&inventory).unwrap();
    assert_eq!(bound.instances()["cau"].sha256, hash.to_ascii_lowercase());
    let raw_hash = hex::encode(Sha256::digest(raw));
    assert!(
        EvidenceArtifact::from_bytes(
            "usage.jsonl.gz".to_owned(),
            ArtifactEncoding::JsonLinesGzip,
            &bytes,
            &raw_hash
        )
        .is_err()
    );
}

#[test]
fn empty_enum_payloads_cannot_hide_extra_source_claim_fields() {
    let (fields, _, _) = input();
    for (pointer, value) in [
        (
            "/registry/completeness",
            json!({"coverage":"partial","passed":true}),
        ),
        (
            "/charges/0/completeness",
            json!({"coverage":"partial","passed":true}),
        ),
        (
            "/charges/0/layers/0/tags/0/value",
            json!({"kind":"null","passed":true}),
        ),
        (
            "/charges/0/layers/0/tags/0/value",
            json!({"kind":"valueless","passed":true}),
        ),
    ] {
        let raw = manifest_with(&fields, pointer, value);
        assert!(
            TagEvidenceManifest::from_json(&raw).is_err(),
            "{pointer}: {raw}"
        );
    }
}

#[test]
fn reserved_prefix_policy_partial_coverage_rejects_extra_payload_claims() {
    let (mut fields, _, _) = input();
    fields["registry"]["reserved_prefix_policy"] = json!({
        "prefixes":["provider:"], "completeness":{"coverage":"partial"},
        "action":"reject_assignments", "document":{"reference":"policy.json","sha256":"a".repeat(64)}
    });
    assert!(TagEvidenceManifest::from_json(&fields.to_string()).is_ok());
    fields["registry"]["reserved_prefix_policy"]["completeness"]["passed"] = json!(true);
    assert!(TagEvidenceManifest::from_json(&fields.to_string()).is_err());
}

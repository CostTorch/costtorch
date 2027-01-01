//! Tag source manifests cannot substitute unrelated original tables or scope.
use super::fixtures::{assert_artifact_status, assert_collection_rule};
use costtorch_ingest::focus13::RuleStatus::{Failed, Passed, Unknown};
use costtorch_ingest::focus13::collection::DatasetAvailabilityInventory;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};

use costtorch_ingest::focus13::ConformanceStatus;
use costtorch_ingest::focus13::collection::{
    CollectionReport, CollectionSourceEvidence, validate_collection_with_sources,
};
use costtorch_ingest::focus13::tag_manifest::TagEvidenceManifest;
use serde_json::{Value, json};

fn input() -> (Value, EvidenceArtifact, DatasetAvailabilityInventory) {
    let (fields, artifact, mut inventory) = super::focus13_tag_manifest::input();
    inventory.instances[0]
        .context
        .capabilities
        .extend([("TAGGING_SUPPORTED".to_owned(), true)]);
    (fields, artifact, inventory)
}

fn report(
    fields: &Value,
    artifacts: Vec<EvidenceArtifact>,
    inventory: &DatasetAvailabilityInventory,
) -> CollectionReport {
    let tags = TagEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(artifacts)
        .unwrap();
    validate_collection_with_sources(
        inventory,
        &CollectionSourceEvidence {
            tags: Some(tags),
            ..CollectionSourceEvidence::default()
        },
    )
}
#[test]
fn computed_tag_source_facts_resolve_only_closed_applicable_rules() {
    let (fields, artifact, inventory) = input();
    let report = report(&fields, vec![artifact], &inventory);
    for id in ["CAU-Tags-C-004-M", "CAU-Tags-C-005-M", "CAU-Tags-C-010-C"] {
        assert_artifact_status(&report, 0, id, Passed);
    }
    assert_ne!(report.status, ConformanceStatus::Conformant);
    assert!(
        report
            .results
            .iter()
            .all(|rule| !rule.rule_id.starts_with("CAU-Tags-"))
    );
}
#[test]
fn tag_collection_binding_rejects_changed_scope_and_raw_values() {
    for mode in 0..2 {
        let (fields, artifact, mut inventory) = input();
        if mode == 0 {
            inventory.scope.scope_id = "other".to_owned();
        } else {
            inventory.instances[0].table.rows[0][0] = "{}".to_owned();
        }
        let report = report(&fields, vec![artifact], &inventory);
        assert_artifact_status(&report, 0, "CAU-Tags-C-005-M", Unknown);
        assert_collection_rule(&report, "COSTTORCH-TagCollectionBinding", Failed);
    }
}
#[test]
fn a_changed_final_tag_recomputes_the_parent_requirement() {
    let (mut fields, artifact, inventory) = input();
    fields["charges"][0]["layers"][0]["tags"][0]["value"]["value"] = json!("2");
    let report = report(&fields, vec![artifact], &inventory);
    for id in ["CAU-Tags-C-005-M", "CAU-Tags-C-000-C"] {
        assert_artifact_status(&report, 0, id, Failed);
    }
}
#[test]
fn unknown_tag_finalization_cannot_establish_conformance() {
    let (mut fields, artifact, inventory) = input();
    fields["charges"][0]["finalization"] = Value::Null;
    let report = report(&fields, vec![artifact], &inventory);
    assert_artifact_status(&report, 0, "CAU-Tags-C-005-M", Unknown);
}

#[test]
fn tag_row_proofs_keep_artifact_identity_and_original_row_ordinals() {
    let (mut fields, first, mut inventory) = input();
    let raw = b"{\"Tags\":{\"x\":2}}\n";
    let second = super::fixtures::artifact("second.jsonl", ArtifactEncoding::JsonLines, raw);
    let mut instance = inventory.instances[0].clone();
    instance.dataset_instance_id = "other".to_owned();
    instance.artifact_reference = "second.jsonl".to_owned();
    instance.table = second.table().clone();
    inventory.instances.push(instance);
    let mut fact = fields["charges"][0].clone();
    fact["artifact"] = json!(second.identity());
    fields["charges"].as_array_mut().unwrap().push(fact);
    fields["instances"]
        .as_array_mut()
        .unwrap()
        .push(json!({"dataset_instance_id":"other","artifact":second.identity()}));
    let report = report(&fields, vec![first, second], &inventory);
    assert_artifact_status(&report, 0, "CAU-Tags-C-005-M", Passed);
    let failed = super::fixtures::artifact_rule(&report, 1, "CAU-Tags-C-005-M");
    assert_eq!(failed.status, Failed);
    assert_eq!(failed.rows, vec![1]);
    assert_eq!(
        report.tag_evidence.unwrap().rows[1]
            .location
            .artifact
            .reference,
        "second.jsonl"
    );
}

#[test]
fn resource_limited_tag_sources_stay_unknown_without_row_passes() {
    let (mut fields, artifact, inventory) = input();
    fields["charges"][0]["layers"][0]["tags"][0]["value"]["value"] = json!("1E100000");
    let report = report(&fields, vec![artifact], &inventory);
    assert_artifact_status(&report, 0, "CAU-Tags-C-005-M", Unknown);
    assert_ne!(report.status, ConformanceStatus::Conformant);
}

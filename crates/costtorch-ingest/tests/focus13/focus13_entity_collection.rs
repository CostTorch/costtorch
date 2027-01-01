//! Source identities remain distinct from labels, aliases and incomplete history.

use super::fixtures::{assert_artifact_status, assert_collection_rule};
use super::focus13_entity_evidence::{assigned, evidence};
use costtorch_ingest::focus13::ConformanceStatus;
use costtorch_ingest::focus13::RuleStatus::{Failed, NotApplicable, Passed, Unknown};
use costtorch_ingest::focus13::collection::*;
use costtorch_ingest::focus13::entity_evidence::*;
use costtorch_ingest::focus13::entity_manifest::*;
use serde_json::json;

fn inputs(input: &EntityEvidence) -> (DatasetAvailabilityInventory, CollectionSourceEvidence) {
    let fields = json!({"focus_version":"1.3","collection_scope":input.scope,"instances":[{"dataset_instance_id":"cau","artifact":input.artifacts[0].identity()}],"namespaces":input.namespaces,"entities":input.entities,"inventories":input.inventories,"charges":input.charges});
    let evidence = EntityEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(input.artifacts.clone())
        .unwrap();
    let inventory =
        super::fixtures::usage_inventory(input.scope.clone(), "cau", &input.artifacts[0], &[]);
    (
        inventory,
        CollectionSourceEvidence {
            entities: Some(evidence),
            ..CollectionSourceEvidence::default()
        },
    )
}
#[test]
fn entity_facts_resolve_scoped_identity_and_relationship_requirements() {
    let (inventory, sources) = inputs(&evidence(&[]));
    let report = validate_collection_with_sources(&inventory, &sources);
    for id in [
        "CAU-BillingAccountId-C-004-M",
        "CAU-ResourceId-C-007-M",
        "CAU-ResourceId-C-005-C",
        "CAU-SubAccountId-C-005-C",
        "CAU-RegionId-C-004-C",
        "CAU-HostProviderName-C-006-M",
    ] {
        assert_artifact_status(&report, 0, id, Passed);
    }
    assert_ne!(report.status, ConformanceStatus::Conformant);
    assert!(
        report
            .results
            .iter()
            .all(|rule| !rule.rule_id.starts_with("CAU-"))
    );
}
#[test]
fn entity_binding_changes_do_not_promote_original_source_facts() {
    for mode in 0..4 {
        let (mut inventory, sources) = inputs(&evidence(&[]));
        match mode {
            0 => inventory.scope.scope_id = "changed".to_owned(),
            1 => inventory.instances[0].dataset_instance_id = "changed".to_owned(),
            2 => inventory.instances[0].table.rows[0][0] = "changed".to_owned(),
            _ => inventory.instances[0].artifact_reference = "changed".to_owned(),
        }
        let report = validate_collection_with_sources(&inventory, &sources);
        assert_artifact_status(&report, 0, "CAU-BillingAccountId-C-004-M", Unknown);
        assert_collection_rule(&report, "COSTTORCH-EntityCollectionBinding", Failed);
    }
}
#[test]
fn partial_namespace_history_cannot_prove_identifier_uniqueness() {
    let mut input = evidence(&[]);
    input.inventories.clear();
    let (inventory, sources) = inputs(&input);
    let report = validate_collection_with_sources(&inventory, &sources);
    assert_artifact_status(&report, 0, "CAU-BillingAccountId-C-004-M", Unknown);
    assert_artifact_status(&report, 0, "CAU-ResourceId-C-007-M", Unknown);
}
#[test]
fn conflicting_source_identity_fails_without_overriding_row_applicability() {
    let mut input = evidence(&[]);
    let mut other = input.entities[0].clone();
    other.key.source_id = "other-true-account".to_owned();
    input.entities.push(other);
    let (inventory, sources) = inputs(&input);
    let report = validate_collection_with_sources(&inventory, &sources);
    assert_artifact_status(&report, 0, "CAU-BillingAccountId-C-004-M", Failed);
    assert_artifact_status(&report, 0, "CAU-ResourceId-C-004-C", NotApplicable);
}

#[test]
fn entity_row_failure_recomputes_parents_and_reports_only_the_failing_row() {
    let mut input = evidence(&[]);
    let artifact =
        super::fixtures::with_second_row(&input.artifacts[0], &[("ResourceName", "resource")]);
    input.charges[0].location.artifact = artifact.identity().clone();
    let mut second_fact = input.charges[0].clone();
    second_fact.location.row = 2;
    second_fact.resource_properties.as_mut().unwrap().name = assigned("resource");
    input.charges.push(second_fact);
    input.artifacts = vec![artifact];
    let (mut inventory, sources) = inputs(&input);
    for capability in [
        "BILLING_BASED_ON_PROVISIONED_RESOURCES_SUPPORTED",
        "RESOURCE_TYPE_ASSIGNMENT_SUPPORTED",
    ] {
        let _ = inventory.instances[0]
            .context
            .capabilities
            .insert(capability.to_owned(), true);
    }
    let report = validate_collection_with_sources(&inventory, &sources);
    let result = super::fixtures::artifact_rule(&report, 0, "CAU-ResourceName-C-006-C");
    assert_eq!(result.status, Failed);
    assert_eq!(result.rows, [2]);
    assert_artifact_status(&report, 0, "CAU-ResourceName-C-000-C", Failed);
}

#[test]
fn source_naming_capability_cannot_override_static_account_name_nullability() {
    let mut input = evidence(&[("BillingAccountName", "")]);
    input.namespaces[0].billing_account_display_names = Some(false);
    input.charges[0].billing_account_name = SourceName::Unassigned;
    let (mut inventory, sources) = inputs(&input);
    let _ = inventory.instances[0]
        .context
        .capabilities
        .insert("ACCOUNT_NAMING_SUPPORTED".to_owned(), true);
    let report = validate_collection_with_sources(&inventory, &sources);
    assert_artifact_status(&report, 0, "CAU-BillingAccountName-C-003-C", Failed);
    assert_collection_rule(&report, "COSTTORCH-EntityCollectionBinding", Failed);
}

#[test]
fn entity_binding_rejects_reverse_naming_capability_contradiction() {
    let (mut inventory, sources) = inputs(&evidence(&[]));
    let _ = inventory.instances[0]
        .context
        .capabilities
        .insert("ACCOUNT_NAMING_SUPPORTED".to_owned(), false);
    let report = validate_collection_with_sources(&inventory, &sources);
    assert_collection_rule(&report, "COSTTORCH-EntityCollectionBinding", Failed);
}

#[test]
fn missing_duplicate_source_capability_does_not_weaken_static_name_requirement() {
    let mut input = evidence(&[("BillingAccountName", "")]);
    input.namespaces[0].billing_account_display_names = None;
    input.charges[0].billing_account_name = SourceName::Unassigned;
    let (mut inventory, sources) = inputs(&input);
    let _ = inventory.instances[0]
        .context
        .capabilities
        .insert("ACCOUNT_NAMING_SUPPORTED".to_owned(), true);
    let report = validate_collection_with_sources(&inventory, &sources);
    assert_artifact_status(&report, 0, "CAU-BillingAccountName-C-003-C", Failed);
    assert_collection_rule(&report, "COSTTORCH-EntityCollectionBinding", Passed);
}

#[test]
fn unassigned_resource_name_requires_null_even_when_resource_id_is_populated() {
    let mut input = evidence(&[]);
    input.charges[0].resource_properties.as_mut().unwrap().name = SourceName::Unassigned;
    let (mut inventory, sources) = inputs(&input);
    for capability in [
        "BILLING_BASED_ON_PROVISIONED_RESOURCES_SUPPORTED",
        "RESOURCE_TYPE_ASSIGNMENT_SUPPORTED",
    ] {
        let _ = inventory.instances[0]
            .context
            .capabilities
            .insert(capability.to_owned(), true);
    }
    let report = validate_collection_with_sources(&inventory, &sources);
    assert_artifact_status(&report, 0, "CAU-ResourceName-C-004-C", Failed);
    assert_artifact_status(&report, 0, "CAU-ResourceName-C-003-C", Failed);
    assert_artifact_status(&report, 0, "CAU-ResourceName-C-000-C", Failed);
}

//! Contract source semantics remain scoped to exact original FOCUS rows.
use super::fixtures::{artifact_rule, assert_artifact_status, assert_collection_rule};
use super::focus13_contract_evidence::fixture;
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::RuleStatus::{Failed, NotApplicable, Passed, Unknown};
use costtorch_ingest::focus13::collection::{
    CollectionReport, CollectionSourceEvidence, DatasetAvailabilityInventory,
    InventoryCompleteness, validate_collection_with_sources,
};
use costtorch_ingest::focus13::contract_evidence::*;
use costtorch_ingest::focus13::contract_manifest::ContractEvidenceManifest;
use costtorch_ingest::focus13::{ConformanceStatus, WireType};
use serde_json::{Value, json};

fn input(evidence: &ContractEvidence) -> (Value, DatasetAvailabilityInventory) {
    let source = json!({"focus_version":"1.3","collection_scope":evidence.scope,
        "instances":[{"dataset":"cost-and-usage","dataset_instance_id":"usage","artifact":evidence.cost_and_usage[0].identity()},{"dataset":"contract-commitment","dataset_instance_id":"commitments","artifact":evidence.contract_commitments[0].identity()}],
        "providers":evidence.providers,"contracts":evidence.contracts,"commitments":evidence.commitments,"inventories":evidence.inventories,"charges":evidence.charges,"commitment_rows":evidence.commitment_rows});
    let capabilities = &["CONTRACT_COMMITMENTS_SUPPORTED"];
    let inventory = DatasetAvailabilityInventory {
        scope: evidence.scope.clone(),
        completeness: InventoryCompleteness::Complete,
        contract_commitments_supported: Some(true),
        instances: vec![
            super::fixtures::instance(
                FocusDataset::CostAndUsage,
                "usage",
                &evidence.cost_and_usage[0],
                capabilities,
            ),
            super::fixtures::instance(
                FocusDataset::ContractCommitment,
                "commitments",
                &evidence.contract_commitments[0],
                capabilities,
            ),
        ],
    };
    (source, inventory)
}
fn report(
    evidence: &ContractEvidence,
    source: &Value,
    inventory: &DatasetAvailabilityInventory,
) -> CollectionReport {
    let bound = ContractEvidenceManifest::from_json(&source.to_string())
        .unwrap()
        .bind(
            evidence
                .cost_and_usage
                .iter()
                .chain(&evidence.contract_commitments)
                .cloned()
                .collect(),
        )
        .unwrap();
    validate_collection_with_sources(
        inventory,
        &CollectionSourceEvidence {
            contracts: Some(bound),
            ..CollectionSourceEvidence::default()
        },
    )
}
#[test]
fn typed_contract_facts_resolve_only_their_normative_leaves_for_both_datasets() {
    let evidence = fixture(&[], &[]);
    let (source, inventory) = input(&evidence);
    let output = report(&evidence, &source, &inventory);
    for (artifact, id) in [
        (0, "CAU-ContractApplied-C-002-C"),
        (0, "CAU-ContractAppliedObject-O-024-C"),
        (0, "CAU-ContractAppliedObject-O-026-M"),
        (0, "CAU-ContractAppliedObject-O-034-C"),
        (0, "CAU-ContractAppliedObject-O-036-M"),
        (0, "CAU-ContractAppliedObject-O-049-M"),
        (1, "CCT-ContractId-C-005-M"),
        (1, "CCT-ContractCommitmentId-C-005-M"),
        (1, "CCT-ContractCommitmentCost-C-007-M"),
    ] {
        assert_artifact_status(&output, artifact, id, Passed);
    }
    assert_artifact_status(&output, 1, "CCT-ContractCommitmentType-C-004-M", Unknown);
    assert_ne!(output.status, ConformanceStatus::Conformant);
    assert!(
        output
            .results
            .iter()
            .all(|rule| !rule.rule_id.starts_with("CAU-") && !rule.rule_id.starts_with("CCT-"))
    );
    assert!(output.contract_evidence.is_some());
}
#[test]
fn wrong_currency_fails_both_datasets_and_preserves_the_original_row() {
    let evidence = fixture(
        &[("BillingCurrency", json!("EUR"))],
        &[("BillingCurrency", json!("EUR"))],
    );
    let (source, inventory) = input(&evidence);
    let output = report(&evidence, &source, &inventory);
    for (artifact, id) in [
        (0, "CAU-ContractAppliedObject-O-049-M"),
        (1, "CCT-ContractCommitmentCost-C-007-M"),
    ] {
        assert_artifact_status(&output, artifact, id, Failed);
        assert_eq!(artifact_rule(&output, artifact, id).rows, [1]);
    }
}
#[test]
fn wrong_binding_and_partial_history_do_not_activate_semantic_passes() {
    let evidence = fixture(&[], &[]);
    let (source, inventory) = input(&evidence);
    for mode in 0..4 {
        let mut changed = inventory.clone();
        match mode {
            0 => changed.scope.scope_id = "wrong".to_owned(),
            1 => changed.instances[1].dataset = FocusDataset::CostAndUsage,
            2 => changed.instances[1].dataset_instance_id = "wrong".to_owned(),
            _ => {
                changed.instances[1].table.wire_types.as_mut().unwrap()[0][0] = WireType::Boolean;
            }
        }
        let output = report(&evidence, &source, &changed);
        assert_artifact_status(&output, 0, "CAU-ContractAppliedObject-O-049-M", Unknown);
        assert_collection_rule(&output, "COSTTORCH-ContractCollectionBinding", Failed);
    }
    let mut source = source;
    source["inventories"] = json!([]);
    let output = report(&evidence, &source, &inventory);
    assert_artifact_status(&output, 0, "CAU-ContractAppliedObject-O-026-M", Unknown);
    assert_artifact_status(&output, 1, "CCT-ContractId-C-005-M", Unknown);
}
#[test]
fn false_application_correspondence_never_becomes_a_currency_denomination_failure() {
    let evidence = fixture(&[], &[("ContractCommitmentCost", json!(99))]);
    let (source, inventory) = input(&evidence);
    let output = report(&evidence, &source, &inventory);
    assert_artifact_status(&output, 1, "CCT-ContractCommitmentCost-C-007-M", Unknown);
    assert_collection_rule(&output, "COSTTORCH-ContractCorrespondence", Failed);
}
#[test]
fn original_type_rules_and_null_scopes_remain_engine_owned() {
    let evidence = fixture(
        &[("ContractApplied", Value::Null)],
        &[("ContractCommitmentCost", json!(true))],
    );
    let (source, inventory) = input(&evidence);
    let output = report(&evidence, &source, &inventory);
    assert_artifact_status(&output, 0, "CAU-ContractApplied-C-002-C", Failed);
    assert_artifact_status(
        &output,
        0,
        "CAU-ContractAppliedObject-O-049-M",
        NotApplicable,
    );
    assert_artifact_status(&output, 1, "CCT-ContractCommitmentCost-C-001-M", Failed);
    assert_artifact_status(&output, 1, "CCT-ContractCommitmentCost-C-007-M", Unknown);
}

#[test]
fn a_null_applied_cost_cannot_hide_another_elements_wrong_currency() {
    let object = json!({"Elements":[
        {"ContractId":"contract","ContractCommitmentId":"commitment","ContractCommitmentAppliedCost":null,"ContractCommitmentAppliedQuantity":1,"ContractCommitmentAppliedUnit":"GiB"},
        {"ContractId":"contract","ContractCommitmentId":"commitment","ContractCommitmentAppliedCost":1.25,"ContractCommitmentAppliedQuantity":null,"ContractCommitmentAppliedUnit":null}
    ]});
    let mut evidence = fixture(
        &[
            ("ContractApplied", object),
            ("BillingCurrency", json!("EUR")),
        ],
        &[],
    );
    let original = evidence.charges[0].applications[0].clone();
    evidence.charges[0].applications[0].source_id = "quantity-application".to_owned();
    evidence.charges[0].applications[0].cost = None;
    evidence.charges[0].applications[0].quantity = Some(ContractQuantity {
        amount: 1.into(),
        unit: "GiB".to_owned(),
    });
    evidence.charges[0].applications.push(original);
    evidence.charges[0].elements[0].application = Some("quantity-application".to_owned());
    let mut binding = evidence.charges[0].elements[0].clone();
    binding.element = 2;
    binding.application = Some("application".to_owned());
    evidence.charges[0].elements.push(binding);
    let (source, inventory) = input(&evidence);
    let output = report(&evidence, &source, &inventory);
    let result = artifact_rule(&output, 0, "CAU-ContractAppliedObject-O-049-M");
    assert_eq!(result.status, Failed);
    assert_eq!(result.rows, [1]);
}

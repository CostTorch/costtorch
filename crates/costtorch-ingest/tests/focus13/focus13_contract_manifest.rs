//! Contract facts cannot substitute dataset declarations, original rows or physical types.
use super::fixtures::{duplicated_first, manifest_with};
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::WireType;
use costtorch_ingest::focus13::collection::{DatasetAvailabilityInventory, InventoryCompleteness};
use costtorch_ingest::focus13::contract_manifest::ContractEvidenceManifest;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use serde_json::{Value, json};

fn fixture() -> (Value, Vec<EvidenceArtifact>, DatasetAvailabilityInventory) {
    let artifacts: Vec<_> = [
        ("usage.csv", "x_Event,ContractApplied\nevent,\n"),
        (
            "commitments.csv",
            "ContractId,ContractCommitmentId\ncontract,commitment\n",
        ),
    ]
    .map(|(name, bytes)| super::fixtures::artifact(name, ArtifactEncoding::Csv, bytes.as_bytes()))
    .into();
    let scope = super::fixtures::scope("declared scope");
    let doc = json!({"reference":"original-source.json","sha256":"a".repeat(64)});
    let contract = json!({"provider":"source-provider","source_id":"original-agreement"});
    let term = json!({"provider":"source-provider","source_id":"original-term"});
    let customer = json!({"invoice_issuer":"Issuer","billing_account_id":"account"});
    let period = json!({"start":"2026-04-01T00:00:00Z","end":"2026-05-01T00:00:00Z"});
    let fields = json!({"focus_version":"1.3","collection_scope":scope,
        "instances":[{"dataset":"cost-and-usage","dataset_instance_id":"usage-instance","artifact":artifacts[0].identity()},{"dataset":"contract-commitment","dataset_instance_id":"commitment-instance","artifact":artifacts[1].identity()}],
        "providers":[{"source_id":"source-provider","name":"Provider","document":doc}],
        "contracts":[{"key":contract,"exported_ids":["contract"],"customer":customer,"period":period,"document":doc}],
        "commitments":[{"key":term,"parent":contract,"exported_ids":["commitment"],"period":period,"category":"spend","cost":{"amount":"10.123456789012345678901234567890123456789","currency":"USD"},"quantity":null,"commitment_type":{"source_id":"type-id","display_name":"Spend obligation"},"snapshot_id":"source-snapshot","document":doc}],
        "inventories":[{"provider":"source-provider","kind":"contract","coverage":{"coverage":"partial"}}],
        "charges":[{"location":{"artifact":artifacts[0].identity(),"row":1},"provider":"source-provider","customer":customer,"source_charge_id":"event","source_id_column":"x_Event","relationship":{"relationship":"unknown"},"applications":[],"application_coverage":{"coverage":"partial"},"elements":[],"document":doc}],
        "commitment_rows":[{"location":{"artifact":artifacts[1].identity(),"row":1},"commitment":term,"snapshot_id":"source-snapshot","document":doc}]
    });
    let inventory = DatasetAvailabilityInventory {
        scope,
        completeness: InventoryCompleteness::Complete,
        contract_commitments_supported: Some(true),
        instances: vec![
            super::fixtures::instance(
                FocusDataset::CostAndUsage,
                "usage-instance",
                &artifacts[0],
                &[],
            ),
            super::fixtures::instance(
                FocusDataset::ContractCommitment,
                "commitment-instance",
                &artifacts[1],
                &[],
            ),
        ],
    };
    (fields, artifacts, inventory)
}

#[test]
fn both_datasets_are_explicit_and_original_tables_are_shared_without_invented_columns() {
    let (mut fields, artifacts, inventory) = fixture();
    for (index, rows) in ["charges", "commitment_rows"].into_iter().enumerate() {
        let upper = artifacts[index].identity().sha256.to_ascii_uppercase();
        fields["instances"][index]["artifact"]["sha256"] = json!(upper);
        fields[rows][0]["location"]["artifact"]["sha256"] = json!(upper);
    }
    let bound = ContractEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(artifacts.clone())
        .unwrap();
    assert_eq!(bound.scope(), &inventory.scope);
    assert_eq!(
        bound.instances()["usage-instance"],
        *artifacts[0].identity()
    );
    assert_eq!(
        bound.dataset("commitment-instance"),
        Some(FocusDataset::ContractCommitment)
    );
    assert!(std::ptr::eq(
        bound.evidence().cost_and_usage[0].table(),
        artifacts[0].table()
    ));
    assert!(std::ptr::eq(
        bound.evidence().contract_commitments[0].table(),
        artifacts[1].table()
    ));
    assert!(
        bound.evidence().contract_commitments[0]
            .table()
            .value(0, "ServiceProviderName")
            .is_none()
    );
    assert_eq!(
        bound.evidence().commitments[0]
            .cost
            .as_ref()
            .unwrap()
            .amount
            .to_string(),
        "10.123456789012345678901234567890123456789"
    );
    assert!(bound.validate_inventory(&inventory).is_ok());
}
#[test]
fn duplicate_fields_and_all_unknown_nested_payloads_are_rejected() {
    let (fields, _, _) = fixture();
    for pointer in [
        "",
        "/collection_scope",
        "/instances/0",
        "/instances/0/artifact",
        "/providers/0",
        "/providers/0/document",
        "/contracts/0",
        "/contracts/0/key",
        "/contracts/0/customer",
        "/contracts/0/period",
        "/commitments/0",
        "/commitments/0/cost",
        "/commitments/0/commitment_type",
        "/inventories/0",
        "/inventories/0/coverage",
        "/charges/0",
        "/charges/0/location",
        "/charges/0/relationship",
        "/charges/0/application_coverage",
        "/commitment_rows/0",
        "/commitment_rows/0/location",
    ] {
        let mut changed = fields.clone();
        changed.pointer_mut(pointer).unwrap()["passed"] = json!(true);
        assert!(
            ContractEvidenceManifest::from_json(&changed.to_string()).is_err(),
            "{pointer}"
        );
    }
    let duplicate = fields.to_string().replace(
        "\"provider\":\"source-provider\"",
        "\"provider\":\"source-provider\",\"provider\":\"source-provider\"",
    );
    assert!(ContractEvidenceManifest::from_json(&duplicate).is_err());
}
#[test]
fn version_scope_and_dataset_declarations_are_strict() {
    let (fields, _, _) = fixture();
    for (pointer, value) in [
        ("/focus_version", json!("1.4")),
        ("/collection_scope/generator_id", json!("")),
        ("/collection_scope/scope_id", json!("  ")),
        ("/instances/0/dataset", json!("invoice-detail")),
        ("/instances/0/dataset", json!("CostAndUsage")),
        ("/instances/0/dataset_instance_id", json!("")),
        ("/instances/0/artifact/sha256", json!("bad")),
        ("/instances", json!([])),
    ] {
        let raw = manifest_with(&fields, pointer, value);
        assert!(
            ContractEvidenceManifest::from_json(&raw).is_err(),
            "{pointer}"
        );
    }
}
#[test]
fn each_source_row_must_belong_to_its_explicit_original_dataset() {
    let (fields, artifacts, _) = fixture();
    for (pointer, value) in [
        ("/charges/0/location/row", json!(0)),
        ("/commitment_rows/0/location/row", json!(2)),
        (
            "/charges/0/location/artifact",
            json!(artifacts[1].identity()),
        ),
        (
            "/commitment_rows/0/location/artifact",
            json!(artifacts[0].identity()),
        ),
        ("/charges/0/location/artifact/sha256", json!("b".repeat(64))),
        ("/charges", duplicated_first(&fields["charges"])),
        (
            "/commitment_rows",
            duplicated_first(&fields["commitment_rows"]),
        ),
        ("/instances/0/artifact/reference", json!("substituted.csv")),
    ] {
        let raw = manifest_with(&fields, pointer, value);
        assert!(
            ContractEvidenceManifest::from_json(&raw)
                .unwrap()
                .bind(artifacts.clone())
                .is_err(),
            "{pointer}: {raw}"
        );
    }
}
#[test]
fn original_artifact_set_and_instance_identifiers_are_not_silently_collapsed() {
    let (fields, artifacts, _) = fixture();
    for supplied in [
        vec![],
        vec![artifacts[0].clone()],
        vec![artifacts[0].clone(), artifacts[0].clone()],
    ] {
        assert!(
            ContractEvidenceManifest::from_json(&fields.to_string())
                .unwrap()
                .bind(supplied)
                .is_err()
        );
    }
    for field in ["dataset_instance_id", "artifact/reference"] {
        let original = fields.pointer(&format!("/instances/0/{field}")).unwrap();
        let raw = manifest_with(&fields, &format!("/instances/1/{field}"), original.clone());
        assert!(
            ContractEvidenceManifest::from_json(&raw).is_err(),
            "{field}"
        );
    }
}
#[test]
fn loaded_collection_cannot_swap_dataset_scope_instance_values_or_wire_types() {
    let (fields, artifacts, inventory) = fixture();
    let bound = ContractEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(artifacts)
        .unwrap();
    for mode in 0..8 {
        let mut changed = inventory.clone();
        match mode {
            0 => changed.scope.scope_id = "another".to_owned(),
            1 => changed.instances[0].dataset = FocusDataset::ContractCommitment,
            2 => changed.instances[1].dataset = FocusDataset::InvoiceDetail,
            3 => changed.instances[0].dataset_instance_id = "other".to_owned(),
            4 => changed.instances[1].artifact_reference = "another.csv".to_owned(),
            5 => changed.instances[0].table.rows[0][0] = "changed".to_owned(),
            6 => {
                changed.instances[0].table.wire_types =
                    Some(vec![vec![WireType::Number, WireType::String]]);
            }
            _ => {
                let _ = changed.instances.pop();
            }
        }
        assert!(bound.validate_inventory(&changed).is_err(), "{mode}");
    }
}
#[test]
fn source_decimal_lexemes_and_collections_are_bounded_before_bigdecimal_or_indexes() {
    let (fields, _, _) = fixture();
    for value in [
        json!("1".repeat(65_537)),
        json!({"$serde_json::private::Number":"1"}),
        json!(true),
    ] {
        let mut changed = fields.clone();
        changed["commitments"][0]["cost"]["amount"] = value;
        assert!(ContractEvidenceManifest::from_json(&changed.to_string()).is_err());
    }
    let mut changed = fields.clone();
    changed["providers"][0]["name"] = json!("s".repeat(65_537));
    assert!(ContractEvidenceManifest::from_json(&changed.to_string()).is_err());
    changed = fields;
    changed["commitments"][0]["exported_ids"] = json!(vec!["alias"; 100_001]);
    assert!(ContractEvidenceManifest::from_json(&changed.to_string()).is_err());
}

#[test]
fn every_relationship_and_coverage_variant_rejects_surplus_payloads() {
    let (fields, _, _) = fixture();
    let doc = fields["providers"][0]["document"].clone();
    for variant in [
        json!({"relationship":"unknown"}),
        json!({"relationship":"none"}),
        json!({"relationship":"related","commitments":[fields["commitments"][0]["key"]]}),
    ] {
        let mut changed = fields.clone();
        changed["charges"][0]["relationship"] = variant;
        assert!(ContractEvidenceManifest::from_json(&changed.to_string()).is_ok());
        changed["charges"][0]["relationship"]["passed"] = json!(true);
        assert!(ContractEvidenceManifest::from_json(&changed.to_string()).is_err());
    }
    for (pointer, variants) in [
        (
            "/charges/0/application_coverage",
            [
                json!({"coverage":"partial"}),
                json!({"coverage":"complete","basis":doc}),
            ],
        ),
        (
            "/inventories/0/coverage",
            [
                json!({"coverage":"partial"}),
                json!({"coverage":"complete_namespace_history","basis":doc}),
            ],
        ),
    ] {
        for variant in variants {
            let mut changed = fields.clone();
            *changed.pointer_mut(pointer).unwrap() = variant;
            assert!(ContractEvidenceManifest::from_json(&changed.to_string()).is_ok());
            changed.pointer_mut(pointer).unwrap()["passed"] = json!(true);
            assert!(ContractEvidenceManifest::from_json(&changed.to_string()).is_err());
        }
    }
}

#[test]
fn source_facts_may_be_partial_but_the_loaded_dataset_inventory_may_not_be_omitted() {
    let (mut fields, artifacts, inventory) = fixture();
    fields["charges"] = json!([]);
    fields["commitment_rows"] = json!([]);
    let bound = ContractEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(artifacts.clone())
        .unwrap();
    assert!(bound.validate_inventory(&inventory).is_ok());
    fields["instances"] = json!([fields["instances"][0]]);
    let partial = ContractEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifacts[0].clone()])
        .unwrap();
    assert!(partial.validate_inventory(&inventory).is_err());
    let mut duplicate = inventory.clone();
    duplicate.instances[1].dataset_instance_id = duplicate.instances[0].dataset_instance_id.clone();
    assert!(bound.validate_inventory(&duplicate).is_err());
    let mut swapped = fields;
    swapped["instances"][0]["dataset"] = json!("contract-commitment");
    let declared_wrong = ContractEvidenceManifest::from_json(&swapped.to_string())
        .unwrap()
        .bind(vec![artifacts[0].clone()])
        .unwrap();
    let mut one_instance = inventory;
    let _ = one_instance.instances.pop();
    assert!(declared_wrong.validate_inventory(&one_instance).is_err());
}

#[test]
fn source_decimal_json_numbers_preserve_exact_lexemes_and_compact_exponents() {
    let (mut fields, artifacts, _) = fixture();
    let amount = "12345678901234567890.123456789012345678901234567890123456789";
    fields["commitments"][0]["cost"]["amount"] = serde_json::from_str(amount).unwrap();
    let bound = ContractEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(artifacts.clone())
        .unwrap();
    assert_eq!(
        bound.evidence().commitments[0]
            .cost
            .as_ref()
            .unwrap()
            .amount
            .to_string(),
        amount
    );
    fields["commitments"][0]["cost"]["amount"] = json!("1e100000000");
    let bounded = ContractEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(artifacts)
        .unwrap();
    assert_eq!(
        costtorch_ingest::focus13::contract_evidence::evaluate(bounded.evidence()).outcomes()[0]
            .result
            .status,
        costtorch_ingest::focus13::RuleStatus::Unknown
    );
}

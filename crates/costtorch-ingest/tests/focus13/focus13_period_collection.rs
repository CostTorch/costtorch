//! Period source facts reach per-row model leaves through explicit collection bindings.
use super::fixtures::{assert_artifact_status, assert_collection_rule};
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::RuleStatus::{Failed, Passed, Unknown};
use costtorch_ingest::focus13::collection::{
    DatasetAvailabilityInventory, InventoryCompleteness, validate_collection_with_evidence,
};
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use costtorch_ingest::focus13::period_manifest::{
    CollectionPeriodEvidence, PeriodEvidenceManifest,
};
use serde_json::{Value, json};

fn inputs() -> (DatasetAvailabilityInventory, Vec<EvidenceArtifact>, Value) {
    let scope = super::fixtures::scope("availability");
    let mut artifacts = Vec::new();
    let mut instances = Vec::new();
    let mut bindings = Vec::new();
    let mut periods = Vec::new();
    for (dataset, name, kinds, columns) in [
        (
            FocusDataset::CostAndUsage,
            "usage",
            ["billing", "charge"],
            ["BillingPeriod", "ChargePeriod"],
        ),
        (
            FocusDataset::ContractCommitment,
            "contract",
            ["contract", "contract_commitment"],
            ["ContractPeriod", "ContractCommitmentPeriod"],
        ),
    ] {
        let raw = format!(
            "{}Start,{}End,{}Start,{}End\n2026-04-01T00:00:00Z,2026-05-01T00:00:00Z,2026-04-01T00:00:00Z,2026-05-01T00:00:00Z\n",
            columns[0], columns[0], columns[1], columns[1]
        );
        let artifact = super::fixtures::artifact(
            &format!("{name}.csv"),
            ArtifactEncoding::Csv,
            raw.as_bytes(),
        );
        let identity = artifact.identity();
        bindings.push(json!({"dataset_instance_id":name,"artifact":identity}));
        for kind in kinds {
            periods.push(json!({"location":{"artifact":identity,"row":1},"kind":kind,
                "period":{"inclusive_start":"2026-04-01T00:00:00Z","exclusive_end":"2026-05-01T00:00:00Z"},
                "source":{"reference":"source-world.json","sha256":"a".repeat(64)}}));
        }
        instances.push(super::fixtures::instance(dataset, name, &artifact, &[]));
        artifacts.push(artifact);
    }
    let manifest = json!({"focus_version":"1.3","collection_scope":scope,"instances":bindings,"periods":periods});
    (
        DatasetAvailabilityInventory {
            scope,
            completeness: InventoryCompleteness::Complete,
            contract_commitments_supported: Some(true),
            instances,
        },
        artifacts,
        manifest,
    )
}
fn bind(manifest: &Value, artifacts: Vec<EvidenceArtifact>) -> CollectionPeriodEvidence {
    PeriodEvidenceManifest::from_json(&manifest.to_string())
        .unwrap()
        .bind(artifacts)
        .unwrap()
}

#[test]
fn period_manifest_rejects_unknown_nested_location_and_unit_payload_fields() {
    let (_, _, fields) = inputs();
    for mode in 0..3 {
        let mut changed = fields.clone();
        match mode {
            0 => changed["periods"][0]["location"]["passed"] = json!(true),
            1 => changed["periods"][0]["kind"] = json!({"billing":{"passed":true}}),
            _ => changed["periods"][0]["kind"] = json!({"billing":null,"passed":true}),
        }
        assert!(
            PeriodEvidenceManifest::from_json(&changed.to_string()).is_err(),
            "mode{mode}"
        );
    }
}

#[test]
fn source_periods_resolve_both_datasets_and_recompute_model_parents() {
    let (inventory, artifacts, manifest) = inputs();
    let evidence = bind(&manifest, artifacts);
    let report = validate_collection_with_evidence(&inventory, None, Some(&evidence));
    for (artifact, prefix, columns) in [
        (0, "CAU", ["BillingPeriod", "ChargePeriod"]),
        (1, "CCT", ["ContractPeriod", "ContractCommitmentPeriod"]),
    ] {
        for column in columns {
            for bound in ["Start", "End"] {
                for suffix in ["004-M", "000-M"] {
                    let id = format!("{prefix}-{column}{bound}-C-{suffix}");
                    assert_artifact_status(&report, artifact, &id, Passed);
                }
            }
        }
    }
}
#[test]
fn missing_period_endpoints_remain_unknown_and_one_mismatch_fails_its_parent() {
    let (inventory, artifacts, mut manifest) = inputs();
    manifest["periods"][0]["period"]["exclusive_end"] = Value::Null;
    manifest["periods"][2]["period"]["inclusive_start"] = json!("2026-04-02T00:00:00Z");
    let evidence = bind(&manifest, artifacts);
    let report = validate_collection_with_evidence(&inventory, None, Some(&evidence));
    assert_artifact_status(&report, 0, "CAU-BillingPeriodEnd-C-004-M", Unknown);
    assert_artifact_status(&report, 1, "CCT-ContractPeriodStart-C-004-M", Failed);
    assert_artifact_status(&report, 1, "CCT-ContractPeriodStart-C-000-M", Failed);
}
#[test]
fn changed_table_scope_or_instance_identity_prevents_period_promotion() {
    for change in 0..3 {
        let (mut inventory, artifacts, manifest) = inputs();
        let evidence = bind(&manifest, artifacts);
        match change {
            0 => inventory.instances[0].table.rows[0][0] = "2026-04-02T00:00:00Z".to_owned(),
            1 => inventory.scope.scope_id = "unrelated".to_owned(),
            _ => inventory.instances[0].dataset_instance_id = "unrelated".to_owned(),
        }
        let report = validate_collection_with_evidence(&inventory, None, Some(&evidence));
        assert_collection_rule(&report, "COSTTORCH-PeriodCollectionBinding", Failed);
        assert_artifact_status(&report, 0, "CAU-BillingPeriodStart-C-004-M", Unknown);
    }
}
#[test]
fn strict_period_manifest_rejects_duplicate_keys_changed_hash_and_unknown_fact_artifact() {
    let (_, artifacts, manifest) = inputs();
    let duplicate = manifest.to_string().replace(
        "\"focus_version\":\"1.3\"",
        "\"focus_version\":\"1.3\",\"focus_version\":\"1.3\"",
    );
    assert!(PeriodEvidenceManifest::from_json(&duplicate).is_err());
    for field in ["instances", "periods"] {
        let mut changed = manifest.clone();
        if field == "instances" {
            changed[field][0]["artifact"]["sha256"] = json!("0".repeat(64));
        } else {
            changed[field][0]["location"]["artifact"]["sha256"] = json!("0".repeat(64));
        }
        assert!(
            PeriodEvidenceManifest::from_json(&changed.to_string())
                .unwrap()
                .bind(artifacts.clone())
                .is_err()
        );
    }
}

#[test]
fn a_valid_first_row_does_not_hide_a_second_rows_failed_period_or_its_parent() {
    let (mut inventory, mut artifacts, mut manifest) = inputs();
    artifacts[0] = super::fixtures::with_second_row(&artifacts[0], &[]);
    let hash = &artifacts[0].identity().sha256;
    inventory.instances[0].table = artifacts[0].table().clone();
    manifest["instances"][0]["artifact"]["sha256"] = json!(hash);
    for index in 0..2 {
        manifest["periods"][index]["location"]["artifact"]["sha256"] = json!(hash);
    }
    let mut second = manifest["periods"][1].clone();
    second["location"]["row"] = json!(2);
    second["period"]["inclusive_start"] = json!("2026-04-02T00:00:00Z");
    manifest["periods"].as_array_mut().unwrap().push(second);
    let evidence = bind(&manifest, artifacts);
    let report = validate_collection_with_evidence(&inventory, None, Some(&evidence));
    for id in [
        "CAU-ChargePeriodStart-C-004-M",
        "CAU-ChargePeriodStart-C-000-M",
    ] {
        let result = super::fixtures::artifact_rule(&report, 0, id);
        assert_eq!(result.status, Failed);
        assert_eq!(result.rows, [2]);
    }
}

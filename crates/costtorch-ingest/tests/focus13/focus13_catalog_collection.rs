//! Catalog sidecars must bind scope, original bytes and per-row source facts.

use super::fixtures::{assert_artifact_status, assert_collection_rule};
use super::focus13_catalog_evidence::{CATALOG_RULES, evidence};
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::ConformanceStatus;
use costtorch_ingest::focus13::RuleStatus::{Failed, NotApplicable, Passed, Unknown};
use costtorch_ingest::focus13::catalog_evidence::*;
use costtorch_ingest::focus13::catalog_manifest::*;
use costtorch_ingest::focus13::collection::*;
use serde_json::{Value, json};

fn manifest(input: &CatalogEvidence) -> Value {
    json!({"focus_version":"1.3","collection_scope":{"generator_id":"generator","scope_id":"availability"},
        "instances":[{"dataset_instance_id":"cau","artifact":input.artifacts[0].identity()}],
        "prices":input.prices,"rates":input.rates,"units":input.units,"policies":input.policies,"charges":input.charges})
}

#[test]
fn catalog_manifest_rejects_unknown_fields_in_empty_enum_payloads() {
    let input = evidence(&[]);
    for mode in 0..6 {
        let mut fields = manifest(&input);
        match mode {
            0 => {
                fields["prices"][0]["property_coverage"] =
                    json!({"coverage":"partial","passed":true});
            }
            1 => fields["prices"][0]["properties"]["Custom"] = json!({"type":"null","passed":true}),
            2 => fields["rates"][0]["applicability"] = json!({"kind":"public_list","passed":true}),
            3 => fields["units"][0]["dimension"] = json!({"time":{"passed":true}}),
            4 => fields["units"][0]["dimension"] = json!({"time":null,"passed":true}),
            _ => fields["charges"][0]["contracted_rate"]["passed"] = json!(true),
        }
        assert!(
            CatalogEvidenceManifest::from_json(&fields.to_string()).is_err(),
            "mode{mode}"
        );
    }
}

fn inputs(input: &CatalogEvidence) -> (DatasetAvailabilityInventory, CollectionCatalogEvidence) {
    let inventory = super::fixtures::usage_inventory(
        super::fixtures::scope("availability"),
        "cau",
        &input.artifacts[0],
        &[
            "PUBLIC_PRICE_LIST_SUPPORTED",
            "NEGOTIATED_PRICING_SUPPORTED",
            "UNIT_PRICING_SUPPORTED",
        ],
    );
    let bound = CatalogEvidenceManifest::from_json(&manifest(input).to_string())
        .unwrap()
        .bind(input.artifacts.clone())
        .unwrap();
    (inventory, bound)
}
#[test]
fn catalog_facts_resolve_closed_leaves_but_history_remains_unknown() {
    let (inventory, bound) = inputs(&evidence(&[]));
    let report = validate_collection_with_source_evidence(&inventory, None, None, Some(&bound));
    for &id in CATALOG_RULES {
        assert_artifact_status(&report, 0, id, Passed);
    }
    assert_artifact_status(&report, 0, "CAU-SkuPriceId-C-009-M", Unknown);
    assert_ne!(report.status, ConformanceStatus::Conformant);
}
#[test]
fn changed_raw_table_scope_and_instance_cannot_promote_catalog_rules() {
    for variant in 0..3 {
        let (mut inventory, bound) = inputs(&evidence(&[]));
        match variant {
            0 => inventory.instances[0].table.rows[0][0] = "changed".to_owned(),
            1 => inventory.scope.scope_id = "changed".to_owned(),
            _ => inventory.instances[0].dataset_instance_id = "changed".to_owned(),
        }
        let report = validate_collection_with_source_evidence(&inventory, None, None, Some(&bound));
        assert_artifact_status(&report, 0, "CAU-SkuPriceId-C-013-M", Unknown);
        assert_collection_rule(&report, "COSTTORCH-CatalogCollectionBinding", Failed);
    }
}
#[test]
fn strict_catalog_manifest_rejects_ambiguity_and_unknown_artifacts() {
    let input = evidence(&[]);
    let raw = manifest(&input).to_string();
    for bad in [
        raw.replace(
            "\"focus_version\":\"1.3\"",
            "\"focus_version\":\"1.3\",\"focus_version\":\"1.3\"",
        ),
        raw.replace("\"prices\":", "\"rule_passes\":{},\"prices\":"),
    ] {
        assert!(CatalogEvidenceManifest::from_json(&bad).is_err());
    }
    for field in ["instances", "charges"] {
        let mut bad = manifest(&input);
        bad[field][0]["artifact"]["sha256"] = json!("0".repeat(64));
        assert!(
            CatalogEvidenceManifest::from_json(&bad.to_string())
                .unwrap()
                .bind(input.artifacts.clone())
                .is_err()
        );
    }
    assert!(
        CatalogEvidenceManifest::from_json(&raw)
            .unwrap()
            .bind(vec![])
            .is_err()
    );
}
#[test]
fn source_decimal_conversion_is_bounded_before_bigdecimal_parsing() {
    let input = evidence(&[]);
    for kind in 0..3 {
        let mut bad = manifest(&input);
        let huge = json!("1".repeat(65537));
        match kind {
            0 => bad["units"][0]["scale_to_base"] = huge,
            1 => bad["rates"][0]["quotes"][0]["amount"] = huge,
            _ => bad["prices"][0]["properties"]["CoreCount"]["per_pricing_quantity"] = huge,
        }
        assert!(
            CatalogEvidenceManifest::from_json(&bad.to_string())
                .unwrap_err()
                .to_string()
                .contains("resource limit")
        );
    }
}

#[test]
fn collection_uses_engine_applicability_for_catalog_normative_outcomes() {
    let input = evidence(&[("ChargeCategory", "Tax"), ("SkuId", ""), ("SkuPriceId", "")]);
    let (inventory, bound) = inputs(&input);
    let report = validate_collection_with_source_evidence(&inventory, None, None, Some(&bound));
    assert_artifact_status(&report, 0, "CAU-SkuPriceId-C-009-M", NotApplicable);
    assert!(
        report
            .results
            .iter()
            .all(|rule| !rule.rule_id.starts_with("CAU-"))
    );
}

#[test]
fn a_source_failure_recomputes_parent_and_only_reports_the_failed_row() {
    let mut input = evidence(&[]);
    let proof =
        super::fixtures::with_second_row(&input.artifacts[0], &[("SkuPriceId", "wrong-price")]);
    input.charges[0].artifact = proof.identity().clone();
    let mut second = input.charges[0].clone();
    second.row = 2;
    input.charges.push(second);
    input.artifacts = vec![proof];
    let (inventory, bound) = inputs(&input);
    let report = validate_collection_with_source_evidence(&inventory, None, None, Some(&bound));
    for id in ["CAU-SkuPriceId-C-013-M", "CAU-SkuPriceId-C-000-C"] {
        let result = super::fixtures::artifact_rule(&report, 0, id);
        assert_eq!(result.status, Failed, "{id}");
        assert_eq!(result.rows, vec![2], "{id}");
    }
}

#[test]
fn exact_json_decimals_and_uppercase_hashes_survive_strict_binding() {
    let input = evidence(&[]);
    let mut source = manifest(&input);
    source["instances"][0]["artifact"]["sha256"] =
        json!(input.artifacts[0].identity().sha256.to_uppercase());
    source["charges"][0]["artifact"]["sha256"] =
        source["instances"][0]["artifact"]["sha256"].clone();
    let raw = source.to_string().replace(
        "\"amount\":\"1.25\"",
        "\"amount\":9007199254740993.0000000000000000001",
    );
    let bound = CatalogEvidenceManifest::from_json(&raw)
        .unwrap()
        .bind(input.artifacts)
        .unwrap();
    assert_eq!(
        bound.evidence().rates[0].quotes[0].amount.to_string(),
        "9007199254740993.0000000000000000001"
    );
    assert_eq!(
        bound.evidence().charges[0].artifact,
        bound.instances()["cau"]
    );
}

#[test]
fn binding_covers_every_cost_instance_and_excludes_other_datasets() {
    for dataset in [FocusDataset::CostAndUsage, FocusDataset::ContractCommitment] {
        let (mut inventory, bound) = inputs(&evidence(&[]));
        if dataset == FocusDataset::CostAndUsage {
            let mut extra = inventory.instances[0].clone();
            extra.dataset_instance_id = "missing".to_owned();
            extra.artifact_reference = "missing.csv".to_owned();
            inventory.instances.push(extra);
        } else {
            inventory.instances[0].dataset = dataset;
        }
        let report = validate_collection_with_source_evidence(&inventory, None, None, Some(&bound));
        assert_collection_rule(&report, "COSTTORCH-CatalogCollectionBinding", Failed);
    }
}

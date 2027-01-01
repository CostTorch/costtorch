//! Closed charge source leaves retain applicability, types and original row locations.

use super::fixtures::{assert_artifact_status, assert_collection_rule};
use costtorch_ingest::focus13::RuleStatus::{Failed, NotApplicable, Passed, Unknown};
use costtorch_ingest::focus13::charge_manifest::ChargeEvidenceManifest;
use costtorch_ingest::focus13::collection::{
    CollectionReport, CollectionSourceEvidence, DatasetAvailabilityInventory,
    validate_collection_with_sources,
};
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use costtorch_ingest::focus13::{ConformanceStatus, WireType};
use serde_json::{Value, json};

fn row() -> Value {
    json!({"ServiceProviderName":"Provider","InvoiceIssuerName":"Issuer","BillingAccountId":"Account","BillingCurrency":"USD","PricingCurrency":"USD","ChargeCategory":"Usage","x_SourceChargeId":"event","BillingPeriodStart":"2026-04-01T00:00:00Z","BillingPeriodEnd":"2026-05-01T00:00:00Z","ChargePeriodStart":"2026-04-01T00:00:00Z","ChargePeriodEnd":"2026-05-01T00:00:00Z","AllocatedMethodId":null,"AllocatedMethodDetails":null,"AllocatedResourceId":null,"AllocatedTags":null,"AvailabilityZone":null,"CapacityReservationId":null,"ChargeClass":null,"CommitmentDiscountId":null,"PricingCategory":"Standard","PricingCurrencyEffectiveCost":10})
}
fn input(rows: &[Value]) -> (Value, EvidenceArtifact, DatasetAvailabilityInventory) {
    let raw = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let artifact =
        super::fixtures::artifact("usage.jsonl", ArtifactEncoding::JsonLines, raw.as_bytes());
    let scope = super::fixtures::scope("account");
    let document = json!({"reference":"source-events.json","sha256":"a".repeat(64)});
    let period = json!({"start":"2026-04-01T00:00:00Z","end":"2026-05-01T00:00:00Z"});
    let charges:Vec<_>=(1..=rows.len()).map(|row|json!({
        "location":{"artifact":artifact.identity(),"row":row},"source":{"provider":"Provider","invoice_issuer":"Issuer","billing_account_id":"Account","event_id":"event"},"source_id_column":"x_SourceChargeId","document":document,"kind":"usage","billing_period":period,"charge_period":period,"billing_currency":"USD","pricing_currency":"USD","allocation":{"allocation":"not_split"},"availability_zone":{"relationship":"none"},"capacity_reservation":{"relationship":"none"},"commitment":{"commitment":"none"},"correction":{"correction":"none"},"purchase":{"purchase":"not_purchase"},"pricing":{"mechanism":"predetermined_agreement","basis":{"id":"agreement","provider":"Provider","billing_account_id":"Account","validity":period,"pricing_currency":"USD","document":document}}
    })).collect();
    let fields = json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":"usage","artifact":artifact.identity()}],"charges":charges});
    let inventory = super::fixtures::usage_inventory(
        scope,
        "usage",
        &artifact,
        &[
            "DATA_GENERATOR_SPLIT_COST_ALLOCATION_SUPPORTED",
            "COMMITMENT_DISCOUNT_SUPPORTED",
            "MULTIPLE_PRICING_CATEGORIES_SUPPORTED",
        ],
    );
    (fields, artifact, inventory)
}
fn report(
    fields: &Value,
    artifact: EvidenceArtifact,
    inventory: &DatasetAvailabilityInventory,
) -> CollectionReport {
    let charges = ChargeEvidenceManifest::from_json(&fields.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    validate_collection_with_sources(
        inventory,
        &CollectionSourceEvidence {
            charges: Some(charges),
            ..CollectionSourceEvidence::default()
        },
    )
}

#[test]
fn charge_sources_resolve_closed_leaves_without_claiming_other_evidence() {
    let (fields, artifact, inventory) = input(&[row()]);
    let report = report(&fields, artifact, &inventory);
    assert_artifact_status(&report, 0, "CAU-PricingCategory-C-008-C", Passed);
    assert_artifact_status(&report, 0, "CAU-ChargeClass-C-003-C", Passed);
    assert_ne!(report.status, ConformanceStatus::Conformant);
    assert!(
        report
            .results
            .iter()
            .all(|rule| !rule.rule_id.starts_with("CAU-"))
    );
}

#[test]
fn one_bad_row_fails_its_leaf_and_parent_without_hiding_its_location() {
    let mut second = row();
    second["PricingCategory"] = json!("Dynamic");
    let (fields, artifact, inventory) = input(&[row(), second]);
    let report = report(&fields, artifact, &inventory);
    let failed = super::fixtures::artifact_rule(&report, 0, "CAU-PricingCategory-C-008-C");
    assert_eq!(failed.status, Failed);
    assert_eq!(failed.rows, [2]);
    assert_artifact_status(&report, 0, "CAU-PricingCategory-C-000-C", Failed);
}

#[test]
fn mismatched_scope_instance_or_wire_types_cannot_activate_charge_proofs() {
    for mode in 0..4 {
        let (fields, artifact, mut inventory) = input(&[row()]);
        match mode {
            0 => inventory.scope.scope_id = "other".to_owned(),
            1 => inventory.instances[0].dataset_instance_id = "other".to_owned(),
            2 => inventory.instances[0].table.rows[0][0] = "other".to_owned(),
            _ => {
                inventory.instances[0].table.wire_types.as_mut().unwrap()[0][0] = WireType::Boolean;
            }
        }
        let report = report(&fields, artifact, &inventory);
        assert_artifact_status(&report, 0, "CAU-PricingCategory-C-008-C", Unknown);
        assert_collection_rule(&report, "COSTTORCH-ChargeCollectionBinding", Failed);
    }
}

#[test]
fn missing_source_mechanism_or_history_stays_unknown() {
    let (mut fields, artifact, inventory) = input(&[row()]);
    fields["charges"][0]["pricing"] = json!({"mechanism":"unknown"});
    let report = report(&fields, artifact, &inventory);
    assert_artifact_status(&report, 0, "CAU-PricingCategory-C-008-C", Unknown);
    assert!(
        report
            .results
            .iter()
            .all(|rule| rule.rule_id != "COSTTORCH-ChargePricingMechanism")
    );
}

#[test]
fn source_facts_do_not_override_native_type_rules_or_null_applicability() {
    let mut data = row();
    data["ChargeClass"] = json!(true);
    data["PricingCategory"] = Value::Null;
    let (fields, artifact, inventory) = input(&[data]);
    let report = report(&fields, artifact, &inventory);
    assert_artifact_status(&report, 0, "CAU-ChargeClass-C-001-M", Failed);
    assert_artifact_status(&report, 0, "CAU-ChargeClass-C-003-C", Failed);
    assert_artifact_status(&report, 0, "CAU-PricingCategory-C-008-C", NotApplicable);
}

#[test]
fn missing_invoice_order_and_overlapping_pricing_evidence_remain_unknown() {
    let mut data = row();
    data["ChargeClass"] = json!("Correction");
    let (fields, artifact, inventory) = input(&[data]);

    let mut adjustment = fields.clone();
    adjustment["charges"][0]["correction"] = json!({"correction":"adjustment","target":adjustment["charges"][0]["source"],"billing_period":{"start":"2026-03-01T00:00:00Z","end":"2026-04-01T00:00:00Z"},"occurred_at":"2026-04-03T00:00:00Z","invoice":{"invoicing":"issued","issued_at":null,"key":{"issuer":"Issuer","billing_account_id":"Account","invoice_id":"prior","billing_currency":"USD"},"document":adjustment["charges"][0]["document"]}});
    let mut overlapping = fields;
    overlapping["charges"][0]["pricing"]["mechanism"] = json!("provider_variable_without_notice");
    overlapping["charges"][0]["commitment"] =
        json!({"commitment":"applied_discount","discount_id":"discount"});

    for (source, id) in [
        (adjustment, "CAU-ChargeClass-C-004-C"),
        (overlapping, "CAU-PricingCategory-C-009-C"),
    ] {
        let report = report(&source, artifact.clone(), &inventory);
        assert_artifact_status(&report, 0, id, Unknown);
    }
}

//! Invoice source facts must resolve row-level leaves without masking existing failures.
use super::fixtures::{assert_artifact_status, assert_collection_rule};
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::ConformanceStatus;
use costtorch_ingest::focus13::RuleStatus::{Failed, NotApplicable, Passed, Unknown};
use costtorch_ingest::focus13::collection::*;
use costtorch_ingest::focus13::invoice_evidence::ArtifactEncoding;
use costtorch_ingest::focus13::invoice_manifest::{
    CollectionInvoiceEvidence, InvoiceEvidenceManifest,
};
use serde_json::{Value, json};

fn inputs(
    rows: &str,
    no_invoice_second: bool,
) -> (DatasetAvailabilityInventory, CollectionInvoiceEvidence) {
    let raw =
        format!("InvoiceId,BillingAccountId,InvoiceIssuerName,BillingCurrency,BilledCost\n{rows}");
    let artifact = super::fixtures::artifact("usage.csv", ArtifactEncoding::Csv, raw.as_bytes());
    let source = artifact.identity();
    let key = json!({"issuer":"Issuer","billing_account_id":"Account","invoice_id":"a","billing_currency":"USD"});
    let doc = json!({"reference":"invoices.pdf","sha256":"a".repeat(64)});
    let complete = json!({"coverage":"complete","basis":doc});
    let charges: Vec<_> = artifact.table().rows.iter().enumerate().map(|(row, fields)| json!({
        "artifact":source,"row":row+1,
        "invoice":if row == 1 && no_invoice_second { json!({"association":"no_invoice"}) } else { json!({"association":"invoice","key":key,"line_allocations":[{"line_id":"line","amount":fields[4]}],"line_allocation_completeness":complete}) },
        "payment_recipient":"invoice_issuer"
    })).collect();
    let scope = super::fixtures::scope("availability");
    let manifest = json!({
        "focus_version":"1.3","collection_scope":scope,
        "instances":[{"dataset_instance_id":"cau1","artifact":source}],
        "invoices":[{"key":key,"state":"issued","payable_amount":"10","document":doc,"monetary_lines":[{"id":"line","amount":"10"}]}],
        "coverage":[{"invoice_key":key,"artifacts":[source],"completeness":complete}],
        "charges":charges,
        "inventory":{"scope_reference":"source statement","accounts":[{"issuer":"Issuer","billing_account_id":"Account"}],"invoice_keys":[key],"completeness":complete}
    });
    let inventory = super::fixtures::usage_inventory(scope, "cau1", &artifact, &[]);
    let evidence = InvoiceEvidenceManifest::from_json(&manifest.to_string())
        .unwrap()
        .bind(vec![artifact])
        .unwrap();
    (inventory, evidence)
}

#[test]
fn invoice_evidence_resolves_leaves_and_nullability_parent_in_real_collection() {
    let (inventory, evidence) = inputs("a,Account,Issuer,USD,10\n", false);
    let report = validate_collection_with_invoice_evidence(&inventory, &evidence);
    for id in [
        "CAU-InvoiceId-C-005-C",
        "CAU-InvoiceId-C-003-C",
        "CAU-BillingCurrency-C-005-M",
        "CAU-BilledCost-C-007-M",
        "CAU-InvoiceId-C-008-M",
    ] {
        assert_artifact_status(&report, 0, id, Passed);
    }
    assert!(report.invoice_evidence.is_some());
    assert_eq!(
        report.invoice_evidence.unwrap().report.invoices[0]
            .actual
            .as_ref()
            .unwrap()
            .to_string(),
        "10"
    );
}

#[test]
fn a_valid_row_cannot_hide_another_rows_failed_invoice_nullability() {
    let (inventory, evidence) = inputs("a,Account,Issuer,USD,10\na,Account,Issuer,USD,0\n", true);
    let report = validate_collection_with_invoice_evidence(&inventory, &evidence);
    assert_artifact_status(&report, 0, "CAU-InvoiceId-C-005-C", Passed);
    assert_artifact_status(&report, 0, "CAU-InvoiceId-C-004-C", Failed);
    assert_artifact_status(&report, 0, "CAU-InvoiceId-C-003-C", Failed);
    assert_eq!(report.status, ConformanceStatus::NonConformant);
}

#[test]
fn a_library_caller_cannot_attach_verified_invoice_facts_to_changed_table() {
    let (mut inventory, evidence) = inputs("a,Account,Issuer,USD,10\n", false);
    inventory.instances[0].table.rows[0][4] = "11".to_owned();
    let report = validate_collection_with_invoice_evidence(&inventory, &evidence);
    assert_collection_rule(&report, "COSTTORCH-InvoiceCollectionBinding", Failed);
    assert_artifact_status(&report, 0, "CAU-BilledCost-C-007-M", Unknown);
}

#[test]
fn source_scope_mismatch_fails_without_promoting_invoice_leaves() {
    let (mut inventory, evidence) = inputs("a,Account,Issuer,USD,10\n", false);
    inventory.scope.generator_id = "other-generator".to_owned();
    let report = validate_collection_with_invoice_evidence(&inventory, &evidence);
    assert_collection_rule(&report, "COSTTORCH-InvoiceCollectionBinding", Failed);
    assert_artifact_status(&report, 0, "CAU-InvoiceId-C-005-C", Unknown);
}

#[test]
fn absent_invoice_evidence_keeps_external_requirements_unknown() {
    let (inventory, _) = inputs("a,Account,Issuer,USD,10\n", false);
    assert_artifact_status(
        &validate_collection(&inventory),
        0,
        "CAU-BilledCost-C-007-M",
        Unknown,
    );
}

#[test]
fn report_preserves_original_source_locations_and_evidence_boundary() {
    let (inventory, evidence) = inputs("a,Account,Issuer,USD,11\n", false);
    let report = validate_collection_with_invoice_evidence(&inventory, &evidence);
    assert_artifact_status(&report, 0, "CAU-BilledCost-C-007-M", Failed);
    let value: Value = serde_json::to_value(report).unwrap();
    assert_eq!(
        value["invoice_evidence"]["report"]["invoices"][0]["locations"][0]["artifact"]["reference"],
        "usage.csv"
    );
    assert!(
        value["invoice_evidence"]["report"]["evidence_boundary"]
            .as_str()
            .unwrap()
            .contains("not independently verified")
    );
}

#[test]
fn instance_reference_dataset_and_wire_type_changes_cannot_reuse_evidence() {
    for change in 0..4 {
        let (mut inventory, evidence) = inputs("a,Account,Issuer,USD,10\n", false);
        match change {
            0 => inventory.instances[0].dataset_instance_id = "other-instance".to_owned(),
            1 => inventory.instances[0].artifact_reference = "other.csv".to_owned(),
            2 => inventory.instances[0].dataset = FocusDataset::ContractCommitment,
            _ => {
                inventory.instances[0].table.wire_types =
                    Some(vec![vec![costtorch_ingest::focus13::WireType::String; 5]]);
            }
        }
        let report = validate_collection_with_invoice_evidence(&inventory, &evidence);
        assert_collection_rule(&report, "COSTTORCH-InvoiceCollectionBinding", Failed);
    }
}

#[test]
fn explicit_absent_invoices_do_not_add_collection_unknown_totals() {
    let raw=b"InvoiceId,BillingAccountId,InvoiceIssuerName,BillingCurrency,BilledCost\n,Account,Issuer,USD,0\n";
    let proof = super::fixtures::artifact("usage.csv", ArtifactEncoding::Csv, raw);
    let scope = super::fixtures::scope("availability");
    let manifest = json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":"cau","artifact":proof.identity()}],"invoices":[],"coverage":[],
        "charges":[{"artifact":proof.identity(),"row":1,"invoice":{"association":"no_invoice"},"payment_recipient":"invoice_issuer"}],
        "inventory":{"scope_reference":"partial source statement","accounts":[{"issuer":"Issuer","billing_account_id":"Account"}],"invoice_keys":[],"completeness":{"coverage":"partial"}}});
    let inventory = super::fixtures::usage_inventory(scope, "cau", &proof, &[]);
    let bound = InvoiceEvidenceManifest::from_json(&manifest.to_string())
        .unwrap()
        .bind(vec![proof])
        .unwrap();
    let report = validate_collection_with_invoice_evidence(&inventory, &bound);
    for id in ["CAU-BilledCost-C-007-M", "CAU-InvoiceId-C-008-M"] {
        assert_artifact_status(&report, 0, id, NotApplicable);
        assert_eq!(super::fixtures::status(&report.results, id), NotApplicable);
    }
    assert_eq!(
        super::fixtures::status(&report.results, "InvoiceHandling-A-001-M"),
        Unknown
    );
}

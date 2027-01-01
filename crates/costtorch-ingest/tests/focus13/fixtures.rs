//! Common fixtures for the database-free FOCUS 1.3 cases.
use std::collections::BTreeMap;

use bigdecimal::BigDecimal;
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::catalog_evidence::HalfOpenPeriod;
use costtorch_ingest::focus13::collection::{
    CollectionReport, CollectionScope, CompleteDatasetInstance, DatasetAvailabilityInventory,
    InventoryCompleteness,
};
use costtorch_ingest::focus13::invoice_evidence::{
    ArtifactEncoding, EvidenceArtifact, EvidenceDocument, LocatedOutcome,
};
use costtorch_ingest::focus13::{RuleResult, RuleStatus, ValidationContext};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[track_caller]
pub fn rule<'a>(results: &'a [RuleResult], id: &str) -> &'a RuleResult {
    results
        .iter()
        .find(|rule| rule.rule_id == id)
        .unwrap_or_else(|| panic!("missing rule {id}"))
}

#[track_caller]
pub fn status(results: &[RuleResult], id: &str) -> RuleStatus {
    rule(results, id).status
}

#[track_caller]
pub fn outcome<'a>(outcomes: &'a [LocatedOutcome], id: &str) -> &'a RuleResult {
    &outcomes
        .iter()
        .find(|o| o.result.rule_id == id)
        .unwrap_or_else(|| panic!("missing outcome {id}"))
        .result
}

#[track_caller]
pub fn artifact_rule<'a>(report: &'a CollectionReport, index: usize, id: &str) -> &'a RuleResult {
    rule(&report.artifacts[index].report.results, id)
}

#[track_caller]
pub fn assert_collection_rule(report: &CollectionReport, id: &str, expected: RuleStatus) {
    assert!(
        report
            .results
            .iter()
            .any(|rule| rule.rule_id == id && rule.status == expected),
        "missing collection result {id} with status {expected:?}"
    );
}

#[track_caller]
pub fn assert_artifact_status(
    report: &CollectionReport,
    index: usize,
    id: &str,
    expected: RuleStatus,
) {
    assert_eq!(
        artifact_rule(report, index, id).status,
        expected,
        "artifact {index}: {id}"
    );
}

#[track_caller]
pub fn artifact(reference: &str, encoding: ArtifactEncoding, bytes: &[u8]) -> EvidenceArtifact {
    let hash = hex::encode(Sha256::digest(bytes));
    EvidenceArtifact::from_bytes(reference.to_owned(), encoding, bytes, &hash)
        .unwrap_or_else(|err| panic!("loading {reference}: {err:?}"))
}

pub fn csv_row(
    reference: &str,
    defaults: &[(&str, &str)],
    changes: &[(&str, &str)],
) -> EvidenceArtifact {
    let fields: BTreeMap<_, _> = defaults.iter().chain(changes).copied().collect();
    let mut csv = csv::Writer::from_writer(Vec::new());
    csv.write_record(fields.keys()).unwrap();
    csv.write_record(fields.values()).unwrap();
    artifact(reference, ArtifactEncoding::Csv, &csv.into_inner().unwrap())
}

/// Keep the original header order and change only the specified fields in row two.
pub fn with_second_row(original: &EvidenceArtifact, changes: &[(&str, &str)]) -> EvidenceArtifact {
    let table = original.table();
    let mut second = table.rows[0].clone();
    for &(name, value) in changes {
        let column = table
            .headers
            .iter()
            .position(|header| header == name)
            .unwrap();
        value.clone_into(&mut second[column]);
    }
    let mut csv = csv::Writer::from_writer(Vec::new());
    csv.write_record(&table.headers).unwrap();
    csv.write_record(&table.rows[0]).unwrap();
    csv.write_record(second).unwrap();
    artifact(
        &original.identity().reference,
        ArtifactEncoding::Csv,
        &csv.into_inner().unwrap(),
    )
}

pub fn amount(value: &str) -> BigDecimal {
    value.parse().unwrap()
}

pub fn source_document() -> EvidenceDocument {
    EvidenceDocument {
        reference: "source.json".to_owned(),
        sha256: "a".repeat(64),
    }
}

pub fn april_period() -> HalfOpenPeriod {
    HalfOpenPeriod {
        start: "2026-04-01T00:00:00Z".to_owned(),
        end: "2026-05-01T00:00:00Z".to_owned(),
    }
}

pub fn scope(scope_id: &str) -> CollectionScope {
    CollectionScope {
        generator_id: "generator".to_owned(),
        scope_id: scope_id.to_owned(),
    }
}

pub fn instance(
    dataset: FocusDataset,
    id: &str,
    artifact: &EvidenceArtifact,
    capabilities: &[&str],
) -> CompleteDatasetInstance {
    let mut context = ValidationContext::default();
    context
        .capabilities
        .extend(capabilities.iter().map(|name| ((*name).to_owned(), true)));
    CompleteDatasetInstance {
        dataset,
        dataset_instance_id: id.to_owned(),
        artifact_reference: artifact.identity().reference.clone(),
        table: artifact.table().clone(),
        metadata: None,
        context,
    }
}

/// A fresh, complete, single-export inventory with only the listed capabilities.
pub fn usage_inventory(
    scope: CollectionScope,
    instance_id: &str,
    artifact: &EvidenceArtifact,
    capabilities: &[&str],
) -> DatasetAvailabilityInventory {
    DatasetAvailabilityInventory {
        scope,
        completeness: InventoryCompleteness::Complete,
        contract_commitments_supported: Some(false),
        instances: vec![instance(
            FocusDataset::CostAndUsage,
            instance_id,
            artifact,
            capabilities,
        )],
    }
}

#[track_caller]
pub fn manifest_with(fields: &Value, pointer: &str, value: Value) -> String {
    let mut changed = fields.clone();
    *changed
        .pointer_mut(pointer)
        .unwrap_or_else(|| panic!("missing manifest field {pointer}")) = value;
    changed.to_string()
}

pub fn duplicated_first(items: &Value) -> Value {
    json!([items[0], items[0]])
}

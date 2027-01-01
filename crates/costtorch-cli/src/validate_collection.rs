//! Load an explicitly scoped inventory of complete FOCUS dataset instances.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;
use costtorch_ingest::focus13::{
    ConformanceStatus, DatasetTable, ValidationContext, collection, formats,
};
use serde::Deserialize;

use super::validate::{
    Dataset, read_table_with_budget, read_text, read_text_with_budget,
    read_verified_artifact_with_budget,
};
use costtorch_ingest::focus13::catalog_manifest::CatalogEvidenceManifest;
use costtorch_ingest::focus13::charge_manifest::ChargeEvidenceManifest;
use costtorch_ingest::focus13::contract_manifest::ContractEvidenceManifest;
use costtorch_ingest::focus13::entity_manifest::EntityEvidenceManifest;
use costtorch_ingest::focus13::invoice_evidence::EvidenceArtifact;
use costtorch_ingest::focus13::invoice_manifest::InvoiceEvidenceManifest;
use costtorch_ingest::focus13::period_manifest::PeriodEvidenceManifest;
use costtorch_ingest::focus13::tag_manifest::TagEvidenceManifest;

const COLLECTION_DECODED_BUDGET: usize = 256 * 1024 * 1024;
const COLLECTION_TABLE_BUDGET: usize = 512 * 1024 * 1024;

/// Database-independent collection validation input.
#[derive(Debug, Args)]
pub struct ValidateCollectionArgs {
    /// Local JSON availability inventory with relative artifact and evidence paths.
    manifest: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    focus_version: String,
    scope: collection::CollectionScope,
    completeness: collection::InventoryCompleteness,
    contract_commitments_supported: Option<bool>,
    instances: Vec<Instance>,
    invoice_evidence: Option<PathBuf>,
    period_evidence: Option<PathBuf>,
    catalog_evidence: Option<PathBuf>,
    tag_evidence: Option<PathBuf>,
    entity_evidence: Option<PathBuf>,
    charge_evidence: Option<PathBuf>,
    contract_evidence: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Instance {
    dataset: Dataset,
    dataset_instance_id: String,
    artifact: PathBuf,
    artifact_sha256: String,
    metadata: Option<PathBuf>,
    context: Option<PathBuf>,
}

/// Load original artifacts, verify their hashes, and emit scoped conformance results.
///
/// # Errors
/// Returns errors for ambiguous manifests, unreadable/mismatched artifacts, or
/// any collection whose mandatory conformance has not been established.
pub fn run(args: &ValidateCollectionArgs) -> Result<()> {
    let raw = read_text(&args.manifest)?;
    let mut remaining_decoded = COLLECTION_DECODED_BUDGET
        .checked_sub(raw.len())
        .context("Collection exceeds the aggregate decoded byte budget")?;
    let value = formats::parse_json(&raw).map_err(anyhow::Error::msg)?;
    drop(raw);
    let manifest: Manifest =
        serde_json::from_value(value).context("Read FOCUS collection manifest")?;
    if manifest.focus_version != "1.3" {
        bail!("Collection validation supports explicit FOCUS version 1.3");
    }
    let mut ids = BTreeSet::new();
    for instance in &manifest.instances {
        if !ids.insert(&instance.dataset_instance_id) {
            bail!(
                "Duplicate dataset instance identity: assemble shards and select one complete version before validation"
            );
        }
    }
    let directory = args.manifest.parent().unwrap_or_else(|| Path::new("."));
    let mut sidecar = |path| read_sidecar(directory, path, &mut remaining_decoded);
    let invoice_manifest = sidecar(manifest.invoice_evidence)?
        .map(|raw| InvoiceEvidenceManifest::from_json(&raw))
        .transpose()
        .context("Read scoped invoice evidence manifest")?;
    let period_manifest = sidecar(manifest.period_evidence)?
        .map(|raw| PeriodEvidenceManifest::from_json(&raw))
        .transpose()
        .context("Read scoped period evidence manifest")?;
    let catalog_manifest = sidecar(manifest.catalog_evidence)?
        .map(|raw| CatalogEvidenceManifest::from_json(&raw))
        .transpose()
        .context("Read scoped catalog evidence manifest")?;
    let tag_manifest = sidecar(manifest.tag_evidence)?
        .map(|raw| TagEvidenceManifest::from_json(&raw))
        .transpose()
        .context("Read scoped tag evidence manifest")?;
    let entity_manifest = sidecar(manifest.entity_evidence)?
        .map(|raw| EntityEvidenceManifest::from_json(&raw))
        .transpose()
        .context("Read scoped entity evidence manifest")?;
    let charge_manifest = sidecar(manifest.charge_evidence)?
        .map(|raw| ChargeEvidenceManifest::from_json(&raw))
        .transpose()
        .context("Read scoped charge evidence manifest")?;
    let contract_manifest = sidecar(manifest.contract_evidence)?
        .map(|raw| ContractEvidenceManifest::from_json(&raw))
        .transpose()
        .context("Read scoped contract evidence manifest")?;
    // Period and contract evidence span both datasets. Other sources only
    // require retaining proofs for Cost and Usage artifacts.
    let verify_all = period_manifest.is_some() || contract_manifest.is_some();
    let verify_usage = invoice_manifest.is_some()
        || catalog_manifest.is_some()
        || tag_manifest.is_some()
        || entity_manifest.is_some()
        || charge_manifest.is_some();
    let mut verified_artifacts = Vec::new();
    let mut remaining_memory = COLLECTION_TABLE_BUDGET;
    let instances = manifest
        .instances
        .into_iter()
        .map(|instance| {
            let verify =
                verify_all || (verify_usage && matches!(instance.dataset, Dataset::CostAndUsage));
            load_instance(
                directory,
                instance,
                &mut remaining_decoded,
                &mut remaining_memory,
                verify.then_some(&mut verified_artifacts),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let inventory = collection::DatasetAvailabilityInventory {
        scope: manifest.scope,
        completeness: manifest.completeness,
        contract_commitments_supported: manifest.contract_commitments_supported,
        instances,
    };
    // Only the immutable Arc-backed proof handle is shared across adapters.
    // The inventory's independent dense table was already charged during loading.
    let cost_references: BTreeSet<_> = inventory
        .instances
        .iter()
        .filter(|instance| instance.dataset == costtorch_core::FocusDataset::CostAndUsage)
        .map(|instance| instance.artifact_reference.as_str())
        .collect();
    let cost_artifacts = || {
        verified_artifacts
            .iter()
            .filter(|artifact| cost_references.contains(artifact.identity().reference.as_str()))
            .cloned()
            .collect()
    };
    let invoices = invoice_manifest
        .map(|manifest| manifest.bind(cost_artifacts()))
        .transpose()
        .context("Bind invoice evidence to verified original artifacts")?;
    let catalogs = catalog_manifest
        .map(|manifest| manifest.bind(cost_artifacts()))
        .transpose()
        .context("Bind catalog evidence to verified original artifacts")?;
    let tags = tag_manifest
        .map(|manifest| manifest.bind(cost_artifacts()))
        .transpose()
        .context("Bind tag evidence to verified original artifacts")?;
    let entities = entity_manifest
        .map(|manifest| manifest.bind(cost_artifacts()))
        .transpose()
        .context("Bind entity evidence to verified original artifacts")?;
    let charges = charge_manifest
        .map(|manifest| manifest.bind(cost_artifacts()))
        .transpose()
        .context("Bind charge evidence to verified original artifacts")?;
    let contracts = contract_manifest
        .map(|manifest| manifest.bind(verified_artifacts.clone()))
        .transpose()
        .context("Bind contract evidence to verified original artifacts")?;
    let periods = period_manifest
        .map(|manifest| manifest.bind(verified_artifacts))
        .transpose()
        .context("Bind period evidence to verified original artifacts")?;
    let sources = collection::CollectionSourceEvidence {
        contracts,
        charges,
        invoices,
        periods,
        catalogs,
        tags,
        entities,
    };
    let report = collection::validate_collection_with_sources(&inventory, &sources);
    println!("{}", serde_json::to_string_pretty(&report)?);
    if report.status != ConformanceStatus::Conformant {
        bail!(
            "FOCUS 1.3 collection validation is {:?}; inspect the requirement report",
            report.status
        );
    }
    Ok(())
}

fn load_instance(
    directory: &Path,
    instance: Instance,
    remaining_decoded: &mut usize,
    remaining_memory: &mut usize,
    verified_artifacts: Option<&mut Vec<EvidenceArtifact>>,
) -> Result<collection::CompleteDatasetInstance> {
    let path = directory.join(&instance.artifact);
    let table = if let Some(artifacts) = verified_artifacts {
        // Reserve both retained tables before decoding/copying. The verified
        // artifact remains immutable; the existing collection API owns its table.
        // EvidenceArtifact clones share the proof table across source adapters.
        let verified = read_verified_artifact_with_budget(
            &path,
            instance.artifact.to_string_lossy().into_owned(),
            &instance.artifact_sha256,
            remaining_decoded,
            *remaining_memory / 2,
        )?;
        let allocation = table_allocation(verified.table())
            .checked_mul(2)
            .context("Evidence table memory accounting overflow")?;
        *remaining_memory = remaining_memory
            .checked_sub(allocation)
            .context("Collection exceeds the aggregate table memory budget")?;
        let table = verified.table().clone();
        artifacts.push(verified);
        table
    } else {
        let table = read_table_with_budget(
            &path,
            Some(&instance.artifact_sha256),
            remaining_decoded,
            *remaining_memory,
        )?;
        *remaining_memory = remaining_memory
            .checked_sub(table_allocation(&table))
            .context("Collection exceeds the aggregate table memory budget")?;
        table
    };
    let metadata = read_sidecar(directory, instance.metadata, remaining_decoded)?;
    let context = read_sidecar(directory, instance.context, remaining_decoded)?
        .map(|raw| ValidationContext::from_json(&raw))
        .transpose()
        .context("Read artifact-specific validation context")?
        .unwrap_or_default();
    Ok(collection::CompleteDatasetInstance {
        dataset: instance.dataset.focus(),
        dataset_instance_id: instance.dataset_instance_id,
        artifact_reference: instance.artifact.to_string_lossy().into_owned(),
        table,
        metadata,
        context,
    })
}

fn read_sidecar(
    directory: &Path,
    path: Option<PathBuf>,
    remaining: &mut usize,
) -> Result<Option<String>> {
    path.map(|path| read_text_with_budget(&directory.join(path), remaining))
        .transpose()
}

fn table_allocation(table: &DatasetTable) -> usize {
    fn strings(values: &Vec<String>) -> usize {
        values.iter().fold(
            values.capacity().saturating_mul(size_of::<String>()),
            |sum, value| sum.saturating_add(value.capacity()),
        )
    }
    let mut bytes = strings(&table.headers).saturating_add(
        table
            .rows
            .capacity()
            .saturating_mul(size_of::<Vec<String>>()),
    );
    for row in &table.rows {
        bytes = bytes.saturating_add(strings(row));
    }
    if let Some(types) = &table.wire_types {
        bytes = bytes.saturating_add(
            types
                .capacity()
                .saturating_mul(size_of::<Vec<costtorch_ingest::focus13::WireType>>()),
        );
        for row in types {
            bytes = bytes.saturating_add(
                row.capacity()
                    .saturating_mul(size_of::<costtorch_ingest::focus13::WireType>()),
            );
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::{Instance, load_instance};

    #[test]
    fn collection_budgets_cover_decoded_sidecars_and_table_allocations() {
        let directory = tempfile::tempdir().unwrap();
        let csv = "BilledCost\n1\n";
        let metadata = "{}";
        std::fs::write(directory.path().join("usage.csv"), csv).unwrap();
        std::fs::write(directory.path().join("metadata.json"), metadata).unwrap();
        let instance = || Instance {
            dataset: super::Dataset::CostAndUsage,
            dataset_instance_id: "usage-1".to_owned(),
            artifact: "usage.csv".into(),
            artifact_sha256: hex::encode(Sha256::digest(csv.as_bytes())),
            metadata: Some("metadata.json".into()),
            context: None,
        };
        let mut decoded = csv.len();
        let mut memory = super::COLLECTION_TABLE_BUDGET;
        let error = load_instance(
            directory.path(),
            instance(),
            &mut decoded,
            &mut memory,
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("aggregate decoded byte budget"));
        let mut decoded = csv.len() + metadata.len();
        let mut memory = 0;
        let error = load_instance(
            directory.path(),
            instance(),
            &mut decoded,
            &mut memory,
            None,
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("resource budget"));
    }
    #[test]
    fn invoice_mode_decodes_once_and_reserves_both_retained_tables() {
        let directory = tempfile::tempdir().unwrap();
        let csv = "BilledCost\n1\n";
        std::fs::write(directory.path().join("usage.csv"), csv).unwrap();
        let instance = || Instance {
            dataset: super::Dataset::CostAndUsage,
            dataset_instance_id: "usage-1".to_owned(),
            artifact: "usage.csv".into(),
            artifact_sha256: hex::encode(Sha256::digest(csv.as_bytes())),
            metadata: None,
            context: None,
        };
        let mut decoded = csv.len();
        let mut memory = 4096;
        let mut verified = Vec::new();
        let loaded = load_instance(
            directory.path(),
            instance(),
            &mut decoded,
            &mut memory,
            Some(&mut verified),
        )
        .unwrap();
        assert_eq!(decoded, 0);
        assert_eq!(verified.len(), 1);
        assert_eq!(loaded.table, *verified[0].table());
        let allocation = super::table_allocation(verified[0].table());
        assert_eq!(memory, 4096 - 2 * allocation);
        let mut decoded = csv.len();
        let mut memory = 2 * allocation - 1;
        let mut rejected = Vec::new();
        assert!(
            load_instance(
                directory.path(),
                instance(),
                &mut decoded,
                &mut memory,
                Some(&mut rejected)
            )
            .is_err()
        );
        assert!(rejected.is_empty());
    }
}

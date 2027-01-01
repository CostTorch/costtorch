//! Strict contract source facts bound to both FOCUS 1.3 datasets and original bytes.

use std::collections::{BTreeMap, BTreeSet};

use costtorch_core::FocusDataset;
use serde::Deserialize;
use serde_json::Value;

use super::formats;
use super::manifest::{self, Unique, WireBudget, array};

use super::collection::{CollectionScope, DatasetAvailabilityInventory};
use super::contract_evidence::{
    ChargeContractFact, CommitmentRowFact, ContractEvidence, ContractInventory, ContractProvider,
    SourceCommitment, SourceContract,
};
use super::invoice_evidence::{ArtifactIdentity, EvidenceArtifact};

/// Contract sidecar decoded only through its strict source boundary.
#[derive(Debug)]
pub struct ContractEvidenceManifest {
    fields: ManifestFields,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Dataset {
    CostAndUsage,
    ContractCommitment,
}
impl Dataset {
    const fn focus(self) -> FocusDataset {
        match self {
            Self::CostAndUsage => FocusDataset::CostAndUsage,
            Self::ContractCommitment => FocusDataset::ContractCommitment,
        }
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstanceBinding {
    dataset: Dataset,
    dataset_instance_id: String,
    artifact: ArtifactIdentity,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFields {
    focus_version: String,
    collection_scope: CollectionScope,
    instances: Vec<InstanceBinding>,
    providers: Vec<ContractProvider>,
    contracts: Vec<SourceContract>,
    commitments: Vec<SourceCommitment>,
    inventories: Vec<ContractInventory>,
    charges: Vec<ChargeContractFact>,
    commitment_rows: Vec<CommitmentRowFact>,
}
/// Invalid source wire input or inconsistent original artifact association.
#[derive(Debug, thiserror::Error)]
pub enum ContractManifestError {
    /// Invalid, ambiguous or resource-limited JSON.
    #[error("invalid contract evidence JSON: {0}")]
    Json(String),
    /// The supplied fields do not satisfy the typed source contract.
    #[error("invalid contract evidence fields")]
    Fields(#[source] serde_json::Error),
    /// Original instance, dataset, scope or source-row associations are inconsistent.
    #[error("invalid contract evidence binding: {0}")]
    Binding(String),
}
/// Private association between source facts and verified immutable FOCUS artifacts.
#[derive(Debug)]
pub struct CollectionContractEvidence {
    instances: BTreeMap<String, ArtifactIdentity>,
    datasets: BTreeMap<String, FocusDataset>,
    evidence: ContractEvidence,
}
impl ContractEvidenceManifest {
    /// Decode a FOCUS 1.3 contract sidecar without accepting report outcomes as proof.
    ///
    /// # Errors
    /// Rejects malformed, ambiguous, excessive or inconsistent input.
    pub fn from_json(raw: &str) -> Result<Self, ContractManifestError> {
        if raw.len() > 64 * 1024 * 1024 {
            return Err(ContractManifestError::Json(
                "64 MiB raw input resource limit exceeded".to_owned(),
            ));
        }
        formats::json_allocation_preflight(raw, 64 * 1024 * 1024)
            .map_err(|error| ContractManifestError::Json(error.to_string()))?;
        let value = formats::parse_json(raw).map_err(ContractManifestError::Json)?;
        wire_preflight(&value)?;
        let mut fields: ManifestFields =
            serde_json::from_value(value).map_err(ContractManifestError::Fields)?;
        if !manifest::valid_scope(&fields.focus_version, &fields.collection_scope)
            || fields.instances.is_empty()
        {
            return Err(ContractManifestError::Binding(
                "Explicit FOCUS 1.3 generator scope and dataset instances are required".to_owned(),
            ));
        }
        manifest::validate_instances(
            fields
                .instances
                .iter_mut()
                .map(|instance| (&instance.dataset_instance_id, &mut instance.artifact)),
            Unique::Reference,
        )
        .map_err(ContractManifestError::Binding)?;
        for fact in &mut fields.charges {
            fact.location.artifact.sha256.make_ascii_lowercase();
        }
        for fact in &mut fields.commitment_rows {
            fact.location.artifact.sha256.make_ascii_lowercase();
        }
        Ok(Self { fields })
    }
    /// Bind all declared Cost and Usage and Contract Commitment instances.
    ///
    /// # Errors
    /// Rejects absent, duplicated, changed or incorrectly scoped original artifacts.
    pub fn bind(
        self,
        artifacts: Vec<EvidenceArtifact>,
    ) -> Result<CollectionContractEvidence, ContractManifestError> {
        let fields = self.fields;
        if artifacts.len() != fields.instances.len() {
            return Err(ContractManifestError::Binding(
                "Every declared instance must match exactly one original artifact".to_owned(),
            ));
        }
        let sources = manifest::verified(
            &artifacts,
            fields.instances.iter().map(|instance| &instance.artifact),
        )
        .ok_or_else(|| ContractManifestError::Binding(manifest::UNVERIFIED.to_owned()))?;
        let declared: BTreeMap<_, _> = fields
            .instances
            .iter()
            .map(|instance| (&instance.artifact, instance.dataset))
            .collect();
        let mut locations = BTreeSet::new();
        for (location, dataset) in fields
            .charges
            .iter()
            .map(|fact| (&fact.location, Dataset::CostAndUsage))
            .chain(
                fields
                    .commitment_rows
                    .iter()
                    .map(|fact| (&fact.location, Dataset::ContractCommitment)),
            )
        {
            if declared.get(&location.artifact) != Some(&dataset)
                || !locations.insert((&location.artifact, location.row))
                || !sources.get(&location.artifact).is_some_and(|artifact| {
                    location.row > 0 && location.row <= artifact.table().rows.len()
                })
            {
                return Err(ContractManifestError::Binding("Source facts require unique existing logical rows in their explicitly declared dataset".to_owned()));
            }
        }
        let (usage, commitments) = artifacts.into_iter().partition(|artifact| {
            declared.get(artifact.identity()) == Some(&Dataset::CostAndUsage)
        });
        let (instances, datasets) = fields
            .instances
            .into_iter()
            .map(|instance| {
                let id = instance.dataset_instance_id;
                (
                    (id.clone(), instance.artifact),
                    (id, instance.dataset.focus()),
                )
            })
            .unzip();
        Ok(CollectionContractEvidence {
            instances,
            datasets,
            evidence: ContractEvidence {
                scope: fields.collection_scope,
                cost_and_usage: usage,
                contract_commitments: commitments,
                providers: fields.providers,
                contracts: fields.contracts,
                commitments: fields.commitments,
                inventories: fields.inventories,
                charges: fields.charges,
                commitment_rows: fields.commitment_rows,
            },
        })
    }
}
impl CollectionContractEvidence {
    /// Explicit declared availability scope, not an assertion of source authenticity.
    #[must_use]
    pub const fn scope(&self) -> &CollectionScope {
        &self.evidence.scope
    }
    /// Exact instance IDs and privately verified original artifact identities.
    #[must_use]
    pub const fn instances(&self) -> &BTreeMap<String, ArtifactIdentity> {
        &self.instances
    }
    /// Explicit dataset of one declared instance; never inferred from column presence.
    #[must_use]
    pub fn dataset(&self, instance_id: &str) -> Option<FocusDataset> {
        self.datasets.get(instance_id).copied()
    }
    /// Independent typed source facts with shared immutable original tables.
    #[must_use]
    pub const fn evidence(&self) -> &ContractEvidence {
        &self.evidence
    }
    /// Verify every loaded instance, its dataset, original raw table and wire types.
    ///
    /// # Errors
    /// Rejects substituted or omitted scope, identities, dataset declarations or tables.
    pub fn validate_inventory(
        &self,
        inventory: &DatasetAvailabilityInventory,
    ) -> Result<(), ContractManifestError> {
        if self.scope() != &inventory.scope || inventory.instances.len() != self.instances.len() {
            return Err(ContractManifestError::Binding(
                "The complete loaded instance set must match the declared scope".to_owned(),
            ));
        }
        let mut ids = BTreeSet::new();
        let sources: BTreeMap<_, _> = self
            .evidence
            .cost_and_usage
            .iter()
            .chain(&self.evidence.contract_commitments)
            .map(|artifact| (artifact.identity(), artifact))
            .collect();
        for instance in &inventory.instances {
            let Some(identity) = self.instances.get(&instance.dataset_instance_id) else {
                return Err(ContractManifestError::Binding(
                    "Loaded instance is absent from the source manifest".to_owned(),
                ));
            };
            if !ids.insert(&instance.dataset_instance_id)
                || self.dataset(&instance.dataset_instance_id) != Some(instance.dataset)
                || identity.reference != instance.artifact_reference
                || !sources
                    .get(identity)
                    .is_some_and(|artifact| artifact.table() == &instance.table)
            {
                return Err(ContractManifestError::Binding("All instance IDs, datasets, references, original raw tables and wire types must match the declared scope".to_owned()));
            }
        }
        Ok(())
    }
}

// Passive report RowLocation is intentionally permissive. Source locations and
// internally tagged unit variants must reject surplus fields before deserialization.
fn wire_preflight(value: &Value) -> Result<(), ContractManifestError> {
    WireBudget::StringsAndNumbers
        .check(value, "Contract")
        .map_err(ContractManifestError::Json)?;
    for inventory in array(value, "inventories") {
        strict_variant(
            &inventory["coverage"],
            "coverage",
            "complete_namespace_history",
            "basis",
        )?;
    }
    for fact in array(value, "charges") {
        strict_fields(&fact["location"], &["artifact", "row"])?;
        strict_variant(
            &fact["relationship"],
            "relationship",
            "related",
            "commitments",
        )?;
        strict_variant(
            &fact["application_coverage"],
            "coverage",
            "complete",
            "basis",
        )?;
        for application in array(fact, "applications") {
            decimal_fields(application)?;
        }
    }
    for fact in array(value, "commitment_rows") {
        strict_fields(&fact["location"], &["artifact", "row"])?;
    }
    for commitment in array(value, "commitments") {
        decimal_fields(commitment)?;
    }
    Ok(())
}
fn strict_variant(
    value: &Value,
    tag: &str,
    variant: &str,
    payload: &str,
) -> Result<(), ContractManifestError> {
    if value[tag] == variant {
        strict_fields(value, &[tag, payload])
    } else {
        strict_fields(value, &[tag])
    }
}
fn strict_fields(value: &Value, allowed: &[&str]) -> Result<(), ContractManifestError> {
    if manifest::unknown_fields(value, allowed) {
        return Err(ContractManifestError::Binding(
            "Unknown source location or enum payload field".to_owned(),
        ));
    }
    Ok(())
}
fn decimal_fields(value: &Value) -> Result<(), ContractManifestError> {
    for field in ["cost", "quantity"] {
        manifest::decimal(
            value.get(field).and_then(|value| value.get("amount")),
            "Source decimals require a string or exact JSON number",
            "64 KiB decimal conversion resource limit exceeded",
        )
        .map_err(ContractManifestError::Json)?;
    }
    Ok(())
}

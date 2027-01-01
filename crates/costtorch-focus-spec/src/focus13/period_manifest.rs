//! Strict period evidence, explicitly scoped and bound to verified original artifacts.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::collection::CollectionScope;
use super::invoice_evidence::{ArtifactIdentity, EvidenceArtifact};
use super::manifest::{self, Unique, array};
use super::period_evidence::SourcePeriodFact;

/// Explicit instance-to-original-artifact association for period evidence.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeriodInstanceBinding {
    dataset_instance_id: String,
    artifact: ArtifactIdentity,
}

/// Source interval facts for one explicitly declared collection scope.
/// Construct through `from_json`; direct decoding cannot bypass its checks.
///
/// ```compile_fail
/// use costtorch_ingest::focus13::period_manifest::PeriodEvidenceManifest;
/// let _: PeriodEvidenceManifest = serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct PeriodEvidenceManifest {
    fields: PeriodManifestFields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeriodManifestFields {
    focus_version: String,
    collection_scope: CollectionScope,
    instances: Vec<PeriodInstanceBinding>,
    periods: Vec<SourcePeriodFact>,
}

/// Invalid source evidence input, never a FOCUS data violation by itself.
#[derive(Debug, thiserror::Error)]
pub enum PeriodManifestError {
    /// Malformed JSON, duplicate keys, or a parser resource limit.
    #[error("invalid period evidence JSON: {0}")]
    Json(String),
    /// Unknown fields or values outside the typed evidence contract.
    #[error("invalid period evidence fields")]
    Fields(#[source] serde_json::Error),
    /// Invalid or ambiguous scope and original artifact associations.
    #[error("invalid period evidence binding: {0}")]
    Binding(String),
}

/// Privately bound source periods; callers cannot substitute unverified tables.
#[derive(Debug)]
pub struct CollectionPeriodEvidence {
    scope: CollectionScope,
    instances: BTreeMap<String, ArtifactIdentity>,
    artifacts: BTreeMap<ArtifactIdentity, EvidenceArtifact>,
    periods: BTreeMap<ArtifactIdentity, Vec<SourcePeriodFact>>,
}

impl PeriodEvidenceManifest {
    /// Decode the strict source contract without losing duplicate-key evidence.
    ///
    /// # Errors
    /// Rejects oversized, malformed or ambiguous source declarations.
    pub fn from_json(raw: &str) -> Result<Self, PeriodManifestError> {
        let value = manifest::parse(raw).map_err(PeriodManifestError::Json)?;
        strict_locations(&value)?;
        let mut fields: PeriodManifestFields =
            serde_json::from_value(value).map_err(PeriodManifestError::Fields)?;
        if !manifest::valid_scope(&fields.focus_version, &fields.collection_scope) {
            return Err(PeriodManifestError::Binding(
                "Explicit FOCUS 1.3 generator and availability scope required".to_owned(),
            ));
        }
        manifest::validate_instances(
            fields
                .instances
                .iter_mut()
                .map(|instance| (&instance.dataset_instance_id, &mut instance.artifact)),
            Unique::Identity,
        )
        .map_err(|_| {
            PeriodManifestError::Binding(
                "Instance IDs and original artifact identities must be valid and unique".to_owned(),
            )
        })?;
        for fact in &mut fields.periods {
            fact.location.artifact.sha256.make_ascii_lowercase();
        }
        Ok(Self { fields })
    }

    /// Bind every declared instance and fact to privately verified original bytes.
    ///
    /// Include all Cost and Usage and Contract Commitment artifacts in the scope.
    /// Collection validation independently checks their actual dataset and table.
    ///
    /// # Errors
    /// Rejects unknown, missing, duplicated or changed artifact identities.
    pub fn bind(
        self,
        artifacts: Vec<EvidenceArtifact>,
    ) -> Result<CollectionPeriodEvidence, PeriodManifestError> {
        let fields = self.fields;
        if !manifest::verified(
            &artifacts,
            fields.instances.iter().map(|instance| &instance.artifact),
        )
        .is_some_and(|sources| {
            fields
                .periods
                .iter()
                .all(|fact| sources.contains_key(&fact.location.artifact))
        }) {
            return Err(PeriodManifestError::Binding(
                "Every declared instance and period fact must match a verified original artifact"
                    .to_owned(),
            ));
        }
        let mut periods: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for fact in fields.periods {
            periods
                .entry(fact.location.artifact.clone())
                .or_default()
                .push(fact);
        }
        Ok(CollectionPeriodEvidence {
            scope: fields.collection_scope,
            instances: fields
                .instances
                .into_iter()
                .map(|instance| (instance.dataset_instance_id, instance.artifact))
                .collect(),
            artifacts: artifacts
                .into_iter()
                .map(|artifact| (artifact.identity().clone(), artifact))
                .collect(),
            periods,
        })
    }
}

// RowLocation also serves passive report decoding. The source boundary is
// stricter: no unrecognized field may silently disappear from supplied facts.
fn strict_locations(value: &serde_json::Value) -> Result<(), PeriodManifestError> {
    for period in array(value, "periods") {
        if manifest::unknown_fields(&period["location"], &["artifact", "row"]) {
            return Err(PeriodManifestError::Binding(
                "Unknown source evidence location field".to_owned(),
            ));
        }
    }
    Ok(())
}

impl CollectionPeriodEvidence {
    /// Declared generator availability scope, not a source authentication claim.
    #[must_use]
    pub const fn scope(&self) -> &CollectionScope {
        &self.scope
    }

    /// Original artifact identity for each explicitly complete dataset instance.
    #[must_use]
    pub const fn instances(&self) -> &BTreeMap<String, ArtifactIdentity> {
        &self.instances
    }

    /// Privately verified artifact matching an exact reference and digest.
    #[must_use]
    pub fn artifact(&self, identity: &ArtifactIdentity) -> Option<&EvidenceArtifact> {
        self.artifacts.get(identity)
    }

    /// Source interval facts bound to one verified original artifact.
    #[must_use]
    pub fn periods(&self, identity: &ArtifactIdentity) -> &[SourcePeriodFact] {
        self.periods.get(identity).map_or(&[], Vec::as_slice)
    }
}

//! Strict source charge facts scoped to verified original FOCUS collection bytes.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use super::charge_evidence::{ChargeEvidence, ChargeFact};
use super::collection::{CollectionScope, DatasetAvailabilityInventory};
use super::formats;
use super::invoice_evidence::{ArtifactIdentity, EvidenceArtifact};
use super::manifest::{self, InstanceBinding, WireBudget, array};

/// Source charge facts constructible only through a strict JSON boundary.
#[derive(Debug)]
pub struct ChargeEvidenceManifest {
    fields: ChargeManifestFields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChargeManifestFields {
    focus_version: String,
    collection_scope: CollectionScope,
    instances: Vec<InstanceBinding>,
    charges: Vec<ChargeFact>,
}

/// Invalid source declarations, not normative FOCUS data violations.
#[derive(Debug, thiserror::Error)]
pub enum ChargeManifestError {
    /// Malformed, ambiguous or excessive input.
    #[error("invalid charge evidence JSON: {0}")]
    Json(String),
    /// Source fields violate the typed wire contract.
    #[error("invalid charge evidence fields")]
    Fields(#[source] serde_json::Error),
    /// Original artifact or scope association is inconsistent.
    #[error("invalid charge evidence binding: {0}")]
    Binding(String),
}

/// Privately bound original bytes and scoped source facts; authenticity is supplied.
#[derive(Debug)]
pub struct CollectionChargeEvidence {
    instances: BTreeMap<String, ArtifactIdentity>,
    evidence: ChargeEvidence,
}

impl ChargeEvidenceManifest {
    /// Decode exact typed facts without silently dropping unknown input.
    ///
    /// # Errors
    /// Rejects malformed, ambiguous, excessive or inconsistent input.
    pub fn from_json(raw: &str) -> Result<Self, ChargeManifestError> {
        if raw.len() > 64 * 1024 * 1024 {
            return Err(ChargeManifestError::Json(
                "64 MiB input resource limit exceeded".to_owned(),
            ));
        }
        let value = formats::parse_json(raw).map_err(ChargeManifestError::Json)?;
        wire_preflight(&value)?;
        let mut fields: ChargeManifestFields =
            serde_json::from_value(value).map_err(ChargeManifestError::Fields)?;
        if !manifest::valid_scope(&fields.focus_version, &fields.collection_scope)
            || fields.instances.is_empty()
        {
            return Err(ChargeManifestError::Binding(
                "Explicit FOCUS 1.3 generator scope and Cost and Usage instances are required"
                    .to_owned(),
            ));
        }
        manifest::validate_usage_instances(&mut fields.instances)
            .map_err(ChargeManifestError::Binding)?;
        for fact in &mut fields.charges {
            fact.location.artifact.sha256.make_ascii_lowercase();
        }
        Ok(Self { fields })
    }

    /// Bind every declared Cost and Usage instance to privately verified originals.
    ///
    /// # Errors
    /// Rejects missing, duplicated, changed or unknown artifacts and row locations.
    pub fn bind(
        self,
        artifacts: Vec<EvidenceArtifact>,
    ) -> Result<CollectionChargeEvidence, ChargeManifestError> {
        let fields = self.fields;
        manifest::bind_rows(
            &artifacts,
            &fields.instances,
            fields
                .charges
                .iter()
                .map(|fact| (&fact.location.artifact, fact.location.row)),
            "Source charge facts require unique existing original logical rows",
        )
        .map_err(ChargeManifestError::Binding)?;
        Ok(CollectionChargeEvidence {
            instances: manifest::instance_map(fields.instances),
            evidence: ChargeEvidence {
                scope: fields.collection_scope,
                artifacts,
                charges: fields.charges,
            },
        })
    }
}

impl CollectionChargeEvidence {
    /// Exact declared generator scope, not a global certification.
    #[must_use]
    pub const fn scope(&self) -> &CollectionScope {
        &self.evidence.scope
    }
    /// Verified original artifact identities by complete instance ID.
    #[must_use]
    pub const fn instances(&self) -> &BTreeMap<String, ArtifactIdentity> {
        &self.instances
    }
    /// Original shared tables and independently supplied source facts.
    #[must_use]
    pub const fn evidence(&self) -> &ChargeEvidence {
        &self.evidence
    }

    /// Verify all loaded Cost and Usage instances and exact original raw tables.
    ///
    /// # Errors
    /// Rejects mismatched scope, identities, tables or JSON physical types.
    pub fn validate_inventory(
        &self,
        inventory: &DatasetAvailabilityInventory,
    ) -> Result<(), ChargeManifestError> {
        manifest::validate_usage_inventory(
            inventory,
            self.scope(),
            &self.instances,
            &self.evidence.artifacts,
        )
        .map_err(ChargeManifestError::Binding)
    }
}

// RowLocation is shared with passive report decoding, whose compatibility rules
// are deliberately broader than the source-fact boundary.
fn wire_preflight(value: &Value) -> Result<(), ChargeManifestError> {
    WireBudget::Strings
        .check(value, "Charge")
        .map_err(ChargeManifestError::Json)?;
    for fact in array(value, "charges") {
        if manifest::unknown_fields(&fact["location"], &["artifact", "row"]) {
            return Err(ChargeManifestError::Binding(
                "Unknown source charge location field".to_owned(),
            ));
        }
    }
    Ok(())
}

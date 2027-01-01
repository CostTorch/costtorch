//! Strict tag facts and source policies bound to original FOCUS collection bytes.
//!
//! These facts describe one declared generator scope; source documentary hashes
//! identify supplied evidence and do not independently authenticate it.

use std::collections::BTreeMap;

use serde_json::Value;

use serde::Deserialize;

use super::collection::{CollectionScope, DatasetAvailabilityInventory};
use super::formats;
use super::invoice_evidence::{ArtifactIdentity, EvidenceArtifact};
use super::manifest::{self, InstanceBinding, array};
use super::tag_evidence::{ChargeTagFact, TagEvidence, TagRegistry};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TagManifestFields {
    focus_version: String,
    collection_scope: CollectionScope,
    instances: Vec<InstanceBinding>,
    registry: Option<TagRegistry>,
    charges: Vec<ChargeTagFact>,
}

/// Strict source manifest, constructible only through its checked JSON decoder.
#[derive(Debug)]
pub struct TagEvidenceManifest {
    fields: TagManifestFields,
}

/// Source facts could not be decoded or matched to their declared scope.
#[derive(Debug, thiserror::Error)]
pub enum TagManifestError {
    /// Invalid JSON, duplicate keys, or a decoder resource limit.
    #[error("invalid tag evidence JSON: {0}")]
    Json(String),
    /// Unknown fields or values violate the typed source contract.
    #[error("invalid tag evidence fields")]
    Fields(#[source] serde_json::Error),
    /// Scope, instance, artifact or row identities cannot be matched unambiguously.
    #[error("invalid tag evidence binding: {0}")]
    Binding(String),
}

/// Immutable tag facts bound to private original-byte proofs and one declared scope.
#[derive(Debug)]
pub struct CollectionTagEvidence {
    instances: BTreeMap<String, ArtifactIdentity>,
    evidence: TagEvidence,
}

impl TagEvidenceManifest {
    /// Decode strict typed facts, preserving exact number spelling and null semantics.
    ///
    /// # Errors
    /// Rejects malformed, ambiguous or excessive input and inconsistent identities.
    pub fn from_json(raw: &str) -> Result<Self, TagManifestError> {
        let value = manifest::parse(raw).map_err(TagManifestError::Json)?;
        strict_completeness(&value)?;
        numeric_literal_budget(&value)?;
        let mut fields: TagManifestFields =
            serde_json::from_value(value).map_err(TagManifestError::Fields)?;
        if !manifest::valid_scope(&fields.focus_version, &fields.collection_scope)
            || fields.instances.is_empty()
            || fields
                .registry
                .as_ref()
                .is_some_and(|registry| registry.scope != fields.collection_scope)
        {
            return Err(TagManifestError::Binding("Explicit matching FOCUS 1.3 generator scope and Cost and Usage instances are required".to_owned()));
        }
        manifest::validate_usage_instances(&mut fields.instances)
            .map_err(TagManifestError::Binding)?;
        for charge in &mut fields.charges {
            charge.artifact.sha256.make_ascii_lowercase();
        }
        Ok(Self { fields })
    }

    /// Bind facts to verified original artifacts without copying their shared tables.
    ///
    /// # Errors
    /// Rejects missing, changed or duplicated artifacts and unknown logical rows.
    pub fn bind(
        self,
        artifacts: Vec<EvidenceArtifact>,
    ) -> Result<CollectionTagEvidence, TagManifestError> {
        let fields = self.fields;
        manifest::bind_rows(
            &artifacts,
            &fields.instances,
            fields.charges.iter().map(|fact| (&fact.artifact, fact.row)),
            "Source histories require unique existing original logical rows",
        )
        .map_err(TagManifestError::Binding)?;
        Ok(CollectionTagEvidence {
            instances: manifest::instance_map(fields.instances),
            evidence: TagEvidence {
                scope: fields.collection_scope,
                artifacts,
                registry: fields.registry,
                charges: fields.charges,
            },
        })
    }
}

impl CollectionTagEvidence {
    /// Declared generator availability scope, not a global provider certification.
    #[must_use]
    pub const fn scope(&self) -> &CollectionScope {
        &self.evidence.scope
    }
    /// Verified original artifact identities by complete Cost and Usage instance ID.
    #[must_use]
    pub const fn instances(&self) -> &BTreeMap<String, ArtifactIdentity> {
        &self.instances
    }
    /// Original byte-bound tables and supplied source-layer facts.
    #[must_use]
    pub const fn evidence(&self) -> &TagEvidence {
        &self.evidence
    }

    /// Require the complete set of loaded Cost and Usage instances in this scope.
    ///
    /// References, exact table values and JSON wire types must match the original
    /// verified artifacts. This is an association check, not source authentication.
    ///
    /// # Errors
    /// Rejects scope, instance-set, reference, table or wire-type substitutions.
    pub fn validate_inventory(
        &self,
        inventory: &DatasetAvailabilityInventory,
    ) -> Result<(), TagManifestError> {
        manifest::validate_usage_inventory(
            inventory,
            self.scope(),
            &self.instances,
            &self.evidence.artifacts,
        )
        .map_err(TagManifestError::Binding)
    }
}

// Coverage::Partial is an internally tagged unit variant: serde otherwise
// ignores surplus fields despite the enum's deny_unknown_fields declaration.
fn strict_completeness(value: &Value) -> Result<(), TagManifestError> {
    fn coverage(value: &Value) -> Result<(), TagManifestError> {
        manifest::unit(value, "coverage", "partial").map_err(|_| {
            TagManifestError::Binding("Unknown source completeness payload field".to_owned())
        })
    }
    coverage(&value["registry"]["completeness"])?;
    coverage(&value["registry"]["reserved_prefix_policy"]["completeness"])?;
    for charge in array(value, "charges") {
        coverage(&charge["completeness"])?;
    }
    Ok(())
}

// A typed numeric scalar is a source JSON-number spelling in a string. Reject
// excessive or forged literals before any exact decimal arithmetic can occur.
fn numeric_literal_budget(value: &Value) -> Result<(), TagManifestError> {
    for charge in array(value, "charges") {
        for layer in array(charge, "layers") {
            for tag in array(layer, "tags") {
                let Some(scalar) = tag.get("value") else {
                    continue;
                };
                if scalar.get("kind").and_then(Value::as_str) != Some("number") {
                    continue;
                }
                let Some(raw) = scalar.get("value").and_then(Value::as_str) else {
                    return Err(TagManifestError::Json(
                        "Numeric tag facts require the exact JSON number spelling as a string"
                            .to_owned(),
                    ));
                };
                if raw.len() > 64 * 1024 {
                    return Err(TagManifestError::Json(
                        "Numeric tag literal exceeds the 64 KiB decoder resource limit".to_owned(),
                    ));
                }
                if !matches!(formats::parse_json(raw), Ok(Value::Number(_))) {
                    return Err(TagManifestError::Json(
                        "Numeric tag facts require valid JSON number spelling".to_owned(),
                    ));
                }
            }
        }
    }
    Ok(())
}

//! Strict entity identities and source relationships bound to original FOCUS collection bytes.
//!
//! These facts describe one declared generator scope; source documentary hashes
//! identify supplied evidence and do not independently authenticate it.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use super::collection::{CollectionScope, DatasetAvailabilityInventory};
use super::entity_evidence::{
    ChargeEntityFact, EntityEvidence, NamespaceInventory, SourceEntity, SourceNamespace,
};
use super::invoice_evidence::{ArtifactIdentity, EvidenceArtifact};
use super::manifest::{self, InstanceBinding, WireBudget, array};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntityManifestFields {
    focus_version: String,
    collection_scope: CollectionScope,
    instances: Vec<InstanceBinding>,
    namespaces: Vec<SourceNamespace>,
    entities: Vec<SourceEntity>,
    inventories: Vec<NamespaceInventory>,
    charges: Vec<ChargeEntityFact>,
}

/// Strict source manifest, constructible only through its checked JSON decoder.
#[derive(Debug)]
pub struct EntityEvidenceManifest {
    fields: EntityManifestFields,
}

/// Source facts could not be decoded or matched to their declared scope.
#[derive(Debug, thiserror::Error)]
pub enum EntityManifestError {
    /// Invalid JSON, duplicate keys, or a decoder resource limit.
    #[error("invalid entity evidence JSON: {0}")]
    Json(String),
    /// Unknown fields or values violate the typed source contract.
    #[error("invalid entity evidence fields")]
    Fields(#[source] serde_json::Error),
    /// Scope, instance, artifact or row identities cannot be matched unambiguously.
    #[error("invalid entity evidence binding: {0}")]
    Binding(String),
}

/// Immutable entity facts bound to private original-byte proofs and one declared scope.
#[derive(Debug)]
pub struct CollectionEntityEvidence {
    instances: BTreeMap<String, ArtifactIdentity>,
    evidence: EntityEvidence,
}

impl EntityEvidenceManifest {
    /// Decode strict source identities and original relationships.
    ///
    /// # Errors
    /// Rejects malformed, ambiguous or excessive input and inconsistent identities.
    pub fn from_json(raw: &str) -> Result<Self, EntityManifestError> {
        let value = manifest::parse(raw).map_err(EntityManifestError::Json)?;
        wire_preflight(&value)?;

        let mut fields: EntityManifestFields =
            serde_json::from_value(value).map_err(EntityManifestError::Fields)?;
        if !manifest::valid_scope(&fields.focus_version, &fields.collection_scope)
            || fields.instances.is_empty()
        {
            return Err(EntityManifestError::Binding("Explicit matching FOCUS 1.3 generator scope and Cost and Usage instances are required".to_owned()));
        }
        manifest::validate_usage_instances(&mut fields.instances)
            .map_err(EntityManifestError::Binding)?;
        for charge in &mut fields.charges {
            charge.location.artifact.sha256.make_ascii_lowercase();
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
    ) -> Result<CollectionEntityEvidence, EntityManifestError> {
        let fields = self.fields;
        manifest::bind_rows(
            &artifacts,
            &fields.instances,
            fields
                .charges
                .iter()
                .map(|fact| (&fact.location.artifact, fact.location.row)),
            "Source relationships require unique existing original logical rows",
        )
        .map_err(EntityManifestError::Binding)?;
        Ok(CollectionEntityEvidence {
            instances: manifest::instance_map(fields.instances),
            evidence: EntityEvidence {
                scope: fields.collection_scope,
                artifacts,
                namespaces: fields.namespaces,
                entities: fields.entities,
                inventories: fields.inventories,
                charges: fields.charges,
            },
        })
    }
}

impl CollectionEntityEvidence {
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
    /// Original byte-bound tables and supplied source identities.
    #[must_use]
    pub const fn evidence(&self) -> &EntityEvidence {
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
    ) -> Result<(), EntityManifestError> {
        manifest::validate_usage_inventory(
            inventory,
            self.scope(),
            &self.instances,
            &self.evidence.artifacts,
        )
        .map_err(EntityManifestError::Binding)?;
        self.validate_naming_capabilities(inventory)
    }

    fn validate_naming_capabilities(
        &self,
        inventory: &DatasetAvailabilityInventory,
    ) -> Result<(), EntityManifestError> {
        let declared: BTreeMap<_, _> = inventory
            .instances
            .iter()
            .filter_map(|instance| {
                Some((
                    self.instances.get(&instance.dataset_instance_id)?,
                    *instance
                        .context
                        .capabilities
                        .get("ACCOUNT_NAMING_SUPPORTED")?,
                ))
            })
            .collect();
        let namespaces: BTreeMap<_, _> = self
            .evidence
            .namespaces
            .iter()
            .map(|namespace| (&namespace.key, namespace))
            .collect();
        for charge in &self.evidence.charges {
            if let Some(expected) = declared.get(&charge.location.artifact)
                && let Some(actual) = namespaces
                    .get(&charge.invoice_issuer)
                    .and_then(|namespace| namespace.billing_account_display_names)
                && *expected != actual
            {
                return Err(EntityManifestError::Binding(
                    "Issuer account-naming capability contradicts the bound artifact's explicit ACCOUNT_NAMING_SUPPORTED declaration".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

// Source DTOs intentionally include the passive shared RowLocation report type.
// Enforce its strict manifest wire shape here without changing report DTO decoding.
fn wire_preflight(value: &Value) -> Result<(), EntityManifestError> {
    WireBudget::Strings
        .check(value, "Entity")
        .map_err(EntityManifestError::Json)?;
    for inventory in array(value, "inventories") {
        let coverage = &inventory["coverage"];
        strict_fields(
            coverage,
            if coverage["coverage"] == "complete_namespace_history" {
                &["coverage", "basis"]
            } else {
                &["coverage"]
            },
        )?;
    }
    for charge in array(value, "charges") {
        strict_fields(&charge["location"], &["artifact", "row"])?;
        for field in ["resource", "subaccount"] {
            let relation = &charge[field];
            strict_fields(
                relation,
                if relation["relationship"] == "related" {
                    &["relationship", "entity"]
                } else {
                    &["relationship"]
                },
            )?;
        }
        let region = &charge["region"];
        strict_fields(
            region,
            if region["relationship"] == "distinct" {
                &["relationship", "entity", "name"]
            } else {
                &["relationship"]
            },
        )?;
        let infrastructure = &charge["hosting"]["infrastructure"];
        strict_fields(
            infrastructure,
            if infrastructure["infrastructure"] == "identified" {
                &["infrastructure", "provider"]
            } else {
                &["infrastructure"]
            },
        )?;
        for name in [
            &charge["billing_account_name"],
            &charge["subaccount_name"],
            &charge["resource_properties"]["name"],
            &region["name"],
        ] {
            strict_fields(
                name,
                if name["assignment"] == "assigned" {
                    &["assignment", "value"]
                } else {
                    &["assignment"]
                },
            )?;
        }
    }
    Ok(())
}

// Serde accepts extra fields on some internally tagged unit variants even with
// deny_unknown_fields. Close those wire shapes before constructing source facts.
fn strict_fields(value: &Value, allowed: &[&str]) -> Result<(), EntityManifestError> {
    if manifest::unknown_fields(value, allowed) {
        Err(EntityManifestError::Binding(
            "Unknown source evidence object or enum payload field".to_owned(),
        ))
    } else {
        Ok(())
    }
}

//! Strict catalog source facts scoped to verified original collection artifacts.

use super::catalog_evidence::{
    CatalogEvidence, ChargePricingFact, PricingPolicy, SourceRateRevision, SourceSkuPrice,
    UnitDefinition,
};
use super::collection::CollectionScope;
use super::invoice_evidence::{ArtifactIdentity, EvidenceArtifact};
use super::manifest::{self, InstanceBinding, array};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Strict factual catalog sidecar; no caller-supplied rule outcomes are accepted.
/// Construct through `from_json` so decoding and binding invariants cannot be bypassed.
#[derive(Debug)]
pub struct CatalogEvidenceManifest {
    fields: CatalogManifestFields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogManifestFields {
    focus_version: String,
    collection_scope: CollectionScope,
    instances: Vec<InstanceBinding>,
    prices: Vec<SourceSkuPrice>,
    rates: Vec<SourceRateRevision>,
    units: Vec<UnitDefinition>,
    policies: Vec<PricingPolicy>,
    charges: Vec<ChargePricingFact>,
}

/// A catalog sidecar could not be decoded or bound unambiguously.
#[derive(Debug, thiserror::Error)]
pub enum CatalogManifestError {
    /// Invalid JSON, duplicate keys or a decoder resource limit.
    #[error("invalid catalog evidence JSON: {0}")]
    Json(String),
    /// Fields do not satisfy the strict typed wire contract.
    #[error("invalid catalog evidence fields")]
    Fields(#[source] serde_json::Error),
    /// Scope or original artifact identities are inconsistent.
    #[error("invalid catalog evidence binding: {0}")]
    Binding(String),
}

/// Catalog facts bound to private original-byte proofs within one declared scope.
#[derive(Debug)]
pub struct CollectionCatalogEvidence {
    scope: CollectionScope,
    instances: BTreeMap<String, ArtifactIdentity>,
    evidence: CatalogEvidence,
}

impl CatalogEvidenceManifest {
    /// Decode exact source values while rejecting ambiguous and excessive input.
    ///
    /// # Errors
    /// Rejects invalid or duplicate JSON fields, invalid identities and resource limits.
    pub fn from_json(raw: &str) -> Result<Self, CatalogManifestError> {
        let value = manifest::parse(raw).map_err(CatalogManifestError::Json)?;
        strict_enum_payloads(&value)?;
        decimal_literal_budget(&value)?;
        let mut fields: CatalogManifestFields =
            serde_json::from_value(value).map_err(CatalogManifestError::Fields)?;
        if !manifest::valid_scope(&fields.focus_version, &fields.collection_scope) {
            return Err(CatalogManifestError::Binding(
                "Explicit FOCUS 1.3 generator and availability scope required".to_owned(),
            ));
        }
        manifest::validate_usage_instances(&mut fields.instances)
            .map_err(CatalogManifestError::Binding)?;
        for charge in &mut fields.charges {
            charge.artifact.sha256.make_ascii_lowercase();
        }
        Ok(Self { fields })
    }

    /// Bind every Cost and Usage instance to its privately verified original bytes.
    ///
    /// # Errors
    /// Rejects missing, changed or duplicate artifacts and facts for unknown artifacts.
    pub fn bind(
        self,
        artifacts: Vec<EvidenceArtifact>,
    ) -> Result<CollectionCatalogEvidence, CatalogManifestError> {
        let fields = self.fields;
        if !manifest::verified(
            &artifacts,
            fields.instances.iter().map(|instance| &instance.artifact),
        )
        .is_some_and(|sources| {
            fields
                .charges
                .iter()
                .all(|fact| sources.contains_key(&fact.artifact))
        }) {
            return Err(CatalogManifestError::Binding(
                "Every declared instance and charge fact must match a verified original artifact"
                    .to_owned(),
            ));
        }
        Ok(CollectionCatalogEvidence {
            scope: fields.collection_scope,
            instances: manifest::instance_map(fields.instances),
            evidence: CatalogEvidence {
                artifacts,
                prices: fields.prices,
                rates: fields.rates,
                units: fields.units,
                policies: fields.policies,
                charges: fields.charges,
            },
        })
    }
}

impl CollectionCatalogEvidence {
    /// Explicit declared generator availability scope, not a certification.
    #[must_use]
    pub const fn scope(&self) -> &CollectionScope {
        &self.scope
    }
    /// Original identities indexed by the explicit complete instance ID.
    #[must_use]
    pub const fn instances(&self) -> &BTreeMap<String, ArtifactIdentity> {
        &self.instances
    }
    /// Verified artifacts and independently supplied catalog facts.
    #[must_use]
    pub const fn evidence(&self) -> &CatalogEvidence {
        &self.evidence
    }
}

// Serde's internally tagged unit variants ignore surplus payload fields despite
// deny_unknown_fields. Reject them before constructing source facts.
fn strict_enum_payloads(value: &serde_json::Value) -> Result<(), CatalogManifestError> {
    let unit = |value: &serde_json::Value, tag: &str, variant: &str| {
        manifest::unit(value, tag, variant).map_err(CatalogManifestError::Binding)
    };
    for price in array(value, "prices") {
        unit(&price["property_coverage"], "coverage", "partial")?;
        for property in price
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flat_map(serde_json::Map::values)
        {
            unit(property, "type", "null")?;
        }
    }
    for rate in array(value, "rates") {
        unit(&rate["applicability"], "kind", "public_list")?;
    }
    Ok(())
}

// Check literal size before BigDecimal deserialization. Arbitrary precision JSON
// preserves the source token; this resource boundary never rounds it through f64.
fn decimal_literal_budget(value: &serde_json::Value) -> Result<(), CatalogManifestError> {
    let decimal = |value| {
        manifest::decimal(
            value,
            "Source decimals must be decimal strings or JSON numbers",
            "Source decimal literal exceeds the 64 KiB decimal conversion resource limit",
        )
        .map_err(CatalogManifestError::Json)
    };
    for unit in array(value, "units") {
        decimal(unit.get("scale_to_base"))?;
    }
    for rate in array(value, "rates") {
        for quote in array(rate, "quotes") {
            decimal(quote.get("amount"))?;
        }
    }
    for price in array(value, "prices") {
        for property in price
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flat_map(serde_json::Map::values)
        {
            if property.get("type").and_then(serde_json::Value::as_str) == Some("numeric") {
                decimal(property.get("value"))?;
                decimal(property.get("per_pricing_quantity"))?;
            }
        }
    }
    Ok(())
}

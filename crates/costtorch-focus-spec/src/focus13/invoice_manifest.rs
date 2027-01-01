//! Typed invoice facts explicitly scoped and bound to original collection artifacts.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::collection::CollectionScope;
use super::invoice_evidence::{
    ArtifactIdentity, ChargeInvoiceFact, EvidenceArtifact, InvoiceCoverage, InvoiceEvidence,
    InvoiceInventory, SourceInvoice,
};
use super::manifest::{self, Unique, array};

/// A source manifest binds one collection instance to its original artifact bytes.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceInstanceBinding {
    /// Explicit complete dataset instance identifier.
    pub dataset_instance_id: String,
    /// Reference and SHA256 of the original FOCUS artifact.
    pub artifact: ArtifactIdentity,
}

/// Strict invoice evidence wire contract; declarations are facts, not authentication.
/// Construct through `from_json`; direct decoding cannot bypass its checks.
///
/// ```compile_fail
/// use costtorch_ingest::focus13::invoice_manifest::InvoiceEvidenceManifest;
/// let _: InvoiceEvidenceManifest = serde_json::from_str("{}").unwrap();
/// ```
#[derive(Debug)]
pub struct InvoiceEvidenceManifest {
    fields: InvoiceManifestFields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InvoiceManifestFields {
    focus_version: String,
    collection_scope: CollectionScope,
    instances: Vec<InvoiceInstanceBinding>,
    invoices: Vec<SourceInvoice>,
    coverage: Vec<InvoiceCoverage>,
    charges: Vec<ChargeInvoiceFact>,
    inventory: Option<InvoiceInventory>,
}

/// Invoice evidence could not be decoded or bound without ambiguity.
#[derive(Debug, thiserror::Error)]
pub enum InvoiceManifestError {
    /// Invalid JSON, duplicate keys, or a JSON resource limit.
    #[error("invalid invoice evidence JSON: {0}")]
    Json(String),
    /// Unknown fields or values violate the typed wire contract.
    #[error("invalid invoice evidence fields")]
    Fields(#[source] serde_json::Error),
    /// Scope or artifact identity declarations are inconsistent.
    #[error("invalid invoice evidence binding: {0}")]
    Binding(String),
}

/// Scope and original artifact bindings validated from a strict source manifest.
///
/// Fields are private: callers cannot attach a hash to an unrelated decoded table.
#[derive(Debug)]
pub struct CollectionInvoiceEvidence {
    pub(crate) scope: CollectionScope,
    pub(crate) instances: BTreeMap<String, ArtifactIdentity>,
    pub(crate) evidence: InvoiceEvidence,
}

impl InvoiceEvidenceManifest {
    /// Decode without discarding duplicate keys or exact decimal representations.
    ///
    /// # Errors
    /// Rejects unknown fields, duplicate keys, oversized input, and invalid identities.
    pub fn from_json(raw: &str) -> Result<Self, InvoiceManifestError> {
        let value = manifest::parse(raw).map_err(InvoiceManifestError::Json)?;
        strict_enum_payloads(&value)?;
        monetary_literal_budget(&value)?;
        let mut fields: InvoiceManifestFields =
            serde_json::from_value(value).map_err(InvoiceManifestError::Fields)?;
        if !manifest::valid_scope(&fields.focus_version, &fields.collection_scope) {
            return Err(InvoiceManifestError::Binding(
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
        .map_err(InvoiceManifestError::Binding)?;
        Ok(Self { fields })
    }

    /// Bind facts to privately verified original FOCUS artifacts.
    ///
    /// Supply every Cost and Usage artifact in the collection. The collection
    /// validator also checks instance IDs, declared generator scope and raw table
    /// equality against these bindings; source authenticity is not inferred.
    ///
    /// # Errors
    /// Rejects unknown, missing, duplicated or changed original artifact identities.
    pub fn bind(
        self,
        artifacts: Vec<EvidenceArtifact>,
    ) -> Result<CollectionInvoiceEvidence, InvoiceManifestError> {
        let fields = self.fields;
        let _ = manifest::verified(
            &artifacts,
            fields.instances.iter().map(|instance| &instance.artifact),
        )
        .ok_or_else(|| InvoiceManifestError::Binding(manifest::UNVERIFIED.to_owned()))?;
        Ok(CollectionInvoiceEvidence {
            scope: fields.collection_scope,
            instances: fields
                .instances
                .into_iter()
                .map(|instance| (instance.dataset_instance_id, instance.artifact))
                .collect(),
            evidence: InvoiceEvidence {
                artifacts,
                invoices: fields.invoices,
                coverage: fields.coverage,
                charges: fields.charges,
                inventory: fields.inventory,
            },
        })
    }
}

// Internally tagged unit variants otherwise discard unknown fields even when
// their enum declares deny_unknown_fields. Keep source declarations lossless.
fn strict_enum_payloads(value: &serde_json::Value) -> Result<(), InvoiceManifestError> {
    let unit = |value: &serde_json::Value, tag: &str, variant: &str| {
        manifest::unit(value, tag, variant).map_err(InvoiceManifestError::Binding)
    };
    for coverage in array(value, "coverage") {
        unit(&coverage["completeness"], "coverage", "partial")?;
    }
    unit(&value["inventory"]["completeness"], "coverage", "partial")?;
    for charge in array(value, "charges") {
        unit(&charge["invoice"], "association", "no_invoice")?;
        unit(
            &charge["invoice"]["line_allocation_completeness"],
            "coverage",
            "partial",
        )?;
    }
    Ok(())
}

fn monetary_literal_budget(value: &serde_json::Value) -> Result<(), InvoiceManifestError> {
    let amount = |value| {
        manifest::decimal(
            value,
            "Source monetary values must be decimal strings or JSON numbers",
            "Source monetary literal exceeds the 64 KiB decimal conversion resource limit",
        )
        .map_err(InvoiceManifestError::Json)
    };
    for invoice in array(value, "invoices") {
        amount(invoice.get("payable_amount"))?;
        for line in array(invoice, "monetary_lines") {
            amount(line.get("amount"))?;
        }
    }
    for charge in array(value, "charges") {
        for line in array(&charge["invoice"], "line_allocations") {
            amount(line.get("amount"))?;
        }
    }
    Ok(())
}

impl CollectionInvoiceEvidence {
    /// Declared availability scope to which the supplied invoice facts belong.
    #[must_use]
    pub const fn scope(&self) -> &CollectionScope {
        &self.scope
    }
    /// Verified original artifact identities by complete instance ID.
    #[must_use]
    pub const fn instances(&self) -> &BTreeMap<String, ArtifactIdentity> {
        &self.instances
    }
    /// Privately byte-bound artifacts and their supplied invoice facts.
    #[must_use]
    pub const fn evidence(&self) -> &InvoiceEvidence {
        &self.evidence
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus13::invoice_evidence::ArtifactEncoding;
    use sha2::{Digest, Sha256};

    fn input() -> (String, EvidenceArtifact) {
        let bytes = b"InvoiceId,BilledCost\na,10\n";
        let hash = hex::encode(Sha256::digest(bytes));
        let artifact = EvidenceArtifact::from_bytes(
            "usage.csv".to_owned(),
            ArtifactEncoding::Csv,
            bytes,
            &hash,
        )
        .unwrap();
        let json = serde_json::json!({
            "focus_version":"1.3",
            "collection_scope":{"generator_id":"generator","scope_id":"availability"},
            "instances":[{"dataset_instance_id":"cau1","artifact":{"reference":"usage.csv","sha256":hash}}],
            "invoices":[], "coverage":[], "charges":[], "inventory":null
        }).to_string();
        (json, artifact)
    }

    #[test]
    fn strict_manifest_binds_original_artifacts_and_preserves_scope() {
        let (raw, artifact) = input();
        let evidence = InvoiceEvidenceManifest::from_json(&raw)
            .unwrap()
            .bind(vec![artifact])
            .unwrap();
        assert_eq!(evidence.scope().generator_id, "generator");
        assert_eq!(evidence.evidence().artifacts.len(), 1);
        assert_eq!(evidence.instances()["cau1"].reference, "usage.csv");
    }

    #[test]
    fn duplicate_unknown_and_changed_bindings_are_rejected() {
        let (raw, artifact) = input();
        for altered in [
            raw.replace("\"invoices\":[]", "\"invoices\":[],\"invoices\":[]"),
            raw.replace("\"invoices\":[]", "\"invoices\":[],\"rule_passes\":{}"),
        ] {
            assert!(InvoiceEvidenceManifest::from_json(&altered).is_err());
        }
        let manifest = InvoiceEvidenceManifest::from_json(&raw).unwrap();
        assert!(manifest.bind(vec![]).is_err());
        let manifest =
            InvoiceEvidenceManifest::from_json(&raw.replace("usage.csv", "other.csv")).unwrap();
        assert!(manifest.bind(vec![artifact]).is_err());
    }

    #[test]
    fn exact_numeric_source_amounts_do_not_round_through_json() {
        let (raw, _) = input();
        let invoice = r#"[{"key":{"issuer":"issuer","billing_account_id":"account","invoice_id":"invoice","billing_currency":"USD"},"state":"issued","payable_amount":9007199254740993.0000000000000000001,"document":{"reference":"source.pdf","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"monetary_lines":null}]"#;
        let manifest = InvoiceEvidenceManifest::from_json(
            &raw.replace("\"invoices\":[]", &format!("\"invoices\":{invoice}")),
        )
        .unwrap();
        assert_eq!(
            manifest.fields.invoices[0].payable_amount.to_string(),
            "9007199254740993.0000000000000000001"
        );
    }
    #[test]
    fn monetary_values_reject_fake_number_objects_and_bound_conversion_work() {
        let (raw, _) = input();
        for amount in [
            serde_json::json!({"$serde_json::private::Number":"10"}),
            serde_json::json!("1".repeat(65_537)),
        ] {
            let mut value: serde_json::Value = serde_json::from_str(&raw).unwrap();
            value["invoices"] = serde_json::json!([{
                "key":{"issuer":"issuer","billing_account_id":"account","invoice_id":"invoice","billing_currency":"USD"},
                "state":"issued","payable_amount":amount,"document":{"reference":"invoice.pdf","sha256":"a".repeat(64)},"monetary_lines":null
            }]);
            assert!(InvoiceEvidenceManifest::from_json(&value.to_string()).is_err());
        }
    }
    #[test]
    fn conversion_budget_covers_source_lines_and_row_allocations() {
        let excessive = "1".repeat(65_537);
        for value in [
            serde_json::json!({"invoices":[{"monetary_lines":[{"amount":excessive}]}]}),
            serde_json::json!({"charges":[{"invoice":{"line_allocations":[{"amount":excessive}]}}]}),
        ] {
            let error = monetary_literal_budget(&value).unwrap_err();
            assert!(error.to_string().contains("resource limit"));
        }
        assert!(
            monetary_literal_budget(
                &serde_json::json!({"invoices":[{"payable_amount":"1E999999999999"}]})
            )
            .is_ok()
        );
    }

    #[test]
    fn every_invoice_empty_enum_payload_rejects_unknown_fields() {
        let (raw, artifact) = input();
        let key = serde_json::json!({"issuer":"issuer","billing_account_id":"account","invoice_id":"invoice","billing_currency":"USD"});
        let mut fields: serde_json::Value = serde_json::from_str(&raw).unwrap();
        fields["coverage"] = serde_json::json!([{"invoice_key":key,"artifacts":[artifact.identity()],"completeness":{"coverage":"partial"}}]);
        fields["inventory"] = serde_json::json!({"scope_reference":"scope","accounts":[],"invoice_keys":[],"completeness":{"coverage":"partial"}});
        fields["charges"] = serde_json::json!([{"artifact":artifact.identity(),"row":1,"invoice":{"association":"no_invoice"},"payment_recipient":null}]);
        assert!(InvoiceEvidenceManifest::from_json(&fields.to_string()).is_ok());
        for mode in 0..4 {
            let mut changed = fields.clone();
            match mode {
                0 => changed["coverage"][0]["completeness"]["passed"] = serde_json::json!(true),
                1 => changed["inventory"]["completeness"]["passed"] = serde_json::json!(true),
                2 => changed["charges"][0]["invoice"]["passed"] = serde_json::json!(true),
                _ => {
                    changed["charges"][0]["invoice"] = serde_json::json!({"association":"invoice","key":key,"line_allocations":[],"line_allocation_completeness":{"coverage":"partial","passed":true}});
                }
            }
            assert!(
                InvoiceEvidenceManifest::from_json(&changed.to_string()).is_err(),
                "mode{mode}"
            );
        }
    }
}

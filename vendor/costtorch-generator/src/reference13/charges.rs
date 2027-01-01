//! Independently authored source event semantics for the fictional reference profile.

use super::SourceWorld;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Original event semantics and pricing agreements, independent of CSV cells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceChargeSemantics {
    /// Facts keyed by original source event identity.
    pub events: BTreeMap<String, SourceEventSemantics>,
    /// Original predetermined account agreements.
    pub agreements: Vec<SourcePricingAgreement>,
}

/// Authored profile facts for one metered usage event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceEventSemantics {
    /// Original economic event category.
    pub kind: SourceChargeKind,
    /// Source allocation lineage.
    pub allocation: SourceAllocation,
    /// Original zone association.
    pub availability_zone: SourceRelationship,
    /// Original capacity reservation association.
    pub capacity_reservation: SourceRelationship,
    /// Discount relationship, separate from minimum spend obligations.
    pub commitment: SourceCommitmentUse,
    /// Original correction relationship.
    pub correction: SourceCorrection,
    /// Original purchase intent.
    pub purchase: SourcePurchase,
    /// Original agreement determining the price.
    pub pricing_agreement_id: String,
}

/// Original metered service usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceChargeKind {
    /// Metered service usage.
    Usage,
}
/// Source lineage in this explicitly bounded profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceAllocation {
    /// No split allocation took place.
    NotSplit,
}
/// Explicit source relationship absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRelationship {
    /// Source author establishes absence.
    None,
}
/// Discount purpose independent of the spend contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceCommitmentUse {
    /// No commitment discount applies.
    None,
}
/// Original correction relationship.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceCorrection {
    /// This event is not a correction.
    None,
}
/// Original purchase purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePurchase {
    /// This event is usage, not a purchase.
    NotPurchase,
}
/// Source mechanism, independent of the eventual FOCUS category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePriceDetermination {
    /// Account prices were agreed before usage.
    PredeterminedAccountAgreement,
    /// The provider can change pricing without prior notice.
    ProviderVariableWithoutNotice,
    /// A named source model outside standard, dynamic or committed pricing.
    OtherNamedModel,
}
/// Original account agreement with exact source interval and currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePricingAgreement {
    /// Original agreement identity.
    pub id: String,
    /// Service provider namespace.
    pub provider: String,
    /// Account to which prices were agreed.
    pub account_id: String,
    /// Inclusive source validity start.
    pub valid_from: String,
    /// Exclusive source validity end.
    pub valid_until: String,
    /// Source denomination of agreed prices.
    pub currency: String,
    /// Actual source mechanism determining prices.
    pub determination: SourcePriceDetermination,
}

/// Author ordinary metered usage events; no exported values or capability flags are examined.
pub fn profile(world: &SourceWorld) -> SourceChargeSemantics {
    let agreement_id = "reference-account-agreement-2026-04";
    SourceChargeSemantics {
        events: world
            .charges
            .iter()
            .map(|event| {
                (
                    event.id.clone(),
                    SourceEventSemantics {
                        kind: SourceChargeKind::Usage,
                        allocation: SourceAllocation::NotSplit,
                        availability_zone: SourceRelationship::None,
                        capacity_reservation: SourceRelationship::None,
                        commitment: SourceCommitmentUse::None,
                        correction: SourceCorrection::None,
                        purchase: SourcePurchase::NotPurchase,
                        pricing_agreement_id: agreement_id.to_owned(),
                    },
                )
            })
            .collect(),
        agreements: vec![SourcePricingAgreement {
            id: agreement_id.to_owned(),
            provider: world.provider.name.clone(),
            account_id: world.account.id.clone(),
            valid_from: world.catalog.valid_from.clone(),
            valid_until: world.catalog.valid_until.clone(),
            currency: world.catalog.currency.clone(),
            determination: SourcePriceDetermination::PredeterminedAccountAgreement,
        }],
    }
}

/// Emit strict source evidence referencing the original source and artifact hashes.
///
/// # Errors
/// Returns an error when original events or pricing agreements are missing or ambiguous.
pub fn evidence(
    world: &SourceWorld,
    source: &SourceChargeSemantics,
    instance: &str,
    artifact_hash: &str,
    source_hash: &str,
) -> Result<Value, String> {
    let artifact = json!({"reference":"cost_and_usage.csv","sha256":artifact_hash});
    let agreements: BTreeMap<_, _> = source
        .agreements
        .iter()
        .map(|agreement| (agreement.id.as_str(), agreement))
        .collect();
    if agreements.len() != source.agreements.len() || source.events.len() != world.charges.len() {
        return Err("original event or agreement inventory is ambiguous or incomplete".to_owned());
    }
    let mut facts = Vec::with_capacity(world.charges.len());
    for (index, charge) in world.charges.iter().enumerate() {
        let event = source
            .events
            .get(&charge.id)
            .ok_or_else(|| format!("missing original event semantics {}", charge.id))?;
        let agreement = agreements
            .get(event.pricing_agreement_id.as_str())
            .ok_or_else(|| format!("missing original agreement {}", event.pricing_agreement_id))?;
        let mechanism = match agreement.determination {
            SourcePriceDetermination::PredeterminedAccountAgreement => "predetermined_agreement",
            SourcePriceDetermination::ProviderVariableWithoutNotice => {
                "provider_variable_without_notice"
            }
            SourcePriceDetermination::OtherNamedModel => "other_named_model",
        };
        facts.push(json!({
            "location":{"artifact":artifact,"row":index+1},
            "source":{"provider":world.provider.name,"invoice_issuer":world.invoice.issuer,"billing_account_id":charge.account_id,"event_id":charge.id},
            "source_id_column":"x_SourceChargeId",
            "document":{"reference":format!("source-world.json#charge_semantics/events/{}",charge.id),"sha256":source_hash},
            "kind":event.kind,
            "billing_period":{"start":world.invoice.billing_start,"end":world.invoice.billing_end},
            "charge_period":{"start":charge.start,"end":charge.end},
            "billing_currency":world.invoice.currency,"pricing_currency":world.catalog.currency,
            "allocation":{"allocation":event.allocation},
            "availability_zone":{"relationship":event.availability_zone},
            "capacity_reservation":{"relationship":event.capacity_reservation},
            "commitment":{"commitment":event.commitment},
            "correction":{"correction":event.correction},
            "purchase":{"purchase":event.purchase},
            "pricing":{"mechanism":mechanism,"basis":{"id":agreement.id,"provider":agreement.provider,"billing_account_id":agreement.account_id,"validity":{"start":agreement.valid_from,"end":agreement.valid_until},"pricing_currency":agreement.currency,
                "document":{"reference":format!("source-world.json#charge_semantics/agreements/{}",agreement.id),"sha256":source_hash}}}
        }));
    }
    Ok(
        json!({"focus_version":"1.3","collection_scope":{"generator_id":"costtorch-reference-1.3","scope_id":"entire-fictional-reference-profile"},"instances":[{"dataset_instance_id":instance,"artifact":artifact}],"charges":facts}),
    )
}

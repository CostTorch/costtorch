//! Original agreement identities and fulfillment applications of the fictional profile.

use super::SourceWorld;
use bigdecimal::BigDecimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Original agreement identity history and per-event fulfillment records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceContractSemantics {
    /// True issuing provider namespace, separate from its display name.
    pub provider_identity: String,
    /// True agreement and its independently assigned export aliases.
    pub agreement: SourceAgreementIdentity,
    /// True obligation, parent agreement, selected snapshot and export aliases.
    pub obligation: SourceObligationIdentity,
    /// Declared coverage of this entirely authored provider namespace.
    pub identity_history: SourceIdentityHistory,
    /// Original fulfillment applications keyed by source charge identity.
    pub events: BTreeMap<String, SourceFulfillment>,
}

/// Identity and identifier assignments of the original agreement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceAgreementIdentity {
    /// Internal source identity, not an exported contract identifier.
    pub source_id: String,
    /// Every known exported identifier for this agreement.
    pub exported_ids: Vec<String>,
}

/// Original obligation identity, relationship and selected snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceObligationIdentity {
    /// Internal source identity, not an exported commitment identifier.
    pub source_id: String,
    /// True parent agreement identity in the same provider namespace.
    pub parent_id: String,
    /// Every known exported identifier for this obligation.
    pub exported_ids: Vec<String>,
    /// Original snapshot chosen for the Contract Commitment dataset.
    pub snapshot_id: String,
    /// Internal identity of the provider's commitment type.
    pub type_id: String,
}

/// Scope of the original identifier assignment inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceIdentityHistory {
    /// Every identity and identifier assignment of the fictional namespace.
    CompleteNamespaceHistory,
    /// Only the supplied subset is known.
    Partial,
}

/// Source declaration of all fulfillment records belonging to one event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFulfillment {
    /// Actual obligations related to the original event.
    pub related_obligation_ids: Vec<String>,
    /// Coverage of this event's original applications.
    pub coverage: SourceApplicationCoverage,
    /// Original applications in deterministic export order.
    pub applications: Vec<SourceApplication>,
}

/// Coverage of the source application's inventory for one charge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceApplicationCoverage {
    /// All original applications for this event are enumerated.
    Complete,
    /// Only the supplied subset is known.
    Partial,
}

/// Independently authored money applied toward one original obligation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceApplication {
    /// Original application identity, separate from the charge identity.
    pub source_id: String,
    /// True obligation to which the money was applied.
    pub obligation_id: String,
    /// Exact applied amount; it is not inferred from a billed-cost cell.
    pub amount: BigDecimal,
    /// Original denomination of that amount.
    pub currency: String,
}

/// Original serialized artifacts to which this source evidence refers.
pub struct Bindings {
    /// Exact availability scope shared by the reference collection.
    pub scope: Value,
    /// Cost and Usage dataset instance identity.
    pub cost_instance: String,
    /// Contract Commitment dataset instance identity.
    pub commitment_instance: String,
    /// SHA-256 of original Cost and Usage bytes.
    pub cost_hash: String,
    /// SHA-256 of original Contract Commitment bytes.
    pub commitment_hash: String,
    /// SHA-256 of the independent source world document.
    pub source_hash: String,
}

/// Author the complete fixed fictional history before producing any FOCUS rows.
pub fn profile(contract_alias: &str, commitment_alias: &str) -> SourceContractSemantics {
    let agreement_id = "original-spend-agreement";
    let obligation_id = "original-minimum-spend-term";
    SourceContractSemantics {
        provider_identity: "original-reference-provider".to_owned(),
        agreement: SourceAgreementIdentity {
            source_id: agreement_id.to_owned(),
            exported_ids: vec![contract_alias.to_owned()],
        },
        obligation: SourceObligationIdentity {
            source_id: obligation_id.to_owned(),
            parent_id: agreement_id.to_owned(),
            exported_ids: vec![commitment_alias.to_owned()],
            snapshot_id: "original-contract-snapshot-2026-05-02".to_owned(),
            type_id: "original-monthly-minimum-spend".to_owned(),
        },
        identity_history: SourceIdentityHistory::CompleteNamespaceHistory,
        events: [
            ("reference-charge-001", "original-application-001", 250),
            ("reference-charge-002", "original-application-002", 375),
        ]
        .into_iter()
        .map(|(event, application, cents)| {
            (
                event.to_owned(),
                SourceFulfillment {
                    related_obligation_ids: vec![obligation_id.to_owned()],
                    coverage: SourceApplicationCoverage::Complete,
                    applications: vec![SourceApplication {
                        source_id: application.to_owned(),
                        obligation_id: obligation_id.to_owned(),
                        amount: BigDecimal::new(cents.into(), 2),
                        currency: "USD".to_owned(),
                    }],
                },
            )
        })
        .collect(),
    }
}

fn check(world: &SourceWorld, source: &SourceContractSemantics) -> Result<(), String> {
    if source.provider_identity.is_empty()
        || source.agreement.source_id.is_empty()
        || source.obligation.source_id.is_empty()
        || source.obligation.snapshot_id.is_empty()
        || source.obligation.type_id.is_empty()
        || source.obligation.parent_id != source.agreement.source_id
        || !source.agreement.exported_ids.contains(&world.contract.id)
        || !source
            .obligation
            .exported_ids
            .contains(&world.commitment.id)
        || world.commitment.contract_id != world.contract.id
    {
        return Err(
            "missing or inconsistent original agreement, obligation, snapshot or alias".to_owned(),
        );
    }
    if source.events.len() != world.charges.len() {
        return Err(
            "original application inventory does not cover the source event inventory".to_owned(),
        );
    }
    let mut applications = std::collections::BTreeSet::new();
    for charge in &world.charges {
        let event = source
            .events
            .get(&charge.id)
            .ok_or_else(|| format!("missing original applications for {}", charge.id))?;
        if charge.contract_commitment_id != world.commitment.id
            || event.related_obligation_ids != [source.obligation.source_id.clone()]
            || event.applications.is_empty()
            || event.applications.iter().any(|application| {
                application.source_id.is_empty()
                    || !applications.insert(&application.source_id)
                    || application.obligation_id != source.obligation.source_id
                    || application.currency.is_empty()
            })
        {
            return Err(format!(
                "missing or ambiguous original fulfillment for {}",
                charge.id
            ));
        }
    }
    Ok(())
}

/// Serialize original applications into the five errata-corrected FOCUS properties.
pub fn applied(
    world: &SourceWorld,
    source: &SourceContractSemantics,
    event_id: &str,
) -> Result<Value, String> {
    check(world, source)?;
    let event = source
        .events
        .get(event_id)
        .ok_or_else(|| format!("missing original event {event_id}"))?;
    let elements: Result<Vec<_>, String> = event.applications.iter().map(|application| {
        let cost: serde_json::Number = application.amount.to_string().parse().map_err(|error| format!("encode exact original application amount: {error}"))?;
        Ok(json!({"ContractId":world.contract.id,"ContractCommitmentId":world.commitment.id,"ContractCommitmentAppliedCost":cost,"ContractCommitmentAppliedQuantity":null,"ContractCommitmentAppliedUnit":null}))
    }).collect();
    Ok(json!({"Elements":elements?}))
}

/// Bind original agreement, snapshot and fulfillment facts to both serialized datasets.
pub fn evidence(
    world: &SourceWorld,
    source: &SourceContractSemantics,
    bindings: &Bindings,
) -> Result<Value, String> {
    check(world, source)?;
    let document = json!({"reference":"source-world.json","sha256":bindings.source_hash});
    let agreement =
        json!({"provider":source.provider_identity,"source_id":source.agreement.source_id});
    let obligation =
        json!({"provider":source.provider_identity,"source_id":source.obligation.source_id});
    let customer =
        json!({"invoice_issuer":world.invoice.issuer,"billing_account_id":world.account.id});
    let cost_artifact = json!({"reference":"cost_and_usage.csv","sha256":bindings.cost_hash});
    let commitment_artifact =
        json!({"reference":"contract_commitments.csv","sha256":bindings.commitment_hash});
    let history = match source.identity_history {
        SourceIdentityHistory::CompleteNamespaceHistory => {
            json!({"coverage":"complete_namespace_history","basis":document})
        }
        SourceIdentityHistory::Partial => json!({"coverage":"partial"}),
    };
    let mut charges = Vec::new();
    for (index, charge) in world.charges.iter().enumerate() {
        let event = source
            .events
            .get(&charge.id)
            .ok_or_else(|| format!("missing original event {}", charge.id))?;
        let applications: Vec<_> = event.applications.iter().map(|application| json!({"source_id":application.source_id,"commitment":obligation,"cost":{"amount":application.amount,"currency":application.currency},"quantity":null,"document":document})).collect();
        let elements: Vec<_> = event.applications.iter().enumerate().map(|(ordinal, application)| json!({"element":ordinal+1,"commitment":obligation,"application":application.source_id})).collect();
        let coverage = match event.coverage {
            SourceApplicationCoverage::Complete => json!({"coverage":"complete","basis":document}),
            SourceApplicationCoverage::Partial => json!({"coverage":"partial"}),
        };
        charges.push(json!({"location":{"artifact":cost_artifact,"row":index+1},"provider":source.provider_identity,"customer":customer,"source_charge_id":charge.id,"source_id_column":"x_SourceChargeId","relationship":{"relationship":"related","commitments":[obligation]},"applications":applications,"application_coverage":coverage,"elements":elements,"document":document}));
    }
    Ok(json!({
        "focus_version":"1.3","collection_scope":bindings.scope,
        "instances":[{"dataset":"cost-and-usage","dataset_instance_id":bindings.cost_instance,"artifact":cost_artifact},{"dataset":"contract-commitment","dataset_instance_id":bindings.commitment_instance,"artifact":commitment_artifact}],
        "providers":[{"source_id":source.provider_identity,"name":world.provider.name,"document":document}],
        "contracts":[{"key":agreement,"exported_ids":source.agreement.exported_ids,"customer":customer,"period":{"start":world.contract.start,"end":world.contract.end},"document":document}],
        "commitments":[{"key":obligation,"parent":agreement,"exported_ids":source.obligation.exported_ids,"period":{"start":world.commitment.start,"end":world.commitment.end},"category":"spend","cost":{"amount":world.commitment.spend_amount,"currency":world.commitment.currency},"quantity":null,"commitment_type":{"source_id":source.obligation.type_id,"display_name":world.commitment.commitment_type},"snapshot_id":source.obligation.snapshot_id,"document":document}],
        "inventories":[{"provider":source.provider_identity,"kind":"contract","coverage":history},{"provider":source.provider_identity,"kind":"commitment","coverage":history}],
        "charges":charges,
        "commitment_rows":[{"location":{"artifact":commitment_artifact,"row":1},"commitment":obligation,"snapshot_id":source.obligation.snapshot_id,"document":document}]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_application_amount_does_not_follow_changed_billed_cost() {
        let mut world = super::super::source_world();
        world.charges[0].billed_amount = BigDecimal::from(999);
        let applied = applied(&world, &world.contract_semantics, &world.charges[0].id).unwrap();
        assert_eq!(
            applied["Elements"][0]["ContractCommitmentAppliedCost"],
            serde_json::from_str::<Value>("2.50").unwrap()
        );
        assert_eq!(
            world.contract_semantics.events[&world.charges[0].id].applications[0].amount,
            BigDecimal::new(250.into(), 2)
        );
    }

    #[test]
    fn missing_original_application_inventory_is_a_generation_error() {
        let mut world = super::super::source_world();
        let _ = world.contract_semantics.events.remove(&world.charges[0].id);
        assert!(applied(&world, &world.contract_semantics, &world.charges[0].id).is_err());
    }

    #[test]
    fn duplicate_original_application_identity_is_a_generation_error() {
        let mut world = super::super::source_world();
        let original_id = world.contract_semantics.events[&world.charges[0].id].applications[0]
            .source_id
            .clone();
        world
            .contract_semantics
            .events
            .get_mut(&world.charges[1].id)
            .unwrap()
            .applications[0]
            .source_id = original_id;
        assert!(applied(&world, &world.contract_semantics, &world.charges[0].id).is_err());
    }
}

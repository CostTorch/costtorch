//! Validate dataset availability in one explicitly declared generator scope.
//!
//! Inventory completeness concerns all datasets available in that scope, not
//! co-delivery, a directory listing, or one billing period. Each input contains
//! a complete dataset instance. Shards and multiple versions of one instance
//! must be assembled or selected before this API; duplicate instance IDs fail.
//!
//! Sources: FOCUS 1.3 [Cost and Usage](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/c67b95bd40e6fb43a57f74a53a615c4d6d3c118f/specification/datasets/cost_and_usage/dataset.md#L92)
//! and [Contract Commitment](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/c67b95bd40e6fb43a57f74a53a615c4d6d3c118f/specification/datasets/contract_commitment/dataset.md#L39)
//! dataset-presence requirements.

use std::collections::{BTreeMap, BTreeSet};

use costtorch_core::FocusDataset;
use serde::{Deserialize, Serialize};

use super::invoice_evidence::{ArtifactIdentity, LocatedOutcome};
use super::{
    ConformanceReport, ConformanceStatus, DatasetTable, RequirementLevel, RuleResult, RuleStatus,
    ValidationContext, catalog_evidence, charge_evidence, contract_evidence, engine,
    entity_evidence, invoice_evidence, metadata, period_evidence, tag_evidence,
};

/// Identity of the generator/provider availability inventory being assessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionScope {
    /// Caller-declared generator or provider identity; never inferred from rows.
    pub generator_id: String,
    /// Caller-declared availability scope; this is not a billing-period key.
    pub scope_id: String,
}

/// Whether absence can be established from the supplied availability inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InventoryCompleteness {
    /// Other separately delivered dataset instances may exist.
    Partial,
    /// All dataset availability in the declared scope has been supplied.
    Complete,
}

/// A loaded, explicitly complete dataset instance, not one shard of an instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompleteDatasetInstance {
    /// Explicit dataset selection; only the two FOCUS 1.3 datasets are valid.
    pub dataset: FocusDataset,
    /// Instance identity, consistent with metadata when metadata is supplied.
    pub dataset_instance_id: String,
    /// Diagnostic source reference. It is not fetched and is never proof alone.
    pub artifact_reference: String,
    /// All logical records in this dataset instance.
    pub table: DatasetTable,
    /// Assembled metadata for this instance, if supplied.
    pub metadata: Option<String>,
    /// Artifact-specific capability and metadata evidence.
    pub context: ValidationContext,
}

/// Explicit availability inventory and its loaded complete dataset instances.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetAvailabilityInventory {
    /// Scope shared by all supplied instances, explicitly asserted by the caller.
    pub scope: CollectionScope,
    /// Completeness of dataset availability, not completeness of a file batch.
    pub completeness: InventoryCompleteness,
    /// Provider declaration controlling the Contract Commitment obligation.
    /// This does not populate any artifact's other capability declarations.
    pub contract_commitments_supported: Option<bool>,
    /// Loaded complete instances; repeated instance IDs are not merged.
    pub instances: Vec<CompleteDatasetInstance>,
}

/// Artifact outcomes retain source and instance identity within a collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionArtifactReport {
    /// Instance identity declared by the caller.
    pub dataset_instance_id: String,
    /// Source reference supplied with the loaded table.
    pub artifact_reference: String,
    /// Complete public artifact-validation report.
    pub report: ConformanceReport,
}

/// Validation of one declared availability scope, never a global certification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionReport {
    /// Explicit specification version.
    pub focus_version: String,
    /// Caller-declared scope to which these outcomes apply.
    pub scope: CollectionScope,
    /// Availability completeness declared by the caller.
    pub completeness: InventoryCompleteness,
    /// Provider capability declaration used only for collection presence.
    pub contract_commitments_supported: Option<bool>,
    /// Aggregate mandatory status, including all artifact outcomes.
    pub status: ConformanceStatus,
    /// Every supplied artifact's independent outcomes.
    pub artifacts: Vec<CollectionArtifactReport>,
    /// Collection presence and evidence-consistency outcomes.
    pub results: Vec<RuleResult>,
    /// Scoped invoice reconciliation when separately supplied and byte-bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invoice_evidence: Option<ScopedInvoiceReport>,
    /// Scoped source period interpretation, with original artifact row locations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period_evidence: Option<ScopedPeriodReport>,
    /// Scoped source catalog comparisons with original artifact row locations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_evidence: Option<ScopedCatalogReport>,
    /// Passive audit of finalized tags; this report cannot be supplied as proof.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag_evidence: Option<ScopedTagReport>,
    /// Passive audit of original source identity and relationship comparisons.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_evidence: Option<ScopedEntityReport>,
    /// Passive source charge comparisons; these outcomes cannot be supplied as proof.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charge_evidence: Option<ScopedChargeReport>,
    /// Passive contract identity and denomination comparisons across both datasets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contract_evidence: Option<ScopedContractReport>,
}

/// Validate loaded instances and dataset availability in their declared scope.
///
/// FOCUS requires Cost and Usage availability and conditionally Contract
/// Commitment availability. It does not require matching delivery times or
/// periods. Missing companions in a partial inventory remain unknown.
#[must_use]
pub fn validate_collection(inventory: &DatasetAvailabilityInventory) -> CollectionReport {
    validate_collection_inner(inventory, SourceEvidence::default())
}

/// Optional independently supplied source facts. Original proof tables are shared
/// internally; passive serialized reports cannot be supplied as evidence.
#[derive(Debug, Default)]
pub struct CollectionSourceEvidence {
    /// Original contract relationships, snapshots and provider-scoped identities.
    pub contracts: Option<super::contract_manifest::CollectionContractEvidence>,
    /// Original charge events, allocation lineage and source pricing mechanisms.
    pub charges: Option<super::charge_manifest::CollectionChargeEvidence>,
    /// Invoice associations, coverage and monetary source facts.
    pub invoices: Option<super::invoice_manifest::CollectionInvoiceEvidence>,
    /// Half-open source interval interpretations for both FOCUS datasets.
    pub periods: Option<super::period_manifest::CollectionPeriodEvidence>,
    /// Stable SKU, rate, quantity basis and unit source facts.
    pub catalogs: Option<super::catalog_manifest::CollectionCatalogEvidence>,
    /// Original tag layers, registry and deterministic finalization policies.
    pub tags: Option<super::tag_manifest::CollectionTagEvidence>,
    /// Source identities, namespaces, history inventories and charge relationships.
    pub entities: Option<super::entity_manifest::CollectionEntityEvidence>,
}

/// Validate a collection with the closed set of typed source adapters.
#[must_use]
pub fn validate_collection_with_sources(
    inventory: &DatasetAvailabilityInventory,
    sources: &CollectionSourceEvidence,
) -> CollectionReport {
    validate_collection_inner(
        inventory,
        SourceEvidence {
            contracts: sources.contracts.as_ref(),
            charges: sources.charges.as_ref(),
            invoices: sources.invoices.as_ref(),
            periods: sources.periods.as_ref(),
            catalogs: sources.catalogs.as_ref(),
            tags: sources.tags.as_ref(),
            entities: sources.entities.as_ref(),
        },
    )
}

// Short validation-local borrows preserve the existing compatibility wrappers
// without cloning source registries or verified artifact tables.
#[derive(Default, Clone, Copy)]
struct SourceEvidence<'a> {
    contracts: Option<&'a super::contract_manifest::CollectionContractEvidence>,
    charges: Option<&'a super::charge_manifest::CollectionChargeEvidence>,
    invoices: Option<&'a super::invoice_manifest::CollectionInvoiceEvidence>,
    periods: Option<&'a super::period_manifest::CollectionPeriodEvidence>,
    catalogs: Option<&'a super::catalog_manifest::CollectionCatalogEvidence>,
    tags: Option<&'a super::tag_manifest::CollectionTagEvidence>,
    entities: Option<&'a super::entity_manifest::CollectionEntityEvidence>,
}

// Rules are indexed by verified artifact identity, not by the caller's instance ID.
struct BoundRules<'a, T> {
    instances: &'a BTreeMap<String, ArtifactIdentity>,
    rules: BTreeMap<ArtifactIdentity, T>,
}

fn instance_rules<'a, T>(bound: Option<&'a BoundRules<'_, T>>, id: &str) -> Option<&'a T> {
    let bound = bound?;
    bound.rules.get(bound.instances.get(id)?)
}

fn binding(id: &str, check: Result<(), impl std::fmt::Display>, success: &str) -> RuleResult {
    match check {
        Ok(()) => outcome(id, RuleStatus::Passed, success),
        Err(error) => outcome(id, RuleStatus::Failed, &error.to_string()),
    }
}

// A failed binding leaves the passive audit intact but contributes neither
// findings nor engine rules. The binding always follows its findings.
fn bind_rules<'a, T>(
    results: &mut Vec<RuleResult>,
    binding: RuleResult,
    outcomes: &[LocatedOutcome],
    include: impl Fn(&RuleResult) -> bool,
    instances: &'a BTreeMap<String, ArtifactIdentity>,
    resolve: impl FnOnce() -> BTreeMap<ArtifactIdentity, T>,
) -> Option<BoundRules<'a, T>> {
    let passed = binding.status == RuleStatus::Passed;
    if passed {
        results.extend(
            outcomes
                .iter()
                .map(|item| &item.result)
                .filter(|result| include(result))
                .cloned(),
        );
    }
    results.push(binding);
    passed.then(|| BoundRules {
        instances,
        rules: resolve(),
    })
}

fn validate_collection_inner(
    inventory: &DatasetAvailabilityInventory,
    sources: SourceEvidence<'_>,
) -> CollectionReport {
    let complete = inventory.completeness == InventoryCompleteness::Complete;
    let mut results = vec![
        evidence(inventory),
        outcome(
            "COSTTORCH-CollectionCompleteness",
            if complete {
                RuleStatus::Passed
            } else {
                RuleStatus::Unknown
            },
            if complete {
                "The caller declares this availability inventory complete within the reported scope"
            } else {
                "Other dataset instances may exist outside this partial inventory; collection validation remains incomplete"
            },
        ),
        presence(inventory, FocusDataset::CostAndUsage),
        presence(inventory, FocusDataset::ContractCommitment),
    ];

    let invoices = sources
        .invoices
        .map(|source| (source, invoice_evidence::evaluate(source.evidence())));
    let invoice_rules = invoices.as_ref().and_then(|(source, report)| {
        let check = super::manifest::validate_usage_inventory(
            inventory,
            source.scope(),
            source.instances(),
            &source.evidence().artifacts,
        );
        let binding = binding(
            "COSTTORCH-InvoiceCollectionBinding",
            check.map_err(|_| "Invoice scope, instance identity, original reference or privately verified raw table does not match the collection"),
            "Invoice facts are bound to every loaded Cost and Usage instance and the exact declared generator availability scope; documentary authenticity is not independently verified",
        );
        bind_rules(
            &mut results,
            binding,
            &report.outcomes,
            |_| true,
            source.instances(),
            || invoice_evidence::resolved_rules(source.evidence(), report),
        )
    });

    // The engine owns normative applicability. Only shape/resource checks and
    // specific contradictions below are global; history gaps and unassociated
    // rows stay in the nested audits.
    let contracts = sources
        .contracts
        .map(|source| (source, contract_evidence::evaluate(source.evidence())));
    let contract_rules = contracts.as_ref().and_then(|(source, report)| {
        let binding = binding(
            "COSTTORCH-ContractCollectionBinding",
            source.validate_inventory(inventory),
            "Contract facts match every Cost and Usage and Contract Commitment instance, original raw table, dataset and declared generator scope; source authenticity is not independently verified",
        );
        bind_rules(
            &mut results,
            binding,
            report.outcomes(),
            |result| {
                result.rule_id == "COSTTORCH-ContractEvidenceShape"
                    || (result.status == RuleStatus::Failed
                        && matches!(
                            result.rule_id.as_str(),
                            "COSTTORCH-ContractSourceContext" | "COSTTORCH-ContractCorrespondence"
                        ))
            },
            source.instances(),
            || contract_evidence::resolved_rules(source.evidence()),
        )
    });

    let charges = sources
        .charges
        .map(|source| (source, charge_evidence::evaluate(source.evidence())));
    let charge_rules = charges.as_ref().and_then(|(source, report)| {
        let binding = binding(
            "COSTTORCH-ChargeCollectionBinding",
            source.validate_inventory(inventory),
            "Charge source facts match every Cost and Usage instance, original raw table and declared generator scope; source authenticity is not independently verified",
        );
        bind_rules(
            &mut results,
            binding,
            report.outcomes(),
            |result| {
                result.rule_id == "COSTTORCH-ChargeEvidenceShape"
                    || (result.status == RuleStatus::Failed
                        && matches!(
                            result.rule_id.as_str(),
                            "COSTTORCH-ChargeEvidenceContext" | "COSTTORCH-ChargePricingMechanism"
                        ))
            },
            source.instances(),
            || engine::charge_rules(source.evidence(), report),
        )
    });

    let entities = sources
        .entities
        .map(|source| (source, entity_evidence::evaluate(source.evidence())));
    let entity_rules = entities.as_ref().and_then(|(source, report)| {
        let binding = binding(
            "COSTTORCH-EntityCollectionBinding",
            source.validate_inventory(inventory),
            "Entity source facts match every Cost and Usage instance, original raw table and declared generator scope; source authenticity is not independently verified",
        );
        bind_rules(
            &mut results,
            binding,
            &report.outcomes,
            |result| {
                result.rule_id == "COSTTORCH-EntityEvidenceShape"
                    || (result.rule_id == "COSTTORCH-EntityCorrespondence" && result.status == RuleStatus::Failed)
            },
            source.instances(),
            || entity_evidence::resolved_rules(source.evidence(), report),
        )
    });

    let tags = sources
        .tags
        .map(|source| (source, tag_evidence::evaluate(source.evidence())));
    let tag_rules = tags.as_ref().and_then(|(source, report)| {
        let binding = binding(
            "COSTTORCH-TagCollectionBinding",
            source.validate_inventory(inventory),
            "Tag source facts match every Cost and Usage instance, original raw table and declared generator scope; source authenticity is not independently verified",
        );
        bind_rules(
            &mut results,
            binding,
            report.outcomes(),
            |result| result.rule_id == "COSTTORCH-TagEvidenceShape",
            source.instances(),
            || engine::tag_rules(source.evidence(), report),
        )
    });

    let catalogs = sources
        .catalogs
        .map(|source| (source, catalog_evidence::evaluate(source.evidence())));
    let catalog_rules = catalogs.as_ref().and_then(|(source, report)| {
        let check = super::manifest::validate_usage_inventory(
            inventory,
            source.scope(),
            source.instances(),
            &source.evidence().artifacts,
        );
        let binding = binding(
            "COSTTORCH-CatalogCollectionBinding",
            check.map_err(|_| "Catalog scope, instance identity, original reference or privately verified raw table does not match the collection"),
            "Catalog facts are bound to every loaded Cost and Usage instance and the exact declared generator availability scope; source authenticity is not independently verified",
        );
        bind_rules(
            &mut results,
            binding,
            &report.outcomes,
            |result| {
                result.rule_id == "COSTTORCH-CatalogEvidenceShape"
                    || (result.rule_id.starts_with("COSTTORCH-") && result.status == RuleStatus::Failed)
            },
            source.instances(),
            || catalog_evidence::resolved_rules(source.evidence(), report),
        )
    });

    let mut period_rules = BTreeMap::new();
    let period_evidence = sources.periods.map(|source| {
        let binding = bind_periods(inventory, source);
        let mut artifacts = Vec::new();
        if binding.status == RuleStatus::Passed {
            for instance in &inventory.instances {
                let id = &instance.dataset_instance_id;
                let Some(identity) = source.instances().get(id) else {
                    continue;
                };
                let Some(artifact) = source.artifact(identity) else {
                    continue;
                };
                let facts = source.periods(identity);
                let rules = period_evidence::resolved_rules(instance.dataset, artifact, facts);
                let _ = period_rules.insert(id, rules);
                artifacts.push(PeriodArtifactReport {
                    dataset_instance_id: id.clone(),
                    artifact: identity.clone(),
                    results: period_evidence::evaluate(instance.dataset, artifact, facts),
                });
            }
            let statuses = artifacts.iter()
                .flat_map(|artifact| &artifact.results)
                .map(|result| result.status);
            let status = period_status(statuses);
            results.push(outcome(
                "COSTTORCH-PeriodEvidenceEvaluation",
                status,
                "All supplied source-period comparisons must be established; per-artifact outcomes and row locations are retained in period_evidence",
            ));
        }
        results.push(binding);
        ScopedPeriodReport {
            scope: source.scope().clone(),
            evidence_boundary: "Source intervals are supplied interpretations; authenticity and extraction are not independently verified. Failed collection binding prevents period evaluation.".to_owned(),
            artifacts,
        }
    });

    let artifacts: Vec<_> = inventory
        .instances
        .iter()
        .map(|instance| {
            let id = &instance.dataset_instance_id;
            CollectionArtifactReport {
                dataset_instance_id: id.clone(),
                artifact_reference: instance.artifact_reference.clone(),
                report: super::validate_with_collection_evidence(
                    instance.dataset,
                    &instance.table,
                    instance.metadata.as_deref(),
                    &instance.context,
                    &inventory.instances,
                    engine::SourceRules {
                        contracts: instance_rules(contract_rules.as_ref(), id),
                        charges: instance_rules(charge_rules.as_ref(), id).copied(),
                        invoices: instance_rules(invoice_rules.as_ref(), id),
                        periods: period_rules.get(id),
                        catalogs: instance_rules(catalog_rules.as_ref(), id),
                        tags: instance_rules(tag_rules.as_ref(), id).copied(),
                        entities: instance_rules(entity_rules.as_ref(), id),
                    },
                ),
            }
        })
        .collect();
    let status = if results
        .iter()
        .any(|result| result.status == RuleStatus::Failed)
        || artifacts
            .iter()
            .any(|artifact| artifact.report.status == ConformanceStatus::NonConformant)
    {
        ConformanceStatus::NonConformant
    } else if results
        .iter()
        .any(|result| matches!(result.status, RuleStatus::Unknown | RuleStatus::Unsupported))
        || artifacts
            .iter()
            .any(|artifact| artifact.report.status == ConformanceStatus::Incomplete)
    {
        ConformanceStatus::Incomplete
    } else {
        ConformanceStatus::Conformant
    };
    CollectionReport {
        focus_version: "1.3".to_owned(),
        scope: inventory.scope.clone(),
        completeness: inventory.completeness,
        contract_commitments_supported: inventory.contract_commitments_supported,
        status,
        artifacts,
        results,
        period_evidence,
        entity_evidence: entities.map(|(source, report)| ScopedEntityReport {
            scope: source.scope().clone(),
            evidence_boundary: report.evidence_boundary,
            outcomes: report.outcomes,
        }),
        contract_evidence: contracts.map(|(source, report)| ScopedContractReport {
            scope: source.scope().clone(),
            evidence_boundary: "Original agreements, applications, source snapshots and complete provider-namespace histories are supplied evidence; authenticity and extraction are not independently verified. Snapshot amounts do not prove global lifecycle immutability, invoice associations or human readability.".to_owned(),
            outcomes: report.outcomes().to_vec(),
        }),
        charge_evidence: charges.map(|(source, report)| charge_audit(source, &report)),
        tag_evidence: tags.map(|(source, report)| tag_audit(source, &report)),
        catalog_evidence: catalogs.map(|(source, report)| ScopedCatalogReport {
            scope: source.scope().clone(),
            report,
        }),
        invoice_evidence: invoices.map(|(source, report)| ScopedInvoiceReport {
            scope: source.scope().clone(),
            report,
        }),
    }
}

/// Invoice source facts and scope remain explicit alongside their outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedInvoiceReport {
    /// Declared generator availability scope; not an authentication claim.
    pub scope: CollectionScope,
    /// Invoice facts, exact totals and original artifact row locations.
    pub report: invoice_evidence::InvoiceEvidenceReport,
}

/// Validate collection instances with separately supplied, hash-bound invoice facts.
#[must_use]
pub fn validate_collection_with_invoice_evidence(
    inventory: &DatasetAvailabilityInventory,
    evidence: &super::invoice_manifest::CollectionInvoiceEvidence,
) -> CollectionReport {
    validate_collection_with_source_evidence(inventory, Some(evidence), None, None)
}

/// Passive rendering of contract source comparisons; never accepted as proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedContractReport {
    /// Declared generator availability scope.
    pub scope: CollectionScope,
    /// Source authenticity, completeness and snapshot boundaries.
    pub evidence_boundary: String,
    /// Raw comparisons before the engine applies normative rule conditions.
    pub outcomes: Vec<LocatedOutcome>,
}

/// Passive rendering of supplied charge semantics within one declared scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedChargeReport {
    /// Declared generator availability scope.
    pub scope: CollectionScope,
    /// Source authenticity and applicability boundary.
    pub evidence_boundary: String,
    /// Raw comparisons; artifact reports retain normative applicability.
    pub outcomes: Vec<LocatedOutcome>,
    /// Closed comparisons at original logical row locations.
    pub rows: Vec<ChargeRowAudit>,
}

/// Serializable charge comparison; no decoder accepts this audit as source facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeRowAudit {
    /// Verified original artifact and one-based logical row.
    pub location: invoice_evidence::RowLocation,
    /// The closed eighteen computed leaf outcomes before engine applicability.
    pub statuses: BTreeMap<String, RuleStatus>,
}

fn charge_audit(
    charges: &super::charge_manifest::CollectionChargeEvidence,
    report: &charge_evidence::ChargeEvidenceReport,
) -> ScopedChargeReport {
    ScopedChargeReport {
        scope: charges.scope().clone(),
        evidence_boundary: "Charge identities, event ordering, relationships and pricing mechanisms are supplied source facts; authenticity and extraction are not independently verified. No exchange rates, global history or allocation conservation are inferred.".to_owned(),
        outcomes: report.outcomes().to_vec(),
        rows: report.rows().iter().map(|row| ChargeRowAudit {
            location: row.location().clone(),
            statuses: charge_evidence::RULES.into_iter().filter_map(|id| row.status(id).map(|status| (id.to_owned(), status))).collect(),
        }).collect(),
    }
}

/// Passive source identity audit; its outcomes cannot be supplied as proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedEntityReport {
    /// Declared generator availability scope.
    pub scope: CollectionScope,
    /// Limits of source completeness and documentary provenance.
    pub evidence_boundary: String,
    /// Raw source comparisons; normative applicability belongs to artifact reports.
    pub outcomes: Vec<LocatedOutcome>,
}

/// Serializable tag audit with no conversion into source proof objects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedTagReport {
    /// Declared generator availability scope.
    pub scope: CollectionScope,
    /// Limits of supplied documentary provenance.
    pub evidence_boundary: String,
    /// Source-shape and raw adapter outcomes; the engine retains applicability.
    pub outcomes: Vec<LocatedOutcome>,
    /// Final values computed from original layers and the declared policy.
    pub rows: Vec<TagRowAudit>,
}

/// Passive rendering of one computed tag comparison; never accepted as input proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagRowAudit {
    /// Exact original artifact and one-based logical row.
    pub location: invoice_evidence::RowLocation,
    /// Computed map when source evidence is sufficient and unambiguous.
    pub finalized_tags: Option<BTreeMap<String, tag_evidence::TagValue>>,
    /// The closed eight normative tag comparisons, without model applicability.
    pub statuses: BTreeMap<String, RuleStatus>,
}

fn tag_audit(
    tags: &super::tag_manifest::CollectionTagEvidence,
    report: &tag_evidence::TagEvidenceReport,
) -> ScopedTagReport {
    ScopedTagReport {
        scope:tags.scope().clone(),
        evidence_boundary:"Source tag policies, completeness and histories are supplied evidence; authenticity and extraction are not independently verified. Final maps are computed only within the declared scope.".to_owned(),
        outcomes:report.outcomes().to_vec(),
        rows:report.rows().iter().map(|row|TagRowAudit {
            location:row.location().clone(),finalized_tags:row.finalized_tags().cloned(),
            statuses:engine::TAG_RULE_IDS.into_iter().filter_map(|id|row.status(id).map(|status|(id.to_owned(),status))).collect(),
        }).collect(),
    }
}

/// Catalog facts and source boundaries remain explicit alongside their outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedCatalogReport {
    /// Declared generator availability scope, not an authentication claim.
    pub scope: CollectionScope,
    /// Catalog comparisons and original row locations; history remains unresolved.
    pub report: catalog_evidence::CatalogEvidenceReport,
}

fn outcome(id: &str, status: RuleStatus, message: &str) -> RuleResult {
    RuleResult {
        rule_id: id.to_owned(),
        requirement: RequirementLevel::Must,
        status,
        message: message.to_owned(),
        rows: Vec::new(),
    }
}

fn presence(inventory: &DatasetAvailabilityInventory, dataset: FocusDataset) -> RuleResult {
    let (id, required) = if dataset == FocusDataset::CostAndUsage {
        ("SUP-Dataset-CostAndUsagePresence", Some(true))
    } else {
        (
            "SUP-Dataset-ContractCommitmentPresence",
            inventory.contract_commitments_supported,
        )
    };
    let (status, message) = if inventory
        .instances
        .iter()
        .any(|instance| instance.dataset == dataset)
    {
        (
            RuleStatus::Passed,
            "A loaded dataset instance is present in the declared scope; its conformance is evaluated separately",
        )
    } else if required == Some(false) {
        (
            RuleStatus::NotApplicable,
            "The provider explicitly declares contract commitments unsupported in this scope",
        )
    } else if required.is_none() {
        (
            RuleStatus::Unknown,
            "Contract Commitment presence depends on an unavailable provider capability declaration",
        )
    } else if inventory.completeness == InventoryCompleteness::Complete {
        (
            RuleStatus::Failed,
            "A required dataset is absent from the explicitly complete availability inventory",
        )
    } else {
        (
            RuleStatus::Unknown,
            "This partial inventory cannot establish that a required companion dataset is unavailable",
        )
    };
    outcome(id, status, message)
}

fn evidence(inventory: &DatasetAvailabilityInventory) -> RuleResult {
    let mut failures = BTreeSet::new();
    let mut unknown = false;
    if inventory.scope.generator_id.trim().is_empty() || inventory.scope.scope_id.trim().is_empty()
    {
        let _ = failures
            .insert("Generator identity and availability scope must be explicit and nonempty");
    }
    let mut ids = BTreeSet::new();
    let mut capability = inventory.contract_commitments_supported;
    for instance in &inventory.instances {
        if instance.dataset_instance_id.trim().is_empty()
            || instance.artifact_reference.trim().is_empty()
        {
            let _ = failures
                .insert("Every loaded instance needs a nonempty identity and artifact reference");
        }
        if !ids.insert(&instance.dataset_instance_id) {
            let _ = failures.insert("Repeated dataset instance IDs are unsupported: assemble shards and select one complete version before validation");
        }
        if !matches!(
            instance.dataset,
            FocusDataset::CostAndUsage | FocusDataset::ContractCommitment
        ) {
            let _ = failures
                .insert("FOCUS 1.3 only defines CostAndUsage and ContractCommitment datasets");
        }
        if let Some(declared) = instance
            .context
            .capabilities
            .get("CONTRACT_COMMITMENTS_SUPPORTED")
        {
            if capability.is_some_and(|expected| expected != *declared) {
                let _ = failures.insert("Contract commitment capability declarations contradict one another within this scope");
            }
            capability = Some(*declared);
        }
        match metadata::association(instance) {
            RuleStatus::Failed => {
                let _ = failures.insert("Supplied metadata must unambiguously associate the declared instance, dataset, and referenced schema");
            }
            RuleStatus::Unknown => unknown = true,
            _ => {}
        }
    }
    let (status, message) = if !failures.is_empty() {
        (
            RuleStatus::Failed,
            failures.into_iter().collect::<Vec<_>>().join("; "),
        )
    } else if unknown {
        (
            RuleStatus::Unknown,
            "Metadata association could not be verified within the decoder resource limit"
                .to_owned(),
        )
    } else {
        (RuleStatus::Passed, "Declared scope, complete-instance identities, capabilities, and supplied metadata associations are consistent".to_owned())
    };
    outcome("COSTTORCH-CollectionEvidence", status, &message)
}

/// Validate a collection with explicitly scoped invoice and period source evidence.
#[must_use]
pub fn validate_collection_with_evidence(
    inventory: &DatasetAvailabilityInventory,
    invoices: Option<&super::invoice_manifest::CollectionInvoiceEvidence>,
    periods: Option<&super::period_manifest::CollectionPeriodEvidence>,
) -> CollectionReport {
    validate_collection_with_source_evidence(inventory, invoices, periods, None)
}

/// Validate a collection with separately bound invoice, period and catalog facts.
#[must_use]
pub fn validate_collection_with_source_evidence(
    inventory: &DatasetAvailabilityInventory,
    invoices: Option<&super::invoice_manifest::CollectionInvoiceEvidence>,
    periods: Option<&super::period_manifest::CollectionPeriodEvidence>,
    catalogs: Option<&super::catalog_manifest::CollectionCatalogEvidence>,
) -> CollectionReport {
    validate_collection_inner(
        inventory,
        SourceEvidence {
            invoices,
            periods,
            catalogs,
            ..SourceEvidence::default()
        },
    )
}

/// Period source outcomes for one original artifact, with unambiguous row ordinals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodArtifactReport {
    /// Explicit complete dataset instance identity.
    pub dataset_instance_id: String,
    /// Original reference and verified SHA256.
    pub artifact: ArtifactIdentity,
    /// Eight period requirements plus evidence-shape diagnostics.
    pub results: Vec<RuleResult>,
}

/// Source period comparisons within one explicitly declared generator availability scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedPeriodReport {
    /// Explicit source evidence scope.
    pub scope: CollectionScope,
    /// Boundary between supplied interpretation and source authentication.
    pub evidence_boundary: String,
    /// Per-artifact source period results; empty when collection binding failed.
    pub artifacts: Vec<PeriodArtifactReport>,
}

fn period_status(statuses: impl IntoIterator<Item = RuleStatus>) -> RuleStatus {
    match super::evidence::strongest(statuses) {
        Some(RuleStatus::Failed) => RuleStatus::Failed,
        Some(RuleStatus::Passed | RuleStatus::NotApplicable) => RuleStatus::Passed,
        _ => RuleStatus::Unknown,
    }
}

fn bind_periods(
    inventory: &DatasetAvailabilityInventory,
    evidence: &super::period_manifest::CollectionPeriodEvidence,
) -> RuleResult {
    let mut ids = BTreeSet::new();
    let valid = &inventory.scope == evidence.scope()
        && inventory.instances.len() == evidence.instances().len()
        && inventory.instances.iter().all(|instance| {
            if !matches!(
                instance.dataset,
                FocusDataset::CostAndUsage | FocusDataset::ContractCommitment
            ) || !ids.insert(&instance.dataset_instance_id)
            {
                return false;
            }
            let Some(identity) = evidence.instances().get(&instance.dataset_instance_id) else {
                return false;
            };
            instance.artifact_reference == identity.reference
                && evidence
                    .artifact(identity)
                    .is_some_and(|artifact| artifact.table() == &instance.table)
        });
    binding(
        "COSTTORCH-PeriodCollectionBinding",
        valid.then_some(()).ok_or("Period scope, instance identity, original reference or privately verified raw table does not match the collection"),
        "Source periods are bound to every loaded dataset instance, its verified original artifact and the exact declared availability scope; source authenticity is not independently verified",
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn period_summary_requires_every_applicable_result_to_pass() {
        use super::RuleStatus::{Failed, NotApplicable, Passed, Unknown};
        for (statuses, expected) in [
            (&[][..], Unknown),
            (&[NotApplicable, NotApplicable], Passed),
            (&[Passed, Unknown], Unknown),
            (&[Unknown, Failed], Failed),
        ] {
            assert_eq!(
                period_status(statuses.iter().copied()),
                expected,
                "{statuses:?}"
            );
        }
    }

    use super::*;

    const CAU: &str = "SUP-Dataset-CostAndUsagePresence";
    const CCT: &str = "SUP-Dataset-ContractCommitmentPresence";
    const EVIDENCE: &str = "COSTTORCH-CollectionEvidence";

    fn inventory() -> DatasetAvailabilityInventory {
        DatasetAvailabilityInventory {
            scope: CollectionScope {
                generator_id: "provider-a".to_owned(),
                scope_id: "customer-export-availability".to_owned(),
            },
            completeness: InventoryCompleteness::Partial,
            contract_commitments_supported: None,
            instances: Vec::new(),
        }
    }

    fn instance(dataset: FocusDataset, id: &str) -> CompleteDatasetInstance {
        let csv = if dataset == FocusDataset::ContractCommitment {
            include_str!("../../../costtorch-test-utils/fixtures/focus_v13_contract_commitment.csv")
        } else {
            "BilledCost\n1\n"
        };
        CompleteDatasetInstance {
            dataset,
            dataset_instance_id: id.to_owned(),
            artifact_reference: format!("local/{id}.csv"),
            table: DatasetTable::from_csv(csv).unwrap(),
            metadata: None,
            context: ValidationContext::default(),
        }
    }

    fn status(report: &CollectionReport, id: &str) -> RuleStatus {
        report
            .results
            .iter()
            .find(|rule| rule.rule_id == id)
            .unwrap()
            .status
    }

    #[test]
    fn cost_and_usage_presence_requires_complete_availability_to_establish_absence() {
        let mut input = inventory();
        assert_eq!(
            status(&validate_collection(&input), CAU),
            RuleStatus::Unknown
        );
        input.completeness = InventoryCompleteness::Complete;
        assert_eq!(
            status(&validate_collection(&input), CAU),
            RuleStatus::Failed
        );
        input
            .instances
            .push(instance(FocusDataset::CostAndUsage, "cau"));
        assert_eq!(
            status(&validate_collection(&input), CAU),
            RuleStatus::Passed
        );
        input.completeness = InventoryCompleteness::Partial;
        assert_eq!(
            status(&validate_collection(&input), CAU),
            RuleStatus::Passed
        );
    }

    #[test]
    fn contract_presence_uses_explicit_capability_and_inventory_completeness() {
        for (complete, capability, expected) in [
            (false, None, RuleStatus::Unknown),
            (true, None, RuleStatus::Unknown),
            (false, Some(true), RuleStatus::Unknown),
            (true, Some(true), RuleStatus::Failed),
            (false, Some(false), RuleStatus::NotApplicable),
            (true, Some(false), RuleStatus::NotApplicable),
        ] {
            let mut input = inventory();
            if complete {
                input.completeness = InventoryCompleteness::Complete;
            }
            input.contract_commitments_supported = capability;
            assert_eq!(status(&validate_collection(&input), CCT), expected);
        }
        let mut input = inventory();
        input
            .instances
            .push(instance(FocusDataset::ContractCommitment, "cct"));
        assert_eq!(
            status(&validate_collection(&input), CCT),
            RuleStatus::Passed
        );
    }

    #[test]
    fn standalone_contract_does_not_prove_its_companion_missing() {
        let mut input = inventory();
        input
            .instances
            .push(instance(FocusDataset::ContractCommitment, "cct"));
        let report = validate_collection(&input);
        assert_eq!(report.status, ConformanceStatus::Incomplete);
        assert_eq!(status(&report, CAU), RuleStatus::Unknown);
        assert_eq!(report.artifacts.len(), 1);
        assert_eq!(
            report.artifacts[0].report.status,
            ConformanceStatus::Incomplete
        );
        assert_eq!(report.scope, input.scope);
    }

    #[test]
    fn presence_never_hides_artifact_failures_or_missing_provider_evidence() {
        let mut input = inventory();
        input.completeness = InventoryCompleteness::Complete;
        input
            .instances
            .push(instance(FocusDataset::CostAndUsage, "cau"));
        input
            .instances
            .push(instance(FocusDataset::ContractCommitment, "cct"));
        let report = validate_collection(&input);
        assert_eq!(status(&report, CAU), RuleStatus::Passed);
        assert_eq!(status(&report, CCT), RuleStatus::Passed);
        assert_eq!(report.status, ConformanceStatus::NonConformant);
        assert_eq!(
            report.artifacts[0].report.status,
            ConformanceStatus::NonConformant
        );
        assert_eq!(
            report.artifacts[1].report.status,
            ConformanceStatus::Incomplete
        );
    }

    #[test]
    fn repeated_instance_ids_cannot_hide_cross_shard_duplicates() {
        let mut input = inventory();
        input
            .instances
            .push(instance(FocusDataset::ContractCommitment, "same"));
        input
            .instances
            .push(instance(FocusDataset::ContractCommitment, "same"));
        let report = validate_collection(&input);
        assert_eq!(status(&report, EVIDENCE), RuleStatus::Failed);
        assert_eq!(report.status, ConformanceStatus::NonConformant);
        assert!(
            report
                .results
                .iter()
                .any(|result| result.message.contains("shard"))
        );
    }

    #[test]
    fn contradictory_capability_declarations_fail_without_rewriting_artifact_context() {
        let mut input = inventory();
        input.contract_commitments_supported = Some(true);
        let mut artifact = instance(FocusDataset::ContractCommitment, "cct");
        let _ = artifact
            .context
            .capabilities
            .insert("CONTRACT_COMMITMENTS_SUPPORTED".to_owned(), false);
        input.instances.push(artifact);
        let report = validate_collection(&input);
        assert_eq!(status(&report, EVIDENCE), RuleStatus::Failed);
        assert!(!input.instances[0].context.capabilities["CONTRACT_COMMITMENTS_SUPPORTED"]);
    }

    #[test]
    fn supplied_metadata_must_match_instance_and_dataset_and_referenced_schema() {
        for metadata in [
            r#"{"DatasetInstance":[{"DatasetInstanceId":"another","FocusDatasetId":"ContractCommitment"}]}"#,
            r#"{"DatasetInstance":[{"DatasetInstanceId":"cct","FocusDatasetId":"CostAndUsage"}]}"#,
            r#"{"DatasetInstance":[{"DatasetInstanceId":"cct","FocusDatasetId":"ContractCommitment"}],"Schema":[{"SchemaId":"schema","DatasetInstanceId":"another"}]}"#,
        ] {
            let mut input = inventory();
            let mut artifact = instance(FocusDataset::ContractCommitment, "cct");
            artifact.metadata = Some(metadata.to_owned());
            artifact.context.metadata.artifact_schema_id = Some("schema".to_owned());
            input.instances.push(artifact);
            assert_eq!(
                status(&validate_collection(&input), EVIDENCE),
                RuleStatus::Failed
            );
        }
    }

    #[test]
    fn valid_associations_and_distinct_instances_do_not_require_matching_periods() {
        let mut input = inventory();
        for id in ["yearly-terms", "other-granularity"] {
            let mut artifact = instance(FocusDataset::ContractCommitment, id);
            artifact.metadata = Some(format!(
                r#"{{"DatasetInstance":[{{"DatasetInstanceId":"{id}","FocusDatasetId":"ContractCommitment"}}],"Schema":[{{"SchemaId":"schema","DatasetInstanceId":"{id}"}}]}}"#
            ));
            artifact.context.metadata.artifact_schema_id = Some("schema".to_owned());
            input.instances.push(artifact);
        }
        assert_eq!(
            status(&validate_collection(&input), EVIDENCE),
            RuleStatus::Passed
        );
    }

    #[test]
    fn scope_and_artifact_identity_are_required_and_later_datasets_are_rejected() {
        let mut input = inventory();
        input.scope.generator_id.clear();
        input.scope.scope_id.clear();
        let mut artifact = instance(FocusDataset::BillingPeriod, "");
        artifact.artifact_reference.clear();
        input.instances.push(artifact);
        let report = validate_collection(&input);
        assert_eq!(status(&report, EVIDENCE), RuleStatus::Failed);
        assert_eq!(report.status, ConformanceStatus::NonConformant);
    }

    #[test]
    fn url_reference_alone_cannot_establish_a_conforming_dataset() {
        let mut input = inventory();
        let mut artifact = instance(FocusDataset::CostAndUsage, "cau");
        artifact.artifact_reference = "https://provider.invalid/focus.csv".to_owned();
        artifact.table = DatasetTable::from_csv("").unwrap();
        input.instances.push(artifact);
        let report = validate_collection(&input);
        assert_eq!(report.status, ConformanceStatus::NonConformant);
        assert!(
            report.artifacts[0]
                .report
                .results
                .iter()
                .any(|rule| rule.rule_id == "COSTTORCH-ArtifactShape"
                    && rule.status == RuleStatus::Failed)
        );
    }

    #[test]
    fn partial_inventory_keeps_its_own_completeness_requirement_unresolved() {
        let mut input = inventory();
        input
            .instances
            .push(instance(FocusDataset::CostAndUsage, "cau"));
        input
            .instances
            .push(instance(FocusDataset::ContractCommitment, "cct"));
        let report = validate_collection(&input);
        assert_eq!(
            status(&report, "COSTTORCH-CollectionCompleteness"),
            RuleStatus::Unknown
        );
        input.completeness = InventoryCompleteness::Complete;
        assert_eq!(
            status(
                &validate_collection(&input),
                "COSTTORCH-CollectionCompleteness"
            ),
            RuleStatus::Passed
        );
    }

    #[test]
    fn conflicting_artifact_declarations_do_not_become_an_inferred_collection_capability() {
        let mut input = inventory();
        for (id, capability) in [("one", true), ("two", false)] {
            let mut artifact = instance(FocusDataset::CostAndUsage, id);
            let _ = artifact
                .context
                .capabilities
                .insert("CONTRACT_COMMITMENTS_SUPPORTED".to_owned(), capability);
            input.instances.push(artifact);
        }
        let report = validate_collection(&input);
        assert_eq!(report.contract_commitments_supported, None);
        assert_eq!(status(&report, CCT), RuleStatus::Unknown);
        assert_eq!(status(&report, EVIDENCE), RuleStatus::Failed);
    }

    #[test]
    fn metadata_decoder_limits_leave_association_unknown_instead_of_failed() {
        let mut input = inventory();
        let mut artifact = instance(FocusDataset::ContractCommitment, "cct");
        artifact.metadata = Some(format!("{}0{}", "[".repeat(130), "]".repeat(130)));
        input.instances.push(artifact);
        let report = validate_collection(&input);
        assert_eq!(status(&report, EVIDENCE), RuleStatus::Unknown);
        assert_eq!(report.status, ConformanceStatus::Incomplete);
    }

    #[test]
    fn complete_inventory_with_no_known_violations_still_needs_artifact_evidence() {
        let mut input = inventory();
        input.completeness = InventoryCompleteness::Complete;
        let mut cost = instance(FocusDataset::CostAndUsage, "cau");
        cost.table = DatasetTable::from_csv(include_str!(
            "../../../costtorch-test-utils/fixtures/focus_v13_mongodb_sample.csv"
        ))
        .unwrap();
        // This synthetic test copy supplies nonnull fields that the bundled
        // compatibility fixture leaves empty; it is not a provider assertion.
        for (column, value) in [
            ("BillingAccountType", "Organization"),
            ("ServiceSubcategory", "NoSQL Databases"),
        ] {
            let index = cost
                .table
                .headers
                .iter()
                .position(|name| name == column)
                .unwrap();
            for row in &mut cost.table.rows {
                row[index] = value.to_owned();
            }
        }
        input.instances.push(cost);
        input
            .instances
            .push(instance(FocusDataset::ContractCommitment, "cct"));
        let report = validate_collection(&input);
        assert!(
            report
                .results
                .iter()
                .all(|result| result.status == RuleStatus::Passed)
        );
        assert_eq!(
            report.status,
            ConformanceStatus::Incomplete,
            "{:?}",
            report
                .artifacts
                .iter()
                .flat_map(|artifact| &artifact.report.results)
                .filter(|result| result.requirement == RequirementLevel::Must
                    && result.status == RuleStatus::Failed)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn scope_rejects_unknown_nested_evidence_fields() {
        let scope = serde_json::from_str::<CollectionScope>(
            r#"{"generator_id":"provider","scope_id":"availability","complete":true}"#,
        );
        assert!(scope.is_err());
    }
}

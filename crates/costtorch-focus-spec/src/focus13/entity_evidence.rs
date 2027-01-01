//! Source entity identities, issuing namespaces and row-specific relationships.
//!
//! Completeness and source documents are supplied evidence, not independent
//! authentication. A current matching string does not establish full history.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::collection::CollectionScope;
use super::evidence::{
    EvidenceProblems, FactIndex, RowSummary, checked, combine, normalized, nullability, outcome,
    resolve, text, valid_document as document,
};
use super::invoice_evidence::{
    ArtifactIdentity, EvidenceArtifact, EvidenceDocument, LocatedOutcome, RowLocation,
};
use super::{DatasetTable, RuleStatus};

/// Issuer or provider namespace owning an identifier, independently of its label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamespaceKind {
    /// Entity issuing invoices and billing account identifiers.
    InvoiceIssuer,
    /// Entity supplying services, resources, subaccounts or hosting regions.
    ServiceProvider,
}

/// Original source identity for an issuing namespace.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamespaceKey {
    /// Issuer or provider role.
    pub kind: NamespaceKind,
    /// Original identity, independent of the exported name.
    pub source_id: String,
}

/// Explicit namespace label and supported source entity constructs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceNamespace {
    /// Original namespace identity.
    pub key: NamespaceKey,
    /// Source name applicable to these supplied row facts.
    pub exported_name: String,
    /// Invoice issuer supports assigning account display names, if known.
    pub billing_account_display_names: Option<bool>,
    /// Service provider supports resource-based billing, if known.
    pub provisioned_resources: Option<bool>,
    /// Service provider supports a subaccount construct, if known.
    pub subaccounts: Option<bool>,
    /// Hosting provider supports regional resources/services, if known.
    pub regions: Option<bool>,
    /// Source namespace and capability documentation.
    pub document: EvidenceDocument,
}

/// Closed entity categories whose source identities may be supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    /// Billing account, scoped to its invoice issuer.
    BillingAccount,
    /// Subaccount, scoped to its service provider.
    SubAccount,
    /// Resource, scoped to its service provider.
    Resource,
    /// Region, scoped to its hosting provider.
    Region,
}

/// True source entity identity, independent of any exported identifier or alias.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityKey {
    /// Kind of entity represented.
    pub kind: EntityKind,
    /// Original issuing namespace.
    pub namespace: NamespaceKey,
    /// Stable source identity; never inferred from the exported ID.
    pub source_id: String,
}

/// Known identifiers referring to one true source entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceEntity {
    /// Original entity identity.
    pub key: EntityKey,
    /// Known exported IDs or aliases; aliases do not prove temporal consistency.
    pub exported_ids: Vec<String>,
    /// Source identity and alias evidence.
    pub document: EvidenceDocument,
}

/// Explicit scope of identifier inventory, not a generic conformance attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "coverage", rename_all = "snake_case", deny_unknown_fields)]
pub enum IdentityCoverage {
    /// Additional identities or past assignments may be absent.
    Partial,
    /// Every true identity and identifier assignment in this issuing namespace's
    /// history is represented, not merely the current month or active entities.
    CompleteNamespaceHistory {
        /// Source evidence for the declared inventory boundary.
        basis: EvidenceDocument,
    },
}

/// Coverage is explicit for one entity kind within one issuing namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamespaceInventory {
    /// Original issuing namespace.
    pub namespace: NamespaceKey,
    /// Entity kind whose complete or partial history was supplied.
    pub kind: EntityKind,
    /// Completeness of this exact namespace and entity-kind inventory.
    pub coverage: IdentityCoverage,
}

/// Unknown relationships are distinct from genuine service-only absence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "relationship", rename_all = "snake_case", deny_unknown_fields)]
pub enum EntityRelation {
    /// Relationship evidence has not been supplied.
    Unknown,
    /// Source charge is explicitly unrelated to this entity kind.
    NotRelated,
    /// Original source entity associated with the charge.
    Related {
        /// True source identity, not the exported identifier.
        entity: EntityKey,
    },
}

/// Original name assignment for this charge, without inferring mutable history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "assignment",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SourceName {
    /// Original name assignment is unknown.
    Unknown,
    /// The source entity has no assigned display name.
    Unassigned,
    /// Original assigned display name, preserving case and whitespace.
    Assigned(String),
}

/// Row-specific resource naming and provisioning facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceProperties {
    /// Source display name at this charge, not a later registry snapshot.
    pub name: SourceName,
    /// Whether this resource was provisioned interactively, when known.
    pub provisioned_interactively: Option<bool>,
    /// Whether this resource only has a system-generated identifier, when known.
    pub only_system_generated_id: Option<bool>,
}

/// Whether a charged resource or service operates in a distinct region.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "relationship", rename_all = "snake_case", deny_unknown_fields)]
pub enum RegionRelation {
    /// The service/resource regional relationship is unknown.
    Unknown,
    /// No distinct operating/management region; a region value is still permitted.
    NonRegional,
    /// A known distinct region and its original name.
    Distinct {
        /// Region identity scoped to its hosting provider.
        entity: EntityKey,
        /// Original display-name assignment applicable to this charge.
        name: SourceName,
    },
}

/// Source knowledge of underlying infrastructure for this charge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "infrastructure", rename_all = "snake_case", deny_unknown_fields)]
pub enum Infrastructure {
    /// Deployment or host information has not been supplied.
    Unknown,
    /// This service does not involve deployment on underlying infrastructure.
    None,
    /// Infrastructure exists but its provider cannot be uniquely determined.
    ProviderUndetermined,
    /// The source identifies the actual infrastructure provider.
    Identified {
        /// Original provider identity, even when its name is not exposed in FOCUS.
        provider: NamespaceKey,
    },
}

/// Independent host-selection and disclosure facts, not inferred from names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostingFacts {
    /// Source knowledge of infrastructure applicability and host identity.
    pub infrastructure: Infrastructure,
    /// Whether the customer explicitly selected the hosting provider.
    pub customer_selected: Option<bool>,
    /// Whether the service provider exposes its underlying hosting provider.
    pub provider_exposed: Option<bool>,
}

/// Source relationships for one original logical FOCUS row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargeEntityFact {
    /// Verified artifact and one-based logical row.
    pub location: RowLocation,
    /// Original invoice issuer associated with this charge.
    pub invoice_issuer: NamespaceKey,
    /// Original service provider associated with this charge.
    pub service_provider: NamespaceKey,
    /// Original service name applicable to this charge.
    pub service_name: String,
    /// True source billing account identity.
    pub billing_account: EntityKey,
    /// Original account display name at this charge.
    pub billing_account_name: SourceName,
    /// Explicit source resource relation.
    pub resource: EntityRelation,
    /// Resource properties when that source relationship is known.
    pub resource_properties: Option<ResourceProperties>,
    /// Explicit source subaccount relation.
    pub subaccount: EntityRelation,
    /// Original subaccount display name at this charge.
    pub subaccount_name: SourceName,
    /// Original service/resource regional association.
    pub region: RegionRelation,
    /// Underlying infrastructure and host-selection facts.
    pub hosting: HostingFacts,
    /// Source evidence for these original row relationships.
    pub document: EvidenceDocument,
}

/// Source identity inventory and charge facts bound to original artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityEvidence {
    /// Explicit generator and availability scope being assessed.
    pub scope: CollectionScope,
    /// Immutable original byte/hash proofs.
    pub artifacts: Vec<EvidenceArtifact>,
    /// Original issuer/provider namespaces and names.
    pub namespaces: Vec<SourceNamespace>,
    /// True source identities and known exported aliases.
    pub entities: Vec<SourceEntity>,
    /// Explicit issuing-namespace inventory boundaries.
    pub inventories: Vec<NamespaceInventory>,
    /// Original per-charge relationships; omissions remain unknown.
    pub charges: Vec<ChargeEntityFact>,
}

/// Scoped comparison results, retaining unresolved authenticity and history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntityEvidenceReport {
    /// Boundary of the supplied evidence and computed checks.
    pub evidence_boundary: String,
    /// Normative leaves and separate evidence/correspondence diagnostics.
    pub outcomes: Vec<LocatedOutcome>,
}

/// Compare original entity facts and scoped identifier inventories with FOCUS rows.
#[must_use]
pub fn evaluate(evidence: &EntityEvidence) -> EntityEvidenceReport {
    let (index, shape) = index_evidence(evidence);
    let ready = shape.result.status == RuleStatus::Passed;
    let mut outcomes = vec![shape];
    for id in RULES.iter().copied().skip(1) {
        let mut summary = RowSummary::default();
        if index.within_budget {
            summary.scan(&evidence.artifacts, |artifact, row| {
                if ready {
                    row_status(evidence, &index, artifact, row, id)
                } else {
                    RuleStatus::Unknown
                }
            });
        }
        let empty = if index.within_budget {
            RuleStatus::NotApplicable
        } else {
            RuleStatus::Unknown
        };
        outcomes.push(summary.finish(id, "Compare scoped original entity identities and row-specific source relationships; missing source knowledge remains unknown", empty));
    }
    EntityEvidenceReport {
        evidence_boundary: "Identity histories, completeness, names and source relationships are supplied evidence; authenticity is not independently verified. Matching current fields does not prove all-period string history.".to_owned(),
        outcomes,
    }
}

const RULES: &[&str] = &[
    "COSTTORCH-EntityEvidenceShape",
    "COSTTORCH-EntityCorrespondence",
    "CAU-BillingAccountId-C-004-M",
    "CAU-BillingAccountName-C-003-C",
    "CAU-ResourceId-C-004-C",
    "CAU-ResourceId-C-005-C",
    "CAU-ResourceId-C-007-M",
    "CAU-ResourceName-C-004-C",
    "CAU-ResourceName-C-005-C",
    "CAU-ResourceName-C-006-C",
    "CAU-SubAccountId-C-004-C",
    "CAU-SubAccountId-C-005-C",
    "CAU-RegionId-C-004-C",
    "CAU-HostProviderName-C-006-M",
    "CAU-HostProviderName-C-008-C",
    "CAU-HostProviderName-C-009-C",
    "CAU-HostProviderName-C-010-M",
];

type IssuedIdentifier = (NamespaceKey, EntityKind, String);
#[derive(Default)]
struct Index {
    within_budget: bool,
    namespaces: BTreeMap<NamespaceKey, usize>,
    entities: BTreeMap<EntityKey, usize>,
    source_aliases: BTreeMap<EntityKey, BTreeSet<String>>,
    inventories: BTreeMap<(NamespaceKey, EntityKind), usize>,
    charges: FactIndex,
    identifiers: BTreeMap<IssuedIdentifier, BTreeSet<EntityKey>>,
}
fn namespace_valid(key: &NamespaceKey) -> bool {
    !key.source_id.trim().is_empty()
}
fn entity_valid(key: &EntityKey) -> bool {
    namespace_valid(&key.namespace)
        && !key.source_id.trim().is_empty()
        && match key.kind {
            EntityKind::BillingAccount => key.namespace.kind == NamespaceKind::InvoiceIssuer,
            _ => key.namespace.kind == NamespaceKind::ServiceProvider,
        }
}
fn original(table: &DatasetTable, row: usize, column: &str, expected: &str) -> RuleStatus {
    if table.is_null(row, column) {
        return if table.value(row, column).is_some() {
            RuleStatus::Failed
        } else {
            RuleStatus::Unknown
        };
    }
    text(table, row, column).map_or(RuleStatus::Unknown, |value| checked(value == expected))
}
fn source_name(table: &DatasetTable, row: usize, column: &str, name: &SourceName) -> RuleStatus {
    match name {
        SourceName::Unknown => RuleStatus::Unknown,
        SourceName::Unassigned => nullability(table, row, column, true),
        SourceName::Assigned(value) => original(table, row, column, value),
    }
}
const fn relation_key(relation: &EntityRelation) -> Option<&EntityKey> {
    if let EntityRelation::Related { entity } = relation {
        Some(entity)
    } else {
        None
    }
}
fn add_identifier(index: &mut Index, key: &EntityKey, id: &str) {
    let _ = index
        .identifiers
        .entry((key.namespace.clone(), key.kind, id.to_owned()))
        .or_default()
        .insert(key.clone());
}

fn index_evidence(evidence: &EntityEvidence) -> (Index, LocatedOutcome) {
    let mut index = Index::default();
    if !within_budget(evidence) {
        return (
            index,
            outcome(
                RULES[0],
                RuleStatus::Unknown,
                "Source entity indexing exceeds the item or text allocation budget",
                Vec::new(),
            ),
        );
    }
    index.within_budget = true;
    let mut problems = EvidenceProblems::default();
    let mut missing = false;
    if evidence.scope.generator_id.trim().is_empty()
        || evidence.scope.scope_id.trim().is_empty()
        || evidence.artifacts.is_empty()
    {
        problems.error("Original artifacts and generator scope must be explicit");
    }
    let artifacts = problems.artifacts(
        &evidence.artifacts,
        "Original artifact identities must be unique",
        "Original artifact shape is inconsistent",
    );
    for (position, namespace) in evidence.namespaces.iter().enumerate() {
        if !namespace_valid(&namespace.key)
            || !document(&namespace.document)
            || index
                .namespaces
                .insert(namespace.key.clone(), position)
                .is_some()
        {
            problems.error(
                "Namespace identities, labels and documents must be explicit and unambiguous",
            );
        }
    }
    for (position, entity) in evidence.entities.iter().enumerate() {
        if !entity_valid(&entity.key)
            || !document(&entity.document)
            || entity.exported_ids.is_empty()
            || index
                .entities
                .insert(entity.key.clone(), position)
                .is_some()
        {
            problems.error("True source entity identities and known identifiers must be explicit and unambiguous");
        }
        if !index.namespaces.contains_key(&entity.key.namespace) {
            missing = true;
        }
        let mut aliases = BTreeSet::new();
        for id in &entity.exported_ids {
            if !aliases.insert(id) {
                problems.error("One true entity needs distinct known identifier aliases");
            }
            add_identifier(&mut index, &entity.key, id);
        }
        let _ = index
            .source_aliases
            .insert(entity.key.clone(), aliases.into_iter().cloned().collect());
    }
    for (position, inventory) in evidence.inventories.iter().enumerate() {
        let probe = EntityKey {
            kind: inventory.kind,
            namespace: inventory.namespace.clone(),
            source_id: "probe".to_owned(),
        };
        if !entity_valid(&probe)
            || index
                .inventories
                .insert((inventory.namespace.clone(), inventory.kind), position)
                .is_some()
            || matches!(&inventory.coverage,IdentityCoverage::CompleteNamespaceHistory{basis} if !document(basis))
        {
            problems.error("Inventory history coverage must identify one valid issuing namespace and entity kind");
        }
        if !index.namespaces.contains_key(&inventory.namespace) {
            missing = true;
        }
    }
    index.charges = problems.rows(
        &artifacts,
        evidence
            .charges
            .iter()
            .map(|fact| (&fact.location.artifact, fact.location.row)),
        "Source relationships must uniquely bind original verified logical rows",
        "Source relationships must uniquely bind original verified logical rows",
    );
    for fact in &evidence.charges {
        if !document(&fact.document)
            || fact.invoice_issuer.kind != NamespaceKind::InvoiceIssuer
            || fact.service_provider.kind != NamespaceKind::ServiceProvider
            || fact.billing_account.kind != EntityKind::BillingAccount
            || fact.billing_account.namespace != fact.invoice_issuer
        {
            problems.error("Row relationships must use the correct invoice issuer and service provider namespaces");
        }
        for namespace in [&fact.invoice_issuer, &fact.service_provider] {
            if !index.namespaces.contains_key(namespace) {
                missing = true;
            }
        }
        let mut keys = vec![&fact.billing_account];
        for (relation, kind) in [
            (&fact.resource, EntityKind::Resource),
            (&fact.subaccount, EntityKind::SubAccount),
        ] {
            if let Some(key) = relation_key(relation) {
                if key.kind != kind || key.namespace != fact.service_provider {
                    problems.error("Resource and subaccount relations must use their service provider namespace");
                }
                keys.push(key);
            }
        }
        if !matches!(fact.resource, EntityRelation::Related { .. })
            && fact.resource_properties.is_some()
        {
            problems.error("Resource properties require an explicit related source resource");
        }
        if let RegionRelation::Distinct { entity, .. } = &fact.region {
            if entity.kind != EntityKind::Region {
                problems.error("Distinct region relationships must reference a source region");
            }
            if let Infrastructure::Identified { provider } = &fact.hosting.infrastructure
                && entity.namespace != *provider
            {
                problems
                    .error("The distinct region must belong to the identified hosting provider");
            }
            keys.push(entity);
            if index
                .namespaces
                .get(&entity.namespace)
                .is_some_and(|position| evidence.namespaces[*position].regions == Some(false))
            {
                problems
                    .error("A distinct source region contradicts unsupported regional deployment");
            }
        }
        for key in keys {
            if !entity_valid(key) {
                problems.error("Source entity kinds and namespace roles must agree");
            }
            if !index.entities.contains_key(key) {
                missing = true;
            }
        }
        if let Some(position) = index.namespaces.get(&fact.service_provider) {
            let provider = &evidence.namespaces[*position];
            if (provider.provisioned_resources == Some(false)
                && matches!(fact.resource, EntityRelation::Related { .. }))
                || (provider.subaccounts == Some(false)
                    && matches!(fact.subaccount, EntityRelation::Related { .. }))
            {
                problems.error(
                    "Source entity relationships contradict unsupported provider constructs",
                );
            }
        }
        match &fact.hosting.infrastructure {
            Infrastructure::Identified { provider } => {
                if provider.kind != NamespaceKind::ServiceProvider {
                    problems.error("The infrastructure host must be a service provider namespace");
                }
                if !index.namespaces.contains_key(provider) {
                    missing = true;
                }
            }
            Infrastructure::None
            | Infrastructure::ProviderUndetermined
            | Infrastructure::Unknown => {}
        }
    }
    problems.limited |= missing;
    let shape = problems.finish(
        RULES[0],
        "Source namespace/entity references or artifact shape remain unresolved",
        "Verified original rows and supplied identity references are internally consistent",
    );
    if shape.result.status == RuleStatus::Passed {
        // Actual row assignments expose collisions even when a corrupted export
        // uses an ID absent from that entity's known source aliases.
        for fact in &evidence.charges {
            let artifact = artifacts[&normalized(&fact.location.artifact)];
            let row = fact.location.row - 1;
            for (key, column, namespace_column) in [
                Some((
                    &fact.billing_account,
                    "BillingAccountId",
                    "InvoiceIssuerName",
                )),
                relation_key(&fact.resource).map(|key| (key, "ResourceId", "ServiceProviderName")),
            ]
            .into_iter()
            .flatten()
            {
                if namespace_match(
                    evidence,
                    &index,
                    artifact.table(),
                    row,
                    namespace_column,
                    &key.namespace,
                ) == RuleStatus::Passed
                    && let Some(id) = text(artifact.table(), row, column)
                {
                    add_identifier(&mut index, key, id);
                }
            }
        }
    }
    (index, shape)
}

fn namespace_match(
    evidence: &EntityEvidence,
    index: &Index,
    table: &DatasetTable,
    row: usize,
    column: &str,
    key: &NamespaceKey,
) -> RuleStatus {
    index
        .namespaces
        .get(key)
        .map_or(RuleStatus::Unknown, |position| {
            original(
                table,
                row,
                column,
                &evidence.namespaces[*position].exported_name,
            )
        })
}
fn entity_match(
    evidence: &EntityEvidence,
    index: &Index,
    table: &DatasetTable,
    row: usize,
    column: &str,
    key: &EntityKey,
) -> RuleStatus {
    index
        .entities
        .get(key)
        .map_or(RuleStatus::Unknown, |position| {
            text(table, row, column).map_or_else(
                || {
                    if table.value(row, column).is_some() && table.is_null(row, column) {
                        RuleStatus::Failed
                    } else {
                        RuleStatus::Unknown
                    }
                },
                |id| {
                    checked(
                        index
                            .source_aliases
                            .get(&evidence.entities[*position].key)
                            .is_some_and(|aliases| aliases.contains(id)),
                    )
                },
            )
        })
}
fn relation_match(
    evidence: &EntityEvidence,
    index: &Index,
    table: &DatasetTable,
    row: usize,
    column: &str,
    relation: &EntityRelation,
) -> RuleStatus {
    match relation {
        EntityRelation::Unknown => RuleStatus::Unknown,
        EntityRelation::NotRelated => nullability(table, row, column, true),
        EntityRelation::Related { entity } => {
            entity_match(evidence, index, table, row, column, entity)
        }
    }
}
fn correspondence(
    evidence: &EntityEvidence,
    index: &Index,
    table: &DatasetTable,
    row: usize,
    fact: &ChargeEntityFact,
) -> RuleStatus {
    let resource_name = match &fact.resource {
        EntityRelation::Unknown => RuleStatus::Unknown,
        EntityRelation::NotRelated => nullability(table, row, "ResourceName", true),
        EntityRelation::Related { .. } => fact
            .resource_properties
            .as_ref()
            .map_or(RuleStatus::Unknown, |properties| {
                source_name(table, row, "ResourceName", &properties.name)
            }),
    };
    let region = match &fact.region {
        RegionRelation::Unknown => RuleStatus::Unknown,
        RegionRelation::NonRegional => RuleStatus::NotApplicable,
        RegionRelation::Distinct { entity, name } => combine([
            entity_match(evidence, index, table, row, "RegionId", entity),
            source_name(table, row, "RegionName", name),
        ]),
    };
    combine([
        namespace_match(
            evidence,
            index,
            table,
            row,
            "InvoiceIssuerName",
            &fact.invoice_issuer,
        ),
        namespace_match(
            evidence,
            index,
            table,
            row,
            "ServiceProviderName",
            &fact.service_provider,
        ),
        original(table, row, "ServiceName", &fact.service_name),
        entity_match(
            evidence,
            index,
            table,
            row,
            "BillingAccountId",
            &fact.billing_account,
        ),
        source_name(table, row, "BillingAccountName", &fact.billing_account_name),
        relation_match(evidence, index, table, row, "ResourceId", &fact.resource),
        resource_name,
        relation_match(
            evidence,
            index,
            table,
            row,
            "SubAccountId",
            &fact.subaccount,
        ),
        source_name(table, row, "SubAccountName", &fact.subaccount_name),
        region,
    ])
}
fn unique_identifier(
    evidence: &EntityEvidence,
    index: &Index,
    table: &DatasetTable,
    row: usize,
    column: &str,
    key: &EntityKey,
) -> RuleStatus {
    if table.is_null(row, column) {
        return RuleStatus::NotApplicable;
    }
    let owner_column = if key.kind == EntityKind::BillingAccount {
        "InvoiceIssuerName"
    } else {
        "ServiceProviderName"
    };
    if namespace_match(evidence, index, table, row, owner_column, &key.namespace)
        != RuleStatus::Passed
    {
        return RuleStatus::Unknown;
    }
    let Some(id) = text(table, row, column) else {
        return RuleStatus::Unknown;
    };
    if index
        .identifiers
        .get(&(key.namespace.clone(), key.kind, id.to_owned()))
        .is_some_and(|entities| entities.len() > 1)
    {
        return RuleStatus::Failed;
    }
    if entity_match(evidence, index, table, row, column, key) != RuleStatus::Passed {
        return RuleStatus::Unknown;
    }
    index
        .inventories
        .get(&(key.namespace.clone(), key.kind))
        .map_or(RuleStatus::Unknown, |position| {
            match evidence.inventories[*position].coverage {
                IdentityCoverage::Partial => RuleStatus::Unknown,
                IdentityCoverage::CompleteNamespaceHistory { .. } => RuleStatus::Passed,
            }
        })
}
fn relationship_nullability(
    table: &DatasetTable,
    row: usize,
    column: &str,
    relation: &EntityRelation,
    when_related: bool,
) -> RuleStatus {
    match relation {
        EntityRelation::Unknown => RuleStatus::Unknown,
        EntityRelation::NotRelated if !when_related => nullability(table, row, column, true),
        EntityRelation::Related { .. } if when_related => nullability(table, row, column, false),
        _ => RuleStatus::NotApplicable,
    }
}
fn resource_name_rule(
    table: &DatasetTable,
    row: usize,
    fact: &ChargeEntityFact,
    id: &str,
) -> RuleStatus {
    let properties = fact.resource_properties.as_ref();
    if id == "CAU-ResourceName-C-004-C" {
        if table.is_null(row, "ResourceId")
            || properties.is_some_and(|value| value.name == SourceName::Unassigned)
        {
            return nullability(table, row, "ResourceName", true);
        }
        return if properties.is_some_and(|value| matches!(value.name, SourceName::Assigned(_))) {
            RuleStatus::NotApplicable
        } else {
            RuleStatus::Unknown
        };
    }
    if id == "CAU-ResourceName-C-005-C" {
        if table.is_null(row, "ResourceId") {
            return RuleStatus::NotApplicable;
        }
        return properties.map_or(RuleStatus::Unknown, |value| match value.name {
            SourceName::Unknown => RuleStatus::Unknown,
            SourceName::Unassigned => RuleStatus::NotApplicable,
            SourceName::Assigned(_) => nullability(table, row, "ResourceName", false),
        });
    }
    if table.is_null(row, "ResourceId") || table.is_null(row, "ResourceName") {
        return RuleStatus::NotApplicable;
    }
    let Some(properties) = properties else {
        return RuleStatus::Unknown;
    };
    let required = properties.provisioned_interactively == Some(false)
        || properties.only_system_generated_id == Some(true);
    if !required {
        return if properties.provisioned_interactively == Some(true)
            && properties.only_system_generated_id == Some(false)
        {
            RuleStatus::NotApplicable
        } else {
            RuleStatus::Unknown
        };
    }
    match (
        text(table, row, "ResourceId"),
        text(table, row, "ResourceName"),
    ) {
        (Some(id), Some(name)) => checked(id != name),
        _ => RuleStatus::Unknown,
    }
}
fn host_rule(
    evidence: &EntityEvidence,
    index: &Index,
    table: &DatasetTable,
    row: usize,
    fact: &ChargeEntityFact,
    id: &str,
) -> RuleStatus {
    if id == "CAU-HostProviderName-C-006-M" {
        return match fact.hosting.infrastructure {
            Infrastructure::Unknown => RuleStatus::Unknown,
            Infrastructure::None | Infrastructure::ProviderUndetermined => {
                RuleStatus::NotApplicable
            }
            Infrastructure::Identified { .. } => nullability(table, row, "HostProviderName", false),
        };
    }
    if table.is_null(row, "HostProviderName") {
        return RuleStatus::NotApplicable;
    }
    if id == "CAU-HostProviderName-C-010-M" {
        if fact.hosting.customer_selected == Some(true)
            || fact.hosting.provider_exposed == Some(true)
        {
            return RuleStatus::NotApplicable;
        }
        if fact.hosting.customer_selected != Some(false)
            || fact.hosting.provider_exposed != Some(false)
        {
            return RuleStatus::Unknown;
        }
        return match (
            text(table, row, "HostProviderName"),
            text(table, row, "ServiceProviderName"),
        ) {
            (Some(host), Some(provider)) => checked(host == provider),
            _ => RuleStatus::Unknown,
        };
    }
    let applies = if id == "CAU-HostProviderName-C-008-C" {
        fact.hosting.customer_selected
    } else {
        fact.hosting.provider_exposed
    };
    match applies {
        Some(false) => RuleStatus::NotApplicable,
        None => RuleStatus::Unknown,
        Some(true) => match &fact.hosting.infrastructure {
            Infrastructure::Identified { provider } => {
                namespace_match(evidence, index, table, row, "HostProviderName", provider)
            }
            _ => RuleStatus::Unknown,
        },
    }
}
fn row_status(
    evidence: &EntityEvidence,
    index: &Index,
    artifact: &EvidenceArtifact,
    row: usize,
    id: &str,
) -> RuleStatus {
    let Some(fact) = index.charges.get(&evidence.charges, artifact, row) else {
        return RuleStatus::Unknown;
    };
    let table = artifact.table();
    match id {
        "COSTTORCH-EntityCorrespondence" => correspondence(evidence, index, table, row, fact),
        "CAU-BillingAccountId-C-004-M" => unique_identifier(
            evidence,
            index,
            table,
            row,
            "BillingAccountId",
            &fact.billing_account,
        ),
        "CAU-BillingAccountName-C-003-C" => {
            index
                .namespaces
                .get(&fact.invoice_issuer)
                .map_or(RuleStatus::Unknown, |position| {
                    match evidence.namespaces[*position].billing_account_display_names {
                        None => RuleStatus::Unknown,
                        Some(false) => RuleStatus::NotApplicable,
                        Some(true) => nullability(table, row, "BillingAccountName", false),
                    }
                })
        }
        "CAU-ResourceId-C-004-C" => {
            relationship_nullability(table, row, "ResourceId", &fact.resource, false)
        }
        "CAU-ResourceId-C-005-C" => {
            relationship_nullability(table, row, "ResourceId", &fact.resource, true)
        }
        "CAU-ResourceId-C-007-M" => {
            if table.is_null(row, "ResourceId") {
                RuleStatus::NotApplicable
            } else {
                relation_key(&fact.resource).map_or(RuleStatus::Unknown, |key| {
                    unique_identifier(evidence, index, table, row, "ResourceId", key)
                })
            }
        }
        "CAU-SubAccountId-C-004-C" => {
            relationship_nullability(table, row, "SubAccountId", &fact.subaccount, false)
        }
        "CAU-SubAccountId-C-005-C" => {
            relationship_nullability(table, row, "SubAccountId", &fact.subaccount, true)
        }
        "CAU-RegionId-C-004-C" => match fact.region {
            RegionRelation::Unknown => RuleStatus::Unknown,
            RegionRelation::NonRegional => RuleStatus::NotApplicable,
            RegionRelation::Distinct { .. } => nullability(table, row, "RegionId", false),
        },
        _ if id.starts_with("CAU-ResourceName-") => resource_name_rule(table, row, fact, id),
        _ if id.starts_with("CAU-HostProviderName-") => {
            host_rule(evidence, index, table, row, fact, id)
        }
        _ => RuleStatus::Unknown,
    }
}

struct Budget {
    items: usize,
    bytes: usize,
}
impl Budget {
    fn text(&mut self, values: impl IntoIterator<Item = usize>) -> bool {
        values.into_iter().all(|bytes| {
            self.bytes.checked_sub(bytes).is_some_and(|remaining| {
                self.bytes = remaining;
                true
            })
        })
    }
    fn items(&mut self, count: usize) -> bool {
        self.items.checked_sub(count).is_some_and(|remaining| {
            self.items = remaining;
            true
        })
    }
    fn key(&mut self, key: &EntityKey) -> bool {
        self.text([key.source_id.len(), key.namespace.source_id.len()])
    }
    fn name(&mut self, name: &SourceName) -> bool {
        self.text([match name {
            SourceName::Assigned(value) => value.len(),
            _ => 0,
        }])
    }
    fn document(&mut self, document: &EvidenceDocument) -> bool {
        self.text([document.reference.len(), document.sha256.len()])
    }
}
fn within_budget(evidence: &EntityEvidence) -> bool {
    let mut budget = Budget {
        items: 100_000,
        bytes: 16 * 1024 * 1024,
    };
    if !budget.items(evidence.artifacts.len())
        || !budget.items(evidence.namespaces.len())
        || !budget.items(evidence.entities.len())
        || !budget.items(evidence.inventories.len())
        || !budget.items(evidence.charges.len())
        || !budget.text([
            evidence.scope.generator_id.len(),
            evidence.scope.scope_id.len(),
        ])
    {
        return false;
    }
    for artifact in &evidence.artifacts {
        if !budget.items(artifact.table().rows.len())
            || !budget.text([
                artifact.identity().reference.len(),
                artifact.identity().sha256.len(),
            ])
        {
            return false;
        }
    }
    for artifact in &evidence.artifacts {
        for row in 0..artifact.table().rows.len() {
            if !budget.text(
                ["BillingAccountId", "ResourceId"]
                    .map(|column| artifact.table().value(row, column).map_or(0, str::len)),
            ) {
                return false;
            }
        }
    }
    for namespace in &evidence.namespaces {
        if !budget.text([namespace.key.source_id.len(), namespace.exported_name.len()])
            || !budget.document(&namespace.document)
        {
            return false;
        }
    }
    for entity in &evidence.entities {
        if !budget.key(&entity.key)
            || !budget.document(&entity.document)
            || !budget.items(entity.exported_ids.len())
            || !budget.text(entity.exported_ids.iter().map(String::len))
        {
            return false;
        }
    }
    for entity in &evidence.entities {
        let copies = entity
            .key
            .namespace
            .source_id
            .len()
            .checked_mul(2)
            .and_then(|bytes| bytes.checked_add(entity.key.source_id.len()))
            .and_then(|bytes| bytes.checked_add(128))
            .and_then(|bytes| bytes.checked_mul(entity.exported_ids.len()));
        if !copies.is_some_and(|bytes| budget.text([bytes])) {
            return false;
        }
    }
    for inventory in &evidence.inventories {
        if !budget.text([inventory.namespace.source_id.len()])
            || matches!(&inventory.coverage,IdentityCoverage::CompleteNamespaceHistory{basis} if !budget.document(basis))
        {
            return false;
        }
    }
    for fact in &evidence.charges {
        if !budget.text([
            fact.location.artifact.reference.len(),
            fact.location.artifact.sha256.len(),
            fact.invoice_issuer.source_id.len(),
            fact.service_provider.source_id.len(),
            fact.service_name.len(),
        ]) || !budget.key(&fact.billing_account)
            || !budget.name(&fact.billing_account_name)
            || !budget.name(&fact.subaccount_name)
            || !budget.document(&fact.document)
        {
            return false;
        }
        for relation in [&fact.resource, &fact.subaccount] {
            if let Some(key) = relation_key(relation)
                && !budget.key(key)
            {
                return false;
            }
        }
        if fact
            .resource_properties
            .as_ref()
            .is_some_and(|properties| !budget.name(&properties.name))
        {
            return false;
        }
        if let RegionRelation::Distinct { entity, name } = &fact.region
            && (!budget.key(entity) || !budget.name(name))
        {
            return false;
        }
        if let Infrastructure::Identified { provider } = &fact.hosting.infrastructure
            && !budget.text([provider.source_id.len()])
        {
            return false;
        }
    }
    true
}

/// Closed entity leaf comparisons computed from verified source bindings.
pub(crate) type ArtifactEntityRules = super::evidence::ArtifactRules;

pub(crate) fn resolved_rules(
    evidence: &EntityEvidence,
    _report: &EntityEvidenceReport,
) -> BTreeMap<ArtifactIdentity, ArtifactEntityRules> {
    let (index, shape) = index_evidence(evidence);
    if shape.result.status != RuleStatus::Passed {
        return BTreeMap::new();
    }
    let rules: Vec<_> = RULES
        .iter()
        .copied()
        .filter(|id| {
            // This leaf already has an executable static requirement.
            // Source naming capabilities cannot replace its outcome.
            id.starts_with("CAU-") && *id != "CAU-BillingAccountName-C-003-C"
        })
        .collect();
    resolve(&evidence.artifacts, &rules, |artifact, row, id| {
        row_status(evidence, &index, artifact, row, id)
    })
}

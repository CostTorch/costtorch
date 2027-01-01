//! Independent contract identities, commitment obligations and original applications.
//!
//! Source documents and complete namespace histories are supplied evidence, not
//! authenticated provider claims. Snapshot fulfillment is not inferred from totals.

#![expect(
    clippy::empty_enums,
    reason = "Serde generates empty field enums for tagged variants with no accepted fields"
)]

use std::collections::{BTreeMap, BTreeSet};

use bigdecimal::BigDecimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::RuleStatus::{Failed, NotApplicable, Passed, Unknown};
use super::catalog_evidence::{HalfOpenPeriod, bounded, decimal};
use super::collection::CollectionScope;
use super::entity_evidence::IdentityCoverage;
use super::evidence::{
    RowSummary, checked, combine, nullability, original, outcome, text as string, timestamp,
    timestamp_match, valid_document as document,
};
use super::invoice_evidence::{
    ArtifactIdentity, EvidenceArtifact, EvidenceDocument, LocatedOutcome, RowLocation,
};
use super::{DatasetTable, RuleStatus, WireType, formats};

/// True provider identity and the name exposed in Cost and Usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractProvider {
    /// Original authority identity, independent of its display label.
    pub source_id: String,
    /// Original provider display name.
    pub name: String,
    /// Provenance of the source identity.
    pub document: EvidenceDocument,
}
/// True contract identity, separate from all exported aliases.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractKey {
    /// Original provider namespace ID.
    pub provider: String,
    /// Original identity assigned before export.
    pub source_id: String,
}
/// True commitment identity, separate from its parent and exported aliases.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitmentKey {
    /// Original provider namespace ID.
    pub provider: String,
    /// Original identity assigned before export.
    pub source_id: String,
}
/// Invoice issuer and account associated with the source agreement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractCustomer {
    /// Original issuer name, which need not equal the service provider.
    pub invoice_issuer: String,
    /// Original account ID within that issuer's namespace.
    pub billing_account_id: String,
}
/// Exact original monetary amount and its denomination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractMoney {
    /// Signed original amount; no floating-point conversion.
    pub amount: BigDecimal,
    /// Source currency of this amount.
    pub currency: String,
}
/// Exact original measure and its provider-defined unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractQuantity {
    /// Signed original quantity.
    pub amount: BigDecimal,
    /// Source measurement unit; no guessed conversion or dimensional equivalence.
    pub unit: String,
}
/// Independently authored agreement, including its entire original validity period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceContract {
    /// True source identity.
    pub key: ContractKey,
    /// All known exported identifiers of this one agreement.
    pub exported_ids: Vec<String>,
    /// Original customer and issuer, independent of provider identity.
    pub customer: ContractCustomer,
    /// Original contract endpoints, not inferred from current charges.
    pub period: HalfOpenPeriod,
    /// Agreement provenance.
    pub document: EvidenceDocument,
}
/// Economic nature of the source obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractCategory {
    /// Requires a monetary spend.
    Spend,
    /// Requires a quantity of use.
    Usage,
}
/// Original commitment type and its documented display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractType {
    /// Original type identity, not a display label.
    pub source_id: String,
    /// Original display name; presence does not prove human readability.
    pub display_name: String,
}
/// Independent contract term as represented by an explicitly selected source snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceCommitment {
    /// True original identity.
    pub key: CommitmentKey,
    /// One original parent agreement, within the same provider namespace.
    pub parent: ContractKey,
    /// Known exported identifiers of this one term.
    pub exported_ids: Vec<String>,
    /// Original fulfillment interval.
    pub period: HalfOpenPeriod,
    /// Spend or Usage semantics of the original obligation.
    pub category: ContractCategory,
    /// Original monetary obligation, if one was defined.
    pub cost: Option<ContractMoney>,
    /// Original quantity obligation, if one was defined.
    pub quantity: Option<ContractQuantity>,
    /// Original provider-defined type.
    pub commitment_type: ContractType,
    /// Source snapshot identity; not an assertion of complete lifecycle history.
    pub snapshot_id: String,
    /// Contract term provenance.
    pub document: EvidenceDocument,
}
/// Distinct identity inventories share no uniqueness scope across entity kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractIdentityKind {
    /// Agreement identities.
    Contract,
    /// Individual contract term identities.
    Commitment,
}
/// Complete or partial history of assigned identifiers in one issuing namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractInventory {
    /// True service-provider namespace.
    pub provider: String,
    /// Contract or commitment identifiers.
    pub kind: ContractIdentityKind,
    /// Completeness of the entire issuance history, not a reporting month.
    pub coverage: IdentityCoverage,
}
/// Original charge relationship, including the distinction between absent and unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "relationship", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContractRelationship {
    /// Source relationship evidence was not supplied.
    Unknown {},
    /// The charge has no contract-commitment relationship.
    None {},
    /// These source commitments are related to the charge.
    Related {
        /// Original term identities, not copied output identifiers.
        commitments: Vec<CommitmentKey>,
    },
}
/// One original source application of a charge to a contract term.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceApplication {
    /// Original application identity within this charge.
    pub source_id: String,
    /// Actual term receiving the application.
    pub commitment: CommitmentKey,
    /// Original applied monetary amount, not assumed equal to the whole charge.
    pub cost: Option<ContractMoney>,
    /// Original applied quantity, not assumed equal to all consumed usage.
    pub quantity: Option<ContractQuantity>,
    /// Source application provenance.
    pub document: EvidenceDocument,
}
/// Whether the supplied application inventory is exhaustive for this exact charge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "coverage", rename_all = "snake_case", deny_unknown_fields)]
pub enum ApplicationCoverage {
    /// Omitted applications may exist.
    Partial {},
    /// All original applications are represented.
    Complete {
        /// Documentary source for this exact charge's inventory.
        basis: EvidenceDocument,
    },
}
/// Exact association between an original application and an exported Elements item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractElementBinding {
    /// One-based Elements position within this byte-bound original row.
    pub element: usize,
    /// Original commitment represented by the item, or explicit absence.
    pub commitment: Option<CommitmentKey>,
    /// Original application identity, if a cost or quantity was applied.
    pub application: Option<String>,
}
/// Original cost/usage event and its contract relationships.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargeContractFact {
    /// Verified source artifact and original one-based logical row.
    pub location: RowLocation,
    /// True service-provider identity.
    pub provider: String,
    /// Original issuer/account relationship.
    pub customer: ContractCustomer,
    /// Original event ID, independent of the exported JSON object.
    pub source_charge_id: String,
    /// Optional explicit extension carrying that original event ID.
    pub source_id_column: Option<String>,
    /// Original charge-to-commitment relationship.
    pub relationship: ContractRelationship,
    /// Original source applications, including exact amounts and denominations.
    pub applications: Vec<SourceApplication>,
    /// Completeness of the charge's source application list.
    pub application_coverage: ApplicationCoverage,
    /// Explicit item bindings; absent bindings remain unresolved.
    pub elements: Vec<ContractElementBinding>,
    /// Charge relationship provenance.
    pub document: EvidenceDocument,
}
/// Original snapshot association for a Contract Commitment row without provider columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitmentRowFact {
    /// Verified Contract Commitment artifact and one-based row.
    pub location: RowLocation,
    /// True source term and its provider namespace.
    pub commitment: CommitmentKey,
    /// Explicit original source snapshot identity.
    pub snapshot_id: String,
    /// Original row association provenance.
    pub document: EvidenceDocument,
}
/// Source facts and immutable original FOCUS artifacts for both datasets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractEvidence {
    /// Declared generator availability scope.
    pub scope: CollectionScope,
    /// Privately byte-verified Cost and Usage artifacts.
    pub cost_and_usage: Vec<EvidenceArtifact>,
    /// Privately byte-verified Contract Commitment artifacts.
    pub contract_commitments: Vec<EvidenceArtifact>,
    /// True provider identities and source names.
    pub providers: Vec<ContractProvider>,
    /// Original agreements.
    pub contracts: Vec<SourceContract>,
    /// Original contract term snapshots.
    pub commitments: Vec<SourceCommitment>,
    /// Complete or partial identifier history scopes.
    pub inventories: Vec<ContractInventory>,
    /// Original charge associations.
    pub charges: Vec<ChargeContractFact>,
    /// Original Contract Commitment row/snapshot associations.
    pub commitment_rows: Vec<CommitmentRowFact>,
}
/// Computed normative outcomes and separate source correspondence diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContractEvidenceReport {
    outcomes: Vec<LocatedOutcome>,
}
impl ContractEvidenceReport {
    /// Requirements and scoped diagnostic results computed from original facts.
    #[must_use]
    pub fn outcomes(&self) -> &[LocatedOutcome] {
        &self.outcomes
    }
}
/// Original commitment identity derived from a verified CCT row and source snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundCommitmentIdentity {
    commitment: CommitmentKey,
    contract: ContractKey,
    customer: ContractCustomer,
    snapshot_id: String,
}
impl BoundCommitmentIdentity {
    /// True commitment identity within its original provider namespace.
    #[must_use]
    pub const fn commitment(&self) -> &CommitmentKey {
        &self.commitment
    }
    /// True original agreement identity.
    #[must_use]
    pub const fn contract(&self) -> &ContractKey {
        &self.contract
    }
    /// Original agreement's issuer and billing account.
    #[must_use]
    pub const fn customer(&self) -> &ContractCustomer {
        &self.customer
    }
    /// Explicit original source snapshot identity.
    #[must_use]
    pub fn snapshot_id(&self) -> &str {
        &self.snapshot_id
    }
}
/// Resolve identity associations without trusting passive report results.
///
/// Missing, inconsistent or resource-limited source evidence yields no binding.
/// Monetary correctness and namespace-history completeness are separate checks.
#[must_use]
pub fn resolve_commitments(
    evidence: &ContractEvidence,
) -> BTreeMap<(ArtifactIdentity, usize), BoundCommitmentIdentity> {
    let Some(index) = verified_index(evidence) else {
        return BTreeMap::new();
    };
    index
        .commitment_rows
        .iter()
        .filter_map(|(&(artifact, row), &(fact, table))| {
            let selected = index.select(fact, table, row - 1)?;
            selected.associated.then(|| {
                (
                    (artifact.clone(), row),
                    BoundCommitmentIdentity {
                        commitment: fact.commitment.clone(),
                        contract: selected.contract.key.clone(),
                        customer: selected.contract.customer.clone(),
                        snapshot_id: fact.snapshot_id.clone(),
                    },
                )
            })
        })
        .collect()
}

const SHAPE: &str = "COSTTORCH-ContractEvidenceShape";
const COMMON: [&str; 2] = [
    "COSTTORCH-ContractSourceContext",
    "COSTTORCH-ContractCorrespondence",
];
const USAGE: [&str; 8] = [
    "CAU-ContractApplied-C-002-C",
    "CAU-ContractAppliedObject-O-023-C",
    "CAU-ContractAppliedObject-O-024-C",
    "CAU-ContractAppliedObject-O-026-M",
    "CAU-ContractAppliedObject-O-033-C",
    "CAU-ContractAppliedObject-O-034-C",
    "CAU-ContractAppliedObject-O-036-M",
    "CAU-ContractAppliedObject-O-049-M",
];
const COMMITMENT: [&str; 3] = [
    "CCT-ContractCommitmentCost-C-007-M",
    "CCT-ContractCommitmentId-C-005-M",
    "CCT-ContractId-C-005-M",
];
const READABILITY: &str = "CCT-ContractCommitmentType-C-004-M";

struct RowChecks {
    context: RuleStatus,
    correspondence: RuleStatus,
    usage: [RuleStatus; USAGE.len()],
    commitment: [RuleStatus; COMMITMENT.len()],
}

impl RowChecks {
    const UNKNOWN: Self = Self {
        context: Unknown,
        correspondence: Unknown,
        usage: [Unknown; USAGE.len()],
        commitment: [Unknown; COMMITMENT.len()],
    };
}

/// Validate eleven executable leaves, preserving unresolved readability and history.
#[must_use]
pub fn evaluate(evidence: &ContractEvidence) -> ContractEvidenceReport {
    if !within_budget(evidence) {
        let outcomes = std::iter::once(SHAPE)
            .chain(COMMON)
            .chain(USAGE)
            .chain(COMMITMENT)
            .chain([READABILITY])
            .map(|id| {
                outcome(
                    id,
                    Unknown,
                    "Contract evidence exceeds the source, JSON or index resource budget",
                    Vec::new(),
                )
            })
            .collect();
        return ContractEvidenceReport { outcomes };
    }

    let index = index_evidence(evidence);
    let shape = match &index {
        Ok(_) => Passed,
        Err(status) => *status,
    };
    let mut common = COMMON.map(|_| RowSummary::default());
    let mut usage = USAGE.map(|_| RowSummary::default());
    let mut commitment = COMMITMENT.map(|_| RowSummary::default());
    let mut readability = RowSummary::default();
    for (is_usage, artifacts) in [
        (true, &evidence.cost_and_usage),
        (false, &evidence.contract_commitments),
    ] {
        for artifact in artifacts {
            let id = artifact.identity();
            for row in 0..artifact.table().rows.len() {
                let checks = index
                    .as_ref()
                    .map_or(RowChecks::UNKNOWN, |index| index.check(artifact, row));
                common[0].record(checks.context, id, row + 1);
                common[1].record(checks.correspondence, id, row + 1);
                if is_usage {
                    for (summary, status) in usage.iter_mut().zip(checks.usage) {
                        summary.record(status, id, row + 1);
                    }
                } else {
                    for (summary, status) in commitment.iter_mut().zip(checks.commitment) {
                        summary.record(status, id, row + 1);
                    }
                    readability.record(Unknown, id, row + 1);
                }
            }
        }
    }
    let mut outcomes = vec![outcome(
        SHAPE,
        shape,
        "Source identities, original artifact bindings and explicit relationship inventories must be consistent",
        Vec::new(),
    )];
    for (id, summary) in COMMON
        .into_iter()
        .zip(common)
        .chain(USAGE.into_iter().zip(usage))
        .chain(COMMITMENT.into_iter().zip(commitment))
        .chain([(READABILITY, readability)])
    {
        outcomes.push(summary.finish(id, "Compare independent source identities and exact original measures; incomplete history, missing relationships and readability remain unresolved", NotApplicable));
    }
    ContractEvidenceReport { outcomes }
}

// Only these eleven leaves can enter the engine. No passive report is a proof.
pub(crate) struct ArtifactContractRules {
    rows: Vec<RowChecks>,
}
impl ArtifactContractRules {
    pub(crate) fn status(&self, id: &str, row: usize) -> Option<RuleStatus> {
        let checks = self.rows.get(row).unwrap_or(&RowChecks::UNKNOWN);
        if let Some(column) = USAGE.iter().position(|rule| *rule == id) {
            return Some(checks.usage[column]);
        }
        COMMITMENT
            .iter()
            .position(|rule| *rule == id)
            .map(|column| checks.commitment[column])
    }
}

fn verified_index(evidence: &ContractEvidence) -> Option<Index<'_>> {
    if !within_budget(evidence) {
        return None;
    }
    index_evidence(evidence).ok()
}

pub(crate) fn resolved_rules(
    evidence: &ContractEvidence,
) -> BTreeMap<ArtifactIdentity, ArtifactContractRules> {
    let Some(index) = verified_index(evidence) else {
        return BTreeMap::new();
    };
    evidence
        .cost_and_usage
        .iter()
        .chain(&evidence.contract_commitments)
        .map(|artifact| {
            let rows = (0..artifact.table().rows.len())
                .map(|row| index.check(artifact, row))
                .collect();
            (artifact.identity().clone(), ArtifactContractRules { rows })
        })
        .collect()
}

type Location<'a> = (&'a ArtifactIdentity, usize);

#[derive(Default)]
struct Index<'a> {
    providers: BTreeMap<&'a str, &'a str>,
    contracts: BTreeMap<&'a ContractKey, &'a SourceContract>,
    commitments: BTreeMap<&'a CommitmentKey, Term<'a>>,
    namespaces: BTreeMap<(&'a str, ContractIdentityKind), Namespace<'a>>,
    charges: BTreeMap<Location<'a>, Charge<'a>>,
    commitment_rows: BTreeMap<Location<'a>, (&'a CommitmentRowFact, &'a DatasetTable)>,
}

struct Term<'a> {
    parent: &'a ContractKey,
    snapshots: BTreeMap<&'a str, Snapshot<'a>>,
}

struct Snapshot<'a> {
    source: &'a SourceCommitment,
    aliases: BTreeSet<&'a str>,
}

struct Charge<'a> {
    fact: &'a ChargeContractFact,
    objects: Objects,
    bindings: BTreeMap<usize, Binding<'a>>,
    all_bound: bool,
}

struct Binding<'a> {
    key: Option<&'a CommitmentKey>,
    application: Option<&'a SourceApplication>,
}

// Count both supplied and observed assignments for collisions, but only supplied
// aliases can establish correspondence. Each owner records that distinction.
#[derive(Default)]
struct Namespace<'a> {
    complete: Option<bool>,
    aliases: BTreeMap<String, BTreeMap<&'a str, bool>>,
}

struct AliasCheck {
    known: bool,
    unique: RuleStatus,
}

impl<'a> Index<'a> {
    fn assign(
        &mut self,
        provider: &'a str,
        kind: ContractIdentityKind,
        source: &'a str,
        alias: &str,
        supplied: bool,
    ) {
        let namespace = self.namespaces.entry((provider, kind)).or_default();
        let owners = namespace.aliases.entry(alias.to_owned()).or_default();
        *owners.entry(source).or_default() |= supplied;
    }

    fn observe(&mut self, key: &'a CommitmentKey, parent: Option<&str>, identifier: Option<&str>) {
        if let Some(alias) = identifier {
            self.assign(
                &key.provider,
                ContractIdentityKind::Commitment,
                &key.source_id,
                alias,
                false,
            );
        }
        if let Some(alias) = parent
            && let Some(contract) = self.commitments.get(key).map(|term| term.parent)
        {
            self.assign(
                &contract.provider,
                ContractIdentityKind::Contract,
                &contract.source_id,
                alias,
                false,
            );
        }
    }

    fn alias(
        &self,
        provider: &str,
        kind: ContractIdentityKind,
        source: &str,
        alias: Option<&str>,
    ) -> AliasCheck {
        let Some(alias) = alias else {
            return AliasCheck {
                known: false,
                unique: NotApplicable,
            };
        };
        let namespace = self.namespaces.get(&(provider, kind));
        let owners = namespace.and_then(|ns| ns.aliases.get(alias));
        let supplied = owners.and_then(|ids| ids.get(source));
        let known = supplied == Some(&true);
        let unique = if supplied.is_some() && owners.is_some_and(|ids| ids.len() > 1) {
            Failed
        } else if known && namespace.is_some_and(|ns| ns.complete == Some(true)) {
            Passed
        } else {
            Unknown
        };
        AliasCheck { known, unique }
    }

    fn identifiers(
        &self,
        key: &CommitmentKey,
        term: &Term<'_>,
        parent: Option<&str>,
        identifier: Option<&str>,
    ) -> (AliasCheck, AliasCheck) {
        (
            self.alias(
                &key.provider,
                ContractIdentityKind::Contract,
                &term.parent.source_id,
                parent,
            ),
            self.alias(
                &key.provider,
                ContractIdentityKind::Commitment,
                &key.source_id,
                identifier,
            ),
        )
    }
}

enum Objects {
    Null,
    Elements(Vec<Value>),
    Unknown,
}
fn nonempty(value: &str) -> bool {
    !value.trim().is_empty()
}
fn contract_key(key: &ContractKey) -> bool {
    nonempty(&key.provider) && nonempty(&key.source_id)
}
fn commitment_key(key: &CommitmentKey) -> bool {
    nonempty(&key.provider) && nonempty(&key.source_id)
}
fn customer(value: &ContractCustomer) -> bool {
    nonempty(&value.invoice_issuer) && nonempty(&value.billing_account_id)
}
fn period(period: &HalfOpenPeriod) -> bool {
    match (timestamp(&period.start), timestamp(&period.end)) {
        (Some(start), Some(end)) => start <= end,
        _ => false,
    }
}
fn money(value: Option<&ContractMoney>) -> bool {
    value.is_none_or(|value| nonempty(&value.currency))
}
fn quantity(value: Option<&ContractQuantity>) -> bool {
    value.is_none_or(|value| nonempty(&value.unit))
}

fn objects(table: &DatasetTable, row: usize) -> Objects {
    let Some(raw) = table.value(row, "ContractApplied") else {
        return Objects::Unknown;
    };
    if table.is_null(row, "ContractApplied") {
        return Objects::Null;
    }
    match formats::parse_json(raw) {
        Ok(Value::Object(mut object)) => match object.remove("Elements") {
            Some(Value::Array(elements)) if elements.iter().all(Value::is_object) => {
                Objects::Elements(elements)
            }
            _ => Objects::Unknown,
        },
        _ => Objects::Unknown,
    }
}

const fn require(valid: bool) -> Result<(), RuleStatus> {
    if valid { Ok(()) } else { Err(Failed) }
}

fn index_evidence(evidence: &ContractEvidence) -> Result<Index<'_>, RuleStatus> {
    require(
        nonempty(&evidence.scope.generator_id)
            && nonempty(&evidence.scope.scope_id)
            && (!evidence.cost_and_usage.is_empty() || !evidence.contract_commitments.is_empty()),
    )?;
    let mut index = Index::default();
    let mut artifacts = BTreeMap::new();
    let mut shape = Passed;
    for (usage, files) in [
        (true, &evidence.cost_and_usage),
        (false, &evidence.contract_commitments),
    ] {
        for artifact in files {
            require(
                artifacts
                    .insert(artifact.identity(), (usage, artifact.table()))
                    .is_none(),
            )?;
            shape = combine([shape, super::artifact_shape(artifact.table()).status]);
        }
    }
    let table_for = |location: &RowLocation, usage| {
        let &(is_usage, table) = artifacts.get(&location.artifact).ok_or(Failed)?;
        require(is_usage == usage && (1..=table.rows.len()).contains(&location.row))?;
        Ok(table)
    };
    for provider in &evidence.providers {
        require(
            nonempty(&provider.source_id)
                && document(&provider.document)
                && index
                    .providers
                    .insert(&provider.source_id, &provider.name)
                    .is_none(),
        )?;
    }
    for contract in &evidence.contracts {
        let key = &contract.key;
        require(
            contract_key(key)
                && customer(&contract.customer)
                && document(&contract.document)
                && period(&contract.period)
                && index.contracts.insert(key, contract).is_none(),
        )?;
        for alias in &contract.exported_ids {
            index.assign(
                &key.provider,
                ContractIdentityKind::Contract,
                &key.source_id,
                alias,
                true,
            );
        }
    }
    for commitment in &evidence.commitments {
        let key = &commitment.key;
        require(
            commitment_key(key)
                && contract_key(&commitment.parent)
                && key.provider == commitment.parent.provider
                && nonempty(&commitment.snapshot_id)
                && nonempty(&commitment.commitment_type.source_id)
                && document(&commitment.document)
                && money(commitment.cost.as_ref())
                && quantity(commitment.quantity.as_ref())
                && period(&commitment.period),
        )?;
        let term = index.commitments.entry(key).or_insert_with(|| Term {
            parent: &commitment.parent,
            snapshots: BTreeMap::new(),
        });
        let snapshot = Snapshot {
            source: commitment,
            aliases: commitment.exported_ids.iter().map(String::as_str).collect(),
        };
        require(
            term.parent == &commitment.parent
                && term
                    .snapshots
                    .insert(&commitment.snapshot_id, snapshot)
                    .is_none(),
        )?;
        for alias in &commitment.exported_ids {
            index.assign(
                &key.provider,
                ContractIdentityKind::Commitment,
                &key.source_id,
                alias,
                true,
            );
        }
    }
    for inventory in &evidence.inventories {
        let complete = match &inventory.coverage {
            IdentityCoverage::Partial => false,
            IdentityCoverage::CompleteNamespaceHistory { basis } => {
                require(document(basis))?;
                true
            }
        };
        let namespace = index
            .namespaces
            .entry((&inventory.provider, inventory.kind))
            .or_default();
        require(nonempty(&inventory.provider) && namespace.complete.replace(complete).is_none())?;
    }
    for fact in &evidence.charges {
        let table = table_for(&fact.location, true)?;
        let location = (&fact.location.artifact, fact.location.row);
        require(!index.charges.contains_key(&location))?;
        let charge = index.charge(fact, objects(table, location.1 - 1))?;
        let _ = index.charges.insert(location, charge);
    }
    for fact in &evidence.commitment_rows {
        let table = table_for(&fact.location, false)?;
        let location = (&fact.location.artifact, fact.location.row);
        require(
            commitment_key(&fact.commitment)
                && nonempty(&fact.snapshot_id)
                && document(&fact.document)
                && index
                    .commitment_rows
                    .insert(location, (fact, table))
                    .is_none(),
        )?;
        index.observe(
            &fact.commitment,
            string(table, location.1 - 1, "ContractId"),
            string(table, location.1 - 1, "ContractCommitmentId"),
        );
    }
    // A definite source contradiction above takes precedence over unresolved artifact shape.
    if shape != Passed {
        return Err(shape);
    }
    Ok(index)
}

impl<'a> Index<'a> {
    fn charge(
        &mut self,
        fact: &'a ChargeContractFact,
        objects: Objects,
    ) -> Result<Charge<'a>, RuleStatus> {
        require(
            nonempty(&fact.provider)
                && customer(&fact.customer)
                && nonempty(&fact.source_charge_id)
                && fact
                    .source_id_column
                    .as_ref()
                    .is_none_or(|column| column.starts_with("x_") && column.len() > 2)
                && document(&fact.document),
        )?;
        let related = match &fact.relationship {
            ContractRelationship::Related { commitments } => {
                let distinct: BTreeSet<_> = commitments.iter().collect();
                require(
                    !commitments.is_empty()
                        && distinct.len() == commitments.len()
                        && commitments
                            .iter()
                            .all(|key| commitment_key(key) && key.provider == fact.provider),
                )?;
                Some(distinct)
            }
            ContractRelationship::None {} => {
                require(fact.applications.is_empty())?;
                Some(BTreeSet::new())
            }
            ContractRelationship::Unknown {} => None,
        };
        if let ApplicationCoverage::Complete { basis } = &fact.application_coverage {
            require(document(basis))?;
        }
        let allowed = |key: &CommitmentKey| {
            commitment_key(key)
                && key.provider == fact.provider
                && related.as_ref().is_none_or(|keys| keys.contains(key))
        };
        let mut applications = BTreeMap::new();
        for application in &fact.applications {
            require(
                nonempty(&application.source_id)
                    && allowed(&application.commitment)
                    && document(&application.document)
                    && money(application.cost.as_ref())
                    && quantity(application.quantity.as_ref())
                    && (application.cost.is_some() || application.quantity.is_some())
                    && applications
                        .insert(&application.source_id, application)
                        .is_none(),
            )?;
        }
        let mut bindings = BTreeMap::new();
        for binding in &fact.elements {
            let key = binding.commitment.as_ref();
            require(binding.element > 0 && key.is_none_or(allowed))?;
            // Removing the application rejects both absent and multiply bound IDs.
            let application = if let Some(id) = &binding.application {
                let source = applications.remove(id).ok_or(Failed)?;
                require(key == Some(&source.commitment))?;
                Some(source)
            } else {
                None
            };
            require(
                bindings
                    .insert(binding.element, Binding { key, application })
                    .is_none(),
            )?;
            if let Some(key) = key
                && let Objects::Elements(elements) = &objects
                && let Some(element) = elements.get(binding.element - 1)
            {
                self.observe(
                    key,
                    element.get("ContractId").and_then(Value::as_str),
                    element.get("ContractCommitmentId").and_then(Value::as_str),
                );
            }
        }
        Ok(Charge {
            fact,
            objects,
            bindings,
            all_bound: applications.is_empty(),
        })
    }
}

fn usage_context(
    index: &Index<'_>,
    table: &DatasetTable,
    row: usize,
    fact: &ChargeContractFact,
) -> RuleStatus {
    let Some(&provider) = index.providers.get(fact.provider.as_str()) else {
        return Unknown;
    };
    let mut statuses = vec![
        original(table, row, "ServiceProviderName", provider),
        original(
            table,
            row,
            "InvoiceIssuerName",
            &fact.customer.invoice_issuer,
        ),
        original(
            table,
            row,
            "BillingAccountId",
            &fact.customer.billing_account_id,
        ),
    ];
    if let Some(column) = &fact.source_id_column {
        statuses.push(original(table, row, column, &fact.source_charge_id));
    }
    if let ContractRelationship::Related { commitments } = &fact.relationship {
        for key in commitments {
            let found = index
                .commitments
                .get(key)
                .and_then(|term| index.contracts.get(term.parent));
            statuses.push(found.map_or(Unknown, |contract| {
                checked(contract.customer == fact.customer)
            }));
        }
    }
    combine(statuses)
}

fn property_null(element: &Value, key: &str, required_null: bool) -> RuleStatus {
    element
        .get(key)
        .map_or(Unknown, |value| checked(value.is_null() == required_null))
}
fn raw_number(value: &Value) -> Option<BigDecimal> {
    value
        .as_number()
        .and_then(|number| decimal(number.as_str()))
}
fn cell_number(table: &DatasetTable, row: usize, column: &str) -> Option<BigDecimal> {
    if table.is_null(row, column)
        || table
            .wire_type(row, column)
            .is_some_and(|kind| kind != WireType::Number)
    {
        return None;
    }
    table.value(row, column).and_then(decimal)
}
fn numeric_match(actual: Option<&Value>, source: Option<&BigDecimal>) -> RuleStatus {
    match (actual, source) {
        (Some(Value::Null), None) => Passed,
        (Some(value), Some(expected)) => {
            raw_number(value).map_or(Unknown, |value| checked(&value == expected))
        }
        (None, _) => Unknown,
        _ => Failed,
    }
}

fn identifier_checks(
    element: &Value,
    property: &str,
    related: Option<bool>,
    unique: RuleStatus,
) -> [RuleStatus; 3] {
    let [null, present] = match related {
        None => [Unknown, Unknown],
        Some(true) => [NotApplicable, property_null(element, property, false)],
        Some(false) => [property_null(element, property, true), NotApplicable],
    };
    let uniqueness = match element.get(property) {
        Some(Value::Null) => NotApplicable,
        Some(Value::String(_)) => unique,
        _ => Unknown,
    };
    [null, present, uniqueness]
}

fn measures(element: &Value, application: Option<&SourceApplication>) -> RuleStatus {
    let quantity = application.and_then(|source| source.quantity.as_ref());
    let unit = match (element.get("ContractCommitmentAppliedUnit"), quantity) {
        (Some(Value::Null), None) => Passed,
        (Some(Value::String(actual)), Some(source)) => checked(actual == &source.unit),
        (None, _) => Unknown,
        _ => Failed,
    };
    combine([
        numeric_match(
            element.get("ContractCommitmentAppliedCost"),
            application
                .and_then(|source| source.cost.as_ref())
                .map(|money| &money.amount),
        ),
        numeric_match(
            element.get("ContractCommitmentAppliedQuantity"),
            quantity.map(|source| &source.amount),
        ),
        unit,
    ])
}

// Currency is meaningful only after matching the exact original amount.
fn denomination(currency: Option<&str>, money: Option<&ContractMoney>) -> RuleStatus {
    match (currency, money) {
        (Some(actual), Some(source)) => checked(actual == source.currency),
        _ => Unknown,
    }
}

impl Index<'_> {
    fn check(&self, artifact: &EvidenceArtifact, row: usize) -> RowChecks {
        let location = (artifact.identity(), row + 1);
        if let Some(charge) = self.charges.get(&location) {
            return self.usage_checks(artifact.table(), row, charge);
        }
        self.commitment_rows
            .get(&location)
            .and_then(|&(fact, table)| self.select(fact, table, row))
            .map_or(RowChecks::UNKNOWN, |selected| {
                selected.checks(artifact.table(), row)
            })
    }

    fn usage_checks(&self, table: &DatasetTable, row: usize, charge: &Charge<'_>) -> RowChecks {
        let fact = charge.fact;
        let context = usage_context(self, table, row, fact);
        let mut checks = RowChecks {
            context,
            ..RowChecks::UNKNOWN
        };
        if context != Passed {
            return checks;
        }
        let complete = matches!(
            fact.application_coverage,
            ApplicationCoverage::Complete { .. }
        );
        let applied = if !fact.applications.is_empty() {
            nullability(table, row, "ContractApplied", false)
        } else if complete {
            NotApplicable
        } else {
            Unknown
        };
        checks.usage[0] = applied;
        let elements = match &charge.objects {
            Objects::Unknown => return checks,
            Objects::Null => {
                checks.commitment.fill(NotApplicable);
                checks.usage[1..].fill(NotApplicable);
                checks.correspondence = if fact.applications.is_empty() {
                    NotApplicable
                } else {
                    Failed
                };
                return checks;
            }
            Objects::Elements(elements) => elements,
        };
        let related = match fact.relationship {
            ContractRelationship::Unknown {} => None,
            ContractRelationship::None {} => Some(false),
            ContractRelationship::Related { .. } => Some(true),
        };
        let currency = string(table, row, "BillingCurrency");
        checks.correspondence = checked(
            (!complete || charge.all_bound)
                && charge
                    .bindings
                    .keys()
                    .next_back()
                    .is_none_or(|&last| last <= elements.len()),
        );
        checks.usage[1..].fill(NotApplicable);
        for (position, element) in elements.iter().enumerate() {
            let binding = charge.bindings.get(&(position + 1));
            let (correspondence, statuses) =
                self.element_checks(element, binding, related, currency);
            checks.correspondence = combine([checks.correspondence, correspondence]);
            for (status, next) in checks.usage[1..].iter_mut().zip(statuses) {
                *status = combine([*status, next]);
            }
        }
        checks
    }

    fn element_checks(
        &self,
        element: &Value,
        binding: Option<&Binding<'_>>,
        related: Option<bool>,
        currency: Option<&str>,
    ) -> (RuleStatus, [RuleStatus; 7]) {
        let application = binding.and_then(|binding| binding.application);
        let (correspondence, parent_unique, term_unique) = match binding {
            Some(Binding { key: Some(key), .. }) if let Some(term) = self.commitments.get(key) => {
                let (parent, identifier) = self.identifiers(
                    key,
                    term,
                    element.get("ContractId").and_then(Value::as_str),
                    element.get("ContractCommitmentId").and_then(Value::as_str),
                );
                (
                    combine([
                        checked(parent.known && identifier.known),
                        measures(element, application),
                    ]),
                    parent.unique,
                    identifier.unique,
                )
            }
            Some(Binding { key: None, .. }) => (
                combine([
                    property_null(element, "ContractId", true),
                    property_null(element, "ContractCommitmentId", true),
                    measures(element, application),
                ]),
                Unknown,
                Unknown,
            ),
            _ => (Unknown, Unknown, Unknown),
        };
        let cost = match element.get("ContractCommitmentAppliedCost") {
            Some(Value::Null) => NotApplicable,
            Some(_) if correspondence == Passed => denomination(
                currency,
                application.and_then(|source| source.cost.as_ref()),
            ),
            _ => Unknown,
        };
        let [null, present, unique] =
            identifier_checks(element, "ContractId", related, parent_unique);
        let [term_null, term_present, term_id] =
            identifier_checks(element, "ContractCommitmentId", related, term_unique);
        (
            correspondence,
            [
                null,
                present,
                unique,
                term_null,
                term_present,
                term_id,
                cost,
            ],
        )
    }
}

struct Selection<'a> {
    contract: &'a SourceContract,
    commitment: &'a SourceCommitment,
    associated: bool,
    parent_unique: RuleStatus,
    term_unique: RuleStatus,
}

impl<'a> Index<'a> {
    fn select(
        &self,
        fact: &CommitmentRowFact,
        table: &DatasetTable,
        row: usize,
    ) -> Option<Selection<'a>> {
        let key = &fact.commitment;
        if !self.providers.contains_key(key.provider.as_str()) {
            return None;
        }
        let term = self.commitments.get(key)?;
        let contract = self.contracts.get(term.parent)?;
        let snapshot = term.snapshots.get(fact.snapshot_id.as_str())?;
        let alias = string(table, row, "ContractCommitmentId");
        let (parent, identifier) =
            self.identifiers(key, term, string(table, row, "ContractId"), alias);
        // Association is snapshot-specific; uniqueness spans the term's entire history.
        Some(Selection {
            contract,
            commitment: snapshot.source,
            associated: parent.known && alias.is_some_and(|alias| snapshot.aliases.contains(alias)),
            parent_unique: parent.unique,
            term_unique: identifier.unique,
        })
    }
}

fn measure(
    table: &DatasetTable,
    row: usize,
    column: &str,
    source: Option<&BigDecimal>,
) -> RuleStatus {
    source.map_or_else(
        || nullability(table, row, column, true),
        |value| cell_number(table, row, column).map_or(Unknown, |actual| checked(&actual == value)),
    )
}

impl Selection<'_> {
    fn checks(&self, table: &DatasetTable, row: usize) -> RowChecks {
        let contract = self.contract;
        let commitment = self.commitment;
        let cost = measure(
            table,
            row,
            "ContractCommitmentCost",
            commitment.cost.as_ref().map(|money| &money.amount),
        );
        let currency = if table.value(row, "ContractCommitmentCost").is_none() {
            Unknown
        } else if table.is_null(row, "ContractCommitmentCost") {
            NotApplicable
        } else if self.associated && cost == Passed {
            denomination(
                string(table, row, "BillingCurrency"),
                commitment.cost.as_ref(),
            )
        } else {
            Unknown
        };
        let quantity = commitment.quantity.as_ref();
        let correspondence = combine([
            checked(self.associated),
            original(
                table,
                row,
                "ContractCommitmentType",
                &commitment.commitment_type.display_name,
            ),
            original(
                table,
                row,
                "ContractCommitmentCategory",
                match commitment.category {
                    ContractCategory::Spend => "Spend",
                    ContractCategory::Usage => "Usage",
                },
            ),
            cost,
            measure(
                table,
                row,
                "ContractCommitmentQuantity",
                quantity.map(|value| &value.amount),
            ),
            timestamp_match(table, row, "ContractPeriodStart", &contract.period.start),
            timestamp_match(table, row, "ContractPeriodEnd", &contract.period.end),
            timestamp_match(
                table,
                row,
                "ContractCommitmentPeriodStart",
                &commitment.period.start,
            ),
            timestamp_match(
                table,
                row,
                "ContractCommitmentPeriodEnd",
                &commitment.period.end,
            ),
            quantity.map_or(NotApplicable, |value| {
                original(table, row, "ContractCommitmentUnit", &value.unit)
            }),
        ]);
        RowChecks {
            context: Passed,
            correspondence,
            commitment: [currency, self.term_unique, self.parent_unique],
            ..RowChecks::UNKNOWN
        }
    }
}

struct Budget {
    items: usize,
    bytes: usize,
}
impl Budget {
    const fn raw(&mut self, value: &str) -> bool {
        let Some(items) = self.items.checked_sub(1) else {
            return false;
        };
        let Some(bytes) = self.bytes.checked_sub(value.len().saturating_add(64)) else {
            return false;
        };
        self.items = items;
        self.bytes = bytes;
        true
    }
    const fn text(&mut self, value: &str) -> bool {
        value.len() <= 65_536 && self.raw(value)
    }
    fn document(&mut self, value: &EvidenceDocument) -> bool {
        self.text(&value.reference) && self.text(&value.sha256)
    }
    fn artifact(&mut self, value: &ArtifactIdentity) -> bool {
        self.text(&value.reference) && self.text(&value.sha256)
    }
    fn contract(&mut self, value: &ContractKey) -> bool {
        self.text(&value.provider) && self.text(&value.source_id)
    }
    fn commitment(&mut self, value: &CommitmentKey) -> bool {
        self.text(&value.provider) && self.text(&value.source_id)
    }
    fn period(&mut self, value: &HalfOpenPeriod) -> bool {
        self.text(&value.start) && self.text(&value.end)
    }
    fn customer(&mut self, value: &ContractCustomer) -> bool {
        self.text(&value.invoice_issuer) && self.text(&value.billing_account_id)
    }
    fn money(&mut self, value: Option<&ContractMoney>) -> bool {
        value.is_none_or(|value| {
            bounded(&value.amount)
                && self.text(&value.currency)
                && self.raw(&value.amount.to_string())
        })
    }
    fn quantity(&mut self, value: Option<&ContractQuantity>) -> bool {
        value.is_none_or(|value| {
            bounded(&value.amount) && self.text(&value.unit) && self.raw(&value.amount.to_string())
        })
    }
}
fn within_budget(evidence: &ContractEvidence) -> bool {
    let mut budget = Budget {
        items: 100_000,
        bytes: 16 * 1024 * 1024,
    };
    if !budget.text(&evidence.scope.generator_id) || !budget.text(&evidence.scope.scope_id) {
        return false;
    }
    let mut rows = 0usize;
    for artifact in evidence
        .cost_and_usage
        .iter()
        .chain(&evidence.contract_commitments)
    {
        rows = rows.saturating_add(artifact.table().rows.len());
        if rows > 16_000 || !budget.artifact(artifact.identity()) {
            return false;
        }
        for header in &artifact.table().headers {
            if !budget.text(header) {
                return false;
            }
        }
        for row in &artifact.table().rows {
            // Charge each row for its potential diagnostic location, even without a fact.
            if !budget.artifact(artifact.identity()) {
                return false;
            }
            for cell in row {
                if !budget.raw(cell) {
                    return false;
                }
            }
        }
    }
    // Each retained JSON object receives a bounded share of the shared cache
    // allowance before it is decoded. Compact arrays cannot expand unchecked.
    let mut json_bytes = 64usize * 1024 * 1024;
    for artifact in &evidence.cost_and_usage {
        let Some(column) = artifact
            .table()
            .headers
            .iter()
            .position(|header| header == "ContractApplied")
        else {
            continue;
        };
        for row in &artifact.table().rows {
            let Some(raw) = row.get(column) else {
                continue;
            };
            let allowance = raw.len().saturating_mul(32).saturating_add(4096);
            let Some(remaining) = json_bytes.checked_sub(allowance) else {
                return false;
            };
            if formats::json_allocation_preflight(raw, allowance).is_err() {
                return false;
            }
            json_bytes = remaining;
        }
    }
    for provider in &evidence.providers {
        if !budget.text(&provider.source_id)
            || !budget.text(&provider.name)
            || !budget.document(&provider.document)
        {
            return false;
        }
    }
    for contract in &evidence.contracts {
        if !budget.contract(&contract.key)
            || !budget.customer(&contract.customer)
            || !budget.period(&contract.period)
            || !budget.document(&contract.document)
        {
            return false;
        }
        for alias in &contract.exported_ids {
            if !budget.text(alias) || !budget.contract(&contract.key) {
                return false;
            }
        }
    }
    for commitment in &evidence.commitments {
        if !budget.commitment(&commitment.key)
            || !budget.contract(&commitment.parent)
            || !budget.period(&commitment.period)
            || !budget.money(commitment.cost.as_ref())
            || !budget.quantity(commitment.quantity.as_ref())
            || !budget.text(&commitment.commitment_type.source_id)
            || !budget.text(&commitment.commitment_type.display_name)
            || !budget.text(&commitment.snapshot_id)
            || !budget.document(&commitment.document)
        {
            return false;
        }
        for alias in &commitment.exported_ids {
            if !budget.text(alias) || !budget.commitment(&commitment.key) {
                return false;
            }
        }
    }
    for inventory in &evidence.inventories {
        if !budget.text(&inventory.provider) {
            return false;
        }
        if let IdentityCoverage::CompleteNamespaceHistory { basis } = &inventory.coverage
            && !budget.document(basis)
        {
            return false;
        }
    }
    for fact in &evidence.charges {
        if !budget.artifact(&fact.location.artifact)
            || !budget.text(&fact.provider)
            || !budget.customer(&fact.customer)
            || !budget.text(&fact.source_charge_id)
            || fact
                .source_id_column
                .as_ref()
                .is_some_and(|column| !budget.text(column))
            || !budget.document(&fact.document)
        {
            return false;
        }
        if let ContractRelationship::Related { commitments } = &fact.relationship {
            for commitment in commitments {
                if !budget.commitment(commitment) {
                    return false;
                }
            }
        }
        if let ApplicationCoverage::Complete { basis } = &fact.application_coverage
            && !budget.document(basis)
        {
            return false;
        }
        for application in &fact.applications {
            if !budget.text(&application.source_id)
                || !budget.commitment(&application.commitment)
                || !budget.money(application.cost.as_ref())
                || !budget.quantity(application.quantity.as_ref())
                || !budget.document(&application.document)
            {
                return false;
            }
        }
        for binding in &fact.elements {
            if !budget.raw("")
                || binding
                    .commitment
                    .as_ref()
                    .is_some_and(|key| !budget.commitment(key))
                || binding
                    .application
                    .as_ref()
                    .is_some_and(|id| !budget.text(id))
            {
                return false;
            }
        }
    }
    for fact in &evidence.commitment_rows {
        if !budget.artifact(&fact.location.artifact)
            || !budget.commitment(&fact.commitment)
            || !budget.text(&fact.snapshot_id)
            || !budget.document(&fact.document)
        {
            return false;
        }
    }
    true
}

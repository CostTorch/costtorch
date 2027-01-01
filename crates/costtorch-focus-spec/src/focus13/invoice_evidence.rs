//! Reconcile FOCUS charges with explicitly supplied invoice facts.
//!
//! This is evidence validation, not a provider billing-format ingestion adapter.
//! Source invoice facts and completeness declarations are supplied evidence;
//! their authenticity and extraction from the identified documents are not
//! independently verified. Dataset rows are bound to verified original bytes.
//!
//! The supplied invoice inventory is an explicit scope, never inferred from a
//! billing period, artifact recency, or supported dataset declarations. Source
//! monetary lines and row allocations each require their own completeness facts.
//! The [pinned Invoice Handling requirements](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/c67b95bd40e6fb43a57f74a53a615c4d6d3c118f/specification/attributes/invoice_handling.md)
//! require inclusion of issued invoices; provisional association and totals are
//! evaluated separately by the `InvoiceId` requirements.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::Arc;

use bigdecimal::BigDecimal;
use flate2::read::MultiGzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::evidence::{
    EvidenceProblems, FactIndex, RowSummary, Sources, checked, combine, is_complete,
    normalized as identity, outcome, resolve, string_matches, valid_coverage, valid_document,
    valid_hash,
};
use super::evidence_decimal::EvidenceNumber::BilledCost;
use crate::focus13::{DatasetTable, RuleResult, RuleStatus};

const BYTE_LIMIT: usize = 64 * 1024 * 1024;
// Decoder and arithmetic limits are implementation resources, not FOCUS requirements.
const SUM_OPERAND_LIMIT: usize = 100_000;

/// Transport of an original FOCUS artifact, including optional gzip encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactEncoding {
    /// CSV records.
    Csv,
    /// JSON Lines or NDJSON records.
    JsonLines,
    /// Gzipped CSV, including concatenated gzip members.
    CsvGzip,
    /// Gzipped JSON Lines or NDJSON, including concatenated gzip members.
    JsonLinesGzip,
}

/// Original artifact identity used by charge facts and coverage declarations.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactIdentity {
    /// Diagnostic source reference; no URL is fetched.
    pub reference: String,
    /// SHA256 of original file bytes, including compression if present.
    pub sha256: String,
}

/// A decoded FOCUS artifact whose rows are privately bound to verified bytes.
/// Cloned handles share the same immutable table without copying its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceArtifact {
    identity: ArtifactIdentity,
    table: Arc<DatasetTable>,
}

/// A source artifact could not be verified and decoded within resource bounds.
#[derive(Debug, thiserror::Error)]
pub enum ArtifactError {
    /// The source reference or expected digest was invalid.
    #[error("artifact identity must contain a reference and a 64-digit SHA256")]
    Identity,
    /// Bytes do not have the digest declared by the evidence source.
    #[error("artifact bytes do not match the declared SHA256")]
    HashMismatch,
    /// Original or decoded content exceeded the fixed input limit.
    #[error("artifact exceeds the 64 MiB evidence byte budget")]
    Limit,
    /// Collection decoded content exceeds its remaining shared budget.
    #[error("artifact exceeds the aggregate decoded byte budget")]
    DecodedBudget,
    /// Gzip decompression failed.
    #[error("failed to decode evidence artifact")]
    Decode(#[from] std::io::Error),
    /// Original content was not UTF-8.
    #[error("evidence artifact is not UTF-8")]
    Utf8(#[from] std::string::FromUtf8Error),
    /// Original CSV could not be decoded.
    #[error("failed to read original evidence CSV")]
    Csv(#[from] csv::Error),
    /// Original JSON Lines could not be decoded without losing evidence.
    #[error("failed to read original evidence JSON Lines")]
    JsonLines(#[from] crate::focus_jsonl::FocusJsonLinesError),
}

impl EvidenceArtifact {
    /// Verify a SHA256 over original bytes, then decode their FOCUS transport.
    ///
    /// # Errors
    /// Rejects mismatched hashes, invalid encoding, or excessive input size.
    pub fn from_bytes(
        reference: String,
        encoding: ArtifactEncoding,
        bytes: &[u8],
        expected_sha256: &str,
    ) -> Result<Self, ArtifactError> {
        let mut remaining_decoded = BYTE_LIMIT;
        Self::from_bytes_with_budget(
            reference,
            encoding,
            bytes,
            expected_sha256,
            &mut remaining_decoded,
            super::DEFAULT_TABLE_ALLOCATION_BYTES,
        )
    }

    /// Verify and decode an artifact within shared decoded and retained-table budgets.
    ///
    /// # Errors
    /// Rejects hash mismatch, malformed input and budgets before dense-table allocation.
    pub fn from_bytes_with_budget(
        reference: String,
        encoding: ArtifactEncoding,
        bytes: &[u8],
        expected_sha256: &str,
        remaining_decoded: &mut usize,
        max_allocation_bytes: usize,
    ) -> Result<Self, ArtifactError> {
        if reference.trim().is_empty() || !valid_hash(expected_sha256) {
            return Err(ArtifactError::Identity);
        }
        if bytes.len() > BYTE_LIMIT {
            return Err(ArtifactError::Limit);
        }
        let sha256 = hex::encode(Sha256::digest(bytes));
        if !sha256.eq_ignore_ascii_case(expected_sha256) {
            return Err(ArtifactError::HashMismatch);
        }
        let decoded_limit = BYTE_LIMIT.min(*remaining_decoded);
        let limit_error = || {
            if decoded_limit < BYTE_LIMIT {
                ArtifactError::DecodedBudget
            } else {
                ArtifactError::Limit
            }
        };
        let content = if matches!(
            encoding,
            ArtifactEncoding::CsvGzip | ArtifactEncoding::JsonLinesGzip
        ) {
            let mut output = Vec::new();
            let _ = MultiGzDecoder::new(bytes)
                .take(decoded_limit as u64 + 1)
                .read_to_end(&mut output)?;
            if output.len() > decoded_limit {
                return Err(limit_error());
            }
            String::from_utf8(output)?
        } else {
            if bytes.len() > decoded_limit {
                return Err(limit_error());
            }
            String::from_utf8(bytes.to_vec())?
        };
        *remaining_decoded -= content.len();
        let table = match encoding {
            ArtifactEncoding::Csv | ArtifactEncoding::CsvGzip => {
                DatasetTable::from_csv_with_budget(&content, max_allocation_bytes)?
            }
            ArtifactEncoding::JsonLines | ArtifactEncoding::JsonLinesGzip => {
                crate::focus_jsonl::focus_json_lines_to_table_with_budget(
                    &content,
                    BYTE_LIMIT,
                    max_allocation_bytes,
                )?
            }
        };
        Ok(Self {
            identity: ArtifactIdentity { reference, sha256 },
            table: Arc::new(table),
        })
    }

    /// Verified original artifact identity.
    #[must_use]
    pub const fn identity(&self) -> &ArtifactIdentity {
        &self.identity
    }

    /// Strictly decoded records, before compatibility or financial normalization.
    #[must_use]
    pub fn table(&self) -> &DatasetTable {
        &self.table
    }
}

/// An invoice identity includes issuer, account, and currency; IDs alone collide.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceKey {
    /// Invoice issuer's exact FOCUS name.
    pub issuer: String,
    /// Billing account to which this invoice was issued.
    pub billing_account_id: String,
    /// Issuer-assigned invoice identity.
    pub invoice_id: String,
    /// Currency of the payable amount; currencies are never converted or netted.
    pub billing_currency: String,
}

/// State of the source invoice that establishes charge association/nullability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceState {
    /// An invoice has been issued.
    Issued,
    /// A pre-generated or provisional invoice exists.
    Provisional,
}

/// An independently identified evidence document; not proof of its authenticity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceDocument {
    /// Source reference whose role is stated by the containing evidence type.
    pub reference: String,
    /// SHA256 identifying the source document from which facts were supplied.
    pub sha256: String,
}

/// Explicit scope completeness, never inferred from amounts or delivery metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "coverage", rename_all = "snake_case", deny_unknown_fields)]
pub enum Coverage {
    /// More rows or invoices may exist outside the supplied scope.
    Partial,
    /// The evidence source identifies the complete relevant inventory.
    Complete {
        /// Source describing why all relevant rows/invoices have been included.
        basis: EvidenceDocument,
    },
}

/// Monetary line on a source invoice, including negative credits and corrections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceLine {
    /// Source line identity, unique within its invoice.
    pub id: String,
    /// Signed payable amount in the invoice's currency.
    pub amount: BigDecimal,
}

/// Typed facts extracted from an identified invoice or provisional invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceInvoice {
    /// Issuer/account/invoice/currency identity.
    pub key: InvoiceKey,
    /// Issued or provisional state asserted by source evidence.
    pub state: InvoiceState,
    /// Exact signed payable total in the invoice currency.
    pub payable_amount: BigDecimal,
    /// Identified invoice document from which these facts were supplied.
    pub document: EvidenceDocument,
    /// Exhaustive monetary line inventory when supplied, not a sample.
    /// Informational zero-impact notices are outside this monetary inventory.
    pub monetary_lines: Option<Vec<InvoiceLine>>,
}

/// Explicit artifacts containing all or part of one invoice's FOCUS charges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceCoverage {
    /// Invoice whose full charge scope is being declared.
    pub invoice_key: InvoiceKey,
    /// Original artifacts covered by this declaration, with no date filtering.
    pub artifacts: Vec<ArtifactIdentity>,
    /// Complete requires an explicit source basis, even if totals happen to match.
    pub completeness: Coverage,
}

/// Account scope for an exhaustive inventory of issued/provisional invoices.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceAccount {
    /// Issuer responsible for this account's invoices.
    pub issuer: String,
    /// Account whose source invoice inventory is covered.
    pub billing_account_id: String,
}

/// Inventory needed to establish invoice-charge inclusion beyond one known invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceInventory {
    /// Explicit availability scope named by the source basis, not an inferred month.
    pub scope_reference: String,
    /// Issuer/account scopes covered by this inventory.
    pub accounts: Vec<InvoiceAccount>,
    /// Every invoice within the declared scope; keys must have source facts.
    pub invoice_keys: Vec<InvoiceKey>,
    /// Completeness basis for this source invoice inventory.
    pub completeness: Coverage,
}

/// One FOCUS row's share of a source monetary invoice line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineAllocation {
    /// Source invoice line identity.
    pub line_id: String,
    /// Signed contribution; all allocations on a row must sum to `BilledCost`.
    pub amount: BigDecimal,
}

/// Source evidence that a charge has, or does not have, an invoice association.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "association", rename_all = "snake_case", deny_unknown_fields)]
pub enum InvoiceAssociation {
    /// Source evidence states no issued or provisional invoice exists for this row.
    NoInvoice,
    /// Source evidence identifies this row's issued or provisional invoice.
    Invoice {
        /// Exact invoice identity from the source evidence.
        key: InvoiceKey,
        /// Source-line contributions; an empty complete mapping is valid only for zero cost.
        line_allocations: Vec<LineAllocation>,
        /// Whether every source-line contribution to this row is supplied.
        line_allocation_completeness: Coverage,
    },
}

/// Actual recipient of payment, as supplied by source evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentRecipient {
    /// Payment is received by the invoice issuer.
    InvoiceIssuer,
    /// Payment is received by a third party, requiring zero `BilledCost`.
    ThirdParty,
}

/// A charge fact binds to one original artifact's one-based logical row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChargeInvoiceFact {
    /// Verified artifact identity, never a mutable table name or inferred grouping.
    pub artifact: ArtifactIdentity,
    /// One-based logical data row, excluding the header.
    pub row: usize,
    /// Explicit invoice association or source evidence of its absence.
    pub invoice: InvoiceAssociation,
    /// Missing payment-recipient evidence remains unknown.
    pub payment_recipient: Option<PaymentRecipient>,
}

/// Complete inputs for evaluating invoice evidence without modifying billing data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvoiceEvidence {
    /// Privately verified and decoded FOCUS artifacts.
    pub artifacts: Vec<EvidenceArtifact>,
    /// Typed source invoice facts.
    pub invoices: Vec<SourceInvoice>,
    /// Explicit per-invoice coverage of the supplied FOCUS artifacts.
    pub coverage: Vec<InvoiceCoverage>,
    /// Row-level invoice association and payment facts.
    pub charges: Vec<ChargeInvoiceFact>,
    /// Account invoice inventory needed to prove all invoiced costs are included.
    pub inventory: Option<InvoiceInventory>,
}

/// Original row location retained in invoice reconciliation findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowLocation {
    /// Original artifact source and verified digest.
    pub artifact: ArtifactIdentity,
    /// One-based logical data row.
    pub row: usize,
}

/// One invoice's exact reconciliation, without offsets across invoice identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceTotal {
    /// Exact invoice scope.
    pub invoice_key: InvoiceKey,
    /// Supplied exact source payable amount.
    pub expected: BigDecimal,
    /// Sum of associated charges, if every required value can be evaluated.
    pub actual: Option<BigDecimal>,
    /// Actual minus expected, without rounding or tolerance.
    pub variance: Option<BigDecimal>,
    /// Whether full invoice equality was established.
    pub status: RuleStatus,
    /// Original charge locations that contributed to the total.
    pub locations: Vec<RowLocation>,
}

/// Normative outcome with unambiguous locations across multiple original artifacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocatedOutcome {
    /// Requirement result; its bare rows remain empty to avoid cross-artifact ambiguity.
    pub result: RuleResult,
    /// Source-aware row examples relevant to the outcome.
    pub locations: Vec<RowLocation>,
}

/// Invoice evidence outcomes; source authenticity is not independently verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceEvidenceReport {
    /// Explicit reminder of the boundary between evidence and source attestation.
    pub evidence_boundary: String,
    /// Requirement results plus evidence-shape consistency.
    pub outcomes: Vec<LocatedOutcome>,
    /// Independent exact totals for each invoice/account/issuer/currency.
    pub invoices: Vec<InvoiceTotal>,
}

/// Check typed invoice evidence against privately verified FOCUS artifact rows.
#[must_use]
pub fn evaluate(evidence: &InvoiceEvidence) -> InvoiceEvidenceReport {
    let mut report=InvoiceEvidenceReport {
        evidence_boundary: "Source invoice facts and completeness are supplied evidence; authenticity and extraction are not independently verified".to_owned(),
        outcomes: Vec::new(),
        invoices: Vec::new(),
    };
    let (index, shape) = index_evidence(evidence);
    let shape_status = shape.result.status;
    let unready = shape_status != RuleStatus::Passed;
    report.outcomes.push(shape);
    for id in [
        "CAU-InvoiceId-C-004-C",
        "CAU-InvoiceId-C-005-C",
        "CAU-InvoiceId-C-007-C",
        "CAU-BillingCurrency-C-005-M",
        "CAU-BilledCost-C-005-C",
    ] {
        report.outcomes.push(if unready {
            outcome(
                id,
                RuleStatus::Unknown,
                "Invoice evidence is inconsistent or exceeds evaluation resources",
                Vec::new(),
            )
        } else {
            row_outcome(evidence, &index, id)
        });
    }
    if !unready {
        report.invoices = evidence
            .invoices
            .iter()
            .map(|invoice| invoice_total(evidence, &index, invoice))
            .collect();
    }
    let totals_status = if shape_status != RuleStatus::Passed {
        RuleStatus::Unknown
    } else if evidence.invoices.is_empty() {
        // An empty source list is not evidence of absence. Every original row
        // must explicitly have no invoice and retain a null InvoiceId. This
        // concerns this artifact's totals only; complete account inventory and
        // invoice-line inclusion are checked independently below.
        if all_rows_without_invoice(evidence, &index) {
            RuleStatus::NotApplicable
        } else {
            RuleStatus::Unknown
        }
    } else {
        combine(report.invoices.iter().map(|invoice| invoice.status))
    };
    let locations = report
        .invoices
        .iter()
        .filter(|invoice| invoice.status == totals_status)
        .flat_map(|invoice| invoice.locations.iter().cloned())
        .take(20)
        .collect::<Vec<_>>();
    for id in ["CAU-BilledCost-C-007-M", "CAU-InvoiceId-C-008-M"] {
        report.outcomes.push(outcome(id,totals_status,"Compare exact signed BilledCost independently for each completely covered invoice/account/issuer/currency; partial coverage remains unknown",locations.clone()));
    }
    let inclusion = if unready {
        RuleStatus::Unknown
    } else {
        invoice_inclusion(evidence, &index, &report.invoices)
    };
    report.outcomes.push(outcome("InvoiceHandling-A-001-M",inclusion,"All invoiced monetary lines require a complete account invoice inventory, complete charge coverage, and exact source-line allocations; equal invoice totals alone do not establish inclusion",Vec::new()));
    for id in ["InvoiceHandling-A-002-M", "InvoiceHandling-A-004-M"] {
        report.outcomes.push(outcome(id,RuleStatus::Unknown,"Invoice-specific unmodeled details and documented treatment of excluded informational lines require additional evidence",Vec::new()));
    }
    report
}

#[derive(Default)]
struct Index<'a> {
    artifacts: Sources<'a>,
    invoices: BTreeMap<InvoiceKey, usize>,
    charges: FactIndex,
    coverage: BTreeMap<InvoiceKey, usize>,
}

fn valid_key(value: &InvoiceKey) -> bool {
    [
        &value.issuer,
        &value.billing_account_id,
        &value.invoice_id,
        &value.billing_currency,
    ]
    .iter()
    .all(|part| !part.trim().is_empty())
}
fn account(key: &InvoiceKey) -> InvoiceAccount {
    InvoiceAccount {
        issuer: key.issuer.clone(),
        billing_account_id: key.billing_account_id.clone(),
    }
}

// Conservative comparison-byte work estimate, independent of input byte limits.
// It bounds existing nested scans before their indexes, row maps or totals are
// built. This is an evaluator resource policy, not a FOCUS dataset constraint.
const INVOICE_WORK_BUDGET: usize = 250_000_000;
const INVOICE_INSPECTION_ITEMS: usize = 1_000_000;
// Header comparisons remain linear in this adapter. Bound exceptionally wide
// schemas separately rather than charging every unrelated cell as a lookup.
const INVOICE_HEADER_BYTES: usize = 64 * 1024;

struct WorkMeasure {
    remaining: usize,
    inspected_bytes: usize,
    max_text: usize,
}
impl WorkMeasure {
    fn items(&mut self, count: usize) -> Option<()> {
        self.remaining = self.remaining.checked_sub(count)?;
        Some(())
    }
    fn inspect_text(&mut self, text: &str) -> Option<()> {
        self.items(1)?;
        self.inspected_bytes = self.inspected_bytes.saturating_add(text.len());
        Some(())
    }
    fn text(&mut self, text: &str) -> Option<()> {
        self.inspect_text(text)?;
        self.max_text = self.max_text.max(text.len());
        Some(())
    }
    fn key(&mut self, key: &InvoiceKey) -> Option<()> {
        for part in [
            &key.issuer,
            &key.billing_account_id,
            &key.invoice_id,
            &key.billing_currency,
        ] {
            self.text(part)?;
        }
        Some(())
    }
    fn artifact(&mut self, identity: &ArtifactIdentity) -> Option<()> {
        self.text(&identity.reference)?;
        self.text(&identity.sha256)
    }
    fn document(&mut self, document: &EvidenceDocument) -> Option<()> {
        self.text(&document.reference)?;
        self.text(&document.sha256)
    }
    fn coverage(&mut self, coverage: &Coverage) -> Option<()> {
        if let Coverage::Complete { basis } = coverage {
            self.document(basis)?;
        }
        Some(())
    }
}

fn invoice_work_preflight(evidence: &InvoiceEvidence, budget: usize) -> Option<()> {
    let mut measure = WorkMeasure {
        remaining: INVOICE_INSPECTION_ITEMS,
        inspected_bytes: 0,
        max_text: 1,
    };
    let mut rows = 0usize;
    let mut max_headers = 0usize;
    let mut lines = 0usize;
    let mut allocations = 0usize;
    let mut coverage_artifacts = 0usize;
    for artifact in &evidence.artifacts {
        measure.items(1)?;
        measure.artifact(artifact.identity())?;
        let table = artifact.table();
        rows = rows.saturating_add(table.rows.len());
        let mut headers = 0usize;
        for header in &table.headers {
            measure.inspect_text(header)?;
            headers = headers.saturating_add(header.len().saturating_add(1));
        }
        if headers > INVOICE_HEADER_BYTES {
            return None;
        }
        max_headers = max_headers.max(headers);
        // These original values participate in repeated identity comparisons and
        // issuer/account copies even when they disagree with short source keys.
        // Find positions once; other cells remain one-time inspection work.
        let key_positions = [
            "InvoiceIssuerName",
            "BillingAccountId",
            "InvoiceId",
            "BillingCurrency",
        ]
        .map(|column| table.headers.iter().position(|header| header == column));
        for row in &table.rows {
            measure.items(1)?;
            for cell in row {
                measure.inspect_text(cell)?;
            }
            for position in key_positions.into_iter().flatten() {
                if let Some(cell) = row.get(position) {
                    measure.max_text = measure.max_text.max(cell.len());
                }
            }
        }
    }
    for invoice in &evidence.invoices {
        measure.items(1)?;
        measure.key(&invoice.key)?;
        measure.document(&invoice.document)?;
        if let Some(monetary_lines) = &invoice.monetary_lines {
            lines = lines.saturating_add(monetary_lines.len());
            for line in monetary_lines {
                measure.text(&line.id)?;
            }
        }
    }
    for coverage in &evidence.coverage {
        measure.items(1)?;
        measure.key(&coverage.invoice_key)?;
        measure.coverage(&coverage.completeness)?;
        coverage_artifacts = coverage_artifacts.saturating_add(coverage.artifacts.len());
        for artifact in &coverage.artifacts {
            measure.artifact(artifact)?;
        }
    }
    for fact in &evidence.charges {
        measure.items(1)?;
        measure.artifact(&fact.artifact)?;
        if let InvoiceAssociation::Invoice {
            key,
            line_allocations,
            line_allocation_completeness,
        } = &fact.invoice
        {
            measure.key(key)?;
            measure.coverage(line_allocation_completeness)?;
            allocations = allocations.saturating_add(line_allocations.len());
            for allocation in line_allocations {
                measure.text(&allocation.line_id)?;
            }
        }
    }
    let mut inventory_keys = 0usize;
    if let Some(inventory) = &evidence.inventory {
        measure.text(&inventory.scope_reference)?;
        measure.coverage(&inventory.completeness)?;
        for account in &inventory.accounts {
            measure.text(&account.issuer)?;
            measure.text(&account.billing_account_id)?;
        }
        inventory_keys = inventory.invoice_keys.len();
        for key in &inventory.invoice_keys {
            measure.key(key)?;
        }
    }
    let invoices = evidence.invoices.len();
    let charges = evidence.charges.len();
    let items = INVOICE_INSPECTION_ITEMS - measure.remaining;
    // Coverage checks and totals scan rows; inclusion/resolution scan invoices
    // and charge facts; every allocation can scan its invoice's line list.
    // Using all line/artifact counts overestimates each individual lookup.
    let scans = rows
        .saturating_mul(
            invoices
                .saturating_add(evidence.coverage.len())
                .saturating_add(coverage_artifacts)
                .saturating_add(8),
        )
        .saturating_add(
            invoices.saturating_mul(
                invoices
                    .saturating_add(charges)
                    .saturating_add(inventory_keys)
                    .saturating_add(1),
            ),
        )
        .saturating_add(
            allocations.saturating_mul(lines.saturating_add(coverage_artifacts).saturating_add(1)),
        )
        .saturating_add(charges.saturating_mul(coverage_artifacts.saturating_add(1)));
    // Account for repeated header searches and the bytes compared/copied in
    // composite keys. Saturation always exceeds the finite work budget.
    let comparison_work = scans
        .saturating_mul(
            max_headers
                .saturating_add(measure.max_text)
                .saturating_add(1),
        )
        .saturating_mul(4);
    // Input inspection and index construction are additive work. In particular,
    // scanning 66 cells does not imply 66 searches through the header vector.
    // Unrelated raw-cell lengths do not inflate every invoice key comparison.
    let inspection_work = measure
        .inspected_bytes
        .saturating_mul(4)
        .saturating_add(items.saturating_mul(32));
    let work = comparison_work.saturating_add(inspection_work);
    (work <= budget).then_some(())
}

fn index_evidence(evidence: &InvoiceEvidence) -> (Index<'_>, LocatedOutcome) {
    if invoice_work_preflight(evidence, INVOICE_WORK_BUDGET).is_none() {
        return (
            Index::default(),
            outcome(
                "COSTTORCH-InvoiceEvidenceShape",
                RuleStatus::Unknown,
                "Invoice comparison work budget exceeded before evidence indexing or reconciliation",
                Vec::new(),
            ),
        );
    }
    let mut index = Index::default();
    let mut problems = EvidenceProblems::default();
    if evidence.artifacts.is_empty() {
        problems.error("No verified artifacts were supplied");
    }
    index.artifacts = problems.artifacts(
        &evidence.artifacts,
        "Artifact identities must be unique",
        "Artifact headers, records, or transport types are inconsistent",
    );
    for (position, invoice) in evidence.invoices.iter().enumerate() {
        if !valid_key(&invoice.key) || !valid_document(&invoice.document) {
            problems.error("Invoice identity and source document must be explicit and valid");
        }
        if index
            .invoices
            .insert(invoice.key.clone(), position)
            .is_some()
        {
            problems.error("Invoice keys must be unique within issuer/account/currency scope");
        }
        if !bounded(&invoice.payable_amount) {
            problems.limited = true;
        }
        if let Some(lines) = &invoice.monetary_lines {
            let mut ids = BTreeSet::new();
            for line in lines {
                if line.id.trim().is_empty() || !ids.insert(&line.id) {
                    problems.error("Monetary invoice line identities must be nonempty and unique");
                }
            }
            if let Some(total) = sum_exact(lines.iter().map(|line| &line.amount)) {
                if bounded(&invoice.payable_amount) && total != invoice.payable_amount {
                    problems.error(
                        "Exhaustive monetary invoice lines contradict the source payable total",
                    );
                }
            } else {
                problems.limited = true;
            }
        }
    }
    for (position, coverage) in evidence.coverage.iter().enumerate() {
        if !index.invoices.contains_key(&coverage.invoice_key)
            || !valid_coverage(&coverage.completeness)
        {
            problems.error("Invoice coverage must identify a source invoice and an explicit completeness basis");
        }
        if index
            .coverage
            .insert(coverage.invoice_key.clone(), position)
            .is_some()
        {
            problems.error("Each invoice must have at most one coverage declaration");
        }
        let mut seen = BTreeSet::new();
        for artifact in &coverage.artifacts {
            let artifact = identity(artifact);
            if !index.artifacts.contains_key(&artifact) || !seen.insert(artifact) {
                problems.error("Coverage must reference distinct verified artifacts");
            }
        }
        if is_complete(&coverage.completeness)
            && evidence.artifacts.iter().any(|artifact| {
                !seen.contains(artifact.identity())
                    && (0..artifact.table.rows.len())
                        .any(|row| matches_invoice(&artifact.table, row, &coverage.invoice_key))
            })
        {
            problems.error(
                "Complete invoice coverage omits a supplied artifact with matching invoice rows",
            );
        }
    }
    index.charges = problems.rows(
        &index.artifacts,
        evidence
            .charges
            .iter()
            .map(|fact| (&fact.artifact, fact.row)),
        "A charge must have exactly one source association fact",
        "Charge facts must reference an existing original logical row",
    );
    for fact in &evidence.charges {
        if let InvoiceAssociation::Invoice {
            key,
            line_allocations,
            line_allocation_completeness,
        } = &fact.invoice
        {
            if !valid_coverage(line_allocation_completeness) {
                problems.error("Complete source-line mappings require an explicit valid basis");
            }
            if let Some(position) = index.invoices.get(key) {
                let mut seen = BTreeSet::new();
                for allocation in line_allocations {
                    if allocation.line_id.trim().is_empty() || !seen.insert(&allocation.line_id) {
                        problems.error("A charge's source line allocations must have distinct nonempty line IDs");
                    }
                    if evidence.invoices[*position]
                        .monetary_lines
                        .as_ref()
                        .is_some_and(|lines| {
                            !lines.iter().any(|line| line.id == allocation.line_id)
                        })
                    {
                        problems.error("Line allocations must reference source invoice lines");
                    }
                }
            } else {
                problems.error("Invoice associations must reference supplied source invoices");
            }
            if let Some(position) = index.coverage.get(key) {
                let coverage = &evidence.coverage[*position];
                if is_complete(&coverage.completeness)
                    && !coverage.artifacts.iter().any(|value| {
                        value.reference == fact.artifact.reference
                            && value.sha256.eq_ignore_ascii_case(&fact.artifact.sha256)
                    })
                {
                    problems.error("A complete invoice coverage declaration omits a supplied associated artifact");
                }
            }
        }
    }
    if let Some(inventory) = &evidence.inventory {
        let accounts: BTreeSet<_> = inventory.accounts.iter().collect();
        let keys: BTreeSet<_> = inventory.invoice_keys.iter().collect();
        if inventory.scope_reference.trim().is_empty()
            || !valid_coverage(&inventory.completeness)
            || accounts.len() != inventory.accounts.len()
            || inventory.accounts.iter().any(|scope| {
                scope.issuer.trim().is_empty() || scope.billing_account_id.trim().is_empty()
            })
            || keys.len() != inventory.invoice_keys.len()
        {
            problems.error("Invoice inventory needs an explicit scope, distinct accounts/keys, and a valid completeness basis");
        }
        if inventory
            .invoice_keys
            .iter()
            .any(|key| !index.invoices.contains_key(key) || !accounts.contains(&account(key)))
        {
            problems.error("Inventory invoices must identify source facts within declared account/issuer scopes");
        }
    }
    let shape = problems.finish(
        "COSTTORCH-InvoiceEvidenceShape",
        "Evidence consistency exceeds the decoder or exact-arithmetic resource budget",
        "Verified artifact bindings and supplied invoice fact references are consistent",
    );
    (index, shape)
}

fn bounded(value: &BigDecimal) -> bool {
    BilledCost.fits(value)
}
fn sum_exact<'a>(values: impl IntoIterator<Item = &'a BigDecimal>) -> Option<BigDecimal> {
    let mut sum = BigDecimal::from(0);
    for (position, value) in values.into_iter().enumerate() {
        if position >= SUM_OPERAND_LIMIT || !bounded(value) {
            return None;
        }
        sum += value;
        if !bounded(&sum) {
            return None;
        }
    }
    Some(sum)
}
fn billed(table: &DatasetTable, row: usize) -> Option<BigDecimal> {
    if table.is_null(row, "BilledCost") {
        return None;
    }
    BilledCost.parse(table.value(row, "BilledCost")?)
}
fn matches_invoice(table: &DatasetTable, row: usize, key: &InvoiceKey) -> bool {
    matches_invoice_identity(table, row, key)
        && string_matches(table, row, "BillingCurrency", &key.billing_currency)
}
fn matches_invoice_identity(table: &DatasetTable, row: usize, key: &InvoiceKey) -> bool {
    [
        ("InvoiceId", &key.invoice_id),
        ("InvoiceIssuerName", &key.issuer),
        ("BillingAccountId", &key.billing_account_id),
    ]
    .iter()
    .all(|(column, value)| string_matches(table, row, column, value))
}
fn location(artifact: &EvidenceArtifact, row: usize) -> RowLocation {
    RowLocation {
        artifact: artifact.identity.clone(),
        row: row + 1,
    }
}
fn row_outcome(evidence: &InvoiceEvidence, index: &Index<'_>, id: &str) -> LocatedOutcome {
    let mut summary = RowSummary::with_unsupported();
    summary.scan(&evidence.artifacts, |artifact, row| {
        index
            .charges
            .get(&evidence.charges, artifact, row)
            .map_or(RuleStatus::Unknown, |fact| {
                row_status(evidence, index, &artifact.table, row, fact, id)
            })
    });
    summary.finish(id, "Evaluate original charge values against the supplied invoice association or payment-recipient facts", RuleStatus::NotApplicable)
}

fn row_status(
    evidence: &InvoiceEvidence,
    index: &Index<'_>,
    table: &DatasetTable,
    row: usize,
    fact: &ChargeInvoiceFact,
    id: &str,
) -> RuleStatus {
    if id == "CAU-BilledCost-C-005-C" {
        return match fact.payment_recipient {
            None => RuleStatus::Unknown,
            Some(PaymentRecipient::InvoiceIssuer) => RuleStatus::NotApplicable,
            Some(PaymentRecipient::ThirdParty) => {
                billed(table, row).map_or(RuleStatus::Unknown, |value| checked(value == 0))
            }
        };
    }
    if !table.headers.iter().any(|column| column == "InvoiceId") && id.starts_with("CAU-InvoiceId-")
    {
        return RuleStatus::Unknown;
    }
    match &fact.invoice {
        InvoiceAssociation::NoInvoice => {
            if id == "CAU-InvoiceId-C-004-C" {
                checked(table.is_null(row, "InvoiceId"))
            } else {
                RuleStatus::NotApplicable
            }
        }
        InvoiceAssociation::Invoice { key, .. } => match id {
            "CAU-InvoiceId-C-004-C" => RuleStatus::NotApplicable,
            "CAU-InvoiceId-C-005-C" => checked(!table.is_null(row, "InvoiceId")),
            "CAU-InvoiceId-C-007-C" => {
                if evidence.invoices[index.invoices[key]].state == InvoiceState::Provisional {
                    checked(matches_invoice_identity(table, row, key))
                } else {
                    RuleStatus::NotApplicable
                }
            }
            "CAU-BillingCurrency-C-005-M" => {
                if table
                    .headers
                    .iter()
                    .any(|column| column == "BillingCurrency")
                {
                    checked(string_matches(
                        table,
                        row,
                        "BillingCurrency",
                        &key.billing_currency,
                    ))
                } else {
                    RuleStatus::Unknown
                }
            }
            _ => RuleStatus::Unsupported,
        },
    }
}

fn all_rows_without_invoice(evidence: &InvoiceEvidence, index: &Index<'_>) -> bool {
    evidence.artifacts.iter().all(|artifact| {
        artifact
            .table()
            .headers
            .iter()
            .any(|column| column == "InvoiceId")
            && (0..artifact.table().rows.len()).all(|row| {
                artifact.table().is_null(row, "InvoiceId")
                    && index
                        .charges
                        .get(&evidence.charges, artifact, row)
                        .is_some_and(|fact| matches!(fact.invoice, InvoiceAssociation::NoInvoice))
            })
    })
}

fn invoice_total(
    evidence: &InvoiceEvidence,
    index: &Index<'_>,
    invoice: &SourceInvoice,
) -> InvoiceTotal {
    let mut total = InvoiceTotal {
        invoice_key: invoice.key.clone(),
        expected: invoice.payable_amount.clone(),
        actual: None,
        variance: None,
        status: RuleStatus::Unknown,
        locations: Vec::new(),
    };
    let Some(coverage) = index
        .coverage
        .get(&invoice.key)
        .map(|position| &evidence.coverage[*position])
    else {
        return total;
    };
    let mut amounts = Vec::new();
    let mut unresolved = false;
    let mut invalid_binding = false;
    for source in &coverage.artifacts {
        let artifact = index.artifacts[&identity(source)];
        for row in 0..artifact.table.rows.len() {
            let Some(fact) = index.charges.get(&evidence.charges, artifact, row) else {
                unresolved = true;
                continue;
            };
            let associated =
                matches!(&fact.invoice,InvoiceAssociation::Invoice{key,..} if key==&invoice.key);
            let actual = matches_invoice(&artifact.table, row, &invoice.key);
            if associated && !actual {
                invalid_binding = true;
            }
            if associated || actual {
                total.locations.push(location(artifact, row));
                if let Some(amount) = billed(&artifact.table, row) {
                    amounts.push(amount);
                } else {
                    unresolved = true;
                }
            }
        }
    }
    total.actual = (!unresolved && !invalid_binding)
        .then(|| sum_exact(amounts.iter()))
        .flatten();
    if bounded(&invoice.payable_amount) {
        total.variance = total
            .actual
            .as_ref()
            .map(|actual| actual - &invoice.payable_amount)
            .filter(bounded);
    }
    total.status = if !is_complete(&coverage.completeness) {
        RuleStatus::Unknown
    } else if invalid_binding {
        RuleStatus::Failed
    } else if total.variance.is_none() {
        RuleStatus::Unknown
    } else {
        checked(
            total
                .variance
                .as_ref()
                .is_some_and(|value| value == &BigDecimal::from(0)),
        )
    };
    total
}

fn invoice_inclusion(
    evidence: &InvoiceEvidence,
    index: &Index<'_>,
    totals: &[InvoiceTotal],
) -> RuleStatus {
    let Some(inventory) = &evidence.inventory else {
        return RuleStatus::Unknown;
    };
    if !is_complete(&inventory.completeness) {
        return RuleStatus::Unknown;
    }
    let accounts: BTreeSet<_> = inventory.accounts.iter().collect();
    for artifact in &evidence.artifacts {
        for row in 0..artifact.table.rows.len() {
            let scope = InvoiceAccount {
                issuer: artifact
                    .table
                    .value(row, "InvoiceIssuerName")
                    .unwrap_or_default()
                    .to_owned(),
                billing_account_id: artifact
                    .table
                    .value(row, "BillingAccountId")
                    .unwrap_or_default()
                    .to_owned(),
            };
            if !accounts.contains(&scope)
                || index
                    .charges
                    .get(&evidence.charges, artifact, row)
                    .is_none()
            {
                return RuleStatus::Unknown;
            }
        }
    }
    if evidence
        .invoices
        .iter()
        .any(|invoice| !inventory.invoice_keys.contains(&invoice.key))
    {
        return RuleStatus::Unknown;
    }
    combine(
        evidence
            .invoices
            .iter()
            .filter(|invoice| invoice.state == InvoiceState::Issued)
            .map(|invoice| {
                let Some(total) = totals.iter().find(|total| total.invoice_key == invoice.key)
                else {
                    return RuleStatus::Unknown;
                };
                if total.status != RuleStatus::Passed {
                    return total.status;
                }
                let Some(lines) = &invoice.monetary_lines else {
                    return RuleStatus::Unknown;
                };
                let mut allocated: BTreeMap<&str, Vec<&BigDecimal>> = BTreeMap::new();
                for fact in &evidence.charges {
                    let InvoiceAssociation::Invoice {
                        key,
                        line_allocations,
                        line_allocation_completeness,
                    } = &fact.invoice
                    else {
                        continue;
                    };
                    if key != &invoice.key {
                        continue;
                    }
                    if !is_complete(line_allocation_completeness) {
                        return RuleStatus::Unknown;
                    }
                    let artifact = index.artifacts[&identity(&fact.artifact)];
                    let Some(amount) = billed(&artifact.table, fact.row - 1) else {
                        return RuleStatus::Unknown;
                    };
                    let Some(sum) = sum_exact(line_allocations.iter().map(|line| &line.amount))
                    else {
                        return RuleStatus::Unknown;
                    };
                    if sum != amount {
                        return RuleStatus::Failed;
                    }
                    for line in line_allocations {
                        allocated
                            .entry(&line.line_id)
                            .or_default()
                            .push(&line.amount);
                    }
                }
                combine(lines.iter().map(|line| {
                    let Some(amounts) = allocated.get(line.id.as_str()) else {
                        return RuleStatus::Failed;
                    };
                    if !bounded(&line.amount) {
                        return RuleStatus::Unknown;
                    }
                    sum_exact(amounts.iter().copied())
                        .map_or(RuleStatus::Unknown, |sum| checked(sum == line.amount))
                }))
            }),
    )
}

/// Closed source-backed leaf outcomes, created only from verified invoice evidence.
pub(crate) type ArtifactInvoiceRules = super::evidence::ArtifactRules;

pub(crate) fn resolved_rules(
    evidence: &InvoiceEvidence,
    report: &InvoiceEvidenceReport,
) -> BTreeMap<ArtifactIdentity, ArtifactInvoiceRules> {
    const LEAVES: [&str; 8] = [
        "CAU-InvoiceId-C-004-C",
        "CAU-InvoiceId-C-005-C",
        "CAU-InvoiceId-C-007-C",
        "CAU-BillingCurrency-C-005-M",
        "CAU-BilledCost-C-005-C",
        "CAU-BilledCost-C-007-M",
        "CAU-InvoiceId-C-008-M",
        "InvoiceHandling-A-001-M",
    ];
    let (index, shape) = index_evidence(evidence);
    if shape.result.status != RuleStatus::Passed {
        return BTreeMap::new();
    }
    resolve(&evidence.artifacts, &LEAVES, |artifact, row, id| {
        if id == "InvoiceHandling-A-001-M" {
            return report
                .outcomes
                .iter()
                .find(|outcome| outcome.result.rule_id == id)
                .map_or(RuleStatus::Unknown, |outcome| outcome.result.status);
        }
        let Some(fact) = index.charges.get(&evidence.charges, artifact, row) else {
            return RuleStatus::Unknown;
        };
        if matches!(id, "CAU-BilledCost-C-007-M" | "CAU-InvoiceId-C-008-M") {
            return match &fact.invoice {
                InvoiceAssociation::NoInvoice => RuleStatus::NotApplicable,
                InvoiceAssociation::Invoice { key, .. } => report
                    .invoices
                    .iter()
                    .find(|invoice| &invoice.invoice_key == key)
                    .map_or(RuleStatus::Unknown, |invoice| invoice.status),
            };
        }
        row_status(evidence, &index, &artifact.table, row, fact, id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_sums_enforce_an_operand_count_budget() {
        let zero = BigDecimal::from(0);
        assert_eq!(
            sum_exact(std::iter::repeat_n(&zero, SUM_OPERAND_LIMIT)),
            Some(zero.clone())
        );
        assert_eq!(
            sum_exact(std::iter::repeat_n(&zero, SUM_OPERAND_LIMIT + 1)),
            None
        );
    }
}

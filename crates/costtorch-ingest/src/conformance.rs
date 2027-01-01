//! Run structural FOCUS conformance checks before CSV ingestion.
//!
//! The checks use the detected [`FocusVersion`] and [`FocusDataset`]. They
//! check column presence, selected formats, and row field counts.
//!
//! Product text calls this result “FOCUS conformance.” It does not call the
//! result compliance, certification, or `FinOps` Certified status.
//!
//! # Policy
//!
//! Warning policy reports deviations and permits ingestion. Strict policy
//! rejects a batch when a mandatory column is absent.
//!
//! # Coverage
//!
//! FOCUS 1.3 Cost and Usage checks all mandatory headers in the official column
//! library, including the two deprecated provider columns omitted in 1.4 and 1.5.
//! SKU Price preview checks are structural only, not a FOCUS conformance
//! assessment of the preview dataset. Contract Commitment
//! checks its thirteen mandatory headers. These checks do not implement every
//! conditional field, enum, nullability, metadata, or cross-row requirement.
//! Older Cost and Usage models retain a limited seven-column baseline. Charge
//! periods have existed since FOCUS 1.0; they do not identify FOCUS 1.2.
//! Billing Period and Invoice Detail do not yet have mandatory header sets.
//! Header inference is a model hint, not a source version declaration.

use costtorch_core::{FocusDataset, FocusVersion};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::pipeline::{CsvInput, IngestIssue};

/// Ingest policy for the conformance check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConformancePolicy {
    /// Report deviations and permit ingestion. This is the default.
    #[default]
    Warn,
    /// Reject the batch if any mandatory column is missing (per-request opt-in).
    Strict,
}

impl ConformancePolicy {
    /// Return `true` when missing mandatory columns reject the batch.
    #[must_use]
    pub const fn is_strict(self) -> bool {
        matches!(self, Self::Strict)
    }

    /// The string label surfaced in the conformance block's `level` field.
    #[must_use]
    pub const fn level_str(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Strict => "strict",
        }
    }
}

/// One structural deviation aggregated across logical CSV records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceDeviation {
    /// The column whose value failed a type/format check, or `""` for a
    /// whole-row deviation, such as a column-count mismatch.
    pub column: String,
    /// `"format"` for field and row rules, `"column_count"` for a ragged
    /// record, or `"csv"` for a decoding error.
    pub kind: String,
    /// Number of findings for this column.
    pub count: usize,
    /// First affected data row (one-based), or zero for a CSV decoding error.
    pub sample_row: usize,
    /// First offending value, field-count summary, or CSV error message.
    pub sample_value: String,
}

/// The conformance verdict attached to every ingest.
///
/// The API includes this verdict in ingestion and validation responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConformanceVerdict {
    /// `"warn"` (default) or `"strict"` — the policy applied to this ingest.
    pub level: String,
    /// Detected FOCUS version, such as `"1.2"`.
    pub version_detected: String,
    /// Mandatory columns absent from the header, deterministically ordered.
    pub mandatory_missing: Vec<String>,
    /// Aggregated row deviations, with one sample per affected column.
    pub deviations: Vec<ConformanceDeviation>,
    /// Number of mandatory columns present in the header.
    pub passed: usize,
}

impl ConformanceVerdict {
    /// Return `true` when there are no missing columns or deviations.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.mandatory_missing.is_empty() && self.deviations.is_empty()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// The validation-only path combines structural and semantic results.
// ─────────────────────────────────────────────────────────────────────────────

/// One semantic finding from the per-record Tier-2 validator, serialized for
/// the API. Mirrors [`crate::validator::ValidationWarning`] but is `Serialize`
/// with stable field names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SemanticFinding {
    /// One-based source row, including the CSV header.
    pub row: usize,
    /// Machine-readable rule identifier, such as `"negative_cost"`.
    pub rule: String,
    /// Human-readable description.
    pub message: String,
}

/// The combined Tier-1 + Tier-2 validation report for a dry-run.
///
/// The API returns this report when `validate_only` is `true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ValidationReport {
    /// `false` when structural deviations or skipped rows make the batch not
    /// cleanly acceptable by the ingestion preparation path; `true` means the
    /// input passed those checks. This does not guarantee that the database
    /// transformation will succeed. Semantic warnings are advisory.
    pub valid: bool,
    /// The detected FOCUS version, such as `"1.2"`.
    pub focus_version: String,
    /// Number of logical CSV data records (quoted multiline records count once).
    pub rows_total: usize,
    /// Number of logical records accepted by the same row rules used for ingestion
    /// preparation (field shape, parseability, JSON, and required timestamps).
    pub rows_valid: usize,
    /// Number of logical records rejected by those shared acceptance rules.
    pub rows_skipped: usize,
    /// Non-blocking semantic warnings (Tier-2), one per finding.
    pub warnings: Vec<SemanticFinding>,
    /// The Tier-1 structural verdict (missing mandatory columns, type/format +
    /// column-count deviations). `errors` is derived from this.
    pub conformance: ConformanceVerdict,
}

impl ValidationReport {
    /// Structural findings or row-loadability findings that prevent a clean
    /// validation result. Semantic warnings are not errors; permissive ingestion
    /// may still accept some batches with missing mandatory columns.
    #[must_use]
    pub fn errors(&self) -> Vec<&ConformanceDeviation> {
        self.conformance.deviations.iter().collect()
    }

    /// `true` iff the batch has no structural findings and no rows were skipped.
    /// This describes validation acceptance, not guaranteed database success.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.valid
    }
}

/// Run structural and semantic validation against raw CSV content.
///
/// **Pure logic — no database.** Logical CSV records are counted using the CSV
/// parser, and row acceptance uses the same preparation rules as ingestion.
/// Structural conformance, row loadability, and semantic warnings remain
/// separate: `valid` means clean structural and row acceptance, not guaranteed
/// success of the database transformation.
///
/// Rows rejected by shared preparation rules are counted in `rows_skipped` and
/// make `valid` false. Semantic warnings remain advisory.
///
/// # Errors
///
/// Returns a CSV error when the CSV header or logical record stream cannot be
/// decoded. Data rows that fail shared acceptance are reported in the returned
/// report rather than returned as an error.
pub fn validate_csv(csv_content: &str) -> Result<ValidationReport, crate::IngestError> {
    let (check, warnings) = CsvInput::new(csv_content).validate()?;
    let rows_total = check.rows_total;
    let rows_skipped = check.rows_skipped;
    let conformance = check.finish();
    let warnings = warnings
        .into_iter()
        .map(|w| SemanticFinding {
            row: w.row,
            rule: w.rule.to_string(),
            message: w.message,
        })
        .collect();

    // Semantic warnings do not change structural or row acceptance.
    let valid = conformance.is_clean() && rows_skipped == 0;

    Ok(ValidationReport {
        valid,
        focus_version: conformance.version_detected.clone(),
        rows_total,
        rows_valid: rows_total - rows_skipped,
        rows_skipped,
        warnings,
        conformance,
    })
}

pub(crate) const CONTRACT_COLUMNS: &[&str] = &[
    "BillingCurrency",
    "ContractCommitmentCost",
    "ContractCommitmentId",
    "ContractCommitmentCategory",
    "ContractCommitmentDescription",
    "ContractCommitmentPeriodEnd",
    "ContractCommitmentPeriodStart",
    "ContractCommitmentQuantity",
    "ContractCommitmentType",
    "ContractCommitmentUnit",
    "ContractId",
    "ContractPeriodEnd",
    "ContractPeriodStart",
];

// Mandatory headers in the 1.5 preview, including nullable columns.
// https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/blob/v1.5/specification/datasets/sku_price/dataset.md
const SKU_PRICE_MANDATORY: &[&str] = &[
    "ChargeCategory",
    "ContractId",
    "PricingCurrency",
    "PricingCurrencyCategory",
    "PricingServiceName",
    "PricingUnit",
    "ServiceProviderName",
    "SkuId",
    "SkuPriceCreated",
    "SkuPriceDescription",
    "SkuPriceEffectiveEnd",
    "SkuPriceEffectiveStart",
    "SkuPriceEligibility",
    "SkuPriceId",
    "SkuPriceLastUpdated",
    "UnitPrice",
    "UnitPriceType",
];

/// Header checks for each supported model. This is not full conformance validation.
///
/// Source: <https://focus.finops.org/docs/specification/v1-3/columns/>.
/// Versions before 1.3 retain a limited compatibility baseline.
#[must_use]
fn mandatory_columns(version: FocusVersion, dataset: FocusDataset) -> &'static [&'static str] {
    // The final two columns are deprecated in 1.3 and removed in 1.4.
    const V1_3: &[&str] = &[
        "BilledCost",
        "BillingAccountId",
        "BillingAccountName",
        "BillingCurrency",
        "BillingPeriodEnd",
        "BillingPeriodStart",
        "ChargeCategory",
        "ChargeClass",
        "ChargeDescription",
        "ChargePeriodEnd",
        "ChargePeriodStart",
        "ContractedCost",
        "EffectiveCost",
        "HostProviderName",
        "InvoiceIssuerName",
        "ListCost",
        "PricingQuantity",
        "PricingUnit",
        "ServiceProviderName",
        "ServiceCategory",
        "ServiceName",
        "ProviderName",
        "PublisherName",
    ];
    match dataset {
        FocusDataset::ContractCommitment => return CONTRACT_COLUMNS,
        FocusDataset::SkuPrice => return SKU_PRICE_MANDATORY,
        FocusDataset::BillingPeriod | FocusDataset::InvoiceDetail => return &[],
        FocusDataset::CostAndUsage => {}
    }
    match version {
        FocusVersion::V1_3 => V1_3,
        FocusVersion::V1_4 | FocusVersion::V1_5 => &V1_3[..V1_3.len() - 2],
        FocusVersion::V1_0 | FocusVersion::V1_1 | FocusVersion::V1_2 => &[
            "BilledCost",
            "EffectiveCost",
            "BillingCurrency",
            "BillingAccountId",
            "ChargeCategory",
            "ChargePeriodStart",
            "ChargePeriodEnd",
        ],
    }
}

/// Parse a FOCUS date/timestamp value, accepting the formats `PostgreSQL`
/// accepts for `TIMESTAMPTZ` (so the happy path's `2024-09-01 00:00:00` does
/// not falsely flag). Rejects clearly-malformed values (`not-a-date`).
pub(crate) fn parse_focused_datetime(value: &str) -> bool {
    value.trim().is_empty() || parse_focused_datetime_value(value).is_some()
}

/// Parse a nonempty FOCUS timestamp into one comparable UTC instant.
pub(crate) fn parse_focused_datetime_value(value: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    const DATETIME_FORMATS: &[&str] = &[
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
    ];
    let value = value.trim();
    chrono::DateTime::parse_from_rfc3339(value)
        .or_else(|_| chrono::DateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%:z"))
        .map(|parsed| parsed.with_timezone(&chrono::Utc))
        .ok()
        .or_else(|| {
            DATETIME_FORMATS.iter().find_map(|format| {
                chrono::NaiveDateTime::parse_from_str(value, format)
                    .ok()
                    .map(|parsed| parsed.and_utc())
            })
        })
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .ok()
                .and_then(|parsed| parsed.and_hms_opt(0, 0, 0))
                .map(|parsed| parsed.and_utc())
        })
        .filter(|instant| {
            (1..=9999).contains(&chrono::Datelike::year(instant))
                && chrono::Timelike::nanosecond(instant) < 1_000_000_000
                && chrono::Timelike::nanosecond(instant) % 1000 == 0
        })
}

/// Check mandatory headers and row loadability without preparing a COPY buffer.
///
/// The policy only sets the verdict's level. The ingestion pipeline enforces
/// strict rejection for missing mandatory columns.
#[must_use]
pub fn check(csv_content: &str, policy: ConformancePolicy) -> ConformanceVerdict {
    CsvInput::new(csv_content).check(policy).finish()
}

/// Accumulate a verdict without retaining every rejected row in dry runs.
pub(crate) struct CsvCheck {
    pub(crate) rows_total: usize,
    pub(crate) rows_skipped: usize,
    verdict: ConformanceVerdict,
    by_column: HashMap<String, ConformanceDeviation>,
}

impl CsvCheck {
    pub(crate) fn new(
        input: &CsvInput<'_>,
        policy: ConformancePolicy,
        declared_version: Option<&str>,
    ) -> Self {
        let version = FocusVersion::detect_from_headers(&input.headers);
        // A 1.5 export need not contain any conditional 1.5 columns. Keep
        // the observed minimum hint independent of the structural contract.
        let model = match declared_version {
            Some("1.5") => FocusVersion::V1_5,
            _ => version,
        };
        let mandatory = mandatory_columns(model, input.dataset);
        let headers: HashSet<_> = input.headers.iter().map(String::as_str).collect();
        let mut mandatory_missing: Vec<_> = mandatory
            .iter()
            .filter(|column| !headers.contains(**column))
            .map(|column| (*column).to_owned())
            .collect();
        mandatory_missing.sort();
        Self {
            rows_total: 0,
            rows_skipped: 0,
            verdict: ConformanceVerdict {
                level: policy.level_str().to_owned(),
                version_detected: version.to_string(),
                passed: mandatory.len() - mandatory_missing.len(),
                mandatory_missing,
                deviations: Vec::new(),
            },
            by_column: HashMap::new(),
        }
    }

    pub(crate) const fn missing_headers(&self) -> bool {
        !self.verdict.mandatory_missing.is_empty()
    }

    pub(crate) fn record(&mut self, issues: &[IngestIssue], width: usize) {
        self.rows_total += 1;
        if issues.is_empty() {
            return;
        }
        self.rows_skipped += 1;
        for issue in issues {
            if let Some(deviation) = self.by_column.get_mut(&issue.column) {
                deviation.count += 1;
                continue;
            }
            let (kind, sample_value) = if issue.column.is_empty() {
                (
                    "column_count",
                    format!("{} (expected {width})", issue.value),
                )
            } else {
                ("format", issue.value.clone())
            };
            let deviation = ConformanceDeviation {
                column: issue.column.clone(),
                kind: kind.to_owned(),
                count: 1,
                sample_row: self.rows_total,
                sample_value,
            };
            let _ = self.by_column.insert(issue.column.clone(), deviation);
        }
    }

    pub(crate) fn csv_error(&mut self, error: &crate::IngestError) {
        self.verdict.deviations.push(ConformanceDeviation {
            column: String::new(),
            kind: "csv".to_owned(),
            count: 1,
            sample_row: 0,
            sample_value: error.to_string(),
        });
    }

    pub(crate) fn finish(mut self) -> ConformanceVerdict {
        self.verdict.deviations.extend(self.by_column.into_values());
        // Named columns in lexical order, followed by field-count mismatches.
        self.verdict.deviations.sort_by(|a, b| {
            (a.kind == "column_count", &a.column).cmp(&(b.kind == "column_count", &b.column))
        });
        self.verdict
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clean Cost and Usage CSV with all seven baseline mandatory columns.
    fn clean_cu_csv() -> String {
        "ProviderName,BilledCost,EffectiveCost,BillingCurrency,BillingAccountId,ChargeCategory,ChargePeriodStart,ChargePeriodEnd,BillingPeriodStart,BillingPeriodEnd\n\
         AWS,10.50,10.50,USD,123456789012,Usage,2024-09-15 10:00:00,2024-09-15 11:00:00,2024-09-01 00:00:00,2024-10-01 00:00:00\n"
            .to_string()
    }

    #[test]
    fn v15_declaration_does_not_require_removed_headers_or_change_the_hint() {
        let csv = mandatory_columns(FocusVersion::V1_5, FocusDataset::CostAndUsage).join(",");
        let input = CsvInput::new(&csv);
        let observed = CsvCheck::new(&input, ConformancePolicy::Strict, None).finish();
        assert_eq!(
            observed.mandatory_missing,
            ["ProviderName", "PublisherName"]
        );
        let declared = CsvCheck::new(&input, ConformancePolicy::Strict, Some("1.5")).finish();
        assert!(declared.mandatory_missing.is_empty());
        assert_eq!(declared.version_detected, "1.3");
        assert_eq!(observed.version_detected, declared.version_detected);
    }

    #[test]
    fn v13_checks_official_mandatory_headers() {
        let columns = mandatory_columns(FocusVersion::V1_3, FocusDataset::CostAndUsage);
        for name in [
            "HostProviderName",
            "ServiceProviderName",
            "InvoiceIssuerName",
            "BillingPeriodStart",
            "ContractedCost",
            "PricingQuantity",
        ] {
            assert!(columns.contains(&name), "missing mandatory header {name}");
        }
        assert!(!columns.contains(&"BillingPeriodType"));
        assert!(!columns.contains(&"InvoiceId"));
    }

    #[test]
    fn v13_contract_commitment_checks_its_own_headers() {
        let columns = mandatory_columns(FocusVersion::V1_3, FocusDataset::ContractCommitment);
        assert_eq!(columns.len(), 13);
        assert!(columns.contains(&"ContractCommitmentCost"));
        assert!(columns.contains(&"ContractPeriodStart"));
        assert!(!columns.contains(&"BillingPeriodStart"));
        assert!(!columns.contains(&"EffectiveCost"));
    }

    // ── Scenario 1: mandatory-set table keyed by (version, dataset) ────
    #[test]
    fn mandatory_set_cost_and_usage_v1_2_is_the_seven() {
        let cols = mandatory_columns(FocusVersion::V1_2, FocusDataset::CostAndUsage);
        assert_eq!(
            cols,
            &[
                "BilledCost",
                "EffectiveCost",
                "BillingCurrency",
                "BillingAccountId",
                "ChargeCategory",
                "ChargePeriodStart",
                "ChargePeriodEnd",
            ]
        );
    }

    #[test]
    fn v14_drops_deprecated_provider_headers() {
        let columns = mandatory_columns(FocusVersion::V1_4, FocusDataset::CostAndUsage);
        assert!(columns.contains(&"ServiceProviderName"));
        assert!(!columns.contains(&"ProviderName"));
        assert!(!columns.contains(&"PublisherName"));
    }

    #[test]
    fn v15_usage_additions_are_conditional() {
        let columns = mandatory_columns(FocusVersion::V1_5, FocusDataset::CostAndUsage);
        assert_eq!(columns.len(), 21);
        assert_eq!(
            columns,
            mandatory_columns(FocusVersion::V1_4, FocusDataset::CostAndUsage)
        );
    }

    #[test]
    fn sku_price_checks_preview_headers_not_usage_or_conditional_columns() {
        let headers = "ChargeCategory,ContractId,PricingCurrency,PricingCurrencyCategory,PricingServiceName,\
                       PricingUnit,ServiceProviderName,SkuId,SkuPriceCreated,SkuPriceDescription,\
                       SkuPriceEffectiveEnd,SkuPriceEffectiveStart,SkuPriceEligibility,SkuPriceId,\
                       SkuPriceLastUpdated,UnitPrice,UnitPriceType";
        let verdict = check(headers, ConformancePolicy::default());
        assert_eq!(verdict.version_detected, "1.5");
        assert_eq!(verdict.passed, 17);
        assert!(verdict.mandatory_missing.is_empty());

        let missing = check(
            &headers.replace("ContractId,", ""),
            ConformancePolicy::default(),
        );
        assert_eq!(missing.mandatory_missing, ["ContractId"]);
    }

    // ── Scenario 2: clean CSV passes ───────────────────────────────────
    #[test]
    fn clean_cost_and_usage_csv_passes() {
        let verdict = check(&clean_cu_csv(), ConformancePolicy::default());
        assert!(verdict.mandatory_missing.is_empty());
        assert!(verdict.deviations.is_empty());
        assert_eq!(verdict.version_detected, "1.0");
        assert_eq!(verdict.passed, 7);
        assert!(verdict.is_clean());
    }

    // ── Scenario 3: missing ChargePeriodEnd → warn, reported, not blocked
    #[test]
    fn missing_charge_period_end_is_reported_warn_level() {
        let csv = clean_cu_csv().replace("ChargePeriodEnd,", "");
        let verdict = check(&csv, ConformancePolicy::default());
        assert_eq!(
            verdict.mandatory_missing,
            vec!["ChargePeriodEnd".to_string()]
        );
        assert_eq!(verdict.level, "warn");
        assert_eq!(verdict.version_detected, "1.0");
        assert_eq!(verdict.passed, 6);
    }

    // ── Scenario 4: multiple missing → all reported, deterministically ─
    #[test]
    fn multiple_missing_columns_all_reported_sorted() {
        // Remove ChargePeriodEnd, EffectiveCost, ChargeCategory.
        let csv = clean_cu_csv()
            .replace("ChargePeriodEnd,", "")
            .replace("EffectiveCost,", "")
            .replace("ChargeCategory,", "");
        let verdict = check(&csv, ConformancePolicy::default());
        // Sorted (canonical) order, not header order:
        assert_eq!(
            verdict.mandatory_missing,
            vec![
                "ChargeCategory".to_string(),
                "ChargePeriodEnd".to_string(),
                "EffectiveCost".to_string(),
            ]
        );
    }

    // ── Scenario 5: dataset-awareness — CC not flagged for EffectiveCost
    #[test]
    fn contract_commitment_not_flagged_for_missing_effective_cost() {
        // Contract Commitment signature: ContractCommitmentId present, EffectiveCost absent.
        let csv = "ContractCommitmentId,BillingCurrency,BillingAccountId,ChargeCategory,BillingPeriodStart,BillingPeriodEnd\n\
                   RI-123,USD,123456789012,Purchase,2024-01-01 00:00:00,2024-02-01 00:00:00\n";
        let verdict = check(csv, ConformancePolicy::default());
        assert!(
            !verdict
                .mandatory_missing
                .contains(&"EffectiveCost".to_string())
        );
        // The official commitment fields are checked independently.
        assert!(
            verdict
                .mandatory_missing
                .contains(&"ContractId".to_string())
        );
    }

    #[test]
    fn v1_0_still_requires_charge_period_headers() {
        let csv = "BilledCost,EffectiveCost,BillingCurrency,BillingAccountId,ChargeCategory,BillingPeriodStart,BillingPeriodEnd\n10.50,10.50,USD,123,Usage,2024-09-01,2024-10-01\n";
        let verdict = check(csv, ConformancePolicy::default());
        assert_eq!(verdict.version_detected, "1.0");
        assert_eq!(
            verdict.mandatory_missing,
            vec!["ChargePeriodEnd", "ChargePeriodStart"]
        );
        assert_eq!(verdict.passed, 5);
    }

    // ── Scenario 7: bad date format → format deviation, not missing ────
    #[test]
    fn bad_date_in_present_column_is_format_deviation() {
        let owned = clean_cu_csv();
        let mut lines: Vec<String> = owned.lines().map(ToString::to_string).collect();
        // Tamper row 2's ChargePeriodStart value into garbage.
        lines[1] = "AWS,10.50,10.50,USD,123456789012,Usage,not-a-date,2024-09-15 11:00:00,2024-09-01 00:00:00,2024-10-01 00:00:00".to_string();
        let csv = lines.join("\n");
        let verdict = check(&csv, ConformancePolicy::default());
        assert!(verdict.mandatory_missing.is_empty(), "column is present");
        let date_dev = verdict
            .deviations
            .iter()
            .find(|d| d.column == "ChargePeriodStart")
            .expect("a format deviation for ChargePeriodStart");
        assert_eq!(date_dev.kind, "format");
        assert_eq!(date_dev.count, 1);
        assert_eq!(date_dev.sample_value, "not-a-date");
        assert_eq!(verdict.level, "warn");
    }

    // ── Scenario 8: bad numeric → format deviation, NUMERIC validity ───
    #[test]
    fn bad_numeric_in_present_column_is_format_deviation() {
        let owned = clean_cu_csv();
        let mut lines: Vec<String> = owned.lines().map(ToString::to_string).collect();
        // Tamper BilledCost into a non-NUMERIC value (COPY cast rejects it).
        lines[1] = "AWS,abc,10.50,USD,123456789012,Usage,2024-09-15 10:00:00,2024-09-15 11:00:00,2024-09-01 00:00:00,2024-10-01 00:00:00".to_string();
        let csv = lines.join("\n");
        let verdict = check(&csv, ConformancePolicy::default());
        let cost_dev = verdict
            .deviations
            .iter()
            .find(|d| d.column == "BilledCost")
            .expect("a format deviation for BilledCost");
        assert_eq!(cost_dev.kind, "format");
        assert_eq!(cost_dev.sample_value, "abc");
    }

    // ── Scenario 9: applicability — non-applicable rule skipped ────────
    #[test]
    fn non_applicable_mandatory_rule_is_skipped() {
        // EffectiveCost is mandatory for Cost & Usage but NOT for Contract Commitment.
        let cc = "ContractCommitmentId,BillingCurrency,BillingAccountId,ChargeCategory,BillingPeriodStart,BillingPeriodEnd\n\
                  RI-123,USD,123456789012,Purchase,2024-01-01 00:00:00,2024-02-01 00:00:00\n";
        let verdict = check(cc, ConformancePolicy::default());
        // The "EffectiveCost must be present" rule is not applicable to CC → no deviation, no missing.
        assert!(
            !verdict
                .deviations
                .iter()
                .any(|d| d.column == "EffectiveCost")
        );
        assert!(
            !verdict
                .mandatory_missing
                .contains(&"EffectiveCost".to_string())
        );
    }

    // ── Scenario 16: naming guardrail ──────────────────────────────────
    #[test]
    fn no_forbidden_mark_language_in_verdict() {
        let verdict = check(&clean_cu_csv(), ConformancePolicy::default());
        let blob = serde_json::to_string(&verdict).unwrap();
        for forbidden in &["compliance", "certification", "certified"] {
            assert!(
                !blob.to_lowercase().contains(forbidden),
                "conformance block must not contain '{forbidden}'"
            );
        }
        assert!(blob.contains("conformance") || blob.contains("level"));
    }

    #[test]
    fn strict_policy_reports_strict_level() {
        let csv = clean_cu_csv().replace("ChargePeriodEnd,", "");
        let verdict = check(&csv, ConformancePolicy::Strict);
        assert_eq!(verdict.level, "strict");
        assert_eq!(
            verdict.mandatory_missing,
            vec!["ChargePeriodEnd".to_string()]
        );
    }

    #[test]
    fn date_format_accepts_postgres_timestamptz_strings() {
        // The happy-path data uses this format — it must NOT flag.
        assert!(parse_focused_datetime("2024-09-01 00:00:00"));
        assert!(parse_focused_datetime("2024-09-01 00:00:00+00:00"));
        assert!(parse_focused_datetime("2024-09-15T10:00:00Z"));
        assert!(parse_focused_datetime("2024-09-01"));
        assert!(!parse_focused_datetime("not-a-date"));
        assert!(!parse_focused_datetime("2024-13-99"));
    }

    #[test]
    fn only_loadable_decimals_and_missing_amounts_pass_the_csv_boundary() {
        let csv = "BilledCost,ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd\n";
        for (text, skipped) in [
            ("10.50", 0),
            ("100", 0),
            ("-5.00", 0),
            ("", 0),
            ("NULL", 0),
            ("abc", 1),
            ("\"1,234.56\"", 1),
            ("1_000", 1),
            (".-1", 1),
            ("1e-16384", 1),
        ] {
            let input = format!("{csv}{text},AWS,a,USD,2024-01-01,2024-02-01\n");
            assert_eq!(
                validate_csv(&input).unwrap().rows_skipped,
                skipped,
                "{text}"
            );
        }
    }

    // ── Scenario 10: column-count consistency (original task item 3) ────
    #[test]
    fn ragged_row_field_count_mismatch_is_column_count_deviation() {
        // Header has 7 columns; the data row has 6 (missing trailing field).
        let csv = "BilledCost,EffectiveCost,BillingCurrency,BillingAccountId,ChargeCategory,ChargePeriodStart,ChargePeriodEnd\n\
                   10.50,10.50,USD,123456789012,Usage,2024-09-15 10:00:00\n";
        let verdict = check(csv, ConformancePolicy::default());
        let count_dev = verdict
            .deviations
            .iter()
            .find(|d| d.kind == "column_count")
            .expect("a column_count deviation");
        assert_eq!(count_dev.count, 1);
        assert_eq!(count_dev.sample_row, 1);
        assert!(count_dev.sample_value.contains("6 fields"));
        assert!(count_dev.sample_value.contains("expected 7"));
        assert_eq!(verdict.deviations.len(), 1, "ragged rows skip field checks");
    }

    #[test]
    fn consistent_row_count_produces_no_column_count_deviation() {
        let verdict = check(&clean_cu_csv(), ConformancePolicy::default());
        assert!(
            !verdict.deviations.iter().any(|d| d.kind == "column_count"),
            "clean CSV must not flag column count"
        );
    }

    #[test]
    fn multiple_ragged_rows_aggregate_into_one_column_count_deviation() {
        // 9-column header; both data rows have 8 fields.
        let csv = "BilledCost,EffectiveCost,BillingCurrency,BillingAccountId,ChargeCategory,ChargePeriodStart,ChargePeriodEnd,BillingPeriodStart,BillingPeriodEnd\n\
                   10.50,10.50,USD,123456789012,Usage,2024-09-15 10:00:00,2024-09-15 11:00:00,2024-09-01 00:00:00\n\
                   20.00,20.00,USD,123456789012,Usage,2024-09-16 10:00:00,2024-09-16 11:00:00,2024-09-02 00:00:00\n";
        let verdict = check(csv, ConformancePolicy::default());
        let count_dev = verdict
            .deviations
            .iter()
            .find(|d| d.kind == "column_count")
            .expect("a column_count deviation");
        assert_eq!(count_dev.count, 2, "both ragged rows counted");
        assert_eq!(count_dev.sample_row, 1, "first offending row sampled");
    }

    // ───────────────────────────────────────────────────────────────────
    // Tier-2 validate_csv (dry-run): folds the semantic validator into the
    // conformance orchestrator. Pure logic — no DB.
    // ───────────────────────────────────────────────────────────────────

    /// A parseable C&U baseline row (`parse_focus_csv` requires `ProviderName` etc.).
    /// `ChargePeriodEnd` is deliberately NOT the last column so it can be
    /// cleanly removed for the missing-mandatory test.
    fn cu_csv_with(row_overrides: &str) -> String {
        // Base row: C&U with the checked baseline with ProviderName + all mandatory cols.
        let row = if row_overrides.is_empty() {
            "AWS,USD,123456789012,Usage,Usage-Based,2024-09-15 10:00:00,2024-09-15 11:00:00,10.50,10.50,2024-09-01 00:00:00,2024-10-01 00:00:00"
        } else {
            row_overrides
        };
        format!(
            "ProviderName,BillingCurrency,BillingAccountId,ChargeCategory,ChargeFrequency,ChargePeriodStart,ChargePeriodEnd,BilledCost,EffectiveCost,BillingPeriodStart,BillingPeriodEnd\n{row}\n"
        )
    }

    #[test]
    fn validate_csv_clean_input_is_valid_no_warnings() {
        let csv = cu_csv_with("");
        let report = validate_csv(&csv).expect("valid CSV validates");
        assert!(report.valid, "clean input must be valid");
        assert!(report.warnings.is_empty(), "no semantic warnings");
        assert!(report.conformance.is_clean());
        assert_eq!(report.focus_version, "1.0");
        assert_eq!(report.rows_total, 1);
        assert_eq!(report.rows_valid, 1);
        assert_eq!(report.rows_skipped, 0);
    }

    #[test]
    fn validate_csv_missing_mandatory_column_is_not_valid() {
        // A C&U header without the mandatory ChargePeriodEnd column.
        let csv = "ProviderName,BillingCurrency,BillingAccountId,ChargeCategory,ChargeFrequency,ChargePeriodStart,BilledCost,EffectiveCost,BillingPeriodStart,BillingPeriodEnd\n\
                   AWS,USD,123456789012,Usage,Usage-Based,2024-09-15 10:00:00,10.50,10.50,2024-09-01 00:00:00,2024-10-01 00:00:00\n";
        let report = validate_csv(csv).expect("parses");
        assert!(!report.valid, "missing mandatory column → not valid");
        assert_eq!(
            report.conformance.mandatory_missing,
            vec!["ChargePeriodEnd".to_string()]
        );
    }

    #[test]
    fn validate_csv_negative_effective_cost_is_a_warning_not_an_error() {
        // Negative cost is valid-but-unusual: a Tier-2 warning, not a structural
        // error. The batch stays `valid`.
        let bad_row = "AWS,USD,123456789012,Refund,Usage-Based,2024-09-15 10:00:00,2024-09-15 11:00:00,-5.00,-5.00,2024-09-01 00:00:00,2024-10-01 00:00:00";
        let csv = cu_csv_with(bad_row);
        let report = validate_csv(&csv).expect("parses");
        assert!(
            report.valid,
            "negative cost is advisory, the row still loads"
        );
        let neg = report
            .warnings
            .iter()
            .find(|w| w.rule == "negative_cost")
            .expect("a negative_cost warning");
        assert!(neg.message.contains("-5"));
    }

    #[test]
    fn validate_csv_unparseable_date_is_a_structural_error() {
        // ChargePeriodStart = "not-a-date": the Tier-1 check flags it as a
        // format deviation (a structural error). The lenient Rust parser turns
        // the bad optional date into NULL, so the row still parses — the
        // *deviation* is the actionable signal, surfaced here as a format error.
        let bad_row = "AWS,USD,123456789012,Usage,Usage-Based,not-a-date,2024-09-15 11:00:00,10.50,10.50,2024-09-01 00:00:00,2024-10-01 00:00:00";
        let csv = cu_csv_with(bad_row);
        let report = validate_csv(&csv).expect("parses");
        assert!(!report.valid, "unparseable date → structural error");
        assert!(
            report
                .conformance
                .deviations
                .iter()
                .any(|d| d.column == "ChargePeriodStart" && d.kind == "format"),
            "ChargePeriodStart flagged as a format deviation"
        );
    }

    #[test]
    fn several_issues_in_one_row_count_as_one_rejection() {
        let mut csv = cu_csv_with("");
        csv.push_str(
            "AWS,USD,123,Usage,Usage-Based,bad-start,bad-end,10,10,2024-09-01,2024-10-01\n",
        );
        csv.push_str(
            "AWS,USD,123,Usage,Usage-Based,2024-09-15,2024-09-16,10,10,2024-09-01,2024-10-01\n",
        );
        let report = validate_csv(&csv).unwrap();
        assert_eq!(report.rows_total, 3);
        assert_eq!(report.rows_valid, 2);
        assert_eq!(report.rows_skipped, 1);
        assert_eq!(report.conformance.deviations.len(), 2);
        assert!(
            report
                .conformance
                .deviations
                .iter()
                .all(|d| d.sample_row == 2)
        );
    }

    #[test]
    fn malformed_tags_are_not_loadable() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,Tags\nAWS,123,USD,2024-09-01,2024-10-01,Usage,1.00,not-json\n";
        let report = validate_csv(csv).expect("CSV should validate");
        assert!(!report.valid);
        assert!(
            report
                .conformance
                .deviations
                .iter()
                .any(|d| d.column == "Tags" && d.kind == "format")
        );
    }

    #[test]
    fn missing_required_timestamps_are_not_loadable() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\nAWS,123,USD,,,Usage,1.00\n";
        let report = validate_csv(csv).expect("CSV should validate");
        assert!(!report.valid);
        assert_eq!(report.rows_skipped, 1);
        assert!(
            report
                .conformance
                .deviations
                .iter()
                .any(|d| d.column == "BillingPeriodStart")
        );
    }

    #[test]
    fn quoted_multiline_field_counts_one_data_record() {
        let csv = r#"ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ChargeDescription,BilledCost,ChargePeriodStart,ChargePeriodEnd
AWS,123,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.00,"line one
line two",1.00,2024-09-15,2024-09-16
"#;
        let report = validate_csv(csv).expect("CSV should validate");
        assert_eq!(report.rows_total, 1);
        assert_eq!(report.rows_valid, 1);
        assert!(report.valid, "{report:?}");
        assert!(
            !report
                .conformance
                .deviations
                .iter()
                .any(|d| d.kind == "column_count")
        );
    }

    #[test]
    fn validate_csv_report_serializes_without_forbidden_mark_language() {
        let csv = cu_csv_with("");
        let report = validate_csv(&csv).unwrap();
        let blob = serde_json::to_string(&report).unwrap();
        for forbidden in &["compliance", "certification", "certified"] {
            assert!(
                !blob.to_lowercase().contains(forbidden),
                "report must not contain '{forbidden}'"
            );
        }
    }
}

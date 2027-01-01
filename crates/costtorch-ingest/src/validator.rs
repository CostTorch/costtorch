//! Check semantic relationships in parsed FOCUS records.
//!
//! These checks return warnings. They do not reject records.
//!
//! # Validation rules
//!
//! | Rule | Category | What It Checks |
//! |------|----------|----------------|
//! | `EffectiveCost` amortization | cost semantics | Covered charges should have amortized `EffectiveCost` |
//! | `BilledCost` pricing adjustments | cost semantics | `BilledCost` should reflect pricing adjustments |
//! | `ContractApplied` JSON schema | schema format | Must be a JSON Object (not array/primitive) |
//! | Numeric precision | data quality | Cost values should not exceed reasonable precision |
//! | `PricingCurrencyEffectiveCost` consistency | multi-currency | Must equal `PricingCurrency`-denominated `EffectiveCost` |
//! | `CommitmentProgramEligibilityDetails` schema | schema format | Must be a JSON Object with `CommitmentPrograms` array |
//! | Negative cost warning | data quality | Negative `BilledCost`/`EffectiveCost` is valid but unusual |
//! | Charge period ordering | data quality | `ChargePeriodStart` must precede `ChargePeriodEnd` |

use bigdecimal::{BigDecimal, Signed, Zero};
use costtorch_core::FocusRecord;
use serde_json::Value;
use std::fmt;

/// A non-blocking validation warning emitted during ingestion.
///
/// A warning identifies a possible source-data problem without rejecting it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationWarning {
    /// Row number in the source CSV (1-indexed, 0 = not row-specific).
    pub row: usize,
    /// The rule that triggered this warning.
    pub rule: ValidationRule,
    /// Human-readable description of the issue.
    pub message: String,
}

/// Which validation rule triggered the warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValidationRule {
    /// `EffectiveCost` amortization: covered charges should reflect amortization.
    EffectiveCostAmortization,
    /// `BilledCost` pricing adjustment: billed cost seems inconsistent with other cost fields.
    BilledCostPricingAdjustment,
    /// `ContractApplied` must be a JSON Object (not array, string, number, etc.).
    ContractAppliedSchema,
    /// Numeric precision: cost values exceed reasonable precision.
    NumericPrecision,
    /// `PricingCurrencyEffectiveCost` must be consistent with pricing currency.
    PricingCurrencyConsistency,
    /// `CommitmentProgramEligibilityDetails` must be a JSON Object with specific structure.
    CommitmentEligibilitySchema,
    /// Negative cost value detected (valid but unusual).
    NegativeCost,
    /// `ChargePeriodStart` must be within `BillingPeriodStart`/`End`.
    ChargePeriodInRange,
    /// `ChargePeriodStart` must be earlier than `ChargePeriodEnd`.
    ChargePeriodOrdering,
}

impl fmt::Display for ValidationRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EffectiveCostAmortization => write!(f, "effective_cost_amortization"),
            Self::BilledCostPricingAdjustment => write!(f, "billed_cost_pricing_adjustment"),
            Self::ContractAppliedSchema => write!(f, "contract_applied_schema"),
            Self::NumericPrecision => write!(f, "numeric_precision"),
            Self::PricingCurrencyConsistency => write!(f, "pricing_currency_consistency"),
            Self::CommitmentEligibilitySchema => write!(f, "commitment_eligibility_schema"),
            Self::NegativeCost => write!(f, "negative_cost"),
            Self::ChargePeriodInRange => write!(f, "charge_period_in_range"),
            Self::ChargePeriodOrdering => write!(f, "charge_period_ordering"),
        }
    }
}

impl fmt::Display for ValidationWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.row > 0 {
            write!(f, "[row {}] {}: {}", self.row, self.rule, self.message)
        } else {
            write!(f, "{}: {}", self.rule, self.message)
        }
    }
}

struct RowWarnings {
    row: usize,
    warnings: Vec<ValidationWarning>,
}

/// Validate one [`FocusRecord`] and return its warnings.
///
/// `row` is the one-based source CSV row for diagnostic messages.
pub fn validate_record(record: &FocusRecord, row: usize) -> Vec<ValidationWarning> {
    let mut checks = RowWarnings {
        row,
        warnings: Vec::new(),
    };
    checks.check_effective_cost_amortization(record);
    checks.check_billed_cost_pricing(record);
    checks.check_contract_applied_schema(record);
    checks.check_numeric_precision(record);
    checks.check_pricing_currency_consistency(record);
    checks.check_commitment_eligibility_schema(record);
    checks.check_negative_costs(record);
    checks.check_charge_period_in_range(record);
    checks.check_charge_period_ordering(record);
    checks.warnings
}

// ─────────────────────────────────────────────────────────────────────────────
// Validation checks
// ─────────────────────────────────────────────────────────────────────────────

impl RowWarnings {
    fn warn(&mut self, rule: ValidationRule, message: String) {
        self.warnings.push(ValidationWarning {
            row: self.row,
            rule,
            message,
        });
    }

    /// FOCUS 1.4: If a commitment discount is applied (`CommitmentDiscountId` present),
    /// `EffectiveCost` should reflect amortization (typically 0 for usage covered by RI/SP,
    /// or the amortized hourly rate). If `BilledCost` > 0 but `EffectiveCost` is 0 and there's
    /// no commitment, that's suspicious.
    fn check_effective_cost_amortization(&mut self, record: &FocusRecord) {
        let (Some(effective), Some(billed)) = (&record.effective_cost, &record.billed_cost) else {
            return;
        };
        let message = match &record.commitment_discount_id {
            Some(id) if effective == billed && effective.is_positive() => format!(
                "EffectiveCost ({effective}) equals BilledCost for a covered charge \
                 with CommitmentDiscountId '{id}' — EffectiveCost should reflect amortization"
            ),
            None if record.contract_applied.is_none()
                && effective.is_zero()
                && billed.is_positive() =>
            {
                format!(
                    "EffectiveCost is 0 but BilledCost is {billed} with no commitment applied \
                     — this may indicate missing CommitmentDiscountId or ContractApplied"
                )
            }
            _ => return,
        };
        self.warn(ValidationRule::EffectiveCostAmortization, message);
    }

    /// FOCUS 1.4: `BilledCost` includes all pricing adjustments (discounts, credits, etc.).
    /// If `BilledCost` > `ListCost`, that's unusual (normally `BilledCost` ≤ `ListCost` after discounts).
    fn check_billed_cost_pricing(&mut self, record: &FocusRecord) {
        if let (Some(billed), Some(list)) = (&record.billed_cost, &record.list_cost)
            && billed > list
            && list.is_positive()
        {
            self.warn(
                ValidationRule::BilledCostPricingAdjustment,
                format!(
                    "BilledCost ({billed}) exceeds ListCost ({list}) — \
                     normally BilledCost ≤ ListCost after pricing adjustments"
                ),
            );
        }
    }

    /// FOCUS 1.4: `ContractApplied` must be a JSON Object (JSON Object Schema format).
    /// JSON null is also accepted. Arrays, strings, numbers, and booleans are invalid.
    fn check_contract_applied_schema(&mut self, record: &FocusRecord) {
        let Some(value) = &record.contract_applied else {
            return;
        };
        let description = match value {
            Value::Object(_) | Value::Null => return,
            Value::Array(arr) => format!("array ({} elements)", arr.len()),
            Value::String(text) => {
                let end = text.floor_char_boundary(50);
                let suffix = if end < text.len() { "..." } else { "" };
                format!("string '{}{suffix}'", &text[..end])
            }
            Value::Number(n) => format!("number ({n})"),
            Value::Bool(b) => format!("boolean ({b})"),
        };
        self.warn(
            ValidationRule::ContractAppliedSchema,
            format!(
                "ContractApplied is a JSON {description} — \
                 FOCUS 1.4 requires a JSON Object Schema format"
            ),
        );
    }

    /// Check cost values for unreasonable precision (> 10 decimal places).
    fn check_numeric_precision(&mut self, record: &FocusRecord) {
        let cost_fields: &[(&str, Option<&BigDecimal>)] = &[
            ("EffectiveCost", record.effective_cost.as_ref()),
            ("BilledCost", record.billed_cost.as_ref()),
            ("ListCost", record.list_cost.as_ref()),
            ("ContractedCost", record.contracted_cost.as_ref()),
            ("PublicOnDemandCost", record.public_on_demand_cost.as_ref()),
            (
                "PricingCurrencyEffectiveCost",
                record.pricing_currency_effective_cost.as_ref(),
            ),
        ];

        for (field_name, value) in cost_fields {
            let Some(value) = value else { continue };
            let s = value.to_string();
            if let Some((_, fraction)) = s.split_once('.')
                && fraction.len() > 10
            {
                let decimal_places = fraction.len();
                self.warn(
                    ValidationRule::NumericPrecision,
                    format!(
                        "{field_name} has {decimal_places} decimal places ({s}) — \
                         FOCUS recommends no more than 10 decimal places"
                    ),
                );
            }
        }
    }

    /// FOCUS 1.4: `PricingCurrencyEffectiveCost` must equal the `PricingCurrency`-denominated
    /// `EffectiveCost`. If `PricingCurrency` is set but `PricingCurrencyEffectiveCost` is not,
    /// or vice versa, that's inconsistent.
    fn check_pricing_currency_consistency(&mut self, record: &FocusRecord) {
        let message = match (
            &record.pricing_currency,
            &record.pricing_currency_effective_cost,
        ) {
            (Some(currency), None) => format!(
                "PricingCurrency is '{currency}' but PricingCurrencyEffectiveCost is missing \
                 — FOCUS 1.4 requires both to be set together"
            ),
            (None, Some(_)) => {
                "PricingCurrencyEffectiveCost is set but PricingCurrency is missing \
                 — FOCUS 1.4 requires both to be set together"
                    .to_string()
            }
            _ => return,
        };
        self.warn(ValidationRule::PricingCurrencyConsistency, message);
    }

    /// FOCUS 1.4: `CommitmentProgramEligibilityDetails` must be a JSON Object
    /// containing a "`CommitmentPrograms`" array with objects that have a "`ProgramType`" key.
    fn check_commitment_eligibility_schema(&mut self, record: &FocusRecord) {
        let Some(details) = &record.commitment_program_eligibility_details else {
            return;
        };
        let rule = ValidationRule::CommitmentEligibilitySchema;
        let Value::Object(object) = details else {
            return self.warn(
                rule,
                format!(
                    "CommitmentProgramEligibilityDetails is a {} — \
                     FOCUS 1.4 requires a JSON Object",
                    json_type_name(details)
                ),
            );
        };
        let Some(programs) = object.get("CommitmentPrograms") else {
            return self.warn(
                rule,
                "CommitmentProgramEligibilityDetails missing \
                 'CommitmentPrograms' key — FOCUS 1.4 requires this field"
                    .to_string(),
            );
        };
        let Value::Array(programs) = programs else {
            return self.warn(
                rule,
                format!(
                    "CommitmentPrograms is a {} — FOCUS 1.4 requires it to be a JSON array",
                    json_type_name(programs)
                ),
            );
        };
        for (i, item) in programs.iter().enumerate() {
            let message = match item {
                Value::Object(program) if program.contains_key("ProgramType") => continue,
                Value::Object(_) => format!(
                    "CommitmentPrograms[{i}] missing 'ProgramType' key \
                     — FOCUS 1.4 requires each program to have a ProgramType"
                ),
                _ => format!(
                    "CommitmentPrograms[{i}] is not a JSON object — \
                     FOCUS 1.4 requires each program to be a JSON object"
                ),
            };
            self.warn(rule, message);
        }
    }

    /// Check for negative cost values — valid but unusual (credits, refunds, corrections).
    fn check_negative_costs(&mut self, record: &FocusRecord) {
        for (name, cost) in [
            ("BilledCost", &record.billed_cost),
            ("EffectiveCost", &record.effective_cost),
        ] {
            if let Some(value) = cost
                && value.is_negative()
            {
                self.warn(
                    ValidationRule::NegativeCost,
                    format!(
                        "{name} is negative ({value}) — \
                         valid for credits/refunds but unusual. \
                         ChargeCategory='{}'",
                        record.charge_category.as_deref().unwrap_or("unknown")
                    ),
                );
            }
        }
    }

    /// FOCUS 1.4: `ChargePeriodStart`/`End` should fall within `BillingPeriodStart`/`End`.
    fn check_charge_period_in_range(&mut self, record: &FocusRecord) {
        if let Some(charge_start) = &record.charge_period_start
            && *charge_start < record.billing_period_start
        {
            self.warn(
                ValidationRule::ChargePeriodInRange,
                format!(
                    "ChargePeriodStart ({}) is before BillingPeriodStart ({}) \
                     — charge period should be within the billing period",
                    charge_start.format("%Y-%m-%d"),
                    record.billing_period_start.format("%Y-%m-%d")
                ),
            );
        }

        if let Some(charge_end) = &record.charge_period_end
            && *charge_end > record.billing_period_end
        {
            self.warn(
                ValidationRule::ChargePeriodInRange,
                format!(
                    "ChargePeriodEnd ({}) is after BillingPeriodEnd ({}) \
                     — charge period should be within the billing period",
                    charge_end.format("%Y-%m-%d"),
                    record.billing_period_end.format("%Y-%m-%d")
                ),
            );
        }
    }

    /// FOCUS charge periods must have a positive duration.
    fn check_charge_period_ordering(&mut self, record: &FocusRecord) {
        if let (Some(charge_start), Some(charge_end)) =
            (&record.charge_period_start, &record.charge_period_end)
            && charge_start >= charge_end
        {
            self.warn(ValidationRule::ChargePeriodOrdering, format!(
                "ChargePeriodStart ({charge_start}) must be earlier than ChargePeriodEnd ({charge_end})"
            ));
        }
    }
}

/// Return a human-readable JSON type name for error messages.
const fn json_type_name(val: &Value) -> &'static str {
    match val {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use std::collections::HashMap;

    fn warning_for(
        record: &FocusRecord,
        row: usize,
        rule: ValidationRule,
    ) -> Option<ValidationWarning> {
        validate_record(record, row)
            .into_iter()
            .find(|w| w.rule == rule)
    }

    /// Create a minimal valid `FocusRecord` for testing.
    fn base_record() -> FocusRecord {
        FocusRecord {
            provider_name: "AWS".to_string(),
            billing_account_id: "123456789012".to_string(),
            billing_account_name: None,
            billing_period_start: Utc.with_ymd_and_hms(2024, 9, 1, 0, 0, 0).unwrap(),
            billing_period_end: Utc.with_ymd_and_hms(2024, 10, 1, 0, 0, 0).unwrap(),
            billing_currency: "USD".to_string(),
            billing_period_type: None,
            billing_account_type: None,
            service_name: Some("EC2".to_string()),
            service_category: Some("Compute".to_string()),
            service_sub_category: None,
            sku_id: Some("SKU-123".to_string()),
            sku_price_id: None,
            resource_id: Some("i-abc123".to_string()),
            resource_name: None,
            resource_type: None,
            region_id: Some("us-east-1".to_string()),
            region_name: None,
            availability_zone: None,
            charge_category: Some("Usage".to_string()),
            charge_class: None,
            charge_description: None,
            charge_frequency: Some("Usage-Based".to_string()),
            charge_period_start: Some(Utc.with_ymd_and_hms(2024, 9, 15, 10, 0, 0).unwrap()),
            charge_period_end: Some(Utc.with_ymd_and_hms(2024, 9, 15, 11, 0, 0).unwrap()),
            pricing_category: None,
            pricing_quantity: None,
            pricing_unit: None,
            pricing_currency: None,
            pricing_currency_effective_cost: None,
            contracted_cost: None,
            contracted_unit_price: None,
            effective_cost: Some(BigDecimal::from(100)),
            effective_unit_price: None,
            list_cost: Some(BigDecimal::from(120)),
            list_unit_price: None,
            billed_cost: Some(BigDecimal::from(110)),
            public_on_demand_cost: None,
            public_on_demand_unit_price: None,
            consumed_quantity: None,
            consumed_unit: None,
            commitment_discount_id: None,
            commitment_discount_name: None,
            commitment_discount_type: None,
            commitment_discount_category: None,
            commitment_discount_status: None,
            commitment_discount_quantity: None,
            commitment_discount_unit: None,
            capacity_reservation_id: None,
            capacity_reservation_name: None,
            capacity_reservation_status: None,
            invoice_issuer_name: None,
            publisher_name: None,
            host_provider_name: None,
            invoice_id: None,
            sub_account_id: None,
            sub_account_name: None,
            allocated_resource_id: None,
            allocated_resource_name: None,
            allocated_service_name: None,
            allocated_method_id: None,
            allocated_tags: None,
            allocated_method_details: None,
            contract_applied: None,
            commitment_program_eligibility_details: None,
            invoice_detail_id: None,
            principal_id: None,
            credential_id: None,
            requester_details: None,
            focus_id: None,
            tags: HashMap::new(),
            extended_attributes: Value::Null,
        }
    }

    // ── Clean record produces no warnings ──────────────────────────

    #[test]
    fn test_clean_record_no_warnings() {
        let record = base_record();
        let warnings = validate_record(&record, 1);
        assert!(
            warnings.is_empty(),
            "Clean record should produce no warnings, got: {warnings:?}"
        );
    }

    // ── EffectiveCost amortization ──────────────────────────────────

    #[test]
    fn test_effective_cost_equals_billed_with_commitment() {
        let mut record = base_record();
        record.commitment_discount_id = Some("RI-123".to_string());
        record.effective_cost = Some(BigDecimal::from(110));
        record.billed_cost = Some(BigDecimal::from(110));

        let w = warning_for(&record, 5, ValidationRule::EffectiveCostAmortization).unwrap();
        assert_eq!(w.row, 5);
        assert!(w.message.contains("RI-123"));
        assert!(w.message.contains("amortization"));
    }

    #[test]
    fn test_effective_cost_different_from_billed_with_commitment_ok() {
        let mut record = base_record();
        record.commitment_discount_id = Some("RI-123".to_string());
        record.effective_cost = Some(BigDecimal::from(0));
        record.billed_cost = Some(BigDecimal::from(110));

        assert!(
            warning_for(&record, 1, ValidationRule::EffectiveCostAmortization).is_none(),
            "Amortized EffectiveCost with commitment is OK"
        );
    }

    #[test]
    fn test_zero_effective_cost_positive_billed_no_commitment() {
        let mut record = base_record();
        record.effective_cost = Some(BigDecimal::from(0));
        record.billed_cost = Some(BigDecimal::from(50));

        let w = warning_for(&record, 3, ValidationRule::EffectiveCostAmortization).unwrap();
        assert_eq!(w.row, 3);
        assert!(w.message.contains("no commitment"));
    }

    #[test]
    fn test_zero_effective_cost_positive_billed_with_contract_ok() {
        let mut record = base_record();
        record.effective_cost = Some(BigDecimal::from(0));
        record.billed_cost = Some(BigDecimal::from(50));
        record.contract_applied = Some(serde_json::json!({"CommitmentId": "SP-1"}));

        assert!(
            warning_for(&record, 1, ValidationRule::EffectiveCostAmortization).is_none(),
            "Zero EffectiveCost with contract applied is OK"
        );
    }

    // ── BilledCost pricing adjustment ───────────────────────────────

    #[test]
    fn test_billed_cost_exceeds_list_cost() {
        let mut record = base_record();
        record.billed_cost = Some(BigDecimal::from(200));
        record.list_cost = Some(BigDecimal::from(100));

        let w = warning_for(&record, 1, ValidationRule::BilledCostPricingAdjustment).unwrap();
        assert_eq!(w.row, 1);
        assert!(w.message.contains("200"));
        assert!(w.message.contains("100"));
    }

    #[test]
    fn test_billed_cost_less_than_list_cost_ok() {
        let mut record = base_record();
        record.billed_cost = Some(BigDecimal::from(80));
        record.list_cost = Some(BigDecimal::from(100));

        assert!(
            warning_for(&record, 1, ValidationRule::BilledCostPricingAdjustment).is_none(),
            "BilledCost < ListCost is normal"
        );
    }

    #[test]
    fn test_billed_cost_equals_list_cost_ok() {
        let mut record = base_record();
        record.billed_cost = Some(BigDecimal::from(100));
        record.list_cost = Some(BigDecimal::from(100));

        assert!(
            warning_for(&record, 1, ValidationRule::BilledCostPricingAdjustment).is_none(),
            "BilledCost == ListCost is OK"
        );
    }

    // ── ContractApplied schema ──────────────────────────────────────

    #[test]
    fn test_contract_applied_json_object_ok() {
        let mut record = base_record();
        record.contract_applied = Some(serde_json::json!({
            "CommitmentId": "RI-123",
            "CoverageAmount": 50
        }));

        assert!(
            warning_for(&record, 1, ValidationRule::ContractAppliedSchema).is_none(),
            "JSON object is valid for ContractApplied"
        );
    }

    #[test]
    fn test_contract_applied_null_ok() {
        let mut record = base_record();
        record.contract_applied = Some(Value::Null);

        assert!(
            warning_for(&record, 1, ValidationRule::ContractAppliedSchema).is_none(),
            "Null ContractApplied is acceptable"
        );
    }

    #[test]
    fn test_contract_applied_json_array_warns() {
        let mut record = base_record();
        record.contract_applied = Some(serde_json::json!([{"id": "RI-1"}]));

        let w = warning_for(&record, 1, ValidationRule::ContractAppliedSchema).unwrap();
        assert_eq!(w.row, 1);
        assert!(w.message.contains("array"));
    }

    #[test]
    fn test_contract_applied_string_warns() {
        let mut record = base_record();
        record.contract_applied = Some(Value::String("RI-123".to_string()));

        assert!(warning_for(&record, 1, ValidationRule::ContractAppliedSchema).is_some());
    }

    #[test]
    fn contract_applied_preview_respects_utf8_boundaries() {
        let mut record = base_record();
        let prefix = "a".repeat(49);
        record.contract_applied = Some(Value::String(format!("{prefix}🚀")));
        let warning = warning_for(&record, 7, ValidationRule::ContractAppliedSchema).unwrap();
        assert!(warning.message.contains(&format!("'{prefix}...'")));
    }

    #[test]
    fn test_contract_applied_number_warns() {
        let mut record = base_record();
        record.contract_applied = Some(serde_json::json!(42));

        assert!(warning_for(&record, 1, ValidationRule::ContractAppliedSchema).is_some());
    }

    #[test]
    fn test_contract_applied_boolean_warns() {
        let mut record = base_record();
        record.contract_applied = Some(Value::Bool(true));

        assert!(warning_for(&record, 1, ValidationRule::ContractAppliedSchema).is_some());
    }

    // ── Numeric precision ───────────────────────────────────────────

    #[test]
    fn test_reasonable_precision_ok() {
        let mut record = base_record();
        record.effective_cost = Some("100.1234567890".parse().unwrap()); // 10 decimal places

        assert!(
            warning_for(&record, 1, ValidationRule::NumericPrecision).is_none(),
            "10 decimal places is OK"
        );
    }

    #[test]
    fn test_excessive_precision_warns() {
        let mut record = base_record();
        record.effective_cost = Some("100.1234567890123".parse().unwrap()); // 13 decimal places

        let w = warning_for(&record, 1, ValidationRule::NumericPrecision).unwrap();
        assert_eq!(w.row, 1);
        assert!(w.message.contains("EffectiveCost"));
        assert!(w.message.contains("13"));
    }

    #[test]
    fn test_integer_cost_ok() {
        let mut record = base_record();
        record.billed_cost = Some(BigDecimal::from(100));

        assert!(
            warning_for(&record, 1, ValidationRule::NumericPrecision).is_none(),
            "Integer cost is OK"
        );
    }

    #[test]
    fn test_multiple_fields_with_excessive_precision() {
        let mut record = base_record();
        record.effective_cost = Some("1.1234567890123".parse().unwrap());
        record.billed_cost = Some("2.1234567890123".parse().unwrap());
        record.list_cost = Some("3.1234567890123".parse().unwrap());

        assert_eq!(
            validate_record(&record, 1)
                .into_iter()
                .filter(|w| w.rule == ValidationRule::NumericPrecision)
                .count(),
            3,
            "Each field should produce a separate warning"
        );
    }

    // ── PricingCurrency consistency ─────────────────────────────────

    #[test]
    fn test_pricing_currency_both_set_ok() {
        let mut record = base_record();
        record.pricing_currency = Some("USD".to_string());
        record.pricing_currency_effective_cost = Some(BigDecimal::from(100));

        assert!(
            warning_for(&record, 1, ValidationRule::PricingCurrencyConsistency).is_none(),
            "Both set is consistent"
        );
    }

    #[test]
    fn test_pricing_currency_without_cost_warns() {
        let mut record = base_record();
        record.pricing_currency = Some("EUR".to_string());
        record.pricing_currency_effective_cost = None;

        let w = warning_for(&record, 1, ValidationRule::PricingCurrencyConsistency).unwrap();
        assert_eq!(w.row, 1);
        assert!(w.message.contains("EUR"));
    }

    #[test]
    fn test_pricing_cost_without_currency_warns() {
        let mut record = base_record();
        record.pricing_currency = None;
        record.pricing_currency_effective_cost = Some(BigDecimal::from(100));

        assert!(warning_for(&record, 1, ValidationRule::PricingCurrencyConsistency).is_some());
    }

    #[test]
    fn test_neither_set_ok() {
        let record = base_record();

        assert!(
            warning_for(&record, 1, ValidationRule::PricingCurrencyConsistency).is_none(),
            "Neither set is consistent"
        );
    }

    // ── CommitmentProgramEligibilityDetails schema ──────────────────

    #[test]
    fn test_valid_commitment_eligibility_ok() {
        let mut record = base_record();
        record.commitment_program_eligibility_details = Some(serde_json::json!({
            "CommitmentPrograms": [
                {"ProgramType": "Reserved Instance", "EligibleAmount": 100},
                {"ProgramType": "Savings Plan", "EligibleAmount": 50}
            ]
        }));

        assert!(warning_for(&record, 1, ValidationRule::CommitmentEligibilitySchema).is_none());
    }

    #[test]
    fn test_commitment_eligibility_missing_programs_key() {
        let mut record = base_record();
        record.commitment_program_eligibility_details = Some(serde_json::json!({
            "Foo": "bar"
        }));

        let w = warning_for(&record, 1, ValidationRule::CommitmentEligibilitySchema).unwrap();
        assert_eq!(w.row, 1);
        assert!(w.message.contains("CommitmentPrograms"));
    }

    #[test]
    fn test_commitment_eligibility_programs_not_array() {
        let mut record = base_record();
        record.commitment_program_eligibility_details = Some(serde_json::json!({
            "CommitmentPrograms": "not-an-array"
        }));

        assert!(warning_for(&record, 1, ValidationRule::CommitmentEligibilitySchema).is_some());
    }

    #[test]
    fn test_commitment_eligibility_program_missing_type() {
        let mut record = base_record();
        record.commitment_program_eligibility_details = Some(serde_json::json!({
            "CommitmentPrograms": [
                {"EligibleAmount": 100}  // missing ProgramType
            ]
        }));

        let w = warning_for(&record, 1, ValidationRule::CommitmentEligibilitySchema).unwrap();
        assert_eq!(w.row, 1);
        assert!(w.message.contains("ProgramType"));
    }

    #[test]
    fn test_commitment_eligibility_program_not_object() {
        let mut record = base_record();
        record.commitment_program_eligibility_details = Some(serde_json::json!({
            "CommitmentPrograms": ["not-an-object"]
        }));

        assert!(warning_for(&record, 1, ValidationRule::CommitmentEligibilitySchema).is_some());
    }

    #[test]
    fn test_commitment_eligibility_array_instead_of_object() {
        let mut record = base_record();
        record.commitment_program_eligibility_details =
            Some(serde_json::json!([{"ProgramType": "RI"}]));

        assert!(warning_for(&record, 1, ValidationRule::CommitmentEligibilitySchema).is_some());
    }

    #[test]
    fn test_commitment_eligibility_none_ok() {
        let record = base_record();

        assert!(
            warning_for(&record, 1, ValidationRule::CommitmentEligibilitySchema).is_none(),
            "None is valid — field is optional"
        );
    }

    // ── Negative costs ──────────────────────────────────────────────

    #[test]
    fn test_negative_billed_cost_warns() {
        let mut record = base_record();
        record.billed_cost = Some(BigDecimal::from(-50));
        record.charge_category = Some("Credit".to_string());

        let w = warning_for(&record, 1, ValidationRule::NegativeCost).unwrap();
        assert_eq!(w.row, 1);
        assert!(w.message.contains("-50"));
        assert!(w.message.contains("Credit"));
    }

    #[test]
    fn test_negative_effective_cost_warns() {
        let mut record = base_record();
        record.effective_cost = Some(BigDecimal::from(-25));
        record.charge_category = Some("Refund".to_string());

        assert!(warning_for(&record, 1, ValidationRule::NegativeCost).is_some());
    }

    #[test]
    fn test_positive_costs_ok() {
        let mut record = base_record();
        record.billed_cost = Some(BigDecimal::from(100));
        record.effective_cost = Some(BigDecimal::from(90));

        assert!(
            warning_for(&record, 1, ValidationRule::NegativeCost).is_none(),
            "Positive costs should not warn"
        );
    }

    #[test]
    fn test_zero_costs_ok() {
        let mut record = base_record();
        record.billed_cost = Some(BigDecimal::from(0));
        record.effective_cost = Some(BigDecimal::from(0));

        assert!(
            warning_for(&record, 1, ValidationRule::NegativeCost).is_none(),
            "Zero costs should not warn"
        );
    }

    // ── ChargePeriod within BillingPeriod ───────────────────────────

    #[test]
    fn test_charge_period_within_billing_period_ok() {
        let mut record = base_record();
        record.charge_period_start = Some(Utc.with_ymd_and_hms(2024, 9, 15, 10, 0, 0).unwrap());
        record.charge_period_end = Some(Utc.with_ymd_and_hms(2024, 9, 15, 11, 0, 0).unwrap());

        assert!(warning_for(&record, 1, ValidationRule::ChargePeriodInRange).is_none());
    }

    #[test]
    fn test_charge_period_before_billing_period_warns() {
        let mut record = base_record();
        record.charge_period_start = Some(Utc.with_ymd_and_hms(2024, 8, 15, 10, 0, 0).unwrap());

        let w = warning_for(&record, 1, ValidationRule::ChargePeriodInRange).unwrap();
        assert_eq!(w.row, 1);
        assert!(w.message.contains("2024-08-15"));
    }

    #[test]
    fn test_charge_period_after_billing_period_warns() {
        let mut record = base_record();
        record.charge_period_end = Some(Utc.with_ymd_and_hms(2024, 11, 1, 0, 0, 0).unwrap());

        assert!(warning_for(&record, 1, ValidationRule::ChargePeriodInRange).is_some());
    }

    #[test]
    fn test_charge_period_at_billing_period_boundary_ok() {
        let mut record = base_record();
        record.charge_period_start = Some(Utc.with_ymd_and_hms(2024, 9, 1, 0, 0, 0).unwrap());
        record.charge_period_end = Some(Utc.with_ymd_and_hms(2024, 10, 1, 0, 0, 0).unwrap());

        assert!(
            warning_for(&record, 1, ValidationRule::ChargePeriodInRange).is_none(),
            "Exact boundaries should be OK"
        );
    }

    #[test]
    fn test_charge_period_end_before_start_warns() {
        let mut record = base_record();
        record.charge_period_start = Some(Utc.with_ymd_and_hms(2024, 9, 15, 11, 0, 0).unwrap());
        record.charge_period_end = Some(Utc.with_ymd_and_hms(2024, 9, 15, 10, 0, 0).unwrap());

        assert!(warning_for(&record, 1, ValidationRule::ChargePeriodOrdering).is_some());
    }

    #[test]
    fn test_zero_length_charge_period_warns() {
        let mut record = base_record();
        let timestamp = Utc.with_ymd_and_hms(2024, 9, 15, 10, 0, 0).unwrap();
        record.charge_period_start = Some(timestamp);
        record.charge_period_end = Some(timestamp);

        assert!(warning_for(&record, 1, ValidationRule::ChargePeriodOrdering).is_some());
    }

    // ── Warning display ─────────────────────────────────────────────

    #[test]
    fn test_warning_display_with_row() {
        let w = ValidationWarning {
            row: 5,
            rule: ValidationRule::NegativeCost,
            message: "BilledCost is negative (-50)".to_string(),
        };
        assert_eq!(
            w.to_string(),
            "[row 5] negative_cost: BilledCost is negative (-50)"
        );
    }

    #[test]
    fn test_warning_display_without_row() {
        let w = ValidationWarning {
            row: 0,
            rule: ValidationRule::NumericPrecision,
            message: "Too many decimal places".to_string(),
        };
        assert_eq!(w.to_string(), "numeric_precision: Too many decimal places");
    }

    #[test]
    fn test_rule_display() {
        assert_eq!(
            ValidationRule::EffectiveCostAmortization.to_string(),
            "effective_cost_amortization"
        );
        assert_eq!(
            ValidationRule::BilledCostPricingAdjustment.to_string(),
            "billed_cost_pricing_adjustment"
        );
        assert_eq!(
            ValidationRule::ContractAppliedSchema.to_string(),
            "contract_applied_schema"
        );
        assert_eq!(
            ValidationRule::NumericPrecision.to_string(),
            "numeric_precision"
        );
        assert_eq!(
            ValidationRule::PricingCurrencyConsistency.to_string(),
            "pricing_currency_consistency"
        );
        assert_eq!(
            ValidationRule::CommitmentEligibilitySchema.to_string(),
            "commitment_eligibility_schema"
        );
        assert_eq!(ValidationRule::NegativeCost.to_string(), "negative_cost");
        assert_eq!(
            ValidationRule::ChargePeriodInRange.to_string(),
            "charge_period_in_range"
        );
        assert_eq!(
            ValidationRule::ChargePeriodOrdering.to_string(),
            "charge_period_ordering"
        );
    }
}

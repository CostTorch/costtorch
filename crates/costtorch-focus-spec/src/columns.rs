//! Canonical FOCUS column-type classifications shared across validators and ingestion.

/// FOCUS columns whose values must parse as a date/timestamp.
pub const DATETIME_COLUMNS: &[&str] = &[
    "BillingPeriodStart",
    "BillingPeriodEnd",
    "ChargePeriodStart",
    "ChargePeriodEnd",
    "BillingPeriodCreated",
    "BillingPeriodLastUpdated",
    "InvoiceDetailCreated",
    "InvoiceDetailLastUpdated",
    "InvoiceIssueDate",
    "PaymentDueDate",
    "ContractCommitmentCreated",
    "ContractCommitmentLastUpdated",
    "ContractCommitmentPeriodStart",
    "ContractCommitmentPeriodEnd",
    "ContractPeriodStart",
    "ContractPeriodEnd",
    "SkuPriceCreated",
    "SkuPriceLastUpdated",
    "SkuPriceEffectiveStart",
    "SkuPriceEffectiveEnd",
];

/// FOCUS columns whose values must parse as a `NUMERIC` (money/quantity).
/// Validated via `BigDecimal` parsing — never `f64`.
pub const NUMERIC_COLUMNS: &[&str] = &[
    "PricingQuantity",
    "PricingCurrencyEffectiveCost",
    "PricingCurrencyContractedUnitPrice",
    "PricingCurrencyListUnitPrice",
    "ContractedCost",
    "ContractedUnitPrice",
    "EffectiveCost",
    "EffectiveUnitPrice",
    "ListCost",
    "ListUnitPrice",
    "BilledCost",
    "PublicOnDemandCost",
    "PublicOnDemandUnitPrice",
    "ConsumedQuantity",
    "CommitmentDiscountQuantity",
    "PaymentCurrencyBilledCost",
    "ContractCommitmentCost",
    "ContractCommitmentQuantity",
    "CommitmentCost",
    "CommitmentQuantity",
    "ContractCommitmentDiscountPercentage",
    "ContractCommitmentPaymentUpfrontPercentage",
    "PricingCurrencyContractCommitmentCost",
    "UnitPrice",
    "QuantityTierMinimum",
    "QuantityTierMaximum",
];

/// FOCUS columns containing JSON objects or (for `RequesterDetails`) an array.
pub const JSON_COLUMNS: &[&str] = &[
    "Tags",
    "AllocatedTags",
    "AllocatedMethodDetails",
    "ContractApplied",
    "CommitmentProgramEligibilityDetails",
    "SkuPriceDetails",
    "ContractCommitmentApplicability",
    "SkuPriceEligibility",
    "RequesterDetails",
];

/// Expected top-level shape for a non-null structured column.
#[must_use]
pub fn matches_json_shape(column: &str, value: &serde_json::Value) -> bool {
    if column == "RequesterDetails" {
        value.is_array()
    } else {
        value.is_object()
    }
}

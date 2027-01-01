//! FOCUS record types, dataset detection, and version detection.
//!
//! [`FocusRecord`] is the parse and validation model for Cost and Usage data.
//! The ingestion pipeline persists CSV data through dataset-specific SQL
//! transformations.
//!
//! # Version support
//!
//! The parser accepts FOCUS columns from versions 1.0 through 1.5. Headers give
//! a minimum model-version hint, not a declared version or proof of conformance.
//! Optional columns become `None` when they are absent.
//!
//! | Version | Key Additions |
//! |---------|--------------|
//! | 1.0 | Core columns (ProviderName, BillingAccountId, EffectiveCost, etc.) |
//! | 1.1 | CapacityReservationId/Status, CommitmentDiscountQuantity/Unit, SkuMeter/PriceDetails |
//! | 1.2 | BillingAccountType, SubAccountType, PricingCurrency*, InvoiceId |
//! | 1.3 | ServiceProviderName, HostProviderName, Allocated*, ContractApplied, Contract Commitment dataset |
//! | 1.4 | CommitmentProgramEligibilityDetails, InvoiceDetailId, Billing Period and Invoice Detail datasets |
//! | 1.5 | AllocatedServiceName, PrincipalId, CredentialId, RequesterDetails, SKU Price preview |

use bigdecimal::BigDecimal;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::fmt::Write;

/// FOCUS specification version.
///
/// Header inference uses the introduction version of recognized columns. It
/// cannot establish a producer's declared version or semantic conformance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FocusVersion {
    /// FOCUS 1.0 — original specification
    V1_0,
    /// FOCUS 1.1 — capacity reservations, commitment quantities, SKU details
    V1_1,
    /// FOCUS 1.2 — account types, pricing currencies, invoice identifiers
    V1_2,
    /// FOCUS 1.3 — participating providers, split allocation, contract commitments
    V1_3,
    /// FOCUS 1.4 — commitment eligibility, invoice details, billing period dataset
    V1_4,
    /// FOCUS 1.5 — allocated services, requester identity, SKU Price preview
    V1_5,
}

impl fmt::Display for FocusVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V1_0 => write!(f, "1.0"),
            Self::V1_1 => write!(f, "1.1"),
            Self::V1_2 => write!(f, "1.2"),
            Self::V1_3 => write!(f, "1.3"),
            Self::V1_4 => write!(f, "1.4"),
            Self::V1_5 => write!(f, "1.5"),
        }
    }
}

impl FocusVersion {
    /// Infer the minimum FOCUS model version indicated by recognized headers.
    ///
    /// Each recognized header contributes its introduction version. Common
    /// columns such as `ChargePeriodStart` and `SkuPriceId` already existed in
    /// 1.0. Legacy nonstandard fields do not raise the hint. Absent newer
    /// columns fall back to 1.0; this is neither a declaration nor certification.
    ///
    /// Source: <https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/tree/v1.5/specification/datasets>.
    #[must_use]
    pub fn detect_from_headers<S: AsRef<str>>(headers: &[S]) -> Self {
        headers
            .iter()
            .map(|header| match header.as_ref() {
                "AllocatedServiceName" | "CredentialId" | "PrincipalId" | "RequesterDetails" => {
                    Self::V1_5
                }
                "PricingCurrencyCategory"
                | "PricingRegionId"
                | "PricingServiceName"
                | "PurchaseDurationType"
                | "PurchasePaymentModel"
                | "QuantityTierMaximum"
                | "QuantityTierMinimum"
                | "SkuPriceCreated"
                | "SkuPriceDescription"
                | "SkuPriceEffectiveEnd"
                | "SkuPriceEffectiveStart"
                | "SkuPriceEligibility"
                | "SkuPriceLastUpdated"
                | "UnitPrice"
                | "UnitPriceType"
                    if !has_usage_scope(headers) =>
                {
                    Self::V1_5
                }
                "CommitmentProgramEligibilityDetails"
                | "InvoiceDetailId"
                | "BillingPeriodStatus"
                | "BillingPeriodCreated"
                | "BillingPeriodLastUpdated"
                | "InvoiceDetailGrain"
                | "InvoiceDetailCreated"
                | "InvoiceDetailLastUpdated"
                | "ContractCommitmentCreated"
                | "ContractCommitmentLastUpdated"
                | "ContractCommitmentApplicability" => Self::V1_4,
                "ServiceProviderName"
                | "HostProviderName"
                | "AllocatedMethodId"
                | "AllocatedMethodDetails"
                | "AllocatedResourceId"
                | "AllocatedResourceName"
                | "AllocatedTags"
                | "ContractApplied"
                | "ContractCommitmentId"
                | "ContractCommitmentCost"
                | "ContractCommitmentCategory"
                | "ContractCommitmentDescription"
                | "ContractCommitmentPeriodEnd"
                | "ContractCommitmentPeriodStart"
                | "ContractCommitmentQuantity"
                | "ContractCommitmentType"
                | "ContractCommitmentUnit"
                | "ContractId"
                | "ContractPeriodEnd"
                | "ContractPeriodStart" => Self::V1_3,
                "BillingAccountType"
                | "SubAccountType"
                | "PricingCurrency"
                | "PricingCurrencyContractedUnitPrice"
                | "PricingCurrencyEffectiveCost"
                | "PricingCurrencyListUnitPrice"
                | "InvoiceId" => Self::V1_2,
                "CapacityReservationId"
                | "CapacityReservationStatus"
                | "CommitmentDiscountQuantity"
                | "CommitmentDiscountUnit"
                | "ServiceSubcategory"
                | "SkuMeter"
                | "SkuPriceDetails" => Self::V1_1,
                _ => Self::V1_0,
            })
            .max()
            .unwrap_or(Self::V1_0)
    }
}

// Pricing names were previously allowed as extensions on billing exports.
// Neither their interpretation nor the dataset may change for those files.
fn has_usage_scope<S: AsRef<str>>(headers: &[S]) -> bool {
    headers.iter().any(|h| {
        matches!(
            h.as_ref(),
            "BillingPeriodStart" | "BillingPeriodEnd" | "BilledCost" | "EffectiveCost"
        )
    })
}

/// The type of FOCUS dataset contained in a CSV file.
///
/// FOCUS 1.5 defines five datasets, including the SKU Price preview.
/// The dataset type is detected from the column headers present.
///
/// | Dataset | Distinguishing Header |
/// |---------|----------------------|
/// | Billing Period | `BillingPeriodStatus` |
/// | Invoice Detail | `InvoiceDetailGrain` |
/// | Contract Commitment | `ContractCommitmentId` present AND `EffectiveCost` absent |
/// | SKU Price | `SkuPriceEffectiveStart`, `UnitPriceType`, or other SKU Price metadata |
/// | Cost & Usage | default (has `EffectiveCost` or no special headers) |
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FocusDataset {
    /// Cost & Usage — the default dataset. Has `EffectiveCost`.
    CostAndUsage,
    /// Billing Period — has `BillingPeriodStatus`.
    BillingPeriod,
    /// Invoice Detail — has `InvoiceDetailGrain`.
    InvoiceDetail,
    /// Contract Commitment — has `ContractCommitmentId` but NOT `EffectiveCost`.
    ContractCommitment,
    /// SKU Price — preview catalog of service provider rates.
    SkuPrice,
}

impl fmt::Display for FocusDataset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CostAndUsage => write!(f, "cost_and_usage"),
            Self::BillingPeriod => write!(f, "billing_period"),
            Self::InvoiceDetail => write!(f, "invoice_detail"),
            Self::ContractCommitment => write!(f, "contract_commitment"),
            Self::SkuPrice => write!(f, "sku_price"),
        }
    }
}

impl FocusDataset {
    /// Detect the FOCUS dataset type from column headers.
    ///
    /// Detection order (checked in order, most specific first):
    /// 1. If `BillingPeriodStatus` is present → Billing Period
    /// 2. If `InvoiceDetailGrain` is present → Invoice Detail
    /// 3. If `ContractCommitmentId` is present AND `EffectiveCost` is absent → Contract Commitment
    /// 4. SKU Price metadata without usage or billing scope → SKU Price
    /// 5. Otherwise → Cost & Usage (default)
    ///
    /// The `ContractCommitmentId` check requires the absence of `EffectiveCost`
    /// because Cost & Usage rows can have commitment-related columns.
    /// `SkuPriceId` and `SkuPriceDetails` also appear in older Cost & Usage files.
    #[must_use]
    pub fn detect_from_headers<S: AsRef<str>>(headers: &[S]) -> Self {
        let has = |name: &str| headers.iter().any(|header| header.as_ref() == name);
        if has("BillingPeriodStatus") {
            Self::BillingPeriod
        } else if has("InvoiceDetailGrain") {
            Self::InvoiceDetail
        } else if has("ContractCommitmentId") && !has("EffectiveCost") {
            Self::ContractCommitment
        } else if !has_usage_scope(headers)
            && headers.iter().any(|header| {
                matches!(
                    header.as_ref(),
                    "SkuPriceCreated"
                        | "SkuPriceDescription"
                        | "SkuPriceEffectiveEnd"
                        | "SkuPriceEffectiveStart"
                        | "SkuPriceEligibility"
                        | "SkuPriceLastUpdated"
                        | "UnitPriceType"
                )
            })
        {
            Self::SkuPrice
        } else {
            Self::CostAndUsage
        }
    }

    /// Return the staging table name for this dataset.
    #[must_use]
    pub const fn staging_table(&self) -> &'static str {
        match self {
            Self::CostAndUsage => "staging_raw",
            Self::BillingPeriod => "staging_billing_periods",
            Self::InvoiceDetail => "staging_invoice_details",
            Self::ContractCommitment => "staging_contract_commitments",
            Self::SkuPrice => "staging_sku_prices",
        }
    }

    /// Return the production table name for this dataset.
    #[must_use]
    pub const fn production_table(&self) -> &'static str {
        match self {
            Self::CostAndUsage => "cost_lines",
            Self::BillingPeriod => "billing_periods",
            Self::InvoiceDetail => "invoice_details",
            Self::ContractCommitment => "contract_commitments",
            Self::SkuPrice => "sku_prices",
        }
    }
}

/// A single cost/usage line item normalized to FOCUS 1.0+.
///
/// Fields come from the input data. The parse model has no provider-specific
/// field mapping.
///
/// Fields are grouped by FOCUS section. Fields added in newer versions
/// are annotated with `// since 1.x`.
///
/// This type is a parse model for CSV parsing, validation, and JSON
/// serialization. The ingestion SQL implements database persistence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FocusRecord {
    // ── Provider ──────────────────────────────────────────
    /// Service provider from `ServiceProviderName`, with legacy `ProviderName` fallback.
    pub provider_name: String,

    // ── Billing ───────────────────────────────────────────
    /// Unique identifier of the billing account.
    pub billing_account_id: String,
    /// Human-readable name of the billing account.
    #[serde(default)]
    pub billing_account_name: Option<String>,
    /// Start of the billing period for this line item.
    pub billing_period_start: DateTime<Utc>,
    /// End of the billing period for this line item.
    pub billing_period_end: DateTime<Utc>,
    /// Currency code, such as `USD`.
    pub billing_currency: String,
    /// Legacy nonstandard billing-period type retained for existing exports.
    #[serde(default)]
    pub billing_period_type: Option<String>,
    /// Type of billing account, such as `Enterprise` or `Individual`.
    #[serde(default)]
    pub billing_account_type: Option<String>,

    // ── Service ───────────────────────────────────────────
    /// Name of the service, such as `Amazon EC2` or `Compute Engine`.
    #[serde(default)]
    pub service_name: Option<String>,
    /// High-level service category, such as `Compute` or `Storage`.
    #[serde(default)]
    pub service_category: Option<String>,
    /// More specific service sub-category.
    #[serde(default)]
    pub service_sub_category: Option<String>,

    // ── SKU ───────────────────────────────────────────────
    /// Provider-assigned identifier of the stock-keeping unit.
    #[serde(default)]
    pub sku_id: Option<String>,
    /// Provider-assigned identifier of the SKU price.
    #[serde(default)]
    pub sku_price_id: Option<String>,

    // ── Resource ──────────────────────────────────────────
    /// Unique identifier of the resource.
    #[serde(default)]
    pub resource_id: Option<String>,
    /// Human-readable resource name.
    #[serde(default)]
    pub resource_name: Option<String>,
    /// Type of the resource.
    #[serde(default)]
    pub resource_type: Option<String>,

    // ── Location ──────────────────────────────────────────
    /// Cloud region identifier, such as `us-east-1` or `eastus`.
    #[serde(default)]
    pub region_id: Option<String>,
    /// Human-readable region name.
    #[serde(default)]
    pub region_name: Option<String>,
    /// Provider availability zone where the resource ran.
    #[serde(default)]
    pub availability_zone: Option<String>,

    // ── Charge Classification ─────────────────────────────
    /// Category of charge, such as `Usage`, `Purchase`, or `Credit`.
    #[serde(default)]
    pub charge_category: Option<String>,
    /// Class of charge, such as `Correction`.
    #[serde(default)]
    pub charge_class: Option<String>,
    /// Human-readable description of the charge.
    #[serde(default)]
    pub charge_description: Option<String>,
    /// Frequency, such as `Usage-Based`, `Recurring`, or `One-Time`.
    #[serde(default)]
    pub charge_frequency: Option<String>,
    /// Start of the charge period (when the usage occurred).
    #[serde(default)]
    pub charge_period_start: Option<DateTime<Utc>>,
    /// End of the charge period.
    #[serde(default)]
    pub charge_period_end: Option<DateTime<Utc>>,

    // ── Pricing ───────────────────────────────────────────
    /// Pricing model applied to the charge.
    #[serde(default)]
    pub pricing_category: Option<String>,
    /// Quantity used to calculate the charge price.
    #[serde(default)]
    pub pricing_quantity: Option<BigDecimal>,
    /// Unit associated with `pricing_quantity`.
    #[serde(default)]
    pub pricing_unit: Option<String>,
    /// Currency used for pricing. It can differ from the billing currency.
    #[serde(default)]
    pub pricing_currency: Option<String>,
    /// Effective cost in the pricing currency.
    #[serde(default)]
    pub pricing_currency_effective_cost: Option<BigDecimal>,

    // ── Cost Metrics ──────────────────────────────────────
    /// Cost calculated using the contracted unit price.
    #[serde(default)]
    pub contracted_cost: Option<BigDecimal>,
    /// Unit price agreed in the applicable contract.
    #[serde(default)]
    pub contracted_unit_price: Option<BigDecimal>,
    /// Cost allocated to this charge after discounts and applicable amortization.
    #[serde(default)]
    pub effective_cost: Option<BigDecimal>,
    /// Legacy nonstandard effective unit price retained for existing exports.
    #[serde(default)]
    pub effective_unit_price: Option<BigDecimal>,
    /// Cost calculated using the provider's list price.
    #[serde(default)]
    pub list_cost: Option<BigDecimal>,
    /// Provider's published list unit price.
    #[serde(default)]
    pub list_unit_price: Option<BigDecimal>,
    /// Amount billed on the provider invoice.
    #[serde(default)]
    pub billed_cost: Option<BigDecimal>,
    /// Cost at the public on-demand price.
    #[serde(default)]
    pub public_on_demand_cost: Option<BigDecimal>,
    /// Public on-demand unit price.
    #[serde(default)]
    pub public_on_demand_unit_price: Option<BigDecimal>,

    // ── Usage ─────────────────────────────────────────────
    /// Quantity of service consumed.
    #[serde(default)]
    pub consumed_quantity: Option<BigDecimal>,
    /// Unit associated with `consumed_quantity`.
    #[serde(default)]
    pub consumed_unit: Option<String>,

    // ── Commitment Discounts ──────────────────────────────
    /// Provider identifier of the applied commitment discount.
    #[serde(default)]
    pub commitment_discount_id: Option<String>,
    /// Human-readable name of the applied commitment discount.
    #[serde(default)]
    pub commitment_discount_name: Option<String>,
    /// Provider-specific commitment discount type.
    #[serde(default)]
    pub commitment_discount_type: Option<String>,
    /// FOCUS category of the applied commitment discount.
    #[serde(default)]
    pub commitment_discount_category: Option<String>,
    /// Utilization status of the applied commitment discount.
    #[serde(default)]
    pub commitment_discount_status: Option<String>,
    /// Quantity of commitment discount applied. since 1.1
    #[serde(default)]
    pub commitment_discount_quantity: Option<BigDecimal>,
    /// Unit for commitment discount quantity. since 1.1
    #[serde(default)]
    pub commitment_discount_unit: Option<String>,

    // ── Capacity Reservation (since 1.1) ──────────────────
    /// Unique identifier for the capacity reservation. since 1.1
    #[serde(default)]
    pub capacity_reservation_id: Option<String>,
    /// Legacy nonstandard capacity-reservation name retained for existing exports.
    #[serde(default)]
    pub capacity_reservation_name: Option<String>,
    /// Status of the capacity reservation, such as `Utilized` or `Unused`.
    #[serde(default)]
    pub capacity_reservation_status: Option<String>,

    // ── Publisher / Sub-Account / Host / Invoice ───────────
    /// Organization that issued the invoice.
    #[serde(default)]
    pub invoice_issuer_name: Option<String>,
    /// Organization that published the service or SKU.
    #[serde(default)]
    pub publisher_name: Option<String>,
    /// Organization providing the infrastructure or platform hosting the service.
    #[serde(default)]
    pub host_provider_name: Option<String>,
    /// Invoice identifier for reconciliation.
    #[serde(default)]
    pub invoice_id: Option<String>,
    /// Provider-assigned identifier of the subordinate billing account.
    #[serde(default)]
    pub sub_account_id: Option<String>,
    /// Human-readable name of the subordinate billing account.
    #[serde(default)]
    pub sub_account_name: Option<String>,

    // ── Allocation (since 1.3) ─────────────────────────────
    /// Resource ID that received the allocated share of this cost.
    #[serde(default)]
    pub allocated_resource_id: Option<String>,
    /// Human-readable name of the allocated resource.
    #[serde(default)]
    pub allocated_resource_name: Option<String>,
    /// Service that received the allocated share of this cost. Since 1.5.
    #[serde(default)]
    pub allocated_service_name: Option<String>,
    /// Method used to distribute cost, such as `proportional` or `even`.
    #[serde(default)]
    pub allocated_method_id: Option<String>,
    /// Tags from the resource that received the allocated share. since 1.3
    #[serde(default)]
    pub allocated_tags: Option<serde_json::Value>,
    /// Details of the allocation method used. since 1.3
    #[serde(default)]
    pub allocated_method_details: Option<serde_json::Value>,

    // ── Contract (backfilled from 1.3) ───────────────────────
    /// JSON object describing which contract/commitment was applied. since 1.3
    #[serde(default)]
    pub contract_applied: Option<serde_json::Value>,

    // ── Commitment Program Eligibility (since 1.4) ───────────
    /// JSON object identifying commitment programs that could cover this charge. since 1.4
    #[serde(default)]
    pub commitment_program_eligibility_details: Option<serde_json::Value>,

    // ── Invoice Detail Link (since 1.4) ──────────────────────
    /// Invoice-issuer-assigned identifier for an Invoice Detail record. since 1.4
    #[serde(default)]
    pub invoice_detail_id: Option<String>,

    // ── Requester (since 1.5) ──────────────────────────────
    /// Opaque identifier of the principal granted access.
    #[serde(default)]
    pub principal_id: Option<String>,
    /// Opaque identifier of the credential that authenticated the request.
    #[serde(default)]
    pub credential_id: Option<String>,
    /// JSON array describing the requester’s principal and credential.
    #[serde(default)]
    pub requester_details: Option<serde_json::Value>,

    // ── Legacy line item ID ────────────────────────────────
    /// Nonstandard provider-assigned line identifier retained from existing exports.
    #[serde(default)]
    pub focus_id: Option<String>,

    // ── Tags ──────────────────────────────────────────────
    /// Resource tags, preserving JSON scalar types and exact numbers.
    #[serde(default)]
    pub tags: HashMap<String, serde_json::Value>,

    // ── Extended Attributes ───────────────────────────────
    /// Provider-specific fields that don't map to standard FOCUS columns.
    #[serde(default)]
    pub extended_attributes: serde_json::Value,
}

impl FocusRecord {
    /// Legacy in-memory comparison key. This is not a unique identifier:
    /// missing components are empty and values can contain the delimiter.
    /// Ingestion deduplicates using source-row identity, not this string.
    #[must_use]
    pub fn fingerprint_source(&self) -> String {
        let mut key = format!(
            "{}|{}|{}|{}|{}|{}|",
            self.provider_name,
            self.billing_account_id,
            self.resource_id.as_deref().unwrap_or_default(),
            self.sku_id.as_deref().unwrap_or_default(),
            self.charge_category.as_deref().unwrap_or_default(),
            self.billing_period_start.to_rfc3339(),
        );
        if let Some(quantity) = &self.pricing_quantity {
            let _ = write!(key, "{quantity}");
        }
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FocusDataset::{BillingPeriod, ContractCommitment, CostAndUsage, InvoiceDetail, SkuPrice};
    use FocusVersion::{V1_0, V1_1, V1_2, V1_3, V1_4, V1_5};

    #[test]
    fn version_detection_uses_the_newest_header_hint() {
        let cases: &[(&[&str], FocusVersion)] = &[
            (&["ProviderName", "BillingAccountId", "EffectiveCost"], V1_0),
            (&["ProviderName", "PricingCurrency", "EffectiveCost"], V1_2),
            (
                &["ServiceProviderName", "HostProviderName", "EffectiveCost"],
                V1_3,
            ),
            (&["PricingCurrency", "AllocatedMethodId"], V1_3),
            (
                &["ProviderName", "CommitmentProgramEligibilityDetails"],
                V1_4,
            ),
            (&["ProviderName", "InvoiceDetailId"], V1_4),
            (&["RequesterDetails", "InvoiceDetailId"], V1_5),
            (&["SkuPriceId", "SkuId", "PricingUnit"], V1_0),
            (
                &["ContractApplied", "CommitmentProgramEligibilityDetails"],
                V1_4,
            ),
        ];
        for &(headers, expected) in cases {
            assert_eq!(
                FocusVersion::detect_from_headers(headers),
                expected,
                "{headers:?}"
            );
        }
    }

    #[test]
    fn test_version_ordering() {
        assert!(V1_0 < V1_1);
        assert!(V1_1 < V1_2);
        assert!(V1_2 < V1_3);
        assert!(V1_3 < V1_4);
        assert!(V1_4 < V1_5);
    }

    #[test]
    fn test_version_display() {
        assert_eq!(V1_0.to_string(), "1.0");
        assert_eq!(V1_1.to_string(), "1.1");
        assert_eq!(V1_2.to_string(), "1.2");
        assert_eq!(V1_3.to_string(), "1.3");
        assert_eq!(V1_4.to_string(), "1.4");
        assert_eq!(V1_5.to_string(), "1.5");
    }

    #[test]
    fn test_version_charge_periods_and_nonstandard_headers_are_not_newer_hints() {
        let headers = [
            "ProviderName",
            "ChargePeriodStart",
            "ChargePeriodEnd",
            "SkuPriceId",
            "BillingPeriodType",
            "EffectiveUnitPrice",
            "CapacityReservationName",
        ];
        assert_eq!(
            FocusVersion::detect_from_headers(&headers).to_string(),
            "1.0"
        );
    }

    #[test]
    fn test_version_v1_1_header_hints() {
        for column in [
            "CapacityReservationId",
            "CapacityReservationStatus",
            "CommitmentDiscountQuantity",
            "CommitmentDiscountUnit",
            "ServiceSubcategory",
            "SkuMeter",
            "SkuPriceDetails",
        ] {
            assert_eq!(
                FocusVersion::detect_from_headers(&[column]).to_string(),
                "1.1",
                "{column} was introduced in FOCUS 1.1"
            );
        }
    }

    #[test]
    fn test_version_v1_3_dataset_and_allocation_hints() {
        for column in [
            "ServiceProviderName",
            "HostProviderName",
            "AllocatedMethodId",
            "AllocatedMethodDetails",
            "AllocatedResourceId",
            "AllocatedResourceName",
            "AllocatedTags",
            "ContractApplied",
            "ContractCommitmentId",
            "ContractCommitmentCost",
            "ContractPeriodStart",
        ] {
            assert_eq!(
                FocusVersion::detect_from_headers(&[column]),
                V1_3,
                "{column} was introduced in FOCUS 1.3"
            );
        }
    }

    #[test]
    fn test_version_v1_4_auxiliary_dataset_hints() {
        for column in [
            "BillingPeriodStatus",
            "InvoiceDetailGrain",
            "ContractCommitmentCreated",
        ] {
            assert_eq!(
                FocusVersion::detect_from_headers(&[column]),
                V1_4,
                "{column} was introduced in FOCUS 1.4"
            );
        }
    }

    #[test]
    fn v15_hints_cover_new_usage_and_sku_price_headers() {
        for column in [
            "AllocatedServiceName",
            "CredentialId",
            "PrincipalId",
            "RequesterDetails",
            "PricingCurrencyCategory",
            "PricingRegionId",
            "PricingServiceName",
            "PurchaseDurationType",
            "PurchasePaymentModel",
            "QuantityTierMaximum",
            "QuantityTierMinimum",
            "SkuPriceCreated",
            "SkuPriceDescription",
            "SkuPriceEffectiveEnd",
            "SkuPriceEffectiveStart",
            "SkuPriceEligibility",
            "SkuPriceLastUpdated",
            "UnitPrice",
            "UnitPriceType",
        ] {
            assert_eq!(
                FocusVersion::detect_from_headers(&[column]),
                V1_5,
                "{column}"
            );
        }
    }

    // ── FocusDataset detection tests ──────────────────────────

    #[test]
    fn dataset_detection_disambiguates_shared_columns() {
        let cases: &[(&[&str], FocusDataset)] = &[
            (&[], CostAndUsage),
            (
                &["ProviderName", "BillingAccountId", "EffectiveCost"],
                CostAndUsage,
            ),
            (
                &[
                    "BillingPeriodStart",
                    "BillingPeriodEnd",
                    "BillingPeriodStatus",
                ],
                BillingPeriod,
            ),
            (
                &["InvoiceDetailId", "InvoiceDetailGrain", "BilledCost"],
                InvoiceDetail,
            ),
            (
                &["ContractCommitmentId", "BillingAccountId", "CommitmentCost"],
                ContractCommitment,
            ),
            (
                &[
                    "ProviderName",
                    "EffectiveCost",
                    "CommitmentDiscountId",
                    "CommitmentDiscountName",
                ],
                CostAndUsage,
            ),
            (&["ContractCommitmentId", "EffectiveCost"], CostAndUsage),
            (&["SkuPriceId"], CostAndUsage),
            (
                &["SkuPriceId", "SkuPriceDetails", "EffectiveCost"],
                CostAndUsage,
            ),
            (
                &["SkuPriceId", "ContractId", "PricingCurrency"],
                CostAndUsage,
            ),
            (&["SkuPriceEffectiveStart"], SkuPrice),
            (&["UnitPriceType"], SkuPrice),
            (&["SkuPriceId", "SkuPriceEligibility"], SkuPrice),
            (
                &["BillingPeriodStatus", "InvoiceDetailGrain"],
                BillingPeriod,
            ),
            (
                &["InvoiceDetailGrain", "ContractCommitmentId"],
                InvoiceDetail,
            ),
        ];
        for &(headers, expected) in cases {
            assert_eq!(
                FocusDataset::detect_from_headers(headers),
                expected,
                "{headers:?}"
            );
        }
    }

    #[test]
    fn test_dataset_display() {
        assert_eq!(CostAndUsage.to_string(), "cost_and_usage");
        assert_eq!(BillingPeriod.to_string(), "billing_period");
        assert_eq!(InvoiceDetail.to_string(), "invoice_detail");
        assert_eq!(ContractCommitment.to_string(), "contract_commitment");
        assert_eq!(SkuPrice.to_string(), "sku_price");
    }

    #[test]
    fn test_dataset_staging_table() {
        assert_eq!(CostAndUsage.staging_table(), "staging_raw");
        assert_eq!(BillingPeriod.staging_table(), "staging_billing_periods");
        assert_eq!(InvoiceDetail.staging_table(), "staging_invoice_details");
        assert_eq!(SkuPrice.staging_table(), "staging_sku_prices");
        assert_eq!(
            ContractCommitment.staging_table(),
            "staging_contract_commitments"
        );
    }

    #[test]
    fn test_dataset_production_table() {
        assert_eq!(CostAndUsage.production_table(), "cost_lines");
        assert_eq!(BillingPeriod.production_table(), "billing_periods");
        assert_eq!(InvoiceDetail.production_table(), "invoice_details");
        assert_eq!(SkuPrice.production_table(), "sku_prices");
        assert_eq!(
            ContractCommitment.production_table(),
            "contract_commitments"
        );
    }

    #[test]
    fn fingerprint_preserves_component_order_and_empty_fields() {
        let mut record = create_test_record();
        assert_eq!(
            record.fingerprint_source(),
            "AWS|123456789012|i-abcdef|SKU-123|Usage|2026-04-01T00:00:00+00:00|"
        );
        record.resource_id = None;
        record.sku_id = None;
        record.charge_category = None;
        record.pricing_quantity = Some(BigDecimal::from(42));
        assert_eq!(
            record.fingerprint_source(),
            "AWS|123456789012||||2026-04-01T00:00:00+00:00|42"
        );
    }

    #[test]
    fn test_focus_record_serialization_roundtrip() {
        let record = create_test_record();
        let json = serde_json::to_string(&record).unwrap();
        let deserialized: FocusRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.provider_name, record.provider_name);
        assert_eq!(deserialized.billing_account_id, record.billing_account_id);
        assert_eq!(
            deserialized.fingerprint_source(),
            record.fingerprint_source()
        );
    }

    #[test]
    fn deserialization_requires_explicit_billing_currency() {
        let mut value = serde_json::to_value(create_test_record()).unwrap();
        let _ = value.as_object_mut().unwrap().remove("billing_currency");
        assert!(serde_json::from_value::<FocusRecord>(value).is_err());
    }

    fn create_test_record() -> FocusRecord {
        FocusRecord {
            provider_name: "AWS".to_string(),
            billing_account_id: "123456789012".to_string(),
            billing_account_name: Some("Test Account".to_string()),
            billing_period_start: chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 4, 1, 0, 0, 0)
                .unwrap(),
            billing_period_end: chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 5, 1, 0, 0, 0)
                .unwrap(),
            billing_currency: "USD".to_string(),
            billing_period_type: None,
            billing_account_type: None,
            service_name: Some("EC2".to_string()),
            service_category: Some("Compute".to_string()),
            service_sub_category: None,
            sku_id: Some("SKU-123".to_string()),
            sku_price_id: None,
            resource_id: Some("i-abcdef".to_string()),
            resource_name: None,
            resource_type: None,
            region_id: Some("us-east-1".to_string()),
            region_name: None,
            availability_zone: None,
            charge_category: Some("Usage".to_string()),
            charge_class: None,
            charge_description: None,
            charge_frequency: Some("Usage-Based".to_string()),
            charge_period_start: None,
            charge_period_end: None,
            pricing_category: None,
            pricing_quantity: None,
            pricing_unit: None,
            pricing_currency: None,
            pricing_currency_effective_cost: None,
            contracted_cost: None,
            contracted_unit_price: None,
            effective_cost: Some(BigDecimal::from(100)),
            effective_unit_price: None,
            list_cost: None,
            list_unit_price: None,
            billed_cost: None,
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
            extended_attributes: serde_json::Value::Null,
        }
    }
}

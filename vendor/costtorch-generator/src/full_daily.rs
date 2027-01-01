//! Full-scale daily FOCUS files with linked billing, invoices, and commitments.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use bigdecimal::BigDecimal;
use chrono::{DateTime, Days, NaiveDate, NaiveDateTime, SecondsFormat, Utc};

use crate::daily::{self, DailyError, DailyExport, Record, Stream, Table, number, set, value};
use crate::demo::MonthPlan;

/// Version of the full-scale immutable daily billing contract.
pub const GENERATION_VERSION: &str = "garage-daily-v2";

/// Version for new full days. Object paths stay in the original full stream.
pub const PORTFOLIO_VERSION: &str = "garage-daily-v3";

#[derive(Clone, Copy)]
pub(super) enum Layout {
    Original,
    Portfolio,
}

impl Layout {
    pub(super) const fn version(self) -> &'static str {
        match self {
            Self::Original => GENERATION_VERSION,
            Self::Portfolio => PORTFOLIO_VERSION,
        }
    }

    fn templates(self, source: &str) -> Result<Table, DailyError> {
        let mut table = Table::read(source)?;
        if matches!(self, Self::Portfolio) {
            let mut rows = Vec::new();
            for template in table.rows {
                if value(&template, "BillingAccountId")? != AWS_SOURCE {
                    rows.push(template);
                    continue;
                }
                for account in AWS_ACCOUNTS {
                    let mut row = template.clone();
                    set(&mut row, "BillingAccountId", account.to_owned())?;
                    for column in ["ContractId", "ContractCommitmentId"] {
                        if let Some(id) = row.get_mut(column) {
                            *id = format!("{id}-{account}");
                        }
                    }
                    rows.push(row);
                }
            }
            table.rows = rows;
        }
        Ok(table)
    }

    pub(super) fn assign(
        self,
        row: &mut Record,
        tags: &mut serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), DailyError> {
        let account = value(row, "BillingAccountId")?;
        if matches!(self, Self::Portfolio) && account == AWS_SOURCE {
            // The frozen monthly plan rotates through 24 resource slots. Assign
            // whole resources, not percentages of individual charges or credits.
            let resource = value(row, "ResourceName")?;
            let slot = resource
                .rsplit_once('-')
                .and_then(|(_, n)| n.parse::<u8>().ok());
            let (billing, name, sub, environment) = match slot {
                Some(0..=7) => (COMMERCE, "Commerce", "storefront", "production"),
                Some(8..=11) => (PLATFORM, "Platform", "shared", "production"),
                Some(12..=15) => (COMMERCE, "Commerce", "marketplace", "production"),
                Some(16..=19) => (ENGINEERING, "Engineering", "sandbox", "development"),
                Some(20..=23) => (ENGINEERING, "Engineering", "release", "staging"),
                _ => return Err(DailyError::InvalidInput("unknown AWS resource slot")),
            };
            set(row, "BillingAccountId", billing.to_owned())?;
            set(row, "BillingAccountName", name.to_owned())?;
            set(
                row,
                "SubAccountId",
                format!("{billing}-{sub}-{environment}"),
            )?;
            set(row, "SubAccountName", format!("{sub} ({environment})"))?;
            let _ = tags.insert("Environment".to_owned(), environment.into());
            let _ = tags.insert("BusinessUnit".to_owned(), name.into());
        } else {
            set(
                row,
                "BillingAccountName",
                "OwnCost full daily demo".to_owned(),
            )?;
            set(
                row,
                "SubAccountId",
                format!("{}-workload", account_id(&account)),
            )?;
            set(row, "SubAccountName", "Full Daily Workloads".to_owned())?;
        }
        Ok(())
    }
}

const AWS_SOURCE: &str = "AWS-ACCT-1000";
const COMMERCE: &str = "aws-commerce";
const PLATFORM: &str = "aws-platform";
const ENGINEERING: &str = "aws-engineering";
const AWS_ACCOUNTS: [&str; 3] = [COMMERCE, PLATFORM, ENGINEERING];

/// FOCUS datasets in dependency order for the daily publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dataset {
    /// Final billing state for the completed UTC day.
    BillingPeriod,
    /// The day's fulfillment of the synthetic annual commitments.
    ContractCommitment,
    /// Invoices that reconcile exactly to the day's charges.
    InvoiceDetail,
    /// Full-scale daily Cost and Usage records.
    CostAndUsage,
}

impl Dataset {
    /// Canonical FOCUS dataset name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BillingPeriod => "BillingPeriod",
            Self::ContractCommitment => "ContractCommitment",
            Self::InvoiceDetail => "InvoiceDetail",
            Self::CostAndUsage => "CostAndUsage",
        }
    }

    /// Stable filename, ordered so financial links precede their cost records.
    #[must_use]
    pub const fn filename(self) -> &'static str {
        match self {
            Self::BillingPeriod => "01-billing-periods.csv",
            Self::ContractCommitment => "02-contract-commitments.csv",
            Self::InvoiceDetail => "03-invoice-details.csv",
            Self::CostAndUsage => "04-cost-and-usage.csv",
        }
    }
}

/// One immutable file and its exact publication evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyFile {
    /// Dataset encoded by this file.
    pub dataset: Dataset,
    /// CSV bytes, hashes, and exact logical record count.
    pub export: DailyExport,
}

struct Fulfillment {
    amount: BigDecimal,
    discount: BigDecimal,
    regions: BTreeSet<String>,
}

/// Generate four linked files for a completed UTC day at full scale.
///
/// # Errors
/// Rejects unsafe plans, incomplete days, and days without all four datasets.
pub fn generate(
    plan: &MonthPlan,
    date: NaiveDate,
    as_of: DateTime<Utc>,
) -> Result<Vec<DailyFile>, DailyError> {
    let start = date
        .and_hms_opt(0, 0, 0)
        .ok_or(DailyError::InvalidInput("day start overflows"))?
        .and_utc();
    generate_since(plan, date, as_of, start)
}

/// Generate four files from an inclusive cutover without clipping charge rows.
///
/// The first billing period starts at the later of UTC midnight and `start_at`.
/// All amounts and usage quantities come from whole source rows within it.
/// # Errors
/// Rejects unsafe plans, incomplete days, and empty cutover windows.
pub fn generate_since(
    plan: &MonthPlan,
    date: NaiveDate,
    as_of: DateTime<Utc>,
    start_at: DateTime<Utc>,
) -> Result<Vec<DailyFile>, DailyError> {
    generate_day(plan, date, as_of, start_at, Layout::Original)
}

/// Generate new daily exports with stable AWS business and environment ownership.
///
/// # Errors
/// Returns the same validation errors as [`generate_since`] or an unknown resource slot.
pub fn generate_portfolio_since(
    plan: &MonthPlan,
    date: NaiveDate,
    as_of: DateTime<Utc>,
    start_at: DateTime<Utc>,
) -> Result<Vec<DailyFile>, DailyError> {
    generate_day(plan, date, as_of, start_at, Layout::Portfolio)
}

fn generate_day(
    plan: &MonthPlan,
    date: NaiveDate,
    as_of: DateTime<Utc>,
    start_at: DateTime<Utc>,
    layout: Layout,
) -> Result<Vec<DailyFile>, DailyError> {
    let version = layout.version();
    daily::validate(plan, date, as_of, 10_000)?;
    let midnight = date
        .and_hms_opt(0, 0, 0)
        .ok_or(DailyError::InvalidInput("day start overflows"))?
        .and_utc();
    let period_start = midnight.max(start_at);
    let end_date = date
        .succ_opt()
        .ok_or(DailyError::InvalidInput("day end overflows"))?;
    let period_end = end_date
        .and_hms_opt(0, 0, 0)
        .ok_or(DailyError::InvalidInput("day end overflows"))?
        .and_utc();
    if period_start >= period_end {
        return Err(DailyError::NoRows);
    }
    let start = period_start.format("%Y-%m-%d %H:%M:%S%.f").to_string();
    let end = period_end.format("%Y-%m-%d %H:%M:%S").to_string();
    let scope = if period_start == midnight {
        date.to_string()
    } else {
        period_start.format("%Y-%m-%dT%H%M%S%.f").to_string()
    };
    let mut rows = Vec::new();
    let daily::SelectedDay {
        source,
        headers,
        baseline_plan_sha256,
    } = daily::select(
        plan,
        date,
        10_000,
        Stream::Full {
            layout,
            start: &start,
            scope: &scope,
        },
        |_, row| {
            rows.push(row);
            Ok(())
        },
    )?;
    let mut costs = Table { headers, rows };
    for column in [
        "ContractApplied",
        "CommitmentDiscountQuantity",
        "CommitmentDiscountUnit",
    ] {
        costs.headers.push(column.to_owned());
        for row in &mut costs.rows {
            let _ = row.insert(column.to_owned(), String::new());
        }
    }
    let commitment_source = layout.templates(&source.contract_commitments)?;
    let mut commitment_settings = BTreeMap::new();
    for row in &commitment_source.rows {
        let id = value(row, "ContractCommitmentId")?;
        let account = value(row, "BillingAccountId")?;
        let provider_id = crate::demo::provider_id_for_name(&value(row, "ServiceProviderName")?);
        let provider = plan
            .providers
            .iter()
            .find(|provider| Some(provider.provider_id.as_str()) == provider_id)
            .ok_or(DailyError::InvalidInput(
                "source commitment provider is absent",
            ))?;
        let _ = commitment_settings.insert(
            account,
            (
                id,
                provider.commitment_coverage_bps,
                value(row, "ContractId")?,
            ),
        );
    }
    // Coverage is measured within each day. The monthly source's first-N-row
    // coverage would otherwise disappear entirely in the latter half of a month.
    // Round once per provider, before attributing fulfillment to accounts.
    // Rounding up per account would increase coverage when ownership changes.
    let mut eligible_counts = BTreeMap::<String, usize>::new();
    for row in &costs.rows {
        if value(row, "ServiceCategory")? == "Compute" && value(row, "ChargeCategory")? == "Usage" {
            *eligible_counts
                .entry(value(row, "ServiceProviderName")?)
                .or_default() += 1;
        }
    }
    let mut covered_counts = BTreeMap::<String, usize>::new();
    let mut invoice_totals = BTreeMap::<(String, String), BigDecimal>::new();
    let mut commitment_totals = BTreeMap::<String, Fulfillment>::new();
    for row in &mut costs.rows {
        let account = value(row, "BillingAccountId")?;
        let category = value(row, "ChargeCategory")?;
        let amount = number(row, "BilledCost")?;
        *invoice_totals
            .entry((account.clone(), category.clone()))
            .or_default() += &amount;
        for (name, replacement) in [
            ("BillingAccountId", account_id(&account)),
            ("InvoiceId", invoice_id(version, &account, &scope)),
            (
                "InvoiceDetailId",
                detail_id(version, &account, &category, &scope),
            ),
        ] {
            set(row, name, replacement)?;
        }
        let commitment = if value(row, "ServiceCategory")? == "Compute" && category == "Usage" {
            let provider = value(row, "ServiceProviderName")?;
            commitment_settings
                .get(&account)
                .and_then(|(id, coverage, contract)| {
                    let eligible = eligible_counts.get(&provider).copied().unwrap_or(0);
                    let count = covered_counts.entry(provider).or_default();
                    let target =
                        (eligible * usize::try_from(*coverage).unwrap_or(0)).div_ceil(10_000);
                    let applies = *count < target;
                    *count += 1;
                    applies.then_some((id, contract))
                })
        } else {
            None
        };
        if let Some((commitment, contract)) = commitment {
            let discount = price_discount(row)?;
            let fulfillment = commitment_totals
                .entry(commitment.clone())
                .or_insert_with(|| Fulfillment {
                    amount: BigDecimal::default(),
                    discount: discount.clone(),
                    regions: BTreeSet::new(),
                });
            if fulfillment.discount != discount {
                return Err(DailyError::InvalidInput(
                    "daily commitment prices represent multiple discount tiers",
                ));
            }
            let region = value(row, "RegionId")?;
            if region.is_empty() {
                return Err(DailyError::InvalidInput(
                    "daily commitment region is absent",
                ));
            }
            let _ = fulfillment.regions.insert(region);
            fulfillment.amount += &amount;
            set(
                row,
                "CommitmentDiscountId",
                commitment_id(version, commitment, &scope),
            )?;
            set(row, "CommitmentDiscountQuantity", amount.to_string())?;
            set(
                row,
                "CommitmentDiscountUnit",
                value(row, "BillingCurrency")?,
            )?;

            let applied_cost = serde_json::Number::from_str(&amount.to_string())?;
            let application = serde_json::json!({"Elements":[{
                "ContractId": format!("{version}-{contract}"),
                "ContractCommitmentId": commitment_id(version, commitment, &scope),
                "ContractCommitmentAppliedCost": applied_cost,
                "ContractCommitmentAppliedQuantity": null,
                "ContractCommitmentAppliedUnit": null
            }]});
            set(row, "ContractApplied", serde_json::to_string(&application)?)?;
            for (name, replacement) in [
                ("CommitmentDiscountName", "Synthetic daily spend agreement"),
                ("CommitmentDiscountType", "Daily spend commitment"),
                ("CommitmentDiscountCategory", "Spend"),
                ("CommitmentDiscountStatus", "Used"),
                ("PricingCategory", "Committed"),
            ] {
                set(row, name, replacement.to_owned())?;
            }
        }
    }

    let mut billing = Table::read(&source.billing_periods)?;
    for row in &mut billing.rows {
        period(row, &start, &end)?;
        set(row, "BillingPeriodStatus", "Closed".to_owned())?;
        set(row, "BillingPeriodCreated", start.clone())?;
        set(row, "BillingPeriodLastUpdated", end.clone())?;
    }
    let mut invoices = layout.templates(&source.invoice_details)?;
    let mut actual_invoices = Vec::new();
    for mut row in invoices.rows {
        let account = value(&row, "BillingAccountId")?;
        let category = value(&row, "ChargeCategory")?;
        let Some(amount) = invoice_totals.remove(&(account.clone(), category.clone())) else {
            continue;
        };
        period(&mut row, &start, &end)?;
        let due_date = end_date
            .checked_add_days(Days::new(30))
            .ok_or(DailyError::InvalidInput("payment due date overflows"))?;
        for (name, replacement) in [
            ("BillingAccountId", account_id(&account)),
            ("InvoiceId", invoice_id(version, &account, &scope)),
            (
                "InvoiceDetailId",
                detail_id(version, &account, &category, &scope),
            ),
            ("BilledCost", amount.to_string()),
            ("PaymentCurrencyBilledCost", amount.to_string()),
            ("InvoiceDetailCreated", end.clone()),
            ("InvoiceDetailLastUpdated", end.clone()),
            ("InvoiceIssueDate", end.clone()),
            ("PaymentDueDate", format!("{due_date} 00:00:00")),
            (
                "InvoiceDetailDescription",
                format!("Synthetic full daily {category} charges for {date}"),
            ),
            ("PurchaseOrderNumber", format!("{version}-{account}")),
        ] {
            set(&mut row, name, replacement)?;
        }
        actual_invoices.push(row);
    }
    if !invoice_totals.is_empty() {
        return Err(DailyError::InvalidInput(
            "daily charges have no invoice template",
        ));
    }
    invoices.rows = actual_invoices;

    let mut commitments = commitment_source;
    let mut actual_commitments = Vec::new();
    for mut row in commitments.rows {
        let original_id = value(&row, "ContractCommitmentId")?;
        let Some(Fulfillment {
            amount,
            discount,
            regions,
        }) = commitment_totals.remove(&original_id)
        else {
            continue;
        };
        let account = value(&row, "BillingAccountId")?;
        let contract = value(&row, "ContractId")?;
        let applicability = serde_json::json!({
            "IsGlobalScope": false,
            "IsComplexScope": false,
            "Applicability": {"Cost":1,"Usage":0},
            "InclusionOperator":"And",
            "Inclusions":[
                {"Dimension":"BillingAccountId","Operator":"In","Values":[account_id(&account)]},
                {"Dimension":"ServiceCategory","Operator":"In","Values":["Compute"]},
                {"Dimension":"RegionId","Operator":"In","Values":regions}
            ]
        });
        period(&mut row, &start, &end)?;
        for (name, replacement) in [
            ("BillingAccountId", account_id(&account)),
            ("ContractId", format!("{version}-{contract}")),
            (
                "ContractCommitmentId",
                commitment_id(version, &original_id, &scope),
            ),
            ("ContractCommitmentPeriodStart", start.clone()),
            ("ContractCommitmentPeriodEnd", end.clone()),
            ("ChargePeriodStart", start.clone()),
            ("ChargePeriodEnd", end.clone()),
            ("ContractCommitmentCost", amount.to_string()),
            ("PricingCurrencyContractCommitmentCost", amount.to_string()),
            (
                "ContractCommitmentDescription",
                "Synthetic daily spend fulfillment under an annual contract".to_owned(),
            ),
            (
                "ChargeDescription",
                "Synthetic daily compute commitment".to_owned(),
            ),
            ("ContractCommitmentCreated", start.clone()),
            ("ContractCommitmentLastUpdated", end.clone()),
            ("ContractCommitmentFulfillmentInterval", "Daily".to_owned()),
            ("ContractCommitmentPaymentInterval", "Custom".to_owned()),
            ("ContractCommitmentModel", "Discontinuous".to_owned()),
            ("ContractCommitmentBenefitCategory", "Discount".to_owned()),
            ("ContractCommitmentOfferCategory", "Negotiated".to_owned()),
            (
                "ContractCommitmentType",
                "Daily spend commitment".to_owned(),
            ),
            ("ContractCommitmentLifecycleStatus", "Expired".to_owned()),
            ("ContractCommitmentDiscountPercentage", discount.to_string()),
            (
                "ContractCommitmentApplicability",
                serde_json::to_string(&applicability)?,
            ),
        ] {
            set(&mut row, name, replacement)?;
        }
        actual_commitments.push(row);
    }
    if !commitment_totals.is_empty() {
        return Err(DailyError::InvalidInput(
            "daily charges have no commitment template",
        ));
    }
    commitments.rows = actual_commitments;

    [
        (Dataset::BillingPeriod, billing),
        (Dataset::ContractCommitment, commitments),
        (Dataset::InvoiceDetail, invoices),
        (Dataset::CostAndUsage, costs),
    ]
    .into_iter()
    .map(|(dataset, mut table)| {
        for row in &mut table.rows {
            normalize_dates(row)?;
        }
        Ok(DailyFile {
            dataset,
            export: table.export(date, version, &baseline_plan_sha256)?,
        })
    })
    .collect()
}

fn normalize_dates(row: &mut Record) -> Result<(), DailyError> {
    for name in [
        "BillingPeriodStart",
        "BillingPeriodEnd",
        "BillingPeriodCreated",
        "BillingPeriodLastUpdated",
        "ChargePeriodStart",
        "ChargePeriodEnd",
        "InvoiceDetailCreated",
        "InvoiceDetailLastUpdated",
        "InvoiceIssueDate",
        "PaymentDueDate",
        "ContractPeriodStart",
        "ContractPeriodEnd",
        "ContractCommitmentPeriodStart",
        "ContractCommitmentPeriodEnd",
        "ContractCommitmentCreated",
        "ContractCommitmentLastUpdated",
    ] {
        if let Some(cell) = row.get_mut(name).filter(|value| !value.is_empty()) {
            let date = NaiveDateTime::parse_from_str(cell, "%Y-%m-%d %H:%M:%S%.f")
                .map_err(|_| DailyError::InvalidInput("source date is invalid"))?
                .and_utc();
            *cell = date.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        }
    }
    Ok(())
}

fn price_discount(row: &Record) -> Result<BigDecimal, DailyError> {
    let list = bounded_price(row, "ListUnitPrice")?;
    let contracted = bounded_price(row, "ContractedUnitPrice")?;
    if list <= 0 || contracted < 0 || contracted > list {
        return Err(DailyError::InvalidInput(
            "daily commitment prices are zero or inconsistent",
        ));
    }
    let discount = (BigDecimal::from(1) - &contracted / &list).normalized();
    let (coefficient, exponent) = discount.as_bigint_and_exponent();
    if !(-18..=18).contains(&exponent)
        || coefficient.bits() > 128
        || &list * (BigDecimal::from(1) - &discount) != contracted
    {
        return Err(DailyError::InvalidInput(
            "daily commitment discount is not exactly representable",
        ));
    }
    Ok(discount)
}

fn bounded_price(row: &Record, column: &str) -> Result<BigDecimal, DailyError> {
    if value(row, column)?.is_empty() {
        return Err(DailyError::InvalidInput("daily commitment price is absent"));
    }
    let price = number(row, column)?;
    let (coefficient, exponent) = price.as_bigint_and_exponent();
    if !(-18..=18).contains(&exponent) || coefficient.bits() > 128 {
        return Err(DailyError::InvalidInput(
            "daily commitment price exceeds precision bounds",
        ));
    }
    Ok(price)
}

fn period(row: &mut Record, start: &str, end: &str) -> Result<(), DailyError> {
    set(row, "BillingPeriodStart", start.to_owned())?;
    set(row, "BillingPeriodEnd", end.to_owned())
}

fn account_id(original: &str) -> String {
    if AWS_ACCOUNTS.contains(&original) {
        return original.to_owned();
    }
    format!("OWNCOST-DAILY-V2-{original}")
}

fn invoice_id(version: &str, account: &str, scope: &str) -> String {
    format!("{version}-INV-{account}-{scope}")
}

fn detail_id(version: &str, account: &str, category: &str, scope: &str) -> String {
    format!("{version}-DET-{account}-{scope}-{category}")
}

fn commitment_id(version: &str, original: &str, scope: &str) -> String {
    format!("{version}-{original}-{scope}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn priced(list: &str, contracted: &str) -> Record {
        BTreeMap::from([
            ("ListUnitPrice".to_owned(), list.to_owned()),
            ("ContractedUnitPrice".to_owned(), contracted.to_owned()),
        ])
    }

    #[test]
    fn invalid_or_unknown_prices_never_produce_a_fabricated_discount() {
        for (list, contracted) in [
            ("", "0.95"),
            ("1", ""),
            ("0", "0"),
            ("-1", "0"),
            ("1", "-0.1"),
            ("1", "1.01"),
            ("3", "1"),
            ("1e9223372036854775807", "1"),
            ("1", "1e-9223372036854775807"),
            ("1", "NULL"),
        ] {
            assert!(
                price_discount(&priced(list, contracted)).is_err(),
                "{list}/{contracted}"
            );
        }
        assert!(price_discount(&Record::new()).is_err());
    }

    #[test]
    fn price_ratios_are_exact_at_no_discount_full_discount_and_five_percent() {
        for (list, contracted, expected) in [
            ("1", "1", "0"),
            ("1", "0", "1"),
            ("0.096", "0.0912", "0.05"),
        ] {
            assert_eq!(
                price_discount(&priced(list, contracted)).unwrap(),
                BigDecimal::from_str(expected).unwrap()
            );
        }
    }
}

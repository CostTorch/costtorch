//! FOCUS 1.4 dataset generation engine.
//!
//! Generates internally consistent synthetic data across all four FOCUS datasets.
//! Data is coherent: billing accounts, services, regions, and commitment IDs
//! are shared across datasets so that queries joining them produce sensible results.

use std::fmt::Write;
use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, Result};
use bigdecimal::{BigDecimal, RoundingMode, Signed, Zero};
use chrono::{Datelike, NaiveDate, TimeDelta, Utc};
use rand::SeedableRng;
use rand::{Rng, RngExt as _};
use rand_chacha::ChaCha12Rng;

use crate::catalog::{self, Account, BillingPeriod, Provider, ResourceIdStyle, Workload};

/// Configuration for data generation.
#[derive(Debug, Clone)]
pub struct Config {
    pub accounts_per_provider: usize,
    pub months: usize,
    pub start_month: NaiveDate,
    pub services_per_account: usize,
    pub rows_per_service_per_month: usize,
    pub seed: u64,
    pub scenario: Scenario,
    pub anomalies: Vec<Anomaly>,
    /// Optional path to a JSON workload catalog (see `catalog::load_workloads_from_json`)
    pub catalog_path: Option<std::path::PathBuf>,
    /// Provider slugs to include; empty retains the original seeded provider set.
    pub providers: Vec<String>,
}

/// A scenario preset that tunes distributions for a specific narrative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Scenario {
    /// ~10% monthly growth, mild seasonality. Default.
    #[default]
    StartupGrowth,
    /// Flat spend with small noise (<2%). Enterprise with negotiated rates.
    EnterpriseSteady,
    /// Gradual ramp-up then a sharp 3x spike at the 2/3 mark.
    MigrationSpike,
    /// Budget-constrained: spend decays over time (10–20% reduction).
    FinopsOptimization,
}

/// An explicit anomaly to inject into the data at a specific point in time.
#[derive(Debug, Clone)]
pub struct Anomaly {
    /// Month offset from `start_month` (0-indexed) where the anomaly occurs
    pub month_offset: usize,
    /// Multiplier to apply, such as 3.0 for a spike or 0.1 for a drop.
    pub multiplier: BigDecimal,
    /// Optional: restrict anomaly to a specific service category
    pub service_category: Option<String>,
}

impl Anomaly {
    /// Parse from CLI string: "3:compute:3x", "3:3x", or "3:2".
    pub fn parse(spec: &str) -> Result<Self, String> {
        let parts: Vec<&str> = spec.split(':').collect();
        let (month_part, category, mult_part) = match parts.len() {
            3 => (parts[0], Some(parts[1].to_string()), parts[2]),
            2 => (parts[0], None, parts[1]),
            _ => return Err("Format: 'offset:category:3x', 'offset:3x', or 'offset:2'".into()),
        };

        let month_offset = month_part
            .parse::<usize>()
            .map_err(|_| "Invalid month offset".to_string())?;
        let multiplier_text = mult_part.strip_suffix('x').unwrap_or(mult_part);
        let multiplier =
            BigDecimal::from_str(multiplier_text).map_err(|_| "Invalid multiplier".to_string())?;
        if multiplier.is_negative() {
            return Err("Multiplier must be a non-negative number".to_string());
        }
        Ok(Self {
            month_offset,
            multiplier,
            service_category: category,
        })
    }
}

/// Monthly growth/seasonality modifier derived from a scenario.
fn scenario_growth_multiplier(
    scenario: Scenario,
    month_index: usize,
    total_months: usize,
    rng: &mut impl Rng,
) -> BigDecimal {
    let progress = if total_months > 1 {
        BigDecimal::from(u64::try_from(month_index).expect("month index fits in u64"))
            / BigDecimal::from(u64::try_from(total_months - 1).expect("month count fits in u64"))
    } else {
        BigDecimal::zero()
    };
    match scenario {
        Scenario::StartupGrowth => {
            let base = (0..month_index).fold(BigDecimal::from(1_u32), |value, _| {
                value * basis_points(11_000)
            });
            // Weekly seasonality: ~5% variation
            let seasonal = basis_points(rng.random_range(9_700_i64..10_500));
            base * seasonal
        }
        Scenario::EnterpriseSteady => basis_points(rng.random_range(9_850_i64..10_150)),
        Scenario::MigrationSpike => {
            if progress > basis_points(6_600) {
                // Sharp spike in the last third
                BigDecimal::from(1_u32)
                    + BigDecimal::from(2_u32) * (progress - basis_points(6_600))
                        / basis_points(3_400)
            } else {
                // Gradual ramp before migration
                basis_points(8_000) + basis_points(3_000) * progress
            }
        }
        Scenario::FinopsOptimization => {
            // Spend decreases ~15% over the period
            BigDecimal::from(1_u32) - basis_points(1_500) * progress
                + basis_points(rng.random_range(-200_i64..200))
        }
    }
}

/// Compute the total multiplier for a given month (scenario + anomalies).
fn month_multiplier(
    scenario: Scenario,
    anomalies: &[Anomaly],
    month_index: usize,
    total_months: usize,
    service_category: &str,
    rng: &mut impl Rng,
) -> BigDecimal {
    let base = scenario_growth_multiplier(scenario, month_index, total_months, rng);
    let multiplier = anomalies
        .iter()
        .filter(|a| {
            a.month_offset == month_index
                && a.service_category
                    .as_ref()
                    .is_none_or(|category| category.eq_ignore_ascii_case(service_category))
        })
        .fold(BigDecimal::from(1_u32), |value, anomaly| {
            value * &anomaly.multiplier
        });
    base * multiplier
}

fn basis_points(value: i64) -> BigDecimal {
    BigDecimal::from(value) / BigDecimal::from(10_000_u32)
}

/// Generate all four FOCUS 1.4 datasets.
pub fn generate_all(output_dir: &Path, cfg: &Config) -> Result<()> {
    std::fs::create_dir_all(output_dir)
        .with_context(|| format!("failed to create output directory {}", output_dir.display()))?;

    let cost_path = output_dir.join("cost_and_usage.csv");
    let billing_path = output_dir.join("billing_periods.csv");
    let invoice_path = output_dir.join("invoice_details.csv");
    let contract_path = output_dir.join("contract_commitments.csv");

    generate_cost_and_usage(&cost_path, cfg)?;
    generate_billing_periods(&billing_path, cfg)?;
    generate_invoice_details(&invoice_path, cfg)?;
    generate_contract_commitments(&contract_path, cfg)?;

    tracing::info!("✓ All datasets generated in {}", output_dir.display());
    Ok(())
}

struct Output {
    writer: csv::Writer<std::fs::File>,
    rows: usize,
}

impl Output {
    fn write(&mut self, row: Vec<String>) -> Result<()> {
        self.writer.write_record(row)?;
        self.rows += 1;
        Ok(())
    }
}

// Each dataset has an independent seeded stream. Keep provider/account traversal
// and header-only exports identical whether generating one file or all four.
fn write_dataset(
    output: &Path,
    cfg: &Config,
    label: &str,
    seed_offset: u64,
    headers: &[&str],
    write_account: impl Fn(
        &Provider,
        &Account,
        &[BillingPeriod],
        &mut ChaCha12Rng,
        &mut Output,
    ) -> Result<()>,
) -> Result<()> {
    let mut rng = ChaCha12Rng::seed_from_u64(cfg.seed.wrapping_add(seed_offset));
    let providers = catalog::providers_filtered(&cfg.providers)?;
    let periods = catalog::generate_billing_periods(cfg.start_month, cfg.months);
    let mut writer = csv::Writer::from_path(output)
        .with_context(|| format!("failed to create CSV file {}", output.display()))?;
    writer.write_record(headers)?;
    let mut out = Output { writer, rows: 0 };
    for provider in &providers {
        for account in catalog::generate_accounts(provider, cfg.accounts_per_provider, &mut rng) {
            write_account(provider, &account, &periods, &mut rng, &mut out)?;
        }
    }
    out.writer.flush()?;
    tracing::info!("✓ {label}: {} rows → {}", out.rows, output.display());
    Ok(())
}

/// Generate Cost & Usage CSV.
pub fn generate_cost_and_usage(output: &Path, cfg: &Config) -> Result<()> {
    let headers = &[
        "ServiceProviderName",
        "BillingAccountId",
        "BillingAccountName",
        "BillingAccountType",
        "BillingCurrency",
        "BillingPeriodStart",
        "BillingPeriodEnd",
        "BillingPeriodType",
        "ServiceName",
        "ServiceCategory",
        "SkuId",
        "SkuPriceId",
        "ResourceId",
        "ResourceName",
        "ResourceType",
        "RegionId",
        "RegionName",
        "AvailabilityZone",
        "ChargeCategory",
        "ChargeClass",
        "ChargeDescription",
        "ChargeFrequency",
        "ChargePeriodStart",
        "ChargePeriodEnd",
        "PricingCategory",
        "PricingQuantity",
        "PricingUnit",
        "PricingCurrency",
        "PricingCurrencyEffectiveCost",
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
        "ConsumedUnit",
        "CommitmentDiscountId",
        "CommitmentDiscountName",
        "CommitmentDiscountType",
        "CommitmentDiscountCategory",
        "CommitmentDiscountStatus",
        "CommitmentDiscountQuantity",
        "CommitmentDiscountUnit",
        "CapacityReservationId",
        "CapacityReservationName",
        "CapacityReservationStatus",
        "InvoiceIssuerName",
        "PublisherName",
        "HostProviderName",
        "InvoiceId",
        "SubAccountId",
        "SubAccountName",
        "AllocatedResourceId",
        "AllocatedResourceName",
        "AllocatedMethodId",
        "AllocatedTags",
        "AllocatedMethodDetails",
        "ContractApplied",
        "CommitmentProgramEligibilityDetails",
        "InvoiceDetailId",
        "Id",
        "Tags",
    ];

    write_dataset(
        output,
        cfg,
        "Cost & Usage",
        0,
        headers,
        |provider, account, periods, rng, out| {
            // Generate workloads — either from a JSON catalog (if provided)
            // or from the built-in templates
            let workload_count = (cfg.services_per_account / 2).clamp(1, 6);
            let workloads = if let Some(ref catalog_path) = cfg.catalog_path {
                catalog::load_workloads_from_json(catalog_path, provider, workload_count, rng)
                    .with_context(|| format!("invalid --catalog {}", catalog_path.display()))?
            } else {
                catalog::generate_workloads(provider, workload_count, rng)
            };

            for (period_idx, period) in periods.iter().enumerate() {
                let hours_in_month = (period.end - period.start).num_hours();

                for wl in &workloads {
                    for &svc_idx in &wl.service_indices {
                        let svc = &provider.services[svc_idx];
                        for template in &svc.resource_templates {
                            for region in &provider.regions {
                                // Compute month multiplier (scenario + anomalies)
                                let mult = month_multiplier(
                                    cfg.scenario,
                                    &cfg.anomalies,
                                    period_idx,
                                    cfg.months,
                                    svc.service_category,
                                    rng,
                                );

                                let rows_for_this = (cfg.rows_per_service_per_month
                                    / provider.regions.len().max(1))
                                .max(1);

                                for _ in 0..rows_for_this {
                                    let row = generate_cost_row(
                                        provider,
                                        account,
                                        period,
                                        svc,
                                        template,
                                        region,
                                        hours_in_month,
                                        rng,
                                        wl,
                                        &mult,
                                    )?;
                                    out.write(row)?;
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        },
    )
}

/// Generate Billing Periods CSV.
pub fn generate_billing_periods(output: &Path, cfg: &Config) -> Result<()> {
    let headers = &[
        "BillingPeriodStart",
        "BillingPeriodEnd",
        "BillingPeriodStatus",
        "BillingPeriodCreated",
        "BillingPeriodLastUpdated",
        "InvoiceIssuerName",
    ];

    write_dataset(
        output,
        cfg,
        "Billing Periods",
        100,
        headers,
        |provider, _account, periods, rng, out| {
            for period in periods {
                let created = midnight(period.start) + TimeDelta::hours(rng.random_range(0..24));
                let last_updated = if period.status == "Closed" {
                    let end_ts = midnight(period.end);
                    end_ts + TimeDelta::hours(rng.random_range(1..48))
                } else {
                    created + TimeDelta::days(15)
                };

                let row = vec![
                    format_datetime(midnight(period.start)),
                    format_datetime(midnight(period.end)),
                    period.status.to_string(),
                    format_datetime(created),
                    format_datetime(last_updated),
                    provider.invoice_issuer.to_string(),
                ];

                out.write(row)?;
            }
            Ok(())
        },
    )
}

/// Generate Invoice Details CSV.
pub fn generate_invoice_details(output: &Path, cfg: &Config) -> Result<()> {
    let headers = &[
        "InvoiceDetailId",
        "InvoiceId",
        "InvoiceIssuerName",
        "BillingAccountId",
        "BillingCurrency",
        "BilledCost",
        "ChargeCategory",
        "InvoiceDetailCreated",
        "InvoiceDetailDescription",
        "InvoiceDetailGrain",
        "InvoiceDetailLastUpdated",
        "InvoiceIssueDate",
        "InvoiceIssueStatus",
        "PaymentDueDate",
        "PaymentTerms",
        "ReferenceInvoiceId",
        "BillingPeriodStart",
        "BillingPeriodEnd",
        "PaymentCurrency",
        "PaymentCurrencyBilledCost",
        "PaymentCurrencyInvoiceDetailId",
        "PurchaseOrderNumber",
    ];

    write_dataset(
        output,
        cfg,
        "Invoice Details",
        200,
        headers,
        |provider, account, periods, rng, out| {
            for period in periods {
                // Generate a few invoice detail lines per account per period
                let detail_count = rng.random_range(2..6);

                for i in 0..detail_count {
                    let invoice_id = format!(
                        "INV-{}-{}-{:03}",
                        provider.billing_account_prefix,
                        period.start.format("%Y%m"),
                        i + 1
                    );
                    let detail_id = format!("DET-{invoice_id}");
                    let billed_cost = decimal_cents(rng.random_range(10_000_i64..5_000_000));

                    let charge_categories = ["Usage", "Purchase", "Credit", "Tax"];
                    let charge_category =
                        charge_categories[rng.random_range(0..charge_categories.len())];

                    let grains = ["Summary", "Detail"];
                    let grain = grains[rng.random_range(0..grains.len())];

                    let statuses = ["Issued", "Paid", "Pending"];
                    let status = if period.status == "Closed" {
                        statuses[rng.random_range(0..2)] // Issued or Paid
                    } else {
                        "Pending"
                    };

                    let issue_date =
                        midnight(period.end) + TimeDelta::days(rng.random_range(1..10));
                    let due_date = issue_date + TimeDelta::days(30);

                    let row = vec![
                        detail_id,
                        invoice_id,
                        provider.invoice_issuer.to_string(),
                        account.billing_account_id.clone(),
                        provider.currency.to_string(),
                        billed_cost,
                        charge_category.to_string(),
                        format_datetime(issue_date),
                        format!(
                            "Invoice detail for {} {}",
                            account.billing_account_name,
                            period.start.format("%B %Y")
                        ),
                        grain.to_string(),
                        format_datetime(due_date),
                        format_datetime(issue_date),
                        status.to_string(),
                        format_datetime(due_date),
                        "Net 30".to_string(),
                        String::new(), // ReferenceInvoiceId
                        format_datetime(midnight(period.start)),
                        format_datetime(midnight(period.end)),
                        provider.currency.to_string(),
                        String::new(), // PaymentCurrencyBilledCost
                        String::new(), // PaymentCurrencyInvoiceDetailId
                        String::new(), // PurchaseOrderNumber
                    ];

                    out.write(row)?;
                }
            }
            Ok(())
        },
    )
}

/// Generate Contract Commitments CSV.
pub fn generate_contract_commitments(output: &Path, cfg: &Config) -> Result<()> {
    let headers = &[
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
        // v1.4 additions
        "ContractCommitmentApplicability",
        "ContractCommitmentBenefitCategory",
        "ContractCommitmentCreated",
        "ContractCommitmentDiscountPercentage",
        "ContractCommitmentDurationType",
        "ContractCommitmentFulfillmentInterval",
        "ContractCommitmentLastUpdated",
        "ContractCommitmentLifecycleStatus",
        "ContractCommitmentModel",
        "ContractCommitmentOfferCategory",
        "ContractCommitmentPaymentInterval",
        "ContractCommitmentPaymentModel",
        "ContractCommitmentPaymentUpfrontPercentage",
        "PricingCurrency",
        "PricingCurrencyContractCommitmentCost",
        "ServiceProviderName",
        "InvoiceIssuerName",
    ];
    let commitment_types = [
        (
            "Reserved Instance",
            "Usage",
            "1 Year",
            "All Upfront",
            "Compute",
        ),
        (
            "Reserved Instance",
            "Usage",
            "3 Year",
            "All Upfront",
            "Compute",
        ),
        ("Savings Plan", "Spend", "1 Year", "No Upfront", "Compute"),
        (
            "Savings Plan",
            "Spend",
            "3 Year",
            "Partial Upfront",
            "Compute",
        ),
        (
            "Reserved Instance",
            "Usage",
            "1 Year",
            "Partial Upfront",
            "Database",
        ),
        ("Savings Plan", "Spend", "1 Year", "No Upfront", "Storage"),
    ];

    write_dataset(
        output,
        cfg,
        "Contract Commitments",
        300,
        headers,
        |provider, account, periods, rng, out| {
            // Each account has 2-4 commitments
            let commitment_count = rng.random_range(2..5);

            for ci in 0..commitment_count {
                let ct = &commitment_types[ci % commitment_types.len()];
                let commitment_id = format!(
                    "COMMIT-{}-{}-{:02}",
                    provider.billing_account_prefix,
                    &account.billing_account_id[account.billing_account_id.len() - 4..],
                    ci + 1
                );

                // Monthly commitment cost varies by type
                let monthly_cost = match ct.4 {
                    "Compute" => decimal_cents(rng.random_range(50_000_i64..500_000)),
                    "Database" => decimal_cents(rng.random_range(20_000_i64..300_000)),
                    _ => decimal_cents(rng.random_range(10_000_i64..200_000)),
                };
                let commitment_quantity = match ct.4 {
                    "Compute" => rng.random_range(10..200),
                    "Database" => rng.random_range(5..50),
                    _ => rng.random_range(50..500),
                };
                let discount_pct = match ct.2 {
                    "1 Year" => rng.random_range(20..40),
                    "3 Year" => rng.random_range(40..65),
                    _ => 20,
                };

                for (period_index, period) in periods.iter().enumerate() {
                    let term_months = if ct.2 == "3 Year" { 36 } else { 12 };
                    let term_offset = u32::try_from(period_index / term_months * term_months)
                        .context("contract term offset exceeds supported calendar range")?;
                    let contract_start = cfg
                        .start_month
                        .checked_add_months(chrono::Months::new(term_offset))
                        .context("contract start exceeds supported calendar range")?;
                    let contract_end = contract_start
                        .checked_add_months(chrono::Months::new(u32::try_from(term_months)?))
                        .context("contract end exceeds supported calendar range")?;
                    let applicability = serde_json::json!({
                        "ServiceCategory": ct.4,
                        "Regions": provider.regions.iter().take(3).map(|r| r.region_id).collect::<Vec<_>>(),
                    });

                    // Each row is a distinct monthly fulfillment tranche, not
                    // the full annual commitment repeated for every month.
                    let row = vec![
                        provider.currency.to_string(),
                        monthly_cost.clone(),
                        format!("{commitment_id}-{}", period.start.format("%Y%m")),
                        ct.1.to_string(),
                        format!("Monthly {} {} commitment tranche", ct.0, ct.4),
                        format_datetime(midnight(period.end)),
                        format_datetime(midnight(period.start)),
                        commitment_quantity.to_string(),
                        ct.0.to_string(),
                        "Units".to_string(),
                        format!("CONTRACT-{commitment_id}-{}", contract_start.format("%Y%m")),
                        format_datetime(midnight(contract_end)),
                        format_datetime(midnight(contract_start)),
                        // v1.4 additions
                        applicability.to_string(),
                        ct.4.to_string(),
                        format_datetime(midnight(period.start)),
                        format!("{discount_pct}"),
                        ct.2.to_string(),
                        "Monthly".to_string(),
                        format_datetime(midnight(period.end)),
                        "Active".to_string(),
                        ct.0.to_string(),
                        ct.4.to_string(),
                        "Monthly".to_string(),
                        ct.3.to_string(),
                        if ct.3.contains("Upfront") && !ct.3.contains("No") {
                            "100".to_string()
                        } else if ct.3.contains("Partial") {
                            "50".to_string()
                        } else {
                            "0".to_string()
                        },
                        provider.currency.to_string(),
                        monthly_cost.clone(),
                        provider.service_provider_name.to_string(),
                        provider.invoice_issuer.to_string(),
                    ];

                    out.write(row)?;
                }
            }
            Ok(())
        },
    )
}

// ─── Helper functions ───────────────────────────────────────────────

const fn midnight(date: NaiveDate) -> chrono::DateTime<Utc> {
    date.and_time(chrono::NaiveTime::MIN).and_utc()
}

fn generate_cost_row(
    provider: &Provider,
    account: &Account,
    period: &BillingPeriod,
    svc: &catalog::ServiceDef,
    template: &catalog::ResourceTemplate,
    region: &catalog::RegionDef,
    hours_in_month: i64,
    rng: &mut ChaCha12Rng,
    workload: &Workload,
    month_mult: &BigDecimal,
) -> Result<Vec<String>> {
    let resource_id = generate_resource_id(provider, svc, template, account, region, rng);
    let resource_name = format!("{}-{}", workload.name, svc.sku_prefix.to_lowercase());
    let sku_id = format!(
        "{}-{}-{}",
        svc.sku_prefix,
        region.region_id,
        rng.random_range(1000..9999)
    );
    let sku_price_id = format!("{sku_id}.V{:03}", rng.random_range(1..10));

    // Pricing with regional multiplier
    let list_unit_price = BigDecimal::from_str(template.list_unit_price)
        .context("catalog list_unit_price must be an exact decimal")?
        * basis_points(i64::from(region.price_multiplier_bps));
    let list_unit_price_formatted = format_price(&list_unit_price);

    // Usage: workload utilization + scenario/anomaly multiplier
    // Add day-of-week seasonality: weekends have ~30% less compute usage
    let weekend_factor_bps = if period.start.weekday().num_days_from_monday() >= 5 {
        7_000_u32
    } else {
        10_000_u32
    };
    let utilization_bps =
        ((workload.utilization_bps * weekend_factor_bps) / 10_000).clamp(100, 10_000);
    let budget_mult = (&workload.monthly_budget / BigDecimal::from(10_000_u32))
        .clamp(basis_points(1_000), basis_points(100_000));
    let consumption_per_hour = BigDecimal::from_str(template.consumption_per_hour)
        .context("catalog consumption_per_hour must be an exact decimal")?;
    let pricing_quantity = consumption_per_hour
        * BigDecimal::from(hours_in_month)
        * basis_points(i64::from(utilization_bps))
        * month_mult
        * budget_mult;
    let pricing_quantity_formatted = format_quantity(&pricing_quantity);

    // Cost calculations
    let list_cost = &list_unit_price * &pricing_quantity;
    let discount_bps = rng.random_range(0_i64..3_500);
    let effective_rate = basis_points(10_000 - discount_bps);
    let effective_cost = &list_cost * effective_rate;
    let billed_cost = format_price(&effective_cost);
    let contracted_cost = &list_cost * basis_points(8_500); // ~15% contracted discount
    let contracted_unit_price = &list_unit_price * basis_points(8_500);
    let list_cost = format_price(&list_cost);
    let minimum_quantity = basis_points(1);
    let effective_unit_price = &effective_cost / pricing_quantity.max(minimum_quantity);

    // Commitment discount — ~30% chance of being covered by an RI/SP
    let (commitment_id, commitment_name, commitment_type, commitment_category, commitment_status) =
        if discount_bps > 2_500 {
            let types = ["Reserved Instance", "Savings Plan"];
            let ct = types[rng.random_range(0..types.len())];
            (
                Some(format!(
                    "COMMIT-{}-{:02}",
                    &account.billing_account_id[account.billing_account_id.len() - 4..],
                    rng.random_range(1..5)
                )),
                Some(format!("{ct} - {}", svc.service_name)),
                Some(ct.to_string()),
                Some("Committed".to_string()),
                Some("Active".to_string()),
            )
        } else {
            (None, None, None, None, None)
        };

    // Charge period — pick a random day within the billing period
    let day_offset = rng.random_range(0..27);
    let hour = rng.random_range(0..24);
    let charge_start = (period.start + TimeDelta::days(day_offset))
        .and_hms_opt(hour, 0, 0)
        .expect("generated hour is within a valid day")
        .and_utc();
    let charge_end = charge_start + TimeDelta::hours(1);

    // Workload tags override account defaults.
    let mut tags = serde_json::Map::new();
    for (key, value) in account.common_tags.iter().chain(&workload.tags) {
        let _ = tags.insert(key.to_string(), value.clone().into());
    }
    let extra_tags = ["Application", "CostCenter", "Project", "Owner"];
    if rng.random_ratio(7, 10) {
        let tag_key = extra_tags[rng.random_range(0..extra_tags.len())];
        let tag_values = [
            "api",
            "web",
            "data-pipeline",
            "auth",
            "payments",
            "analytics",
        ];
        let _ = tags.insert(
            tag_key.to_string(),
            serde_json::Value::String(
                tag_values[rng.random_range(0..tag_values.len())].to_string(),
            ),
        );
    }
    let tags_json = serde_json::Value::Object(tags).to_string();

    // Availability zone (some services have them, some don't)
    let zone = if !region.zones.is_empty() && svc.service_category == "Compute" {
        Some(region.zones[rng.random_range(0..region.zones.len())].to_string())
    } else {
        None
    };

    // FOCUS 1.4 fields
    let commitment_eligibility = if commitment_id.is_none() && discount_bps > 1_000 {
        Some(
            serde_json::json!({
                "CommitmentPrograms": [{"ProgramType": "Savings Plan"}]
            })
            .to_string(),
        )
    } else {
        None
    };

    let invoice_detail_id = format!(
        "DET-INV-{}-{}-{:03}",
        provider.billing_account_prefix,
        period.start.format("%Y%m"),
        rng.random_range(1..20)
    );

    // Focus ID
    let focus_id = format!(
        "FOCUS-{}-{}-{}",
        provider.billing_account_prefix,
        period.start.format("%Y%m"),
        rng.random_range(100_000..999_999)
    );

    // Sub-account
    let sub = account.sub_accounts.first();

    Ok(vec![
        provider.service_provider_name.to_string(), // ServiceProviderName
        account.billing_account_id.clone(),         // BillingAccountId
        account.billing_account_name.clone(),       // BillingAccountName
        "Enterprise".to_string(),                   // BillingAccountType
        provider.currency.to_string(),              // BillingCurrency
        format_datetime(midnight(period.start)),    // BillingPeriodStart
        format_datetime(midnight(period.end)),      // BillingPeriodEnd
        "Calendar".to_string(),                     // BillingPeriodType
        svc.service_name.to_string(),               // ServiceName
        svc.service_category.to_string(),           // ServiceCategory
        sku_id,                                     // SkuId
        sku_price_id,                               // SkuPriceId
        resource_id,                                // ResourceId
        resource_name,                              // ResourceName
        svc.resource_type.to_string(),              // ResourceType
        region.region_id.to_string(),               // RegionId
        region.region_name.to_string(),             // RegionName
        zone.unwrap_or_default(),                   // AvailabilityZone
        "Usage".to_string(),                        // ChargeCategory
        String::new(),                              // ChargeClass
        format!("{} usage", svc.service_name),      // ChargeDescription
        svc.charge_frequency.to_string(),           // ChargeFrequency
        format_datetime(charge_start),              // ChargePeriodStart
        format_datetime(charge_end),                // ChargePeriodEnd
        svc.pricing_category.to_string(),           // PricingCategory
        pricing_quantity_formatted.clone(),         // PricingQuantity
        svc.pricing_unit.to_string(),               // PricingUnit
        provider.currency.to_string(),              // PricingCurrency
        billed_cost.clone(),                        // PricingCurrencyEffectiveCost
        format_price(&contracted_cost),             // ContractedCost
        format_price(&contracted_unit_price),       // ContractedUnitPrice
        billed_cost.clone(),                        // EffectiveCost
        format_price(&effective_unit_price),        // EffectiveUnitPrice
        list_cost.clone(),                          // ListCost
        list_unit_price_formatted.clone(),          // ListUnitPrice
        billed_cost,                                // BilledCost
        list_cost,                                  // PublicOnDemandCost
        list_unit_price_formatted,                  // PublicOnDemandUnitPrice
        pricing_quantity_formatted,                 // ConsumedQuantity
        svc.consumed_unit.to_string(),              // ConsumedUnit
        commitment_id.unwrap_or_default(),          // CommitmentDiscountId
        commitment_name.unwrap_or_default(),        // CommitmentDiscountName
        commitment_type.unwrap_or_default(),        // CommitmentDiscountType
        commitment_category.unwrap_or_default(),    // CommitmentDiscountCategory
        commitment_status.unwrap_or_default(),      // CommitmentDiscountStatus
        String::new(),                              // CommitmentDiscountQuantity
        String::new(),                              // CommitmentDiscountUnit
        String::new(),                              // CapacityReservationId
        String::new(),                              // CapacityReservationName
        String::new(),                              // CapacityReservationStatus
        provider.invoice_issuer.to_string(),        // InvoiceIssuerName
        provider.publisher_name.to_string(),        // PublisherName
        String::new(),                              // HostProviderName
        format!(
            "INV-{}-{}",
            provider.billing_account_prefix,
            period.start.format("%Y%m")
        ), // InvoiceId
        sub.as_ref()
            .map_or_else(String::new, |s| s.sub_account_id.clone()), // SubAccountId
        sub.as_ref()
            .map_or_else(String::new, |s| s.sub_account_name.clone()), // SubAccountName
        String::new(),                              // AllocatedResourceId
        String::new(),                              // AllocatedResourceName
        String::new(),                              // AllocatedMethodId
        String::new(),                              // AllocatedTags
        String::new(),                              // AllocatedMethodDetails
        String::new(),                              // ContractApplied
        commitment_eligibility.unwrap_or_default(), // CommitmentProgramEligibilityDetails
        invoice_detail_id,                          // InvoiceDetailId
        focus_id,                                   // Id
        tags_json,                                  // Tags
    ])
}

fn generate_resource_id(
    provider: &Provider,
    svc: &catalog::ServiceDef,
    template: &catalog::ResourceTemplate,
    account: &Account,
    region: &catalog::RegionDef,
    rng: &mut ChaCha12Rng,
) -> String {
    let kind = template.resource_prefix.trim_end_matches('/');
    let service = svc.sku_prefix.to_lowercase();
    let region_code = region.region_id;
    match provider.resource_id_style {
        ResourceIdStyle::AwsArn => {
            if template.resource_prefix == "arn:aws:" {
                // ARN-based resource
                format!(
                    "{}{}:{}/{}",
                    template.resource_prefix,
                    region.region_id,
                    account.billing_account_id,
                    hex_id(rng, 8)
                )
            } else {
                format!("{}{}", template.resource_prefix, hex_id(rng, 8))
            }
        }
        ResourceIdStyle::AzureArm => {
            format!(
                "{}{}/resourceGroups/rg-{}/providers/{}/{}",
                template.resource_prefix,
                account.billing_account_id,
                account
                    .billing_account_name
                    .to_lowercase()
                    .replace(' ', "-"),
                template
                    .resource_prefix
                    .trim_end_matches('/')
                    .trim_start_matches("/subscriptions/"),
                hex_id(rng, 12)
            )
        }
        ResourceIdStyle::GoogleApi => {
            format!(
                "{}{}/zones/{}/{}/{}",
                template.resource_prefix,
                account.billing_account_id,
                region.region_id,
                template
                    .resource_prefix
                    .trim_end_matches('/')
                    .trim_start_matches("projects/"),
                hex_id(rng, 8)
            )
        }
        ResourceIdStyle::OracleOcid => {
            format!("ocid1.{service}.oc1..{}", hex_id(rng, 40))
        }
        ResourceIdStyle::IbmCrn => format!(
            "crn:v1:bluemix:public:{service}:{region_code}:a/{}::{kind}-{}::",
            hex_id(rng, 32),
            hex_id(rng, 8)
        ),
        ResourceIdStyle::AlibabaAcs => format!(
            "acs:{service}:{region_code}:{}:{kind}/i-{}",
            account.billing_account_id,
            hex_id(rng, 16)
        ),
        ResourceIdStyle::TencentQcs => format!(
            "qcs::{service}:{region_code}:uin/{}:{kind}/ins-{}",
            account.billing_account_id,
            hex_id(rng, 12)
        ),
        ResourceIdStyle::Plain => {
            format!("{}{}", template.resource_prefix, hex_id(rng, 12))
        }
    }
}

fn hex_id(rng: &mut impl Rng, len: usize) -> String {
    (0..len).fold(String::with_capacity(len), |mut s, _| {
        let _ = write!(s, "{:x}", rng.random_range(0..16));
        s
    })
}

fn format_price(value: &BigDecimal) -> String {
    // Use enough decimal places for small values
    let absolute = value.abs();
    if absolute < BigDecimal::from_str("0.01").expect("valid decimal constant") {
        format_decimal(value, 10)
    } else if absolute < 1_u32 {
        format_decimal(value, 6)
    } else {
        format_decimal(value, 2)
    }
}

fn format_quantity(value: &BigDecimal) -> String {
    if value < &BigDecimal::from(1_u32) {
        format_decimal(value, 6)
    } else {
        format_decimal(value, 2)
    }
}

fn format_decimal(value: &BigDecimal, scale: i64) -> String {
    value
        .with_scale_round(scale, RoundingMode::HalfEven)
        .to_string()
}

fn decimal_cents(cents: i64) -> String {
    format_decimal(&(BigDecimal::from(cents) / BigDecimal::from(100_u32)), 2)
}

fn format_datetime(dt: chrono::DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDateTime;
    use sha2::{Digest, Sha256};

    fn canonical_config() -> Config {
        Config {
            accounts_per_provider: 1,
            months: 1,
            start_month: NaiveDate::from_ymd_opt(2025, 1, 1).expect("valid test date"),
            services_per_account: 2,
            rows_per_service_per_month: 5,
            seed: 1,
            scenario: Scenario::StartupGrowth,
            anomalies: Vec::new(),
            catalog_path: None,
            providers: Vec::new(),
        }
    }

    #[test]
    fn anomaly_parse_accepts_plain_multiplier() {
        let anomaly = Anomaly::parse("3:compute:2").expect("parse anomaly");

        assert_eq!(anomaly.month_offset, 3);
        assert_eq!(anomaly.service_category.as_deref(), Some("compute"));
        assert_eq!(anomaly.multiplier, BigDecimal::from(2_u32));
    }

    #[test]
    fn anomaly_parse_rejects_calendar_months() {
        assert!(Anomaly::parse("2025-03:3x").is_err());
    }

    #[test]
    fn generated_charge_periods_are_positive_one_hour_intervals() {
        let output = tempfile::tempdir().expect("create test output directory");
        let path = output.path().join("cost_and_usage.csv");
        generate_cost_and_usage(&path, &canonical_config()).expect("generate cost data");

        let mut reader = csv::Reader::from_path(path).expect("open generated cost data");
        for row in reader.deserialize::<std::collections::HashMap<String, String>>() {
            let row = row.expect("deserialize generated cost row");
            let start =
                NaiveDateTime::parse_from_str(&row["ChargePeriodStart"], "%Y-%m-%d %H:%M:%S")
                    .expect("parse generated charge start");
            let end = NaiveDateTime::parse_from_str(&row["ChargePeriodEnd"], "%Y-%m-%d %H:%M:%S")
                .expect("parse generated charge end");
            assert_eq!(end - start, TimeDelta::hours(1));
        }
    }

    #[test]
    fn canonical_seed_has_stable_cost_usage_hash() {
        let output = tempfile::tempdir().expect("create test output directory");
        let path = output.path().join("cost_and_usage.csv");
        generate_cost_and_usage(&path, &canonical_config()).expect("generate cost data");

        let digest = Sha256::digest(std::fs::read(path).expect("read generated cost data"));
        assert_eq!(
            hex::encode(digest),
            "5a654287eae4965914b6a1b6c0ff0cddd0c5d30c9a5d3a1c5e672ea0edfe9f70"
        );
    }

    #[test]
    fn output_errors_are_returned_to_the_caller() {
        let output = tempfile::tempdir().expect("create test output directory");
        let result = generate_cost_and_usage(output.path(), &canonical_config());

        assert!(result.is_err());
    }
}

//! An additional fictional workload with daily billing, derived from a frozen
//! monthly demo plan. This does not re-export the monthly workload's charges.
//!
//! A completed UTC day, persisted plan and integer scale produce identical bytes
//! on every retry. The source seed is fixed at 1, matching the managed `DEFAULT_GENERATION_VERSION`
//! demo. Daily account/resource identities and provenance remain explicit.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use bigdecimal::BigDecimal;
use chrono::{DateTime, Datelike, Months, NaiveDate, Utc};
use sha2::{Digest, Sha256};

use crate::demo::{
    DemoConfig, DemoDatasets, DemoError, MonthPlan, PlanningAmount, PlanningAmountError,
    materialize_plans,
};

/// One percent of the source workload, roughly USD 20,000/year at its usual scale.
pub const DEFAULT_SCALE_BASIS_POINTS: u32 = 100;
/// Version of this fictional workload's identity and byte-generation contract.
pub const GENERATION_VERSION: &str = "garage-daily-v1";
const MAX_SOURCE_ROWS: usize = 25_000;
const INVALID_PROVIDER: &str = "invalid source provider budget, rows, discount or identity";
const SCALED_COLUMNS: &[&str] = &[
    "BilledCost",
    "EffectiveCost",
    "ContractedCost",
    "ListCost",
    "PublicOnDemandCost",
    "PricingCurrencyEffectiveCost",
    "PricingQuantity",
    "ConsumedQuantity",
];
const CLEARED_LINKS: &[&str] = &[
    "InvoiceId",
    "InvoiceDetailId",
    "CommitmentDiscountId",
    "CommitmentDiscountName",
    "CommitmentDiscountType",
    "CommitmentDiscountCategory",
    "CommitmentDiscountStatus",
];

/// Immutable publishing input. A new retry time does not change any field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyExport {
    /// FOCUS Cost and Usage CSV; declarations are separate from header hints.
    pub csv: String,
    /// Exact number of logical records, excluding the header.
    pub row_count: u64,
    /// SHA-256 of the typed persisted source plan's serialized JSON.
    pub baseline_plan_sha256: String,
    /// SHA-256 of the CSV's exact UTF-8 bytes.
    pub content_sha256: String,
    /// Synthetic generator contract, independent of the FOCUS specification.
    pub generation_version: String,
    /// Completed day billed by this additional workload.
    pub target_date: NaiveDate,
}

/// Validation or serialization failures at the daily generation boundary.
#[derive(Debug, thiserror::Error)]
pub enum DailyError {
    /// Invalid date, scale or unsafe source-plan constraints.
    #[error("invalid daily export input: {0}")]
    InvalidInput(&'static str),
    /// The source plan has no charges in the requested day.
    #[error("the source plan has no charges in the requested UTC day")]
    NoRows,
    /// Failed materialization of the existing monthly plan.
    #[error("failed to materialize daily export's source plan")]
    SourcePlan(#[from] DemoError),
    /// Failed CSV read or write.
    #[error("failed to encode daily FOCUS CSV")]
    Csv(#[from] csv::Error),
    /// Failed JSON serialization of a source plan or provenance tags.
    #[error("failed to encode daily export provenance")]
    Json(#[from] serde_json::Error),
    /// Source materialization did not expose its expected fields.
    #[error("source demo materialization is missing column {0}")]
    MissingColumn(String),
    /// An internally generated monetary or usage value was not an exact decimal.
    #[error("source demo materialization contains an invalid decimal in {column}")]
    Decimal {
        /// Column whose generated numeric value could not be parsed.
        column: String,
        /// Original decimal parser error.
        #[source]
        source: bigdecimal::ParseBigDecimalError,
    },
    /// Fallible CSV writer flush.
    #[error("failed to finish daily FOCUS CSV")]
    Io(#[from] std::io::Error),
    /// CSV text decoding.
    #[error("daily FOCUS CSV was not UTF-8")]
    Utf8(#[from] std::string::FromUtf8Error),
}

/// Generate a separate daily-billed synthetic workload from a frozen month plan.
///
/// `as_of` only verifies that the entire target day has elapsed. Values scale
/// exactly by `scale_basis_points / 10_000`, preserving nulls and unit prices.
/// Original invoice and commitment links are removed. The fictional billing
/// interval really is `[day 00:00 UTC, next day 00:00 UTC)`; it does not redefine
/// the source account's monthly billing policy. Accepted daily objects must never
/// be overwritten or republished under another key for the same billing scope.
/// This output is synthetic ingestion input, not provider semantic assurance.
///
/// # Errors
///
/// Rejects incomplete days, mismatched months, scales outside 1..=10,000, unsafe
/// plans (including over 25,000 rows or extreme decimals), empty daily selections
/// and failures in source/CSV/JSON materialization. Source budgets must be at most
/// USD 1 trillion, with decimal exponents within -12..=12 and at most 128 mantissa
/// bits; bounds are checked before any decimal expansion or source arithmetic.
pub fn generate(
    plan: &MonthPlan,
    date: NaiveDate,
    as_of: DateTime<Utc>,
    scale_basis_points: u32,
) -> Result<DailyExport, DailyError> {
    validate(plan, date, as_of, scale_basis_points)?;
    let mut csv = Output::new();
    let day = select(
        plan,
        date,
        scale_basis_points,
        Stream::Small,
        |headers, row| csv.push(headers, &row),
    )?;
    csv.finish(date, GENERATION_VERSION, &day.baseline_plan_sha256)
}

#[derive(Clone, Copy)]
pub(super) enum Stream<'a> {
    Small,
    Full {
        layout: crate::full_daily::Layout,
        start: &'a str,
        scope: &'a str,
    },
}

pub(super) struct SelectedDay {
    pub source: DemoDatasets,
    pub headers: Vec<String>,
    pub baseline_plan_sha256: String,
}

// Select whole charges before allocating records. Both streams scale the same
// columns and replace monthly links; only the full stream rebuilds those links.
pub(super) fn select(
    plan: &MonthPlan,
    date: NaiveDate,
    scale_basis_points: u32,
    stream: Stream<'_>,
    mut emit: impl FnMut(&[String], Record) -> Result<(), DailyError>,
) -> Result<SelectedDay, DailyError> {
    let baseline_plan_sha256 = sha256(&serde_json::to_vec(plan)?);
    let source = materialize_source(plan)?;
    let mut reader = csv::Reader::from_reader(source.cost_and_usage.as_bytes());
    let headers = reader.headers()?.clone();
    let column = |name: &str| {
        headers
            .iter()
            .position(|header| header == name)
            .ok_or_else(|| DailyError::MissingColumn(name.to_owned()))
    };
    let charge_start = column("ChargePeriodStart")?;
    let charge_end = column("ChargePeriodEnd")?;
    let midnight = format!("{date} 00:00:00");
    let date_scope = date.to_string();
    // A publisher upgrade must not make the same fleet look like new resources.
    let resource_namespace = match stream {
        Stream::Small => GENERATION_VERSION,
        Stream::Full { .. } => crate::full_daily::GENERATION_VERSION,
    };
    let (version, start, scope, label) = match stream {
        Stream::Small => (
            GENERATION_VERSION,
            midnight.as_str(),
            date_scope.as_str(),
            "Synthetic daily",
        ),
        Stream::Full {
            layout,
            start,
            scope,
        } => (layout.version(), start, scope, "Synthetic full daily"),
    };
    let end = format!(
        "{} 00:00:00",
        date.succ_opt()
            .ok_or(DailyError::InvalidInput("target day overflows"))?
    );
    let factor = BigDecimal::from(scale_basis_points) / BigDecimal::from(10_000);
    let columns: Vec<_> = headers.iter().map(str::to_owned).collect();
    let mut selected = false;
    for record in reader.records() {
        let record = record?;
        // The source uses fixed-width UTC timestamps at second precision.
        let from = &record[charge_start];
        let to = &record[charge_end];
        if from < start || to > end.as_str() || from >= to {
            continue;
        }
        let mut row: Record = record.deserialize(Some(&headers))?;
        for &name in SCALED_COLUMNS {
            let cell = row
                .get_mut(name)
                .ok_or_else(|| DailyError::MissingColumn(name.to_owned()))?;
            if !cell.is_empty() {
                *cell = (parse_number(cell, name)? * &factor).to_string();
            }
        }
        let baseline_id = value(&row, "Id")?;
        let mut tags: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&value(&row, "Tags")?)?;
        if let Stream::Full { layout, .. } = stream {
            layout.assign(&mut row, &mut tags)?;
        }
        for (key, value) in [
            ("SyntheticData", "true".to_string()),
            ("SyntheticBillingModel", "daily".to_string()),
            ("SyntheticGeneratorVersion", version.to_string()),
            (
                "SyntheticBaselineGenerationVersion",
                crate::demo::DEFAULT_GENERATION_VERSION.to_string(),
            ),
            ("SyntheticBaselinePlanSha256", baseline_plan_sha256.clone()),
            ("SyntheticBaselineRecordId", baseline_id.clone()),
            ("SyntheticScaleBasisPoints", scale_basis_points.to_string()),
        ] {
            let _ = tags.insert(key.to_string(), value.into());
        }
        set(&mut row, "Id", format!("{version}-{scope}-{baseline_id}"))?;
        set(&mut row, "Tags", serde_json::to_string(&tags)?)?;
        set(&mut row, "BillingPeriodStart", start.to_owned())?;
        set(&mut row, "BillingPeriodEnd", end.clone())?;
        set(&mut row, "PricingCategory", "Standard".to_owned())?;
        if matches!(stream, Stream::Small) {
            let account = value(&row, "BillingAccountId")?;
            set(
                &mut row,
                "BillingAccountId",
                format!("OWNCOST-DAILY-{account}"),
            )?;
            set(
                &mut row,
                "BillingAccountName",
                "OwnCost synthetic daily workload".to_owned(),
            )?;
            set(
                &mut row,
                "SubAccountId",
                format!("OWNCOST-DAILY-{account}-workload"),
            )?;
            set(
                &mut row,
                "SubAccountName",
                "Synthetic Daily Workloads".to_owned(),
            )?;
        }
        for name in ["ResourceId", "AllocatedResourceId"] {
            let id = value(&row, name)?;
            if !id.is_empty() {
                set(
                    &mut row,
                    name,
                    format!(
                        "owncost:synthetic:{resource_namespace}:{}",
                        sha256(id.as_bytes())
                    ),
                )?;
            }
        }
        for name in ["ResourceName", "AllocatedResourceName", "ChargeDescription"] {
            let text = value(&row, name)?;
            if !text.is_empty() {
                set(&mut row, name, format!("{label} {text}"))?;
            }
        }
        for name in CLEARED_LINKS {
            set(&mut row, name, String::new())?;
        }
        emit(&columns, row)?;
        selected = true;
    }
    if !selected {
        return Err(DailyError::NoRows);
    }
    Ok(SelectedDay {
        source,
        headers: columns,
        baseline_plan_sha256,
    })
}

pub(super) type Record = BTreeMap<String, String>;

pub(super) struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Record>,
}

impl Table {
    pub fn read(csv: &str) -> Result<Self, DailyError> {
        let mut reader = csv::Reader::from_reader(csv.as_bytes());
        let headers = reader.headers()?.iter().map(str::to_owned).collect();
        let rows = reader.deserialize().collect::<Result<_, _>>()?;
        Ok(Self { headers, rows })
    }

    pub fn export(
        self,
        date: NaiveDate,
        version: &str,
        baseline_plan_sha256: &str,
    ) -> Result<DailyExport, DailyError> {
        let mut csv = Output::new();
        for row in self.rows {
            csv.push(&self.headers, &row)?;
        }
        csv.finish(date, version, baseline_plan_sha256)
    }
}

struct Output {
    writer: csv::Writer<Vec<u8>>,
    row_count: u64,
}

impl Output {
    fn new() -> Self {
        Self {
            writer: csv::Writer::from_writer(Vec::new()),
            row_count: 0,
        }
    }

    fn push(&mut self, headers: &[String], row: &Record) -> Result<(), DailyError> {
        if self.row_count == 0 {
            self.writer.write_record(headers)?;
        }
        for name in headers {
            self.writer.write_field(
                row.get(name)
                    .ok_or_else(|| DailyError::MissingColumn(name.clone()))?,
            )?;
        }
        self.writer.write_record(None::<&[u8]>)?;
        self.row_count += 1;
        Ok(())
    }

    fn finish(
        self,
        date: NaiveDate,
        version: &str,
        baseline_plan_sha256: &str,
    ) -> Result<DailyExport, DailyError> {
        if self.row_count == 0 {
            return Err(DailyError::NoRows);
        }
        let bytes = self
            .writer
            .into_inner()
            .map_err(csv::IntoInnerError::into_error)?;
        let csv = String::from_utf8(bytes)?;
        Ok(DailyExport {
            content_sha256: sha256(csv.as_bytes()),
            csv,
            row_count: self.row_count,
            baseline_plan_sha256: baseline_plan_sha256.to_owned(),
            generation_version: version.to_owned(),
            target_date: date,
        })
    }
}

pub(super) fn value(row: &Record, column: &str) -> Result<String, DailyError> {
    row.get(column)
        .cloned()
        .ok_or_else(|| DailyError::MissingColumn(column.to_owned()))
}

pub(super) fn set(row: &mut Record, column: &str, replacement: String) -> Result<(), DailyError> {
    let cell = row
        .get_mut(column)
        .ok_or_else(|| DailyError::MissingColumn(column.to_owned()))?;
    *cell = replacement;
    Ok(())
}

pub(super) fn number(row: &Record, column: &str) -> Result<BigDecimal, DailyError> {
    let cell = row
        .get(column)
        .ok_or_else(|| DailyError::MissingColumn(column.to_owned()))?;
    parse_number(cell, column)
}

fn parse_number(cell: &str, column: &str) -> Result<BigDecimal, DailyError> {
    BigDecimal::from_str(cell).map_err(|source| DailyError::Decimal {
        column: column.to_owned(),
        source,
    })
}

// Both daily contracts complete the same frozen source plan before selecting a
// day. Callers validate the external plan before reaching this shared helper.
fn materialize_source(plan: &MonthPlan) -> Result<DemoDatasets, DailyError> {
    let month_end = plan
        .billing_period_start
        .checked_add_months(Months::new(1))
        .ok_or(DailyError::InvalidInput("source month overflows"))?;
    // Twelve hours is the maximum delivery lag in the pinned source catalog.
    // Completing the full plan first prevents retry time from changing daily rows.
    let cutoff = month_end
        .and_hms_opt(12, 0, 0)
        .ok_or(DailyError::InvalidInput("source cutoff overflows"))?
        .and_utc();
    let config = DemoConfig {
        months: 1,
        annual_run_rate: BigDecimal::from(1),
        as_of: cutoff,
        seed: 1,
        generation_version: "b2c-v1".to_string(),
    };
    Ok(materialize_plans(&config, std::slice::from_ref(plan))?)
}

pub(super) fn validate(
    plan: &MonthPlan,
    date: NaiveDate,
    as_of: DateTime<Utc>,
    scale: u32,
) -> Result<(), DailyError> {
    let day_end = date
        .succ_opt()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .ok_or(DailyError::InvalidInput("target day overflows"))?
        .and_utc();
    if day_end > as_of {
        return Err(DailyError::InvalidInput("target day is not complete"));
    }
    if date.year() < 1970
        || date.year() > 9999
        || plan.billing_period_start
            != date
                .with_day(1)
                .ok_or(DailyError::InvalidInput("invalid target month"))?
    {
        return Err(DailyError::InvalidInput(
            "target day must match the persisted source month",
        ));
    }
    if !(1..=10_000).contains(&scale) {
        return Err(DailyError::InvalidInput(
            "scale must be 1..=10,000 basis points",
        ));
    }
    if plan.providers.is_empty()
        || plan.tag_coverage_bps > 10_000
        || plan.allocation_coverage_bps > 10_000
    {
        return Err(DailyError::InvalidInput(
            "invalid source plan coverage or provider count",
        ));
    }
    let mut rows = 0_usize;
    let mut providers = BTreeSet::new();
    for provider in &plan.providers {
        let _ = PlanningAmount::try_from(provider.target_cost.clone()).map_err(|error| {
            DailyError::InvalidInput(match error {
                PlanningAmountError::Precision => "source budget decimal exceeds precision bounds",
                PlanningAmountError::Range => INVALID_PROVIDER,
            })
        })?;
        rows = rows
            .checked_add(provider.rows)
            .ok_or(DailyError::InvalidInput("source plan row count overflows"))?;
        if provider.rows == 0
            || rows > MAX_SOURCE_ROWS
            || provider.unit_discount_bps >= 10_000
            || provider.commitment_coverage_bps > 10_000
            || !providers.insert(&provider.provider_id)
        {
            return Err(DailyError::InvalidInput(INVALID_PROVIDER));
        }
    }
    Ok(())
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

//! Generate synthetic FOCUS datasets and an explicit FOCUS 1.3 reference bundle.
//!
//! Produces CSV files for all four FOCUS datasets:
//! - Cost & Usage (primary spend data)
//! - Billing Periods (open/closed status)
//! - Invoice Details (AP reconciliation)
//! - Contract Commitments (RI/Savings Plan details)
//!
//! Every data generator in the FOCUS provider directory is available in the
//! catalog; pass `--provider <slug>` (repeatable) to emit a subset, for example
//! `--provider aws --provider snowflake`. Without it, the seeded default providers
//! are generated. Select `pinecone` or `magalu` explicitly to include them.
//!
//! The legacy scenario commands exercise ingestion and analytics across dataset
//! versions; they do not establish complete conformance to each specification.
//! `reference --focus-version 1.3` emits linked Cost and Usage and Contract
//! Commitment artifacts, metadata, hashes, and a fictional source world for
//! reproducible validation. Its report still exposes unverified source semantics.
//!
//! Scenario presets (`--scenario`) tune spend growth/seasonality patterns:
//! - `startup-growth` (default): ~10% `MoM` growth with mild seasonality
//! - `enterprise-steady`: flat spend with <2% noise
//! - `migration-spike`: gradual ramp then 3x spike in last third
//! - `finops-optimization`: spend decays ~15% over time
//!
//! Anomaly injection (`--anomaly`) forces spikes/drops at specific months:
//! - `--anomaly 3:3x` applies a 3x multiplier at month offset 3.
//! - `--anomaly 5:compute:0.1x` reduces compute spend at month offset 5.

use crate::generate::{self, Anomaly, Scenario};
use anyhow::Result;
use chrono::NaiveDate;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "costtorch-generate")]
#[command(about = "Generate synthetic FOCUS datasets and versioned reference bundles")]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate a linked billing day from the built-in company; output must be new
    Daily {
        /// Synthetic UTC billing day, YYYY-MM-DD (years 1970–9998)
        #[arg(long, value_parser = parse_day)]
        date: NaiveDate,
        /// New directory for the four files
        #[arg(long, short)]
        output: PathBuf,
    },
    /// Generate a deterministic FOCUS reference bundle with metadata and source facts
    Reference {
        /// Explicit specification profile
        #[arg(long, value_parser = ["1.3"])]
        focus_version: String,
        /// Output directory for the reference bundle
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Generate all four FOCUS 1.4 datasets as CSV files
    All {
        /// Output directory for generated CSV files
        #[arg(short, long, default_value = "./generated")]
        output: PathBuf,

        /// Number of billing accounts per provider
        #[arg(long, default_value_t = 3)]
        accounts: usize,

        /// Number of months of data to generate
        #[arg(long, default_value_t = 6)]
        months: usize,

        /// Starting month in YYYY-MM format
        #[arg(long, default_value = "2025-01", value_parser = parse_month)]
        start: NaiveDate,

        /// Number of services per account (approximate)
        #[arg(long, default_value_t = 8)]
        services: usize,

        /// Rows per service per month (approximate)
        #[arg(long, default_value_t = 50)]
        density: usize,

        /// Random seed for reproducibility
        #[arg(long)]
        seed: Option<u64>,

        /// Scenario preset for spend patterns
        #[arg(long, value_enum, default_value_t = Scenario::StartupGrowth)]
        scenario: Scenario,

        /// Anomaly injection: "`month_offset:multiplier`" or "`month_offset:category:multiplier`".
        /// Can be specified multiple times. Example: --anomaly 3:3x --anomaly 5:compute:0.1x
        #[arg(long, value_name = "SPEC", value_parser = Anomaly::parse)]
        anomaly: Vec<Anomaly>,

        /// Path to a JSON workload catalog (see `catalog::load_workloads_from_json`).
        /// When provided, uses LLM-generated workload names/tags instead of built-in templates.
        #[arg(long, value_name = "PATH")]
        catalog: Option<PathBuf>,

        /// Only generate this provider (repeatable); defaults to the original seeded provider set
        #[arg(long, value_name = "SLUG")]
        provider: Vec<String>,
    },

    /// Generate only the Cost & Usage dataset
    CostUsage {
        /// Output file path
        #[arg(short, long, default_value = "./generated/cost_and_usage.csv")]
        output: PathBuf,

        #[arg(long, default_value_t = 3)]
        accounts: usize,

        #[arg(long, default_value_t = 6)]
        months: usize,

        #[arg(long, default_value = "2025-01", value_parser = parse_month)]
        start: NaiveDate,

        #[arg(long, default_value_t = 8)]
        services: usize,

        #[arg(long, default_value_t = 50)]
        density: usize,

        #[arg(long)]
        seed: Option<u64>,

        /// Scenario preset for spend patterns
        #[arg(long, value_enum, default_value_t = Scenario::StartupGrowth)]
        scenario: Scenario,

        /// Anomaly injection (see `all` command for format)
        #[arg(long, value_name = "SPEC", value_parser = Anomaly::parse)]
        anomaly: Vec<Anomaly>,

        /// Path to a JSON workload catalog (see `catalog::load_workloads_from_json`)
        #[arg(long, value_name = "PATH")]
        catalog: Option<PathBuf>,

        /// Only generate this provider (repeatable); defaults to the original seeded provider set
        #[arg(long, value_name = "SLUG")]
        provider: Vec<String>,
    },

    /// Generate only the Billing Periods dataset
    BillingPeriods {
        #[arg(short, long, default_value = "./generated/billing_periods.csv")]
        output: PathBuf,

        #[arg(long, default_value_t = 3)]
        accounts: usize,

        #[arg(long, default_value_t = 6)]
        months: usize,

        #[arg(long, default_value = "2025-01", value_parser = parse_month)]
        start: NaiveDate,

        #[arg(long)]
        seed: Option<u64>,

        /// Only generate this provider (repeatable); defaults to the original seeded provider set
        #[arg(long, value_name = "SLUG")]
        provider: Vec<String>,
    },

    /// Generate only the Invoice Details dataset
    InvoiceDetails {
        #[arg(short, long, default_value = "./generated/invoice_details.csv")]
        output: PathBuf,

        #[arg(long, default_value_t = 3)]
        accounts: usize,

        #[arg(long, default_value_t = 6)]
        months: usize,

        #[arg(long, default_value = "2025-01", value_parser = parse_month)]
        start: NaiveDate,

        #[arg(long)]
        seed: Option<u64>,

        /// Only generate this provider (repeatable); defaults to the original seeded provider set
        #[arg(long, value_name = "SLUG")]
        provider: Vec<String>,
    },

    /// Generate only the Contract Commitments dataset
    ContractCommitments {
        #[arg(short, long, default_value = "./generated/contract_commitments.csv")]
        output: PathBuf,

        #[arg(long, default_value_t = 3)]
        accounts: usize,

        #[arg(long, default_value_t = 6)]
        months: usize,

        #[arg(long, default_value = "2025-01", value_parser = parse_month)]
        start: NaiveDate,

        #[arg(long)]
        seed: Option<u64>,

        /// Only generate this provider (repeatable); defaults to the original seeded provider set
        #[arg(long, value_name = "SLUG")]
        provider: Vec<String>,
    },
}

/// Execute the generator with the current process arguments.
///
/// # Errors
/// Returns configuration, generation or output failures to the binary.
pub fn run() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("costtorch_generate=info".parse()?),
        )
        .try_init()
        .map_err(anyhow::Error::from_boxed)?;

    let cli = Cli::parse();

    match cli.command {
        Commands::Daily { date, output } => {
            use crate::demo::{
                DEFAULT_GENERATION_VERSION, DemoConfig, EnrichmentPlan, build_initial_plans,
            };

            // Treat the next midnight as the reporting clock, even for fixture
            // dates in the future. Select the plan for the day, not the clock.
            let start = date.and_time(chrono::NaiveTime::MIN).and_utc();
            let end = date
                .succ_opt()
                .ok_or_else(|| anyhow::anyhow!("billing day overflows"))?
                .and_time(chrono::NaiveTime::MIN)
                .and_utc();
            let config = DemoConfig {
                months: 38,
                annual_run_rate: 2_000_000.into(),
                seed: 1,
                generation_version: DEFAULT_GENERATION_VERSION.to_owned(),
                as_of: start,
            };
            let plan = build_initial_plans(&config, &EnrichmentPlan::fallback())?
                .pop()
                .ok_or_else(|| anyhow::anyhow!("missing company plan"))?;
            let files = crate::full_daily::generate_portfolio_since(&plan, date, end, start)?;
            publish_day(&output, files)?;
        }
        Commands::Reference {
            focus_version: _,
            output,
        } => {
            crate::reference13::generate(&output)?;
        }
        Commands::All {
            output,
            accounts,
            months,
            start,
            services,
            density,
            seed,
            scenario,
            anomaly,
            catalog,
            provider,
        } => {
            let cfg = generate::Config {
                accounts_per_provider: accounts,
                months,
                start_month: start,
                services_per_account: services,
                rows_per_service_per_month: density,
                seed: default_seed(seed),
                scenario,
                anomalies: anomaly,
                catalog_path: catalog,
                providers: provider,
            };

            generate::generate_all(&output, &cfg)?;
        }
        Commands::CostUsage {
            output,
            accounts,
            months,
            start,
            services,
            density,
            seed,
            scenario,
            anomaly,
            catalog,
            provider,
        } => {
            let cfg = generate::Config {
                accounts_per_provider: accounts,
                months,
                start_month: start,
                services_per_account: services,
                rows_per_service_per_month: density,
                seed: default_seed(seed),
                scenario,
                anomalies: anomaly,
                catalog_path: catalog,
                providers: provider,
            };
            generate::generate_cost_and_usage(&output, &cfg)?;
        }
        Commands::BillingPeriods {
            output,
            accounts,
            months,
            start,
            seed,
            provider,
        } => {
            let cfg = generate::Config {
                accounts_per_provider: accounts,
                months,
                start_month: start,
                services_per_account: 8,
                rows_per_service_per_month: 50,
                seed: default_seed(seed),
                scenario: Scenario::default(),
                anomalies: vec![],
                catalog_path: None,
                providers: provider,
            };
            generate::generate_billing_periods(&output, &cfg)?;
        }
        Commands::InvoiceDetails {
            output,
            accounts,
            months,
            start,
            seed,
            provider,
        } => {
            let cfg = generate::Config {
                accounts_per_provider: accounts,
                months,
                start_month: start,
                services_per_account: 8,
                rows_per_service_per_month: 50,
                seed: default_seed(seed),
                scenario: Scenario::default(),
                anomalies: vec![],
                catalog_path: None,
                providers: provider,
            };
            generate::generate_invoice_details(&output, &cfg)?;
        }
        Commands::ContractCommitments {
            output,
            accounts,
            months,
            start,
            seed,
            provider,
        } => {
            let cfg = generate::Config {
                accounts_per_provider: accounts,
                months,
                start_month: start,
                services_per_account: 8,
                rows_per_service_per_month: 50,
                seed: default_seed(seed),
                scenario: Scenario::default(),
                anomalies: vec![],
                catalog_path: None,
                providers: provider,
            };
            generate::generate_contract_commitments(&output, &cfg)?;
        }
    }

    Ok(())
}

fn publish_day(output: &std::path::Path, files: Vec<crate::full_daily::DailyFile>) -> Result<()> {
    use std::io::Write;

    let parent = output
        .parent()
        .ok_or_else(|| anyhow::anyhow!("expected a new directory"))?;
    let staging = tempfile::tempdir_in(parent)?;
    for file in files {
        let path = staging.path().join(file.dataset.filename());
        std::fs::File::create_new(path)?.write_all(file.export.csv.as_bytes())?;
    }

    // Only expose complete days. Never overwrite another writer's output.
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, staging.path(), CWD, output, RenameFlags::NOREPLACE)?;
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        anyhow::ensure!(!output.try_exists()?, "output already exists");
        std::fs::rename(staging.path(), output)?;
    }
    Ok(())
}

fn parse_day(input: &str) -> Result<NaiveDate, String> {
    use chrono::Datelike;
    let date = input
        .parse::<NaiveDate>()
        .map_err(|error| error.to_string())?;
    // The following midnight, payment deadline and annual contract end must
    // also fit in the source's four-digit year fields.
    if !(1970..=9998).contains(&date.year()) {
        return Err("billing year must be between 1970 and 9998".to_owned());
    }
    Ok(date)
}

fn parse_month(s: &str) -> std::result::Result<NaiveDate, String> {
    NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d")
        .map_err(|_| "invalid start month format, use YYYY-MM".to_string())
}

fn default_seed(seed: Option<u64>) -> u64 {
    seed.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    })
}

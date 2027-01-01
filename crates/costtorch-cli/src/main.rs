#![deny(missing_docs)]
//! Run the CostTorch command-line interface.
//!
//! The commands validate and ingest local FOCUS data, apply migrations, manage
//! demo data, and start the HTTP server.

mod demo_daily;
mod observability;
mod validate;
mod validate_collection;

use anyhow::{Context, Result, bail};
use bigdecimal::BigDecimal;
use chrono::{DateTime, Datelike, Months, NaiveDate, Utc};
use clap::{Parser, Subcommand};
use costtorch_core::FocusDataset;
use costtorch_core::decimal::PgDecimal;
use costtorch_generate::demo::{
    AiEnrichmentMode, DEFAULT_GENERATION_VERSION, DemoConfig, EnrichmentPlan, HistoricalMonth,
    HistorySnapshot, MonthPlan, PlanningAmount, build_initial_plans, build_next_plan,
    enrichment_catalog_context, enrichment_json_schema, materialize_plans,
    validate_enrichment_json,
};
use costtorch_ingest::delivery::{DeliveryMode, DeliveryOptions};
use flate2::read::MultiGzDecoder;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "costtorch")]
#[command(about = "Explore FOCUS™ billing data with CostTorch.")]
#[command(after_help = "FOCUS™ is a trademark of Joint Development Foundation Projects, LLC.")]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Database URL (overrides config file / `DATABASE_URL` env var)
    #[arg(long, global = true)]
    database_url: Option<String>,

    /// Config file path
    #[arg(long, global = true, default_value = "costtorch.toml")]
    config: PathBuf,
}

#[derive(Subcommand)]
enum Commands {
    /// Validate FOCUS™ requirements and emit JSON without connecting to a database
    Validate(validate::ValidateArgs),

    /// Validate dataset availability and every bound artifact in a local inventory
    ValidateCollection(validate_collection::ValidateCollectionArgs),

    /// Run pending database migrations
    Migrate,

    /// Ingest FOCUS™ CSV or JSON Lines data into the database
    Ingest {
        /// FOCUS .csv, .jsonl, or .ndjson files (optionally .gz), or directory
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Delivery source recorded for Cost & Usage files.
        #[arg(long)]
        source: Option<String>,
        /// Stable delivery key; requires exactly one file path.
        #[arg(long)]
        delivery_key: Option<String>,
        /// Explicitly allow a Cost & Usage delivery to overlap active data.
        #[arg(long, conflicts_with = "replace_delivery")]
        append: bool,
        /// Replace the active Cost & Usage delivery with this receipt ID.
        #[arg(long)]
        replace_delivery: Option<i64>,
        /// Emit one JSON report on stdout (logs remain on stderr).
        #[arg(long)]
        json: bool,
        /// Accept rejected rows explicitly; the report remains partial/rejected.
        #[arg(long)]
        allow_rejected: bool,
    },

    /// Rebuild or incrementally reconcile the constrained public demo dataset
    DemoData {
        #[command(subcommand)]
        command: DemoDataCommands,
    },

    /// Start the HTTP API server
    Serve {
        /// Bind address (env: `COSTTORCH_BIND`, fallback: `[server].bind` or `0.0.0.0:8080`)
        #[arg(long)]
        bind: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum DemoDataCommands {
    /// Publish independent daily synthetic FOCUS™ files to operator-configured S3
    PublishDaily(demo_daily::PublishDailyArgs),

    /// Fill missing history and deliver all FOCUS™ rows due through the current slot
    Reconcile {
        #[arg(long, default_value_t = 38)]
        months: usize,
        #[arg(long, default_value = "2000000", value_parser = parse_annual_run_rate)]
        annual_run_rate: PlanningAmount,
        #[arg(long, value_enum, default_value_t = AiEnrichmentMode::Auto)]
        ai_enrichment: AiEnrichmentMode,
        /// Reset existing cost data only when no managed demo state exists
        #[arg(long)]
        reset_unmanaged: bool,
        /// Reconciliation time; defaults to now and is floored by delivery slots
        #[arg(long)]
        as_of: Option<String>,
    },

    /// Delete only demo FOCUS™ data and immediately rebuild it
    Reset {
        /// Required destructive-operation acknowledgement
        #[arg(long)]
        confirm_demo_reset: bool,
        #[arg(long, default_value_t = 38)]
        months: usize,
        #[arg(long, default_value = "2000000", value_parser = parse_annual_run_rate)]
        annual_run_rate: PlanningAmount,
        #[arg(long, value_enum, default_value_t = AiEnrichmentMode::Auto)]
        ai_enrichment: AiEnrichmentMode,
        #[arg(long)]
        as_of: Option<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize observability (tracing + OpenTelemetry if configured).
    // The guard is held for the lifetime of the process; on drop it
    // flushes pending spans/metrics to the collector.
    let _otel_guard = observability::init("costtorch")?;

    let cli = Cli::parse();
    match &cli.command {
        Commands::Validate(args) => return validate::run(args),
        Commands::ValidateCollection(args) => return validate_collection::run(args),
        _ => {}
    }
    let config = load_optional_config(&cli.config)?;
    let database_url = resolve_database_url(&cli, config.as_ref())?;

    match cli.command {
        Commands::Validate(args) => validate::run(&args),
        Commands::ValidateCollection(args) => validate_collection::run(&args),
        Commands::Migrate => run_migrate(&database_url).await,
        Commands::Ingest {
            paths,
            source,
            delivery_key,
            append,
            replace_delivery,
            json,
            allow_rejected,
        } => {
            let options = IngestOptions::new(source, delivery_key, append, replace_delivery)?;
            run_ingest(&database_url, &paths, &options, json, allow_rejected).await
        }
        Commands::DemoData { command } => run_demo_data(&database_url, command).await,
        Commands::Serve { bind } => {
            let effective_config = config.unwrap_or_default();
            let bind_addr = bind
                .or_else(|| std::env::var("COSTTORCH_BIND").ok())
                .or_else(|| effective_config.server.bind.clone())
                .unwrap_or_else(|| "0.0.0.0:8080".to_string());
            run_serve(&database_url, &bind_addr, &effective_config).await
        }
    }
}

async fn run_demo_data(database_url: &str, command: DemoDataCommands) -> Result<()> {
    let pool = sqlx::PgPool::connect(database_url).await?;
    match command {
        DemoDataCommands::PublishDaily(args) => demo_daily::run(&pool, &args).await,
        DemoDataCommands::Reconcile {
            months,
            annual_run_rate,
            ai_enrichment,
            reset_unmanaged,
            as_of,
        } => {
            let config = demo_config(months, annual_run_rate, as_of.as_deref())?;
            if reset_unmanaged {
                preflight_demo_reset(&config)?;
                reset_unmanaged_demo(&pool, &config.generation_version).await?;
            }
            reconcile_demo_data(&pool, &config, ai_enrichment).await
        }
        DemoDataCommands::Reset {
            confirm_demo_reset,
            months,
            annual_run_rate,
            ai_enrichment,
            as_of,
        } => {
            if !confirm_demo_reset {
                bail!("demo reset requires --confirm-demo-reset");
            }
            let config = demo_config(months, annual_run_rate, as_of.as_deref())?;
            preflight_demo_reset(&config)?;
            let _reset = reset_demo_data(
                &pool,
                DemoResetIntent {
                    reset_generation_state: true,
                    only_if_unmanaged: false,
                },
            )
            .await?;
            tracing::warn!("Reset the four FOCUS demo datasets and generation state");
            reconcile_demo_data(&pool, &config, ai_enrichment).await
        }
    }
}

fn preflight_demo_reset(config: &DemoConfig) -> Result<()> {
    // Even a positive run rate can yield zero provider budgets after allocation.
    // Check the deterministic split before clearing any existing demo state.
    let _ = build_initial_plans(config, &EnrichmentPlan::fallback())?;
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct DemoResetIntent {
    reset_generation_state: bool,
    only_if_unmanaged: bool,
}

async fn reset_demo_data(pool: &sqlx::PgPool, intent: DemoResetIntent) -> Result<bool> {
    let mut transaction = pool.begin().await?;
    let _lock = sqlx::query("LOCK TABLE cost_lines IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *transaction)
        .await?;

    if intent.only_if_unmanaged {
        let managed_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM demo_generation_state WHERE generation_version = $1",
        )
        .bind(DEFAULT_GENERATION_VERSION)
        .fetch_one(&mut *transaction)
        .await?;
        if managed_count > 0 {
            return Ok(false);
        }
        let cost_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cost_lines")
            .fetch_one(&mut *transaction)
            .await?;
        if cost_count == 0 {
            return Ok(false);
        }
    }

    let has_deliveries: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM ingestion_deliveries)")
            .fetch_one(&mut *transaction)
            .await?;
    if has_deliveries {
        bail!(
            "demo reset cannot truncate cost data after immutable deliveries exist; use an isolated fresh demo database"
        );
    }

    if intent.reset_generation_state {
        let _reset = sqlx::query(
            "TRUNCATE TABLE cost_lines, billing_periods, invoice_details, \
             contract_commitments, demo_generation_state RESTART IDENTITY",
        )
        .execute(&mut *transaction)
        .await?;
    } else {
        let _reset = sqlx::query(
            "TRUNCATE TABLE cost_lines, billing_periods, invoice_details, \
             contract_commitments RESTART IDENTITY",
        )
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(true)
}

async fn reset_unmanaged_demo(pool: &sqlx::PgPool, _generation_version: &str) -> Result<()> {
    if reset_demo_data(
        pool,
        DemoResetIntent {
            reset_generation_state: false,
            only_if_unmanaged: true,
        },
    )
    .await?
    {
        tracing::warn!("No managed demo state exists; replacing the legacy demo dataset once");
    }
    Ok(())
}

fn parse_annual_run_rate(input: &str) -> Result<PlanningAmount> {
    if input.len() > 128 {
        bail!("--annual-run-rate exceeds the supported exact decimal bounds");
    }
    let value = input
        .parse::<PgDecimal>()
        .context("--annual-run-rate must be an exact positive decimal")?;
    Ok(PlanningAmount::try_from(value.into_inner())?)
}

fn demo_config(
    months: usize,
    annual_run_rate: PlanningAmount,
    as_of: Option<&str>,
) -> Result<DemoConfig> {
    let as_of = as_of.map_or_else(
        || Ok(Utc::now()),
        |value| {
            DateTime::parse_from_rfc3339(value)
                .map(|timestamp| timestamp.with_timezone(&Utc))
                .with_context(|| format!("invalid --as-of '{value}', expected RFC3339"))
        },
    )?;
    Ok(DemoConfig {
        months,
        annual_run_rate: annual_run_rate.into(),
        as_of,
        seed: 1,
        generation_version: DEFAULT_GENERATION_VERSION.to_string(),
    })
}

#[derive(Debug)]
struct StoredPlan {
    plan: MonthPlan,
    materialized: bool,
}

async fn reconcile_demo_data(
    pool: &sqlx::PgPool,
    config: &DemoConfig,
    ai_mode: AiEnrichmentMode,
) -> Result<()> {
    let current_month = config
        .as_of
        .date_naive()
        .with_day(1)
        .context("failed to derive current billing month")?;
    let mut stored = load_demo_plans(pool, config, current_month).await?;
    let current_is_new = !stored.contains_key(&current_month);

    // A one-month window can start after the last stored plan. Reuse its
    // enrichment, but never decode inactive budgets just to plan a new month.
    let previous = if let Some(last) = stored.values().next_back() {
        Some(last.plan.enrichment.clone())
    } else {
        sqlx::query_scalar::<_, sqlx::types::Json<EnrichmentPlan>>(
            "SELECT plan->'enrichment' FROM demo_generation_state
             WHERE generation_version=$1 AND billing_period_start < $2
             ORDER BY billing_period_start DESC LIMIT 1",
        )
        .bind(&config.generation_version)
        .bind(current_month)
        .fetch_optional(pool)
        .await?
        .map(|plan| plan.0)
    };
    let had_existing_plans = previous.is_some();
    let previous_enrichment = previous.unwrap_or_else(EnrichmentPlan::fallback);
    let (enrichment, enrichment_source) = if current_is_new {
        generate_enrichment(ai_mode, &previous_enrichment).await?
    } else {
        (previous_enrichment, "cached")
    };

    let template_plans = build_initial_plans(config, &enrichment)?;
    let history = load_history(pool, current_month).await?;
    let mut desired_periods = Vec::with_capacity(template_plans.len());

    for template in template_plans {
        let period = template.billing_period_start;
        desired_periods.push(period);
        if stored.contains_key(&period) {
            continue;
        }
        let plan = if period == current_month && had_existing_plans && !history.months.is_empty() {
            build_next_plan(config, period, &history, &enrichment)?
        } else {
            template
        };
        store_demo_plan(pool, &config.generation_version, &plan, enrichment_source).await?;
        let _ = stored.insert(
            period,
            StoredPlan {
                plan,
                materialized: false,
            },
        );
    }

    let previous_month = current_month.checked_sub_months(Months::new(1));
    let selected: Vec<MonthPlan> = desired_periods
        .iter()
        .filter_map(|period| stored.get(period))
        .filter(|stored_plan| {
            !stored_plan.materialized
                || stored_plan.plan.billing_period_start == current_month
                || previous_month == Some(stored_plan.plan.billing_period_start)
        })
        .map(|stored_plan| stored_plan.plan.clone())
        .collect();

    if selected.is_empty() {
        tracing::info!("Demo data already reconciled through the current delivery slot");
        return Ok(());
    }

    tracing::info!(
        months = selected.len(),
        as_of = %config.as_of,
        "Materializing constrained FOCUS demo data"
    );
    let mut inserted = 0_u64;
    let mut deduped = 0_u64;
    let mut materialized_periods = Vec::with_capacity(selected.len());
    for plan in &selected {
        let datasets = materialize_plans(config, std::slice::from_ref(plan))?;
        if !demo_month_has_all_providers(plan, &datasets.cost_and_usage)? {
            tracing::info!(
                billing_month = %plan.billing_period_start,
                "Deferring demo month until every planned provider has due rows"
            );
            continue;
        }
        for (name, csv) in [
            ("billing_periods", datasets.billing_periods.as_str()),
            (
                "contract_commitments",
                datasets.contract_commitments.as_str(),
            ),
            ("invoice_details", datasets.invoice_details.as_str()),
            ("cost_and_usage", datasets.cost_and_usage.as_str()),
        ] {
            if csv.trim().is_empty() {
                continue;
            }
            let result = if name == "cost_and_usage" {
                let options = demo_delivery_options(
                    pool,
                    &config.generation_version,
                    plan.billing_period_start,
                    csv,
                )
                .await?;
                costtorch_ingest::IngestionPipeline::ingest_csv_with_delivery(
                    pool,
                    csv,
                    costtorch_ingest::ConformancePolicy::default(),
                    &options,
                )
                .await
            } else {
                costtorch_ingest::IngestionPipeline::ingest_csv(pool, csv).await
            }
            .with_context(|| format!("failed to ingest generated {name}"))?;
            inserted += result.records_ingested;
            deduped += result.records_deduped;
        }
        materialized_periods.push(plan.billing_period_start);
    }

    let _updated = sqlx::query(
        "UPDATE demo_generation_state SET materialized_at = $1, updated_at = NOW() \
         WHERE generation_version = $2 AND billing_period_start = ANY($3)",
    )
    .bind(config.as_of)
    .bind(&config.generation_version)
    .bind(&materialized_periods)
    .execute(pool)
    .await?;

    tracing::info!(inserted, deduped, "✓ Demo data reconciliation complete");
    Ok(())
}

fn demo_month_has_all_providers(plan: &MonthPlan, csv: &str) -> Result<bool> {
    if csv.trim().is_empty() {
        return Ok(false);
    }
    // The catalog assigns each planned provider one fixed account and USD
    // currency. Its first monthly delivery must contain all those scopes so
    // later provider-lagged snapshots can replace exactly the same scope set.
    let planned: BTreeSet<_> = plan
        .providers
        .iter()
        .map(|provider| provider.provider_id.clone())
        .collect();
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let provider_column = reader
        .headers()?
        .iter()
        .position(|header| header == "ServiceProviderName")
        .context("generated demo CSV is missing ServiceProviderName")?;
    let mut due = BTreeSet::new();
    for row in reader.records() {
        let row = row?;
        let provider = row
            .get(provider_column)
            .and_then(provider_id_from_db)
            .context("generated demo CSV contains an unknown provider")?;
        let _ = due.insert(provider.to_string());
    }
    Ok(due == planned)
}

async fn demo_delivery_options(
    pool: &sqlx::PgPool,
    generation_version: &str,
    billing_month: NaiveDate,
    csv: &str,
) -> Result<DeliveryOptions> {
    // This persisted delivery identity lets retries find previously imported months.
    let source = format!("owncost-demo:{generation_version}:{billing_month}");
    let key: String = sqlx::query_scalar("SELECT encode(digest($1, 'sha256'), 'hex')")
        .bind(csv)
        .fetch_one(pool)
        .await?;
    let stored_mode: Option<sqlx::types::Json<serde_json::Value>> = sqlx::query_scalar(
        "SELECT d.request_mode FROM ingestion_deliveries d \
         JOIN sources s ON s.id = d.source_id \
         WHERE s.name = $1 AND d.delivery_key = $2 AND d.completed_at IS NOT NULL",
    )
    .bind(&source)
    .bind(&key)
    .fetch_optional(pool)
    .await?;
    if let Some(sqlx::types::Json(mode)) = stored_mode {
        let mode =
            serde_json::from_value(mode).context("stored demo delivery request_mode is invalid")?;
        return Ok(DeliveryOptions {
            source,
            key: Some(key),
            mode,
            profile: None,
        });
    }

    let active_delivery_id: Option<i64> = sqlx::query_scalar(
        "SELECT d.id FROM ingestion_deliveries d \
         JOIN sources s ON s.id = d.source_id \
         WHERE s.name = $1 AND d.completed_at IS NOT NULL \
           AND NOT EXISTS (SELECT 1 FROM ingestion_deliveries revision \
                           WHERE revision.supersedes_delivery_id = d.id) \
         ORDER BY d.created_at DESC LIMIT 1",
    )
    .bind(&source)
    .fetch_optional(pool)
    .await?;
    let mode = active_delivery_id.map_or(DeliveryMode::RejectOverlap, |delivery_id| {
        DeliveryMode::Replace { delivery_id }
    });
    Ok(DeliveryOptions {
        source,
        key: Some(key),
        mode,
        profile: None,
    })
}

async fn load_demo_plans(
    pool: &sqlx::PgPool,
    config: &DemoConfig,
    current_month: NaiveDate,
) -> Result<BTreeMap<NaiveDate, StoredPlan>> {
    let rows: Vec<(NaiveDate, serde_json::Value, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT billing_period_start, plan, materialized_at \
         FROM demo_generation_state WHERE generation_version = $1 \
           AND billing_period_start > $2::date - make_interval(months => $3) \
           AND billing_period_start <= $2 ORDER BY billing_period_start",
    )
    .bind(&config.generation_version)
    .bind(current_month)
    .bind(i32::try_from(config.months)?)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|(period, value, materialized_at)| {
            let plan = serde_json::from_value(value)
                .with_context(|| format!("invalid cached demo plan for {period}"))?;
            Ok((
                period,
                StoredPlan {
                    plan,
                    materialized: materialized_at.is_some(),
                },
            ))
        })
        .collect()
}

async fn store_demo_plan(
    pool: &sqlx::PgPool,
    generation_version: &str,
    plan: &MonthPlan,
    enrichment_source: &str,
) -> Result<()> {
    let value = serde_json::to_value(plan)?;
    let _inserted = sqlx::query(
        "INSERT INTO demo_generation_state \
         (generation_version, billing_period_start, plan, enrichment_source) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (generation_version, billing_period_start) DO NOTHING",
    )
    .bind(generation_version)
    .bind(plan.billing_period_start)
    .bind(value)
    .bind(enrichment_source)
    .execute(pool)
    .await?;
    Ok(())
}

async fn load_history(pool: &sqlx::PgPool, current_month: NaiveDate) -> Result<HistorySnapshot> {
    let start = current_month
        .checked_sub_months(Months::new(13))
        .context("history range underflow")?;
    let rows: Vec<(NaiveDate, String, BigDecimal)> = sqlx::query_as(
        "SELECT date_trunc('month', billing_period_start)::date, provider_name, \
                COALESCE(SUM(effective_cost), 0) \
         FROM cost_lines \
         WHERE billing_period_start >= $1 AND billing_period_start < $2 \
           AND billing_account_id = ANY($3) \
         GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .bind(start)
    .bind(current_month)
    .bind(
        costtorch_generate::demo::billing_account_ids()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
    .fetch_all(pool)
    .await?;
    let mut months: BTreeMap<NaiveDate, BTreeMap<String, BigDecimal>> = BTreeMap::new();
    for (period, provider_name, cost) in rows {
        if let Some(provider_id) = provider_id_from_db(&provider_name) {
            let _ = months
                .entry(period)
                .or_default()
                .insert(provider_id.to_string(), cost);
        }
    }
    Ok(HistorySnapshot {
        months: months
            .into_iter()
            .map(|(billing_period_start, provider_costs)| HistoricalMonth {
                billing_period_start,
                provider_costs,
            })
            .collect(),
    })
}

/// Resolve a stored `provider_name` to its catalog slug.
///
/// The story catalog owns every accepted spelling, including the legacy names
/// earlier generation versions emitted, so this stays in step with the
/// provider list without a second hand-maintained table.
fn provider_id_from_db(provider_name: &str) -> Option<&'static str> {
    costtorch_generate::demo::provider_id_for_name(provider_name)
}

async fn generate_enrichment(
    mode: AiEnrichmentMode,
    fallback: &EnrichmentPlan,
) -> Result<(EnrichmentPlan, &'static str)> {
    if mode == AiEnrichmentMode::Off {
        return Ok((fallback.clone(), "fallback"));
    }
    let api_key = match std::env::var("OPENAI_API_KEY") {
        Ok(value) if !value.trim().is_empty() => value,
        _ if mode == AiEnrichmentMode::Required => {
            bail!("--ai-enrichment required needs OPENAI_API_KEY")
        }
        _ => return Ok((fallback.clone(), "fallback")),
    };
    let base_url = std::env::var("OPENAI_BASE_URL")
        .unwrap_or_else(|_| "https://api.openai.com/v1".to_string());
    let model = std::env::var("OPENAI_MODEL").unwrap_or_else(|_| "gpt-4o-mini".to_string());
    let client = costtorch_api::http_client_builder()
        .timeout(std::time::Duration::from_mins(1))
        .build()?;
    let catalog = enrichment_catalog_context();
    let schema = enrichment_json_schema();
    let mut validation_feedback = String::new();
    let mut final_error = None;

    for _attempt in 0..2 {
        let prompt = format!(
            "Create 12-18 coherent workload identities for a large B2C multi-cloud and SaaS estate. \
             You may only select service_catalog_id values from the supplied catalog. \
             Do not output providers, service names, SKUs, prices, costs, quantities, \
             currencies, or timestamps. All names must be lowercase kebab-case. \
             Allowed tag keys are Campaign, Initiative, Optimization, Product, TechStack. \
             Return JSON only, matching the schema exactly.\nCATALOG={catalog}\nSCHEMA={schema}\n{validation_feedback}"
        );
        let payload = serde_json::json!({
            "model": model,
            "messages": [
                {"role": "system", "content": "You generate constrained synthetic identity metadata. Never invent billing semantics."},
                {"role": "user", "content": prompt}
            ],
            "temperature": 0.7,
            "max_tokens": 6000
        });
        let response = client
            .post(format!(
                "{}/chat/completions",
                base_url.trim_end_matches('/')
            ))
            .bearer_auth(&api_key)
            .json(&payload)
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                final_error = Some(error.to_string());
                continue;
            }
        };
        let response = match response.error_for_status() {
            Ok(response) => response,
            Err(error) => {
                final_error = Some(error.to_string());
                continue;
            }
        };
        let body: serde_json::Value = match response.json().await {
            Ok(body) => body,
            Err(error) => {
                final_error = Some(error.to_string());
                continue;
            }
        };
        let Some(content) = body
            .pointer("/choices/0/message/content")
            .and_then(serde_json::Value::as_str)
        else {
            final_error = Some("model response did not contain message content".to_string());
            continue;
        };
        let content = strip_markdown_fence(content);
        match validate_enrichment_json(content) {
            Ok(plan) => return Ok((plan, "ai")),
            Err(error) => {
                validation_feedback = format!("Previous output failed validation: {error}");
                final_error = Some(error.to_string());
            }
        }
    }

    if mode == AiEnrichmentMode::Required {
        bail!(
            "AI enrichment failed after validation retry: {}",
            final_error.unwrap_or_else(|| "unknown error".to_string())
        );
    }
    tracing::warn!(
        error = %final_error.unwrap_or_else(|| "unknown error".to_string()),
        "AI enrichment failed; using validated deterministic fallback"
    );
    Ok((fallback.clone(), "fallback"))
}

fn strip_markdown_fence(content: &str) -> &str {
    let trimmed = content.trim();
    let without_open = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed)
        .trim_start();
    without_open
        .strip_suffix("```")
        .unwrap_or(without_open)
        .trim_end()
}

fn load_optional_config(path: &Path) -> Result<Option<costtorch_core::AppConfig>> {
    if !path.exists() {
        return Ok(None);
    }
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Read configuration file {}", path.display()))?;
    let config = toml::from_str::<costtorch_core::AppConfig>(&content)
        .with_context(|| format!("Parse configuration file {}", path.display()))?;
    Ok(Some(config))
}

/// Resolve the database URL from a command option, environment variable, or file.
fn resolve_database_url(cli: &Cli, config: Option<&costtorch_core::AppConfig>) -> Result<String> {
    if let Some(ref url) = cli.database_url {
        return Ok(url.clone());
    }
    if let Ok(url) = std::env::var("DATABASE_URL") {
        return Ok(url);
    }
    if let Some(cfg) = config
        && !cfg.database.url.trim().is_empty()
    {
        return Ok(cfg.database.url.clone());
    }
    anyhow::bail!(
        "No database URL found. Set `DATABASE_URL` env var, use --database-url, \
         or create costtorch.toml with [database] url"
    )
}

async fn run_migrate(database_url: &str) -> Result<()> {
    tracing::info!("Connecting to database...");
    let pool = sqlx::PgPool::connect(database_url).await?;
    tracing::info!("Running migrations...");
    sqlx::migrate!("../../migrations").run(&pool).await?;
    tracing::info!("✓ Migrations complete");
    Ok(())
}

/// Delivery controls selected for a CLI ingestion invocation.
#[derive(Debug, Clone)]
struct IngestOptions {
    delivery: DeliveryOptions,
    delivery_metadata_supplied: bool,
}

impl IngestOptions {
    fn new(
        source: Option<String>,
        key: Option<String>,
        append: bool,
        replace_delivery: Option<i64>,
    ) -> Result<Self> {
        if replace_delivery.is_some() && source.is_none() {
            bail!("--replace-delivery requires an explicit --source");
        }
        let source_was_supplied = source.is_some();
        let key_was_supplied = key.is_some();
        let source = source.unwrap_or_else(|| "file-upload".to_string());
        if source.is_empty() || source.len() > 512 {
            bail!("--source must contain 1 to 512 UTF-8 bytes");
        }
        if key
            .as_ref()
            .is_some_and(|key| key.is_empty() || key.len() > 512)
        {
            bail!("--delivery-key must contain 1 to 512 UTF-8 bytes");
        }
        if replace_delivery.is_some_and(|id| id <= 0) {
            bail!("--replace-delivery must be positive");
        }
        let mode = replace_delivery.map_or(
            if append {
                DeliveryMode::Append
            } else {
                DeliveryMode::RejectOverlap
            },
            |delivery_id| DeliveryMode::Replace { delivery_id },
        );
        let delivery_metadata_supplied = source_was_supplied
            || key_was_supplied
            || append
            || matches!(&mode, DeliveryMode::Replace { .. });
        Ok(Self {
            delivery: DeliveryOptions {
                source,
                key,
                mode,
                profile: None,
            },
            delivery_metadata_supplied,
        })
    }
}

fn validate_ingest_paths(paths: &[PathBuf], options: &IngestOptions) -> Result<()> {
    let requires_single_file = options.delivery.key.is_some()
        || matches!(options.delivery.mode, DeliveryMode::Replace { .. });
    if requires_single_file && (paths.len() != 1 || paths.first().is_some_and(|path| path.is_dir()))
    {
        bail!(
            "--delivery-key and --replace-delivery require exactly one file path, not a directory"
        );
    }
    Ok(())
}

fn is_cost_and_usage_csv(csv_content: &str) -> Result<bool> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(csv_content.as_bytes());
    let headers = reader.headers().context("failed to read CSV headers")?;
    let headers: Vec<&str> = headers.iter().collect();
    Ok(FocusDataset::detect_from_headers(&headers) == FocusDataset::CostAndUsage)
}

const MAX_INGEST_FILE_BYTES: u64 = 64 * 1024 * 1024;

fn is_ingest_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension == "csv" || extension == "jsonl" || extension == "ndjson" || extension == "gz"
    })
}

/// Extension of the data file beneath at most one layer of gzip.
fn data_extension(path: &Path) -> Option<&str> {
    let data = if path.extension()? == "gz" {
        Path::new(path.file_stem()?)
    } else {
        path
    };
    data.extension()?.to_str()
}

fn decode_ingest_content(path: &Path, content: String) -> Result<String> {
    if matches!(data_extension(path), Some("jsonl" | "ndjson")) {
        return costtorch_ingest::focus_jsonl::focus_json_lines_to_csv(
            &content,
            usize::try_from(MAX_INGEST_FILE_BYTES).context("convert file byte budget")?,
        )
        .with_context(|| format!("Re-encode FOCUS JSON Lines from {}", path.display()));
    }
    Ok(content)
}

fn collect_ingest_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for path in paths {
        if !path.is_dir() {
            files.push(path.clone());
            continue;
        }
        let mut entries = Vec::new();
        for entry in
            std::fs::read_dir(path).with_context(|| format!("Read directory {}", path.display()))?
        {
            let file = entry?.path();
            if file.is_file() && is_ingest_file(&file) {
                entries.push(file);
            }
        }
        entries.sort();
        files.extend(entries);
    }
    Ok(files)
}

async fn run_ingest(
    database_url: &str,
    paths: &[PathBuf],
    options: &IngestOptions,
    json: bool,
    allow_rejected: bool,
) -> Result<()> {
    validate_ingest_paths(paths, options)?;
    let paths = collect_ingest_files(paths)?;
    let pool = sqlx::PgPool::connect(database_url)
        .await
        .context("Connect for file ingestion")?;
    let mut total = 0_u64;
    let mut ingested = 0_u64;
    let mut deduped = 0_u64;
    let mut rejected = 0_u64;
    let mut files = Vec::new();
    let mut failure = None;
    for path in &paths {
        let result = match ingest_file(&pool, path, options).await {
            Ok(result) => result,
            Err(error) => {
                files.push(serde_json::json!({"path":path,"error":"File ingestion failed; inspect stderr for diagnostic context"}));
                failure = Some(error.context(format!("Ingest {}", path.display())));
                break;
            }
        };
        if let Some(result) = &result {
            total += result.records_total;
            ingested += result.records_ingested;
            deduped += result.records_deduped;
            rejected += result.records_rejected;
            tracing::info!(path = %path.display(), records_ingested = result.records_ingested,
                records_deduped = result.records_deduped, records_rejected = result.records_rejected,
                "Delivery attempt evaluated");
            for issue in result.issues.iter().take(20) {
                tracing::warn!(row = issue.row, column = %issue.column, reason = %issue.reason, "Row validation finding");
            }
        }
        files.push(serde_json::json!({"path":path,"result":result}));
    }
    pool.close().await;
    let outcome = if failure.is_some() {
        "failed"
    } else if total == 0 {
        "empty"
    } else if rejected == total {
        "rejected"
    } else if rejected > 0 {
        "partial"
    } else {
        "complete"
    };
    if json {
        use std::io::Write;
        let mut stdout = std::io::stdout().lock();
        serde_json::to_writer(
            &mut stdout,
            &serde_json::json!({
                "outcome":outcome,"files_processed":files.len() - usize::from(failure.is_some()),"files_attempted":files.len(),"records_total":total,
                "records_ingested":ingested,"records_deduped":deduped,"records_rejected":rejected,"files":files
            }),
        )?;
        writeln!(stdout)?;
    }
    tracing::info!(
        outcome,
        files = paths.len(),
        ingested,
        deduped,
        rejected,
        "Ingestion outcome"
    );
    if let Some(error) = failure {
        return Err(error);
    }
    if total == 0 {
        bail!("No data records were found; no ingestion was performed");
    }
    if rejected > 0 && !allow_rejected {
        bail!(
            "Ingestion is {outcome}: {rejected} rejected rows; accepted rows were committed. Inspect findings or explicitly use --allow-rejected"
        );
    }
    Ok(())
}

async fn ingest_file(
    pool: &sqlx::PgPool,
    path: &Path,
    options: &IngestOptions,
) -> Result<Option<costtorch_ingest::IngestResult>> {
    if tokio::fs::metadata(path).await?.len() > MAX_INGEST_FILE_BYTES {
        bail!("Input exceeds the 64 MiB file budget; split the export into bounded deliveries");
    }
    let content = if path.extension().is_some_and(|extension| extension == "gz") {
        let raw = tokio::fs::read(path).await?;
        let decoder = MultiGzDecoder::new(&raw[..]);
        let mut decompressed = String::new();
        let _ = decoder
            .take(MAX_INGEST_FILE_BYTES + 1)
            .read_to_string(&mut decompressed)?;
        if decompressed.len() as u64 > MAX_INGEST_FILE_BYTES {
            bail!("Decoded FOCUS data exceeds the 64 MiB file budget");
        }
        decompressed
    } else {
        tokio::fs::read_to_string(path).await?
    };
    if content.len() as u64 > MAX_INGEST_FILE_BYTES {
        bail!("FOCUS data exceeds the 64 MiB file budget");
    }
    if content.trim().is_empty() {
        tracing::warn!(path = %path.display(), "Empty file; no records ingested");
        return Ok(None);
    }
    let csv_content = decode_ingest_content(path, content)?;
    let result = if is_cost_and_usage_csv(&csv_content)? {
        costtorch_ingest::IngestionPipeline::ingest_csv_with_delivery(
            pool,
            &csv_content,
            costtorch_ingest::ConformancePolicy::default(),
            &options.delivery,
        )
        .await?
    } else {
        if options.delivery_metadata_supplied {
            bail!("delivery controls are only supported for CostAndUsage data");
        }
        costtorch_ingest::IngestionPipeline::ingest_csv(pool, &csv_content).await?
    };
    Ok(Some(result))
}

async fn run_serve(
    database_url: &str,
    bind: &str,
    config: &costtorch_core::AppConfig,
) -> Result<()> {
    tracing::info!("Starting CostTorch API server on {bind}...");

    let pool = sqlx::PgPool::connect(database_url).await?;
    costtorch_api::serve_with_config(pool, bind, config).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_commands_parse_exact_bounded_budgets_before_connecting() {
        for command in ["reconcile", "reset"] {
            let parse = |input: &str| {
                Cli::try_parse_from([
                    "costtorch",
                    "demo-data",
                    command,
                    "--annual-run-rate",
                    input,
                ])
            };
            for input in [
                "0",
                "not-decimal",
                "1_000",
                " 1",
                "1e-13",
                "1e9223372036854775807",
                "1e-9223372036854775807",
                "1000000000000.000000000001",
            ] {
                assert!(parse(input).is_err(), "{command}: {input}");
            }
            assert!(parse("1e12").is_ok());
            assert!(parse("1e-12").is_ok());
            assert!(parse(&format!("{}1", "0".repeat(127))).is_ok());
            assert!(parse(&format!("{}1", "0".repeat(128))).is_err());
        }
        let amount = BigDecimal::from(parse_annual_run_rate("999999999999.999999999990").unwrap());
        assert_eq!(amount.to_string(), "999999999999.999999999990");
    }

    #[test]
    fn reset_rejects_budgets_that_round_to_unreplayable_provider_targets() {
        let config = demo_config(
            1,
            parse_annual_run_rate("1e-12").unwrap(),
            Some("2026-07-11T12:00:00Z"),
        )
        .unwrap();
        assert!(preflight_demo_reset(&config).is_err());
    }

    #[test]
    fn focus_jsonl_and_ndjson_paths_reencode_to_csv() {
        let input = "{\"BilledCost\":9007199254740993.123,\"ServiceProviderName\":\"Vercel\"}\n";
        for path in [
            "costs.jsonl",
            "costs.ndjson",
            "costs.jsonl.gz",
            "costs.ndjson.gz",
        ] {
            assert_eq!(
                decode_ingest_content(Path::new(path), input.to_string()).unwrap(),
                "BilledCost,ServiceProviderName\n9007199254740993.123,Vercel\n"
            );
            assert!(is_ingest_file(Path::new(path)));
        }
        assert!(!is_ingest_file(Path::new("manifest.json")));
    }

    #[test]
    fn csv_and_gzip_csv_paths_keep_original_content() {
        let csv = delivery_csv();
        for path in ["costs.csv", "costs.csv.gz", "costs.gz"] {
            assert_eq!(
                decode_ingest_content(Path::new(path), csv.clone()).unwrap(),
                csv
            );
            assert!(is_ingest_file(Path::new(path)));
        }
    }

    #[test]
    fn ingest_defaults_to_safe_delivery_mode() {
        let cli = Cli::try_parse_from(["costtorch", "ingest", "report.csv"]).unwrap();
        let Commands::Ingest {
            source,
            append,
            replace_delivery,
            ..
        } = cli.command
        else {
            panic!("expected ingest command");
        };
        assert_eq!(source, None);
        assert!(!append);
        assert_eq!(replace_delivery, None);
    }

    #[test]
    fn append_and_replace_are_mutually_exclusive() {
        let error = Cli::try_parse_from([
            "costtorch",
            "ingest",
            "report.csv",
            "--append",
            "--replace-delivery",
            "42",
        ]);
        assert!(error.is_err());
    }

    #[test]
    fn delivery_key_requires_one_non_directory_path() {
        let options = IngestOptions::new(
            Some("file-upload".to_string()),
            Some("receipt-1".to_string()),
            false,
            None,
        )
        .unwrap();
        let paths = [PathBuf::from("first.csv"), PathBuf::from("second.csv")];
        assert!(validate_ingest_paths(&paths, &options).is_err());
    }

    #[test]
    fn replacement_requires_one_file_and_explicit_source() {
        assert!(IngestOptions::new(None, None, false, Some(42)).is_err());
        let options =
            IngestOptions::new(Some("file-upload".to_string()), None, false, Some(42)).unwrap();
        assert!(
            validate_ingest_paths(
                &[PathBuf::from("one.csv"), PathBuf::from("two.csv")],
                &options
            )
            .is_err()
        );
        assert!(validate_ingest_paths(&[PathBuf::from(".")], &options).is_err());
    }

    #[test]
    fn delivery_metadata_validates_byte_limits() {
        assert!(IngestOptions::new(Some("x".repeat(513)), None, false, None).is_err());
        assert!(IngestOptions::new(None, Some("x".repeat(513)), false, None).is_err());
        assert!(IngestOptions::new(Some("scope".to_string()), None, false, Some(0)).is_err());
    }

    fn delivery_csv() -> String {
        "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargePeriodStart,ChargePeriodEnd,EffectiveCost,BilledCost,Id\nAWS,cli-reset-account,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,2024-09-01T01:00:00Z,2024-09-01T02:00:00Z,1.00,1.00,cli-reset-row\n".to_string()
    }

    async fn seed_delivery(pool: &sqlx::PgPool) {
        let options = DeliveryOptions {
            source: "cli-reset-test".to_string(),
            key: Some("immutable-delivery".to_string()),
            mode: DeliveryMode::Append,
            profile: None,
        };
        let _result = costtorch_ingest::IngestionPipeline::ingest_csv_with_delivery(
            pool,
            &delivery_csv(),
            costtorch_ingest::ConformancePolicy::Warn,
            &options,
        )
        .await
        .expect("seed immutable delivery");
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn monthly_demo_history_excludes_separate_daily_demo_accounts() {
        let pool = costtorch_test_utils::setup_pool("cli_daily_history_isolation").await;
        for account in ["AWS-ACCT-1000", "OWNCOST-DAILY-AWS-ACCT-1000"] {
            let csv = delivery_csv().replace("cli-reset-account", account);
            let options = DeliveryOptions {
                source: account.to_string(),
                key: Some("history-isolation".to_string()),
                mode: DeliveryMode::RejectOverlap,
                profile: None,
            };
            let result = costtorch_ingest::IngestionPipeline::ingest_csv_with_delivery(
                &pool,
                &csv,
                costtorch_ingest::ConformancePolicy::Warn,
                &options,
            )
            .await
            .unwrap();
            assert_eq!(result.records_ingested, 1);
        }
        let history = load_history(&pool, NaiveDate::from_ymd_opt(2024, 10, 1).unwrap())
            .await
            .unwrap();
        assert_eq!(history.months.len(), 1);
        assert_eq!(history.months[0].provider_costs["aws"], BigDecimal::from(1));
    }

    async fn immutable_counts(pool: &sqlx::PgPool) -> (i64, i64, i64, i64) {
        sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM ingestion_deliveries), \
                    (SELECT COUNT(*) FROM ingestion_source_rows), \
                    (SELECT COUNT(*) FROM cost_lines), \
                    (SELECT COUNT(*) FROM demo_generation_state)",
        )
        .fetch_one(pool)
        .await
        .expect("count immutable delivery state")
    }

    fn demo_config_at(as_of: &str, months: usize) -> DemoConfig {
        DemoConfig {
            months,
            annual_run_rate: BigDecimal::from(2_000_000),
            as_of: DateTime::parse_from_rfc3339(as_of)
                .unwrap()
                .with_timezone(&Utc),
            seed: 1,
            generation_version: DEFAULT_GENERATION_VERSION.to_string(),
        }
    }

    async fn ingest_demo_fixture(
        pool: &sqlx::PgPool,
        csv: &str,
    ) -> costtorch_ingest::pipeline::IngestResult {
        let month = NaiveDate::from_ymd_opt(2024, 9, 1).unwrap();
        let options = demo_delivery_options(pool, "fixed-period-test", month, csv)
            .await
            .unwrap();
        costtorch_ingest::IngestionPipeline::ingest_csv_with_delivery(
            pool,
            csv,
            costtorch_ingest::ConformancePolicy::Warn,
            &options,
        )
        .await
        .unwrap()
    }

    async fn demo_archive(pool: &sqlx::PgPool, id: i64) -> serde_json::Value {
        sqlx::query_scalar(
            "SELECT jsonb_build_object('delivery', to_jsonb(d), 'rows',
                (SELECT jsonb_agg(to_jsonb(r) ORDER BY r.row_ordinal)
                 FROM ingestion_source_rows r WHERE r.delivery_id = d.id))
             FROM ingestion_deliveries d WHERE d.id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn demo_currency_totals(pool: &sqlx::PgPool) -> Vec<(String, i64, BigDecimal)> {
        sqlx::query_as(
            "SELECT billing_currency, COUNT(*), SUM(effective_cost) FROM cost_lines
             GROUP BY billing_currency ORDER BY billing_currency",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn fixed_period_demo_correction_preserves_history_and_replays_original_intent() {
        let pool = costtorch_test_utils::setup_pool("cli_demo_fixed_period_revision").await;
        let original = delivery_csv();
        let corrected = original.replace(",1.00,1.00,", ",2.00,2.00,");
        assert_ne!(original, corrected);
        let initial = ingest_demo_fixture(&pool, &original).await;
        assert_eq!(initial.records_ingested, 1);
        let target = initial.delivery.unwrap().id;
        let archive = demo_archive(&pool, target).await;
        assert_eq!(archive["delivery"]["raw_csv"], original);

        let correction = ingest_demo_fixture(&pool, &corrected).await;
        assert_eq!(correction.records_ingested, 1);
        let receipt = correction.delivery.unwrap();
        assert_eq!(receipt.supersedes_delivery_id, Some(target));
        assert_eq!(receipt.records_replaced, 1);
        assert!(!receipt.replayed);
        assert_eq!(demo_archive(&pool, target).await, archive);
        assert_eq!(immutable_counts(&pool).await, (2, 2, 1, 0));
        let expected = vec![("USD".to_owned(), 1, BigDecimal::from(2))];
        assert_eq!(demo_currency_totals(&pool).await, expected);

        let current_replay = ingest_demo_fixture(&pool, &corrected).await;
        assert_eq!(current_replay.records_ingested, 0);
        assert!(current_replay.delivery.unwrap().replayed);
        let old_replay = ingest_demo_fixture(&pool, &original).await;
        let old_receipt = old_replay.delivery.unwrap();
        assert!(old_receipt.replayed);
        assert!(!old_receipt.active);
        assert_eq!(immutable_counts(&pool).await, (2, 2, 1, 0));
        assert_eq!(demo_archive(&pool, target).await, archive);
        assert_eq!(demo_currency_totals(&pool).await, expected);

        let fresh = costtorch_test_utils::setup_pool("cli_demo_fixed_period_fresh").await;
        assert_eq!(
            ingest_demo_fixture(&fresh, &corrected)
                .await
                .records_ingested,
            1
        );
        assert_eq!(demo_currency_totals(&fresh).await, expected);
    }

    async fn demo_cost_total(pool: &sqlx::PgPool) -> BigDecimal {
        sqlx::query_scalar("SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn demo_month_boundary_waits_for_every_provider_before_first_delivery() {
        let pool = costtorch_test_utils::setup_pool("cli_demo_month_boundary").await;
        let mut config = demo_config_at("2025-06-01T00:17:00Z", 1);

        for as_of in ["2025-06-01T00:17:00Z", "2025-06-01T08:17:00Z"] {
            config.as_of = DateTime::parse_from_rfc3339(as_of)
                .unwrap()
                .with_timezone(&Utc);
            reconcile_demo_data(&pool, &config, AiEnrichmentMode::Off)
                .await
                .unwrap();
            let (deliveries, source_rows, cost_rows, plans) = immutable_counts(&pool).await;
            assert_eq!(plans, 1, "the accepted monthly plan must be retained");
            assert_eq!(
                (deliveries, source_rows, cost_rows),
                (0, 0, 0),
                "{as_of}: defer the delivery until every provider has due rows"
            );
        }
        let materialized: bool =
            sqlx::query_scalar("SELECT materialized_at IS NOT NULL FROM demo_generation_state")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            !materialized,
            "deferred plans must not be marked materialized"
        );

        let expected_scopes =
            i64::try_from(costtorch_generate::demo::billing_account_ids().len()).unwrap();
        let mut previous_rows = 0;
        // Smaller provider plans need more than the first day to produce a row.
        for as_of in ["2025-06-03T00:17:00Z", "2025-06-04T00:17:00Z"] {
            config.as_of = DateTime::parse_from_rfc3339(as_of)
                .unwrap()
                .with_timezone(&Utc);
            reconcile_demo_data(&pool, &config, AiEnrichmentMode::Off)
                .await
                .unwrap();
            let scopes: i64 = sqlx::query_scalar(
                "SELECT COUNT(DISTINCT (provider_name, billing_account_id, billing_currency)) \
                 FROM cost_lines",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(scopes, expected_scopes);
            let counts = immutable_counts(&pool).await;
            assert!(
                counts.2 > previous_rows,
                "later slots must grow the active month"
            );
            previous_rows = counts.2;
            reconcile_demo_data(&pool, &config, AiEnrichmentMode::Off)
                .await
                .unwrap();
            assert_eq!(immutable_counts(&pool).await, counts, "retry must replay");
        }
        assert_eq!(immutable_counts(&pool).await.0, 2);
        let replacements: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM ingestion_deliveries WHERE supersedes_delivery_id IS NOT NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            replacements, 1,
            "the later slot must replace the same monthly source"
        );
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn demo_reconciliation_replays_stored_monthly_plans_without_double_counting() {
        let incremental = costtorch_test_utils::setup_pool("cli_demo_delivery_incremental").await;
        // Reconciliation distinguishes the current, previous, and older materialized months.
        let earlier = demo_config_at("2025-06-15T00:00:00Z", 3);
        let later = demo_config_at("2025-06-20T00:00:00Z", 3);
        reconcile_demo_data(&incremental, &earlier, AiEnrichmentMode::Off)
            .await
            .unwrap();
        // A retired budget that an older planner rounded to zero must not
        // invalidate unrelated active months or be rewritten during replay.
        let _ = sqlx::query("INSERT INTO demo_generation_state(generation_version,billing_period_start,plan,enrichment_source)
            SELECT generation_version,DATE '2020-01-01',jsonb_set(plan,'{providers,0,target_cost}','\"0\"'),'fallback'
            FROM demo_generation_state LIMIT 1").execute(&incremental).await.unwrap();
        let first_total = demo_cost_total(&incremental).await;
        let first_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cost_lines")
            .fetch_one(&incremental)
            .await
            .unwrap();
        let first_deliveries: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ingestion_deliveries")
            .fetch_one(&incremental)
            .await
            .unwrap();
        assert!(first_total > 0);
        assert!(first_rows > 0);
        reconcile_demo_data(&incremental, &earlier, AiEnrichmentMode::Off)
            .await
            .unwrap();
        assert_eq!(demo_cost_total(&incremental).await, first_total);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ingestion_deliveries")
                .fetch_one(&incremental)
                .await
                .unwrap(),
            first_deliveries,
            "same-byte replay must not create a delivery"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM cost_lines")
                .fetch_one(&incremental)
                .await
                .unwrap(),
            first_rows,
            "same-byte replay must not add active rows"
        );
        reconcile_demo_data(&incremental, &later, AiEnrichmentMode::Off)
            .await
            .unwrap();

        let fresh = costtorch_test_utils::setup_pool("cli_demo_delivery_fresh_later").await;
        reconcile_demo_data(&fresh, &later, AiEnrichmentMode::Off)
            .await
            .unwrap();
        assert_eq!(
            demo_cost_total(&incremental).await,
            demo_cost_total(&fresh).await
        );
        let archived: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ingestion_deliveries")
            .fetch_one(&incremental)
            .await
            .unwrap();
        assert!(archived > 0, "monthly delivery archives must be retained");
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn confirmed_reset_refuses_immutable_delivery_without_changing_projection() {
        let pool = costtorch_test_utils::setup_pool("cli_confirmed_reset_provenance").await;
        seed_delivery(&pool).await;
        let _inserted = sqlx::query(
            "INSERT INTO demo_generation_state \
             (generation_version, billing_period_start, plan, enrichment_source) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(DEFAULT_GENERATION_VERSION)
        .bind(NaiveDate::from_ymd_opt(2024, 9, 1).unwrap())
        .bind(serde_json::json!({}))
        .bind("fallback")
        .execute(&pool)
        .await
        .unwrap();
        let before = immutable_counts(&pool).await;

        let error = reset_demo_data(
            &pool,
            DemoResetIntent {
                reset_generation_state: true,
                only_if_unmanaged: false,
            },
        )
        .await
        .expect_err("immutable delivery must refuse confirmed reset");

        assert!(error.to_string().contains("immutable deliveries"));
        assert_eq!(immutable_counts(&pool).await, before);
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn unmanaged_reset_refuses_immutable_delivery_without_changing_projection() {
        let pool = costtorch_test_utils::setup_pool("cli_unmanaged_reset_provenance").await;
        seed_delivery(&pool).await;
        let before = immutable_counts(&pool).await;

        let error = reset_unmanaged_demo(&pool, DEFAULT_GENERATION_VERSION)
            .await
            .expect_err("immutable delivery must refuse unmanaged reset");

        assert!(error.to_string().contains("immutable deliveries"));
        assert_eq!(immutable_counts(&pool).await, before);
    }
}

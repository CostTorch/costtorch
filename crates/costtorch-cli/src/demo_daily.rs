//! Publish immutable daily FOCUS exports without directly ingesting rows.

mod recovery;

use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::{DateTime, Datelike, Months, NaiveDate, TimeDelta, Timelike, Utc};
use clap::{Args, ValueEnum};
use costtorch_generate::daily::{self, DailyExport};
use costtorch_generate::demo::{
    DEFAULT_GENERATION_VERSION, DemoConfig, EnrichmentPlan, HistoricalMonth, HistorySnapshot,
    MonthPlan, PlanningAmount, build_initial_plans, build_next_plan,
};
use costtorch_generate::full_daily;
use costtorch_ingest::connectors::config::{S3ConnectionProfiles, S3SourceConfig};
use costtorch_ingest::connectors::s3::{MAX_OBJECT_BYTES, build_s3_store};
use futures_util::TryStreamExt;
use object_store::{ObjectStore, PutMode, PutOptions, RetryConfig, path::Path};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool, Row};

const STORAGE_TIMEOUT: Duration = Duration::from_secs(45);
const PLAN_LOCK: i64 = 0x4447_4254_4356_3101;

/// Independent immutable export formats with separate storage keys.
#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum DailyStream {
    /// Preserve the original reduced cost/usage daily export and replay bytes.
    #[default]
    LegacySmall,
    /// Publish all four FOCUS datasets at the full saved-plan scale.
    Full,
}

/// Bounded publication settings; credentials remain in operator profiles.
#[derive(Debug, Clone, Args)]
pub struct PublishDailyArgs {
    /// Operator profile with read/write access to the dedicated export bucket.
    #[arg(long)]
    pub profile_id: String,
    /// Dedicated bucket for the independent daily exports.
    #[arg(long)]
    pub bucket: String,
    /// Relative folder ending in /; publication adds the stream version and day.
    #[arg(long, default_value = "daily/")]
    pub prefix: String,
    /// Number of fully completed UTC days, from one through thirty-one.
    #[arg(long, default_value_t = 7, value_parser = clap::value_parser!(u8).range(1..=31))]
    pub days: u8,
    /// Publication time in RFC3339; defaults to current UTC time.
    #[arg(long)]
    pub as_of: Option<String>,
    /// Exact basis-point scale applied to the stored baseline plan.
    #[arg(long, default_value_t = daily::DEFAULT_SCALE_BASIS_POINTS)]
    pub scale_bps: u32,
    /// Immutable export format; the original small stream remains the default.
    #[arg(long, value_enum, default_value_t = DailyStream::LegacySmall)]
    pub stream: DailyStream,
    /// Release yesterday's full files in dependency order across UTC delivery slots.
    #[arg(long)]
    pub staggered: bool,
    /// Recover an explicitly reviewed, empty pre-cutover UTC interval (inclusive).
    #[arg(long, num_args = 2, value_names = ["FIRST", "LAST"])]
    pub recover_gap: Vec<NaiveDate>,
    /// First UTC billing day included by the full stream, formatted YYYY-MM-DD.
    #[arg(long, conflicts_with = "start_at")]
    pub start_date: Option<String>,
    /// Inclusive whole-row cutover timestamp for the full stream, in RFC3339.
    #[arg(long, conflicts_with = "start_date")]
    pub start_at: Option<String>,
    /// Exact annual planning budget used when extending the full stream story.
    #[arg(long, default_value = "2000000")]
    pub annual_run_rate: String,
}

#[derive(Serialize)]
struct PublicationReport {
    object_key: String,
    billing_day: NaiveDate,
    generation_version: String,
    baseline_plan_sha256: String,
    content_sha256: String,
    row_count: u64,
    outcome: &'static str,
}

struct Receipt {
    id: i64,
    state: String,
}

enum RemoteState {
    Missing,
    Exact(Option<String>),
}

/// Publish completed days from existing baseline plans and print one JSON receipt per key.
///
/// Each stream uses a leased `PostgreSQL` session lock. A durable uploading marker
/// precedes the sole PUT, so ambiguous writes are reconciled through exact reads,
/// never resent after cancellation or a process restart.
///
/// # Errors
/// Rejects invalid settings, missing plans, changed receipts, mismatched objects,
/// concurrent publishers, and unresolved writes. Storage errors are sanitized.
pub async fn run(pool: &PgPool, args: &PublishDailyArgs) -> Result<()> {
    let profiles = S3ConnectionProfiles::from_environment()
        .map_err(|_| anyhow::anyhow!("The operator S3 profile registry is invalid"))?;
    let config = source_config(args);
    config.validate()?;
    let key_suffix_length = match args.stream {
        DailyStream::LegacySmall => daily::GENERATION_VERSION.len() + 15,
        DailyStream::Full => full_daily::GENERATION_VERSION.len() + 12 + 27,
    };
    if args.prefix.len() + key_suffix_length > 1024 {
        bail!("The prefix leaves no room for a bounded daily object key");
    }
    let profile = profiles.profile_for(&config)?.safe();
    let identity = storage_identity(&profile.endpoint, &args.bucket, &args.prefix)?;
    let as_of = args.as_of.as_deref().map_or_else(
        || Ok(Utc::now()),
        |value| {
            DateTime::parse_from_rfc3339(value)
                .map(|date| date.with_timezone(&Utc))
                .map_err(|_| anyhow::anyhow!("--as-of must be an RFC3339 timestamp"))
        },
    )?;
    let days = publication_days(args, as_of, Utc::now())?;
    let store = build_s3_store(
        &config,
        &profiles,
        RetryConfig {
            max_retries: 0,
            retry_timeout: STORAGE_TIMEOUT,
            ..RetryConfig::default()
        },
    )
    .map_err(|_| anyhow::anyhow!("The operator storage profile could not be initialized"))?;

    let mut connection = pool.acquire().await?;
    connection.close_on_drop();
    let _ = sqlx::query("SET statement_timeout='60s'")
        .execute(&mut *connection)
        .await?;
    let _ = sqlx::query("SET lock_timeout='15s'")
        .execute(&mut *connection)
        .await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(stream_lock(&identity))
        .fetch_one(&mut *connection)
        .await?;
    if !locked {
        bail!("A daily publisher is already running for this storage stream");
    }

    // Validate every requested baseline before publishing any part of this batch.
    let exports = load_publications(&mut connection, &identity, args, &days, as_of).await?;
    for (key, export) in exports {
        if key.len() > 1024 {
            bail!("A daily object key exceeds the supported storage limit");
        }
        let result = async {
            let receipt =
                prepare_receipt(&mut connection, &identity, &key, args.scale_bps, &export).await?;
            publish_one(&mut connection, &store, &key, &receipt, &export.csv).await
        }
        .await;
        let outcome = result.as_ref().map_or("failed", |outcome| *outcome);
        let report = PublicationReport {
            object_key: key,
            billing_day: export.target_date,
            generation_version: export.generation_version,
            baseline_plan_sha256: export.baseline_plan_sha256,
            content_sha256: export.content_sha256,
            row_count: export.row_count,
            outcome,
        };
        writeln!(std::io::stdout(), "{}", serde_json::to_string(&report)?)?;
        let _ = result?;
    }
    // Catch-up must not prevent today's regularly scheduled uploads.
    if let [first, last] = args.recover_gap.as_slice() {
        let exports = recovery::prepare(
            &mut connection,
            &identity,
            &args.prefix,
            *first,
            *last,
            as_of,
        )
        .await?;
        for (key, export, receipt) in exports {
            if receipt.state == "prepared"
                && key.ends_with(full_daily::Dataset::CostAndUsage.filename())
            {
                recovery::require_no_charges(
                    &mut connection,
                    export.target_date,
                    export.target_date,
                )
                .await?;
            }
            let outcome = publish_one(&mut connection, &store, &key, &receipt, &export.csv).await?;
            tracing::info!(%key, outcome, "Historical demo gap publication");
        }
    }
    Ok(())
}

fn source_config(args: &PublishDailyArgs) -> S3SourceConfig {
    S3SourceConfig {
        profile_id: args.profile_id.clone(),
        bucket: args.bucket.clone(),
        prefix: args.prefix.clone(),
        poll_interval_seconds: 300,
        settle_delay_seconds: 60,
        expected_drop_interval_seconds: Some(86_400),
        strict_mode: false,
        focus_version_declared: Some("1.4".to_owned()),
        expected_dataset: Some("cost_and_usage".to_owned()),
    }
}

fn completed_days(as_of: DateTime<Utc>, count: u8) -> Result<Vec<NaiveDate>> {
    if !(1..=31).contains(&count) {
        bail!("--days must be between 1 and 31");
    }
    (1..=count)
        .rev()
        .map(|offset| {
            as_of
                .date_naive()
                .checked_sub_signed(TimeDelta::days(i64::from(offset)))
                .ok_or_else(|| {
                    anyhow::anyhow!("Completed days are outside the supported date range")
                })
        })
        .collect()
}

// Only yesterday waits. A missed slot is caught up immediately.
const fn due(dataset: full_daily::Dataset, hour: u32) -> bool {
    use full_daily::Dataset;
    hour >= match dataset {
        Dataset::BillingPeriod => 0,
        Dataset::ContractCommitment => 1,
        Dataset::InvoiceDetail | Dataset::CostAndUsage => 2,
    }
}

fn publication_days(
    args: &PublishDailyArgs,
    as_of: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Vec<NaiveDate>> {
    if matches!(args.stream, DailyStream::LegacySmall)
        && (args.staggered || !args.recover_gap.is_empty())
    {
        bail!("Staggered delivery and historical recovery require the full stream");
    }
    let days = completed_days(as_of, args.days)?;
    if matches!(args.stream, DailyStream::LegacySmall) {
        return Ok(days);
    }
    if args.scale_bps != 10_000 {
        bail!("The full stream requires --scale-bps 10000");
    }
    if as_of > now {
        bail!("The full stream cannot publish using a future --as-of timestamp");
    }
    let start = publication_start(args)?;
    match args.recover_gap.as_slice() {
        [] => {}
        [first, last]
            if first <= last
                && *last < start.date_naive()
                && month_start(*first)? == month_start(*last)? => {}
        _ => bail!("Recovery requires an ordered single-month interval before the full cutover"),
    }
    if start > as_of {
        bail!("The full stream cutover cannot be after the publication timestamp");
    }
    Ok(days
        .into_iter()
        .filter(|day| *day >= start.date_naive())
        .collect())
}

fn publication_start(args: &PublishDailyArgs) -> Result<DateTime<Utc>> {
    match (args.start_date.as_deref(), args.start_at.as_deref()) {
        (Some(value), None) => {
            let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| {
                anyhow::anyhow!("--start-date must be a UTC date formatted YYYY-MM-DD")
            })?;
            date.and_hms_opt(0, 0, 0)
                .map(|date| date.and_utc())
                .ok_or_else(|| anyhow::anyhow!("The UTC cutover date is outside supported bounds"))
        }
        (None, Some(value)) => DateTime::parse_from_rfc3339(value)
            .map(|date| date.with_timezone(&Utc))
            .map_err(|_| anyhow::anyhow!("--start-at must be an RFC3339 timestamp")),
        (None, None) => {
            bail!("The full stream requires --start-date YYYY-MM-DD or --start-at RFC3339")
        }
        (Some(_), Some(_)) => bail!("Use either --start-date or --start-at for the full stream"),
    }
}

async fn load_publications(
    connection: &mut PgConnection,
    identity: &str,
    args: &PublishDailyArgs,
    days: &[NaiveDate],
    as_of: DateTime<Utc>,
) -> Result<Vec<(String, DailyExport)>> {
    if matches!(args.stream, DailyStream::LegacySmall) {
        return Ok(load_exports(connection, days, as_of, args.scale_bps)
            .await?
            .into_iter()
            .map(|export| {
                let key = format!(
                    "{}{}/{}.csv",
                    args.prefix,
                    daily::GENERATION_VERSION,
                    export.target_date
                );
                (key, export)
            })
            .collect());
    }
    // Legacy exports replay a frozen plan and never use this option.
    let annual_run_rate = crate::parse_annual_run_rate(&args.annual_run_rate)?;
    if days.is_empty() {
        return Ok(Vec::new());
    }
    let start_at = publication_start(args)?;
    let plans = ensure_full_plans(connection, days, as_of, annual_run_rate).await?;
    // Even a single prepared file pins the layout for the entire four-file day.
    // The full stream keeps its original key prefix across generator upgrades.
    let prefix = format!("{}{}/", args.prefix, full_daily::GENERATION_VERSION);
    let versions: Vec<(NaiveDate, String)> = sqlx::query_as(
        "SELECT DISTINCT billing_day, stream_version FROM demo_s3_publications
         WHERE storage_identity = $1 AND billing_day = ANY($2) AND starts_with(object_key, $3)",
    )
    .bind(identity)
    .bind(days)
    .bind(&prefix)
    .fetch_all(&mut *connection)
    .await?;
    let mut pinned = BTreeMap::new();
    for (date, version) in versions {
        if pinned.insert(date, version).is_some() {
            bail!("Conflicting full daily receipt versions for {date}");
        }
    }
    let mut exports = Vec::with_capacity(days.len() * 4);
    for day in days {
        let month = month_start(*day)?;
        let plan = plans.get(&month).ok_or_else(|| {
            anyhow::anyhow!("No saved baseline exists for a requested billing day")
        })?;
        let files = match pinned.get(day).map(String::as_str) {
            Some(full_daily::GENERATION_VERSION) => {
                full_daily::generate_since(plan, *day, as_of, start_at)?
            }
            None | Some(full_daily::PORTFOLIO_VERSION) => {
                full_daily::generate_portfolio_since(plan, *day, as_of, start_at)?
            }
            Some(_) => bail!("Unsupported full daily receipt version for {day}"),
        };
        let staged = args.staggered && day.succ_opt() == Some(as_of.date_naive());
        if files
            .iter()
            .any(|file| file.export.csv.len() > MAX_OBJECT_BYTES)
        {
            bail!("A full daily export exceeds the connector's 64 MiB object limit");
        }
        if staged {
            // Reserve every byte before the first wave, including later files.
            let mut tx = connection.begin().await?;
            for file in &files {
                let key = format!("{prefix}{day}/{}", file.dataset.filename());
                let _ =
                    prepare_receipt(&mut tx, identity, &key, args.scale_bps, &file.export).await?;
            }
            tx.commit().await?;
        }
        for file in files {
            let key = format!("{prefix}{day}/{}", file.dataset.filename());
            if staged && !due(file.dataset, as_of.hour()) {
                continue;
            }
            exports.push((key, file.export));
        }
    }
    Ok(exports)
}

fn month_start(day: NaiveDate) -> Result<NaiveDate> {
    day.with_day(1)
        .ok_or_else(|| anyhow::anyhow!("Invalid saved-plan month"))
}

async fn ensure_full_plans(
    connection: &mut PgConnection,
    days: &[NaiveDate],
    as_of: DateTime<Utc>,
    annual_run_rate: PlanningAmount,
) -> Result<BTreeMap<NaiveDate, MonthPlan>> {
    let config = DemoConfig {
        months: 38,
        annual_run_rate: annual_run_rate.into(),
        as_of,
        seed: 1,
        generation_version: DEFAULT_GENERATION_VERSION.to_owned(),
    };
    let mut transaction = connection.begin().await?;
    // This database-wide generation lock is independent of each bucket/prefix
    // publication lock: rival streams must use the same saved baseline winner.
    let _ = sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(PLAN_LOCK)
        .execute(&mut *transaction)
        .await?;
    let rows = sqlx::query(
        "SELECT billing_period_start, plan FROM demo_generation_state \
         WHERE generation_version=$1 ORDER BY billing_period_start",
    )
    .bind(DEFAULT_GENERATION_VERSION)
    .fetch_all(&mut *transaction)
    .await?;
    let mut plans = BTreeMap::new();
    for row in rows {
        let period: NaiveDate = row.try_get("billing_period_start")?;
        let plan: sqlx::types::Json<MonthPlan> = row.try_get("plan")?;
        if plan.billing_period_start != period || month_start(period)? != period {
            bail!("A saved baseline plan has inconsistent month metadata");
        }
        let _ = plans.insert(period, plan.0);
    }
    if plans.is_empty() {
        for plan in build_initial_plans(&config, &EnrichmentPlan::fallback())? {
            let period = plan.billing_period_start;
            let saved = save_plan_winner(&mut transaction, &plan, "fallback").await?;
            let _ = plans.insert(period, saved);
        }
    }
    let Some((&first, _)) = plans.first_key_value() else {
        bail!("No saved monthly baseline exists");
    };
    if days.iter().any(|day| *day < first) {
        bail!("A requested billing day precedes the earliest saved baseline plan");
    }
    let end = month_start(as_of.date_naive())?;
    let mut period = first;
    while period <= end {
        if !plans.contains_key(&period) {
            let earlier: Vec<_> = plans.range(..period).map(|(_, plan)| plan).collect();
            let previous = earlier
                .last()
                .ok_or_else(|| anyhow::anyhow!("No prior baseline exists for a missing month"))?;
            let history = HistorySnapshot {
                months: earlier
                    .iter()
                    .map(|plan| HistoricalMonth {
                        billing_period_start: plan.billing_period_start,
                        provider_costs: plan
                            .providers
                            .iter()
                            .map(|provider| {
                                (provider.provider_id.clone(), provider.target_cost.clone())
                            })
                            .collect(),
                    })
                    .collect(),
            };
            let plan = build_next_plan(&config, period, &history, &previous.enrichment)?;
            let saved = save_plan_winner(&mut transaction, &plan, "cached").await?;
            let _ = plans.insert(period, saved);
        }
        period = period
            .checked_add_months(Months::new(1))
            .ok_or_else(|| anyhow::anyhow!("Saved monthly plan range overflow"))?;
    }
    transaction.commit().await?;
    Ok(plans)
}

async fn save_plan_winner(
    connection: &mut PgConnection,
    plan: &MonthPlan,
    enrichment_source: &str,
) -> Result<MonthPlan> {
    let _ = sqlx::query(
        "INSERT INTO demo_generation_state \
         (generation_version,billing_period_start,plan,enrichment_source) \
         VALUES($1,$2,$3,$4) ON CONFLICT(generation_version,billing_period_start) DO NOTHING",
    )
    .bind(DEFAULT_GENERATION_VERSION)
    .bind(plan.billing_period_start)
    .bind(sqlx::types::Json(plan))
    .bind(enrichment_source)
    .execute(&mut *connection)
    .await?;
    let saved: sqlx::types::Json<MonthPlan> = sqlx::query_scalar(
        "SELECT plan FROM demo_generation_state WHERE generation_version=$1 AND billing_period_start=$2",
    )
    .bind(DEFAULT_GENERATION_VERSION)
    .bind(plan.billing_period_start)
    .fetch_one(connection)
    .await?;
    if saved.billing_period_start != plan.billing_period_start {
        bail!("A saved baseline winner has inconsistent month metadata");
    }
    Ok(saved.0)
}

fn storage_identity(endpoint: &str, bucket: &str, prefix: &str) -> Result<String> {
    let endpoint = url::Url::parse(endpoint)?.origin().ascii_serialization();
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&(
        endpoint, bucket, prefix,
    ))?)))
}

fn stream_lock(identity: &str) -> i64 {
    let hash = Sha256::digest(identity.as_bytes());
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&hash[..8]);
    (i64::from_be_bytes(bytes) & 0x0000_ffff_ffff_ffff) | 0x4441_0000_0000_0000
}

async fn load_exports(
    connection: &mut PgConnection,
    days: &[NaiveDate],
    as_of: DateTime<Utc>,
    scale: u32,
) -> Result<Vec<DailyExport>> {
    let mut plans = BTreeMap::new();
    let mut exports = Vec::with_capacity(days.len());
    for day in days {
        let month = day
            .with_day(1)
            .ok_or_else(|| anyhow::anyhow!("Invalid baseline month"))?;
        if let std::collections::btree_map::Entry::Vacant(entry) = plans.entry(month) {
            let value: Option<serde_json::Value> = sqlx::query_scalar("SELECT plan FROM demo_generation_state WHERE generation_version=$1 AND billing_period_start=$2")
                .bind(DEFAULT_GENERATION_VERSION).bind(month).fetch_optional(&mut *connection).await?;
            let value = value.ok_or_else(|| anyhow::anyhow!("No stored {DEFAULT_GENERATION_VERSION} baseline plan exists for {month}; run demo reconciliation first"))?;
            let plan: MonthPlan = serde_json::from_value(value)
                .map_err(|_| anyhow::anyhow!("The stored baseline plan is invalid for {month}"))?;
            let _ = entry.insert(plan);
        }
        let plan = plans
            .get(&month)
            .ok_or_else(|| anyhow::anyhow!("Baseline plan could not be resolved"))?;
        let export = daily::generate(plan, *day, as_of, scale)?;
        if export.csv.len() > MAX_OBJECT_BYTES {
            bail!("A daily export exceeds the 64 MiB storage budget");
        }
        exports.push(export);
    }
    Ok(exports)
}

async fn prepare_receipt(
    connection: &mut PgConnection,
    identity: &str,
    key: &str,
    scale: u32,
    export: &DailyExport,
) -> Result<Receipt> {
    let row_count = i64::try_from(export.row_count)?;
    let scale = i32::try_from(scale)?;
    let _ = sqlx::query("INSERT INTO demo_s3_publications(storage_identity,stream_version,object_key,billing_day,baseline_generation_version,scale_bps,baseline_sha256,content_sha256,content_csv,row_count,state) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'prepared') ON CONFLICT(storage_identity,object_key) DO NOTHING")
        .bind(identity).bind(&export.generation_version).bind(key).bind(export.target_date).bind(DEFAULT_GENERATION_VERSION)
        .bind(scale).bind(&export.baseline_plan_sha256).bind(&export.content_sha256).bind(&export.csv).bind(row_count)
        .execute(&mut *connection).await?;
    let row = sqlx::query("SELECT id,state,stream_version,billing_day,baseline_generation_version,scale_bps,baseline_sha256,content_sha256,content_csv,row_count FROM demo_s3_publications WHERE storage_identity=$1 AND object_key=$2")
        .bind(identity).bind(key).fetch_one(connection).await?;
    if row.try_get::<String, _>("stream_version")? != export.generation_version
        || row.try_get::<NaiveDate, _>("billing_day")? != export.target_date
        || row.try_get::<String, _>("baseline_generation_version")? != DEFAULT_GENERATION_VERSION
        || row.try_get::<i32, _>("scale_bps")? != scale
        || row.try_get::<String, _>("baseline_sha256")? != export.baseline_plan_sha256
        || row.try_get::<String, _>("content_sha256")? != export.content_sha256
        || row.try_get::<String, _>("content_csv")? != export.csv
        || row.try_get::<i64, _>("row_count")? != row_count
    {
        bail!("The immutable daily receipt differs from the requested baseline or scale for {key}");
    }
    Ok(Receipt {
        id: row.try_get("id")?,
        state: row.try_get("state")?,
    })
}

async fn publish_one(
    connection: &mut PgConnection,
    store: &object_store::aws::AmazonS3,
    key: &str,
    receipt: &Receipt,
    csv: &str,
) -> Result<&'static str> {
    match verify_remote(store, key, csv.as_bytes()).await? {
        RemoteState::Exact(etag) => {
            if receipt.state == "published" {
                return Ok("existing");
            }
            mark_published(connection, receipt.id, etag).await?;
            return Ok("recovered");
        }
        RemoteState::Missing if receipt.state != "prepared" => {
            bail!(
                "The recorded daily publication cannot be verified for {key}; no upload was repeated"
            );
        }
        RemoteState::Missing => {}
    }
    let changed = sqlx::query("UPDATE demo_s3_publications SET state='uploading',put_started_at=clock_timestamp() WHERE id=$1 AND state='prepared'")
        .bind(receipt.id).execute(&mut *connection).await?.rows_affected();
    if changed != 1 {
        bail!("The daily receipt changed before publication; no upload was started");
    }

    // The receipt is committed before this sole PUT. Garage may ignore the
    // conditional header; the durable state is the retry boundary, not that header.
    let result = tokio::time::timeout(
        STORAGE_TIMEOUT,
        store.put_opts(
            &Path::from(key),
            csv.as_bytes().to_vec().into(),
            PutOptions {
                mode: PutMode::Create,
                ..PutOptions::default()
            },
        ),
    )
    .await;
    let acknowledged = result.is_ok_and(|result| result.is_ok());
    match verify_remote(store, key, csv.as_bytes()).await? {
        RemoteState::Exact(etag) => {
            mark_published(connection, receipt.id, etag).await?;
            Ok(if acknowledged {
                "uploaded"
            } else {
                "recovered"
            })
        }
        RemoteState::Missing => bail!(
            "The daily upload outcome is unresolved for {key}; its durable receipt prevents another PUT"
        ),
    }
}

async fn mark_published(
    connection: &mut PgConnection,
    id: i64,
    etag: Option<String>,
) -> Result<()> {
    let _ = sqlx::query("UPDATE demo_s3_publications SET state='published',published_at=clock_timestamp(),object_etag=$2 WHERE id=$1 AND state<>'published'")
        .bind(id).bind(etag).execute(connection).await?;
    Ok(())
}

async fn verify_remote(
    store: &object_store::aws::AmazonS3,
    key: &str,
    expected: &[u8],
) -> Result<RemoteState> {
    let operation = async {
        let object = match store
            .get_opts(&Path::from(key), object_store::GetOptions::default())
            .await
        {
            Ok(object) => object,
            Err(object_store::Error::NotFound { .. }) => return Ok(RemoteState::Missing),
            Err(_) => {
                bail!("The storage object could not be read for {key}; no upload was repeated")
            }
        };
        if object.meta.size != u64::try_from(expected.len())? {
            bail!("The stored daily object differs from its immutable receipt for {key}");
        }
        let etag = object.meta.e_tag.clone();
        let mut offset = 0_usize;
        let mut stream = object.into_stream();
        while let Some(bytes) = stream
            .try_next()
            .await
            .map_err(|_| anyhow::anyhow!("The storage object read could not complete for {key}"))?
        {
            let end = offset.checked_add(bytes.len()).ok_or_else(|| {
                anyhow::anyhow!("The stored object exceeds its immutable byte budget")
            })?;
            if expected.get(offset..end) != Some(bytes.as_ref()) {
                bail!("The stored daily object differs from its immutable receipt for {key}");
            }
            offset = end;
        }
        if offset != expected.len() {
            bail!("The storage object ended before its immutable content was complete for {key}");
        }
        Ok(RemoteState::Exact(etag))
    };
    tokio::time::timeout(STORAGE_TIMEOUT, operation)
        .await
        .map_err(|_| {
            anyhow::anyhow!("Storage verification timed out for {key}; no upload was repeated")
        })?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_args() -> PublishDailyArgs {
        PublishDailyArgs {
            profile_id: "fixture".to_owned(),
            bucket: "fixture".to_owned(),
            prefix: "full/".to_owned(),
            days: 7,
            as_of: None,
            scale_bps: 10_000,
            stream: DailyStream::Full,
            staggered: false,
            recover_gap: vec![],
            start_date: None,
            start_at: Some("2026-10-13T21:00:00+02:00".to_owned()),
            annual_run_rate: "2000000".to_owned(),
        }
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn prepared_v2_file_pins_only_its_own_day_after_upgrade() {
        let pool = costtorch_test_utils::setup_pool("daily_layout_upgrade").await;
        let mut connection = pool.acquire().await.unwrap();
        let args = full_args();
        let as_of = "2026-10-20T00:47:00Z".parse().unwrap();
        let days = publication_days(&args, as_of, as_of).unwrap();
        let plans = ensure_full_plans(
            &mut connection,
            &days,
            as_of,
            crate::parse_annual_run_rate(&args.annual_run_rate).unwrap(),
        )
        .await
        .unwrap();
        let legacy = full_daily::generate_since(
            &plans[&month_start(days[0]).unwrap()],
            days[0],
            as_of,
            publication_start(&args).unwrap(),
        )
        .unwrap();

        // Simulate the old publisher stopping before its first PUT.
        let key = format!("full/garage-daily-v2/{}/01-billing-periods.csv", days[0]);
        let _ = prepare_receipt(
            &mut connection,
            "fixture",
            &key,
            args.scale_bps,
            &legacy[0].export,
        )
        .await
        .unwrap();
        let replay = load_publications(&mut connection, "fixture", &args, &days, as_of)
            .await
            .unwrap();
        assert_eq!(replay.len(), 28);
        for ((_, actual), expected) in replay.iter().zip(legacy) {
            assert_eq!(actual.content_sha256, expected.export.content_sha256);
            assert_eq!(actual.generation_version, full_daily::GENERATION_VERSION);
        }
        let (new_days, _) = replay[4..].as_chunks::<4>();
        for (day, files) in days[1..].iter().zip(new_days) {
            for (_, export) in files {
                assert_eq!(export.target_date, *day);
                assert_eq!(export.generation_version, full_daily::PORTFOLIO_VERSION);
            }
        }
    }

    #[test]
    fn full_days_are_clamped_to_the_inclusive_utc_cutover() {
        let as_of = DateTime::parse_from_rfc3339("2026-10-15T00:17:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut args = full_args();
        assert_eq!(
            publication_days(&args, as_of, as_of).unwrap(),
            [
                NaiveDate::from_ymd_opt(2026, 10, 13).unwrap(),
                NaiveDate::from_ymd_opt(2026, 10, 14).unwrap(),
            ]
        );
        assert_eq!(
            publication_start(&args).unwrap().to_rfc3339(),
            "2026-10-13T19:00:00+00:00"
        );
        assert!(publication_days(&args, as_of, as_of - TimeDelta::seconds(1)).is_err());
        args.start_at = Some("2026-10-15T01:00:00Z".to_owned());
        assert!(publication_days(&args, as_of, as_of).is_err());
        args.start_at = Some("2026-10-15T00:00:00Z".to_owned());
        assert!(publication_days(&args, as_of, as_of).unwrap().is_empty());
        args.start_date = Some("2026-10-13".to_owned());
        assert!(publication_days(&args, as_of, as_of).is_err());
        args.start_at = None;
        assert_eq!(publication_days(&args, as_of, as_of).unwrap().len(), 2);
        args.scale_bps = 100;
        assert!(publication_days(&args, as_of, as_of).is_err());
    }

    #[test]
    fn completed_days_use_utc_and_stable_ascending_keys_across_months() {
        let as_of = DateTime::parse_from_rfc3339("2026-10-01T02:00:00+02:00")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            completed_days(as_of, 2).unwrap(),
            [
                NaiveDate::from_ymd_opt(2026, 9, 29).unwrap(),
                NaiveDate::from_ymd_opt(2026, 9, 30).unwrap()
            ]
        );
        assert!(completed_days(as_of, 0).is_err());
        assert!(completed_days(as_of, 32).is_err());
    }

    #[test]
    fn storage_identity_ignores_default_port_and_credentials_profile_names() {
        assert_eq!(
            storage_identity("HTTP://EXAMPLE.COM:80/", "bucket", "daily/").unwrap(),
            storage_identity("http://example.com", "bucket", "daily/").unwrap()
        );
        assert_ne!(
            storage_identity("http://example.com", "bucket", "daily/").unwrap(),
            storage_identity("http://example.com", "bucket", "other/").unwrap()
        );
    }
}

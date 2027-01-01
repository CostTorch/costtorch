#![deny(missing_docs)]
//! Run the CostTorch command-line interface.
//!
//! The commands validate and ingest local FOCUS data, apply migrations,
//! and start the HTTP server.

mod observability;
mod validate;
mod validate_collection;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use costtorch_core::FocusDataset;
use costtorch_ingest::delivery::{DeliveryMode, DeliveryOptions};
use flate2::read::MultiGzDecoder;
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

    /// Start the HTTP API server
    Serve {
        /// Bind address (env: `COSTTORCH_BIND`, fallback: `[server].bind` or `0.0.0.0:8080`)
        #[arg(long)]
        bind: Option<String>,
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
    fn public_cli_has_no_demo_operations() {
        assert!(Cli::try_parse_from(["costtorch", "demo-data", "reconcile"]).is_err());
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
        let csv = "BilledCost,ServiceProviderName\n9007199254740993.123,Vercel\n".to_string();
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
}

//! Validate an explicit FOCUS artifact without a database connection.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use costtorch_ingest::focus13::{self, ConformanceStatus, DatasetTable, ValidationContext};
use flate2::read::MultiGzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Inputs for explicit, database-independent FOCUS specification validation.
#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// Complete FOCUS .csv, .jsonl, or .ndjson dataset instance (optionally .gz).
    path: PathBuf,
    /// Explicit specification version; never inferred from headers.
    #[arg(long, value_parser = ["1.3"])]
    focus_version: String,
    /// Dataset described by this artifact.
    #[arg(long, value_enum)]
    dataset: Dataset,
    /// Assembled FOCUS metadata JSON sidecar; absent metadata remains unknown.
    #[arg(long)]
    metadata: Option<PathBuf>,
    /// JSON provider capabilities and metadata association/history context.
    #[arg(long)]
    context: Option<PathBuf>,
}

/// Datasets defined by the supported FOCUS 1.3 profile.
#[derive(Debug, Clone, Copy, ValueEnum, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Dataset {
    /// Cost and Usage line items.
    CostAndUsage,
    /// Contract Commitment obligations.
    ContractCommitment,
}

impl Dataset {
    pub(super) const fn focus(self) -> FocusDataset {
        match self {
            Self::CostAndUsage => FocusDataset::CostAndUsage,
            Self::ContractCommitment => FocusDataset::ContractCommitment,
        }
    }
}

/// Emit a requirement report and fail unless mandatory conformance is established.
///
/// # Errors
/// Returns input, decoding, or validation errors without ingesting the artifact.
pub fn run(args: &ValidateArgs) -> Result<()> {
    let mut remaining =
        usize::try_from(super::MAX_INGEST_FILE_BYTES).context("Validation byte budget")?;
    let table = read_table_with_budget(&args.path, None, &mut remaining, 512 * 1024 * 1024)?;
    let metadata = args.metadata.as_deref().map(read_text).transpose()?;
    let context = args
        .context
        .as_deref()
        .map(read_text)
        .transpose()?
        .map(|raw| ValidationContext::from_json(&raw))
        .transpose()
        .context("Read explicit FOCUS validation context")?
        .unwrap_or_default();
    let report = focus13::validate(args.dataset.focus(), &table, metadata.as_deref(), &context);
    println!("{}", serde_json::to_string_pretty(&report)?);
    if report.status != ConformanceStatus::Conformant {
        bail!(
            "FOCUS {} validation is {:?}; inspect the requirement report",
            args.focus_version,
            report.status
        );
    }
    Ok(())
}

fn artifact_encoding(path: &Path) -> Result<ArtifactEncoding> {
    let compressed = path.extension().is_some_and(|ext| ext == "gz");
    match (super::data_extension(path), compressed) {
        (Some("csv"), false) => Ok(ArtifactEncoding::Csv),
        (Some("csv"), true) => Ok(ArtifactEncoding::CsvGzip),
        (Some("jsonl" | "ndjson"), false) => Ok(ArtifactEncoding::JsonLines),
        (Some("jsonl" | "ndjson"), true) => Ok(ArtifactEncoding::JsonLinesGzip),
        _ => bail!("Expected FOCUS .csv, .jsonl, or .ndjson, optionally .gz"),
    }
}

// Read one extra byte so each caller can distinguish an oversized input from
// one exactly at the limit and report the appropriate artifact/sidecar error.
fn read_original(path: &Path) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path).with_context(|| format!("Open {}", path.display()))?;
    let mut bytes = Vec::new();
    let _ = file
        .take(super::MAX_INGEST_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Decode an artifact and charge its decoded length to a shared input budget.
///
/// # Errors
/// Returns file, hash, decoding, or resource-limit errors without validation.
pub fn read_table_with_budget(
    path: &Path,
    expected_sha256: Option<&str>,
    remaining_decoded: &mut usize,
    max_allocation_bytes: usize,
) -> Result<DatasetTable> {
    let artifact = if let Some(expected) = expected_sha256 {
        if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            bail!("Artifact SHA256 must contain exactly 64 hexadecimal characters");
        }
        let bytes = read_original(path)?;
        if bytes.len() as u64 > super::MAX_INGEST_FILE_BYTES {
            bail!("Artifact exceeds the 64 MiB file byte budget");
        }
        let actual = hex::encode(Sha256::digest(&bytes));
        if !actual.eq_ignore_ascii_case(expected) {
            bail!("Artifact SHA256 mismatch for {}", path.display());
        }
        if path.extension().is_some_and(|extension| extension == "gz") {
            read_text_limited(
                MultiGzDecoder::new(bytes.as_slice()),
                super::MAX_INGEST_FILE_BYTES,
                "Input exceeds the 64 MiB validation byte budget",
            )?
        } else {
            String::from_utf8(bytes).context("Decode FOCUS artifact as UTF-8")?
        }
    } else {
        read_text(path)?
    };
    *remaining_decoded = remaining_decoded
        .checked_sub(artifact.len())
        .context("Collection exceeds the aggregate decoded byte budget")?;
    match artifact_encoding(path)? {
        ArtifactEncoding::Csv | ArtifactEncoding::CsvGzip => {
            DatasetTable::from_csv_with_budget(&artifact, max_allocation_bytes)
                .context("Read original FOCUS CSV fields")
        }
        ArtifactEncoding::JsonLines | ArtifactEncoding::JsonLinesGzip => {
            costtorch_ingest::focus_jsonl::focus_json_lines_to_table_with_budget(
                &artifact,
                usize::try_from(super::MAX_INGEST_FILE_BYTES).context("Validation byte budget")?,
                max_allocation_bytes,
            )
            .context("Read original FOCUS JSON Lines values")
        }
    }
}

/// Read an original byte-bound artifact once, preserving evidence for reconciliation.
///
/// # Errors
/// Returns hash, input, decoding or resource errors before conformance evaluation.
pub fn read_verified_artifact_with_budget(
    path: &Path,
    reference: String,
    expected_sha256: &str,
    remaining_decoded: &mut usize,
    max_allocation_bytes: usize,
) -> Result<EvidenceArtifact> {
    let encoding = artifact_encoding(path)?;
    let bytes = read_original(path)?;
    EvidenceArtifact::from_bytes_with_budget(
        reference,
        encoding,
        &bytes,
        expected_sha256,
        remaining_decoded,
        max_allocation_bytes,
    )
    .with_context(|| format!("Read verified original artifact {}", path.display()))
}

/// Read a UTF-8 sidecar with a bounded decoded size, including gzip members.
///
/// # Errors
/// Returns file, decompression, UTF-8, or resource-limit errors.
pub fn read_text(path: &Path) -> Result<String> {
    let mut remaining =
        usize::try_from(super::MAX_INGEST_FILE_BYTES).context("Validation byte budget")?;
    read_text_with_budget(path, &mut remaining)
}

/// Read a sidecar while enforcing the remaining collection budget before allocation.
///
/// # Errors
/// Returns file, decoding or aggregate resource-limit errors.
pub fn read_text_with_budget(path: &Path, remaining: &mut usize) -> Result<String> {
    let bytes = read_original(path)?;
    if bytes.len() as u64 > super::MAX_INGEST_FILE_BYTES {
        bail!("Sidecar exceeds the 64 MiB file byte budget");
    }
    let limit = super::MAX_INGEST_FILE_BYTES.min(*remaining as u64);
    let limit_error = "Sidecar exceeds the per-file or aggregate decoded byte budget";
    let content = if path.extension().is_some_and(|extension| extension == "gz") {
        read_text_limited(MultiGzDecoder::new(bytes.as_slice()), limit, limit_error)?
    } else {
        read_text_limited(bytes.as_slice(), limit, limit_error)?
    };
    *remaining -= content.len();
    Ok(content)
}

fn read_text_limited(reader: impl Read, limit: u64, limit_error: &'static str) -> Result<String> {
    let mut content = String::new();
    let _ = reader.take(limit + 1).read_to_string(&mut content)?;
    if content.len() as u64 > limit {
        bail!(limit_error);
    }
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::read_table_with_budget;

    #[test]
    fn collection_decode_budget_accumulates_across_files() {
        let file = tempfile::Builder::new().suffix(".csv").tempfile().unwrap();
        let content = "BilledCost\n1\n";
        std::fs::write(file.path(), content).unwrap();
        let mut remaining = content.len();
        assert!(read_table_with_budget(file.path(), None, &mut remaining, 4096).is_ok());
        assert_eq!(remaining, 0);
        let error = read_table_with_budget(file.path(), None, &mut remaining, 4096).unwrap_err();
        assert!(error.to_string().contains("aggregate decoded byte budget"));
    }
}

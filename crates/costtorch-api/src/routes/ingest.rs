//! Ingestion routes.
//!
//! `POST /api/v1/ingest` — upload FOCUS CSV data directly.
//!
//! The route uses the `COPY FROM` staging pipeline.

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use costtorch_core::FocusDataset;
use costtorch_ingest::conformance::{ConformancePolicy, ValidationReport, validate_csv};
use costtorch_ingest::delivery::{DeliveryMode, DeliveryOptions, DeliveryReceipt};
use costtorch_ingest::pipeline::IngestionPipeline;
use costtorch_ingest::{ConformanceVerdict, IngestIssue};
use flate2::read::MultiGzDecoder;
use serde::{Deserialize, Serialize};
use std::io::Read;

use crate::error::{ApiError, ApiResult, bad_request, success};
use crate::state::AppState;

const MAX_DECOMPRESSED_CSV_BYTES: usize = 32 * 1024 * 1024;

/// Optional query parameters used when uploading raw `text/csv` directly to `POST /api/v1/ingest`.
#[derive(Debug, Default, Deserialize)]
pub struct RawIngestParams {
    /// Reject the batch if any mandatory FOCUS column is missing.
    #[serde(default)]
    pub strict_mode: bool,
    /// Validate without ingesting.
    #[serde(default)]
    pub validate_only: bool,
    /// Optional delivery source namespace (defaults to `file-upload`).
    pub source: Option<String>,
    /// Optional stable delivery key.
    pub delivery_key: Option<String>,
    /// Optional delivery mode (`reject_overlap` or `append`).
    pub mode: Option<String>,
    /// Optional active delivery receipt ID to replace.
    pub replace_delivery_id: Option<i64>,
}

// ── Types ─────────────────────────────────────────────────────────────

/// Result of a completed ingestion request.
#[derive(Debug, Clone, Serialize)]
pub struct IngestResponse {
    /// Overall ingestion outcome.
    pub status: IngestStatus,
    /// Total records in the input.
    pub records_total: u64,
    /// Number of records successfully inserted.
    pub records_ingested: u64,
    /// Number of duplicates skipped.
    pub records_deduped: u64,
    /// Number of records rejected during validation.
    pub records_rejected: u64,
    /// Row-level validation issues.
    pub issues: Vec<IngestIssue>,
    /// Tier-1 FOCUS conformance verdict.
    pub conformance: ConformanceVerdict,
    /// Immutable delivery receipt for Cost & Usage ingestion, if supported.
    pub delivery: Option<DeliveryReceipt>,
    /// Archived provider-context and normalization evidence, not certification.
    pub trust: Option<costtorch_ingest::DeliveryTrust>,
}

/// Overall outcome of an ingestion request.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IngestStatus {
    /// Every valid input record was inserted or deduplicated.
    Success,
    /// Some records loaded while others were rejected.
    PartialSuccess,
    /// No records could be loaded.
    Rejected,
}

/// Response for a `validate_only` request.
///
/// This request validates the data but does not ingest it.
#[derive(Debug, Clone, Serialize)]
pub struct ValidateOnlyResponse {
    /// `false` if the data is not structurally loadable as FOCUS; `true` if it
    /// is clean (semantic warnings do not flip this).
    pub valid: bool,
    /// The detected FOCUS version, such as `"1.2"`.
    pub focus_version: String,
    /// Total data rows in the input.
    pub rows_total: usize,
    /// Rows that parsed into a typed `FocusRecord`.
    pub rows_valid: usize,
    /// Rows skipped (failed to parse).
    pub rows_skipped: usize,
    /// Non-blocking semantic warnings (Tier-2), one per finding.
    pub warnings: Vec<costtorch_ingest::SemanticFinding>,
    /// Tier-1 structural verdict (missing mandatory columns, type/format +
    /// column-count deviations).
    pub conformance: ConformanceVerdict,
}

impl ValidateOnlyResponse {
    fn from_report(report: ValidationReport) -> Self {
        let ValidationReport {
            valid,
            focus_version,
            rows_total,
            rows_valid,
            rows_skipped,
            warnings,
            conformance,
        } = report;
        Self {
            valid,
            focus_version,
            rows_total,
            rows_valid,
            rows_skipped,
            warnings,
            conformance,
        }
    }
}

/// Request body for CSV ingestion or validation.
#[derive(Debug, Deserialize)]
pub struct IngestRequest {
    /// Raw FOCUS CSV content as a string.
    pub csv_content: String,
    /// When `true`, reject the batch if any mandatory FOCUS column is missing
    /// (HTTP 422). Defaults to `false` — warn-and-ingest.
    #[serde(default)]
    pub strict_mode: bool,
    /// When `true`, validate (Tier-1 structural + Tier-2 semantic) but do NOT
    /// ingest — a dry run. The response carries a `ValidationReport`-style
    /// block instead of `records_ingested`. Delivery controls are not accepted
    /// because dry runs do not check the delivery ledger. Defaults to `false`.
    #[serde(default)]
    pub validate_only: bool,
    /// Immutable Cost & Usage delivery identity and correction mode.
    pub delivery: Option<DeliveryOptions>,
}

// ── Handler ───────────────────────────────────────────────────────────

/// `POST /api/v1/ingest`
///
/// Upload FOCUS CSV data. The request body should contain the raw CSV text.
/// Cost & Usage rows retain immutable source ordinals; delivery identity controls replay and corrections.
///
/// With `strict_mode: true` (default `false`), a non-conformant batch — any
/// missing mandatory FOCUS column — is rejected with `422` and **zero rows**
/// are ingested. Otherwise deviations are surfaced in the `conformance` block
/// and the rows load as before.
///
/// With `validate_only: true` (default `false`), the data is validated (Tier-1
/// structural + Tier-2 semantic) but **not** ingested; the response is a
/// validation report with no `records_ingested`. It does not check delivery
/// identity and rejects supplied delivery controls.
///
/// # Errors
///
/// Returns `400` for empty content, `422` for a strict-mode conformance
/// rejection, `500` for database errors.
pub async fn ingest_csv(
    State(state): State<std::sync::Arc<AppState>>,
    Query(raw_params): Query<RawIngestParams>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<IngestOrValidateResponse> {
    let req = parse_ingest_request(&headers, &body, raw_params)?;
    let source = req
        .delivery
        .as_ref()
        .map_or("file-upload", |delivery| delivery.source.as_str());
    if !state.access_policy.can_write_source(source) {
        return Err(ApiError::Forbidden(
            "The writer credential does not own this source".to_string(),
        ));
    }
    if req.csv_content.trim().is_empty() {
        return Err(bad_request("CSV content is empty"));
    }

    // Validate the data without database access or ingestion.
    if req.validate_only {
        if req.delivery.is_some() {
            return Err(ApiError::UnprocessableEntity(
                "delivery controls are not supported with validate_only".to_string(),
            ));
        }
        let report = validate_csv(&req.csv_content)
            .map_err(|e| ApiError::UnprocessableEntity(format!("Failed to validate CSV: {e}")))?;
        return Ok(success(IngestOrValidateResponse::Validate(
            ValidateOnlyResponse::from_report(report),
        )));
    }

    if req.delivery.is_some() && !is_cost_and_usage_csv(&req.csv_content)? {
        return Err(ApiError::UnprocessableEntity(
            "delivery controls are only supported for CostAndUsage data".to_string(),
        ));
    }

    let content_length = req.csv_content.len();
    let policy = if req.strict_mode {
        ConformancePolicy::Strict
    } else {
        ConformancePolicy::default()
    };
    tracing::info!(
        content_length,
        strict = req.strict_mode,
        "Received CSV for ingestion"
    );

    // Validate the structure, then stream the CSV through the staging table.
    let delivery = req.delivery.unwrap_or_default();
    let result = IngestionPipeline::ingest_csv_with_delivery(
        &state.pool,
        &req.csv_content,
        policy,
        &delivery,
    )
    .await
    .map_err(|e| match e {
        costtorch_ingest::IngestError::IdentityConflict(reason) => ApiError::Conflict(reason),
        costtorch_ingest::IngestError::InvalidDelivery(reason) => {
            ApiError::UnprocessableEntity(reason)
        }
        costtorch_ingest::IngestError::ConformanceViolation(reason, _verdict) => {
            tracing::warn!(%reason, "Strict-mode conformance rejection");
            ApiError::UnprocessableEntity(format!(
                "FOCUS conformance check failed: missing mandatory column(s): {reason}"
            ))
        }
        other => {
            tracing::error!(%other, "Ingestion failed");
            ApiError::InternalServerError("Ingestion failed".to_string())
        }
    })?;

    tracing::info!(
        records_ingested = result.records_ingested,
        records_deduped = result.records_deduped,
        records_rejected = result.records_rejected,
        "Ingestion complete"
    );

    let status = if result.records_rejected == 0 {
        IngestStatus::Success
    } else if result.records_ingested + result.records_deduped > 0 {
        IngestStatus::PartialSuccess
    } else {
        IngestStatus::Rejected
    };
    let conformance = result.conformance;
    Ok(success(IngestOrValidateResponse::Ingest(Box::new(
        IngestResponse {
            status,
            records_total: result.records_total,
            records_ingested: result.records_ingested,
            records_deduped: result.records_deduped,
            records_rejected: result.records_rejected,
            issues: result.issues,
            conformance,
            delivery: result.delivery,
            trust: result.trust,
        },
    ))))
}

/// Detect whether CSV headers select the Cost & Usage dataset.
fn is_cost_and_usage_csv(csv_content: &str) -> Result<bool, ApiError> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(csv_content.as_bytes());
    let headers = reader.headers().map_err(|error| {
        ApiError::UnprocessableEntity(format!("Failed to read CSV headers: {error}"))
    })?;
    let headers: Vec<&str> = headers.iter().collect();
    Ok(FocusDataset::detect_from_headers(&headers) == FocusDataset::CostAndUsage)
}

/// Parse either a JSON [`IngestRequest`] or a raw `text/csv` (optionally gzip-encoded) body.
fn parse_ingest_request(
    headers: &HeaderMap,
    body: &Bytes,
    params: RawIngestParams,
) -> Result<IngestRequest, ApiError> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/json");
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let decoded_bytes: Vec<u8> = if headers
        .get(header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|encoding| encoding.trim().eq_ignore_ascii_case("gzip"))
    {
        let mut out = Vec::new();
        let mut decoder =
            MultiGzDecoder::new(body.as_ref()).take(MAX_DECOMPRESSED_CSV_BYTES as u64 + 1);
        let _ = decoder
            .read_to_end(&mut out)
            .map_err(|error| bad_request(format!("Invalid gzip request body: {error}")))?;
        if out.len() > MAX_DECOMPRESSED_CSV_BYTES {
            return Err(bad_request(
                "Decompressed request body exceeds 32 MiB limit",
            ));
        }
        out
    } else {
        body.to_vec()
    };

    if media_type == "text/csv" || media_type == "application/csv" {
        let csv_content = String::from_utf8(decoded_bytes)
            .map_err(|_| bad_request("CSV body must be valid UTF-8"))?;
        let has_delivery_params = params.source.is_some()
            || params.delivery_key.is_some()
            || params.mode.is_some()
            || params.replace_delivery_id.is_some();
        let delivery = if has_delivery_params {
            let mode = match (params.mode.as_deref(), params.replace_delivery_id) {
                (Some(_), Some(_)) => {
                    return Err(ApiError::UnprocessableEntity(
                        "Cannot specify both mode and replace_delivery_id".to_string(),
                    ));
                }
                (None, Some(delivery_id)) => DeliveryMode::Replace { delivery_id },
                (None | Some("reject_overlap"), None) => DeliveryMode::RejectOverlap,
                (Some("append"), None) => DeliveryMode::Append,
                (Some(other), None) => {
                    return Err(ApiError::UnprocessableEntity(format!(
                        "Unsupported delivery mode '{other}'"
                    )));
                }
            };
            let mut options = DeliveryOptions::default();
            if let Some(source) = params.source {
                options.source = source;
            }
            options.key = params.delivery_key;
            options.mode = mode;
            Some(options)
        } else {
            None
        };
        return Ok(IngestRequest {
            csv_content,
            strict_mode: params.strict_mode,
            validate_only: params.validate_only,
            delivery,
        });
    }

    serde_json::from_slice::<IngestRequest>(&decoded_bytes)
        .map_err(|error| bad_request(format!("Invalid JSON ingest payload: {error}")))
}

/// Untagged envelope so the response shape matches the request mode: an
/// `Ingest` payload for a normal ingest, or a `Validate` payload for
/// `validate_only`. Field names stay stable within each shape.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum IngestOrValidateResponse {
    /// Normal ingestion response.
    Ingest(Box<IngestResponse>),
    /// Dry-run validation response.
    Validate(ValidateOnlyResponse),
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    #[test]
    fn parses_raw_csv_and_gzip_ingest_requests() {
        let csv = "ProviderName,EffectiveCost\nAWS,10\n";
        let mut headers = HeaderMap::new();
        let _ = headers.insert(
            header::CONTENT_TYPE,
            "text/csv; charset=utf-8".parse().unwrap(),
        );
        let req = parse_ingest_request(
            &headers,
            &Bytes::from_static(csv.as_bytes()),
            RawIngestParams {
                strict_mode: true,
                validate_only: false,
                source: Some("aws-cur".into()),
                delivery_key: Some("k1".into()),
                mode: Some("append".into()),
                replace_delivery_id: None,
            },
        )
        .unwrap();
        assert_eq!(req.csv_content, csv);
        assert!(req.strict_mode);
        let delivery = req.delivery.unwrap();
        assert_eq!(delivery.source, "aws-cur");
        assert_eq!(delivery.key.as_deref(), Some("k1"));
        assert_eq!(delivery.mode, DeliveryMode::Append);

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(csv.as_bytes()).unwrap();
        let gz = encoder.finish().unwrap();
        let _ = headers.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
        let req_gz =
            parse_ingest_request(&headers, &Bytes::from(gz), RawIngestParams::default()).unwrap();
        assert_eq!(req_gz.csv_content, csv);
    }
}

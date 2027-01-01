//! Allocation telemetry stream ingestion and visibility routes.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use chrono::{DateTime, Datelike, Timelike, Utc};
use costtorch_core::allocation::{
    AllocationTelemetryBatch, AllocationTelemetryDeleteBatch, AllocationTelemetryRecord,
};
use costtorch_core::decimal::PgDecimal;
use costtorch_core::dimension::Granularity;
use serde::Serialize;
use sqlx::{FromRow, PgConnection};

use crate::error::{ApiError, ApiResult, bad_request, success};
use crate::state::AppState;

const MAX_BATCH_RECORDS: usize = 10_000;
const MAX_FILTERS: usize = 5;
const MAX_FILTER_VALUES: usize = 20;

/// Visible stream metadata and active-record totals.
#[derive(Debug, Serialize, FromRow)]
pub struct AllocationStreamResponse {
    /// Stable stream name referenced by allocation dimensions.
    pub name: String,
    /// Fixed stream granularity.
    pub granularity: String,
    /// Fixed set of FOCUS filter keys carried by every record.
    pub filter_keys: Vec<String>,
    /// `pending` when empty and `available` when active records exist.
    pub status: String,
    /// Number of active natural-key records.
    pub record_count: i64,
    /// Exact-decimal sum of active usage values.
    pub total_value: String,
    /// Most recent measurement timestamp accepted by the stream.
    pub last_record_at: Option<DateTime<Utc>>,
}

/// Collection returned by stream discovery.
#[derive(Debug, Serialize)]
pub struct AllocationStreamListResponse {
    /// Streams ordered by name.
    pub streams: Vec<AllocationStreamResponse>,
    /// Number of streams.
    pub count: usize,
}

/// Mutation result for batched telemetry operations.
#[derive(Debug, Serialize)]
pub struct TelemetryMutationResponse {
    /// Stream that received the operation.
    pub stream: String,
    /// Number of records written or soft-deleted.
    pub processed: usize,
    /// Current stream status after the mutation.
    pub status: String,
}

/// List allocation streams and their ingestion status.
///
/// # Errors
///
/// Returns an API error when stream summaries cannot be loaded.
pub async fn list_streams(
    State(state): State<std::sync::Arc<AppState>>,
) -> ApiResult<AllocationStreamListResponse> {
    let streams: Vec<AllocationStreamResponse> = sqlx::query_as(stream_summary_sql(""))
        .fetch_all(&state.pool)
        .await?;
    let count = streams.len();
    Ok(success(AllocationStreamListResponse { streams, count }))
}

/// Get the status of one allocation stream.
///
/// # Errors
///
/// Returns `404` for an unknown stream or an API error when it cannot be loaded.
pub async fn get_stream(
    State(state): State<std::sync::Arc<AppState>>,
    Path(name): Path<String>,
) -> ApiResult<AllocationStreamResponse> {
    validate_stream_name(&name)?;
    let row: Option<AllocationStreamResponse> =
        sqlx::query_as(stream_summary_sql("WHERE s.name = $1"))
            .bind(&name)
            .fetch_optional(&state.pool)
            .await?;
    let response =
        row.ok_or_else(|| ApiError::NotFound(format!("Allocation stream '{name}' not found")))?;
    Ok(success(response))
}

/// Add measurements to the values in one allocation stream.
///
/// # Errors
///
/// Returns an API error for an invalid batch, incompatible stream shape, or
/// failed database transaction.
pub async fn sum_records(
    State(state): State<std::sync::Arc<AppState>>,
    Path(name): Path<String>,
    Json(batch): Json<AllocationTelemetryBatch>,
) -> ApiResult<TelemetryMutationResponse> {
    mutate_records(&state, name, batch.records, Mutation::Sum).await
}

/// Replace measurements in one allocation stream.
///
/// # Errors
///
/// Returns an API error for an invalid batch, incompatible stream shape, or
/// failed database transaction.
pub async fn replace_records(
    State(state): State<std::sync::Arc<AppState>>,
    Path(name): Path<String>,
    Json(batch): Json<AllocationTelemetryBatch>,
) -> ApiResult<TelemetryMutationResponse> {
    mutate_records(&state, name, batch.records, Mutation::Replace).await
}

/// Soft-delete measurements from one allocation stream.
///
/// # Errors
///
/// Returns an API error for an invalid key batch, incompatible stream shape,
/// unknown stream, or failed database transaction.
pub async fn delete_records(
    State(state): State<std::sync::Arc<AppState>>,
    Path(name): Path<String>,
    Json(batch): Json<AllocationTelemetryDeleteBatch>,
) -> ApiResult<TelemetryMutationResponse> {
    validate_stream_name(&name)?;
    validate_batch_size(batch.records.len())?;
    let keys = batch
        .records
        .into_iter()
        .map(|record| {
            RecordKey::parse(
                record.timestamp,
                record.granularity,
                record.element_name,
                record.filters,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let shape = record_shape(keys.iter())?;
    let mut transaction = state.pool.begin().await?;
    let stream_id = lock_existing_stream(&mut transaction, &name, &shape).await?;
    let mut processed = 0_usize;
    for key in keys {
        let result = sqlx::query(
            "UPDATE allocation_telemetry_records \
             SET deleted_at = NOW(), updated_at = NOW() \
             WHERE stream_id = $1 AND recorded_at = $2 AND granularity = $3 \
               AND element_name = $4 AND filters = $5 AND deleted_at IS NULL",
        )
        .bind(stream_id)
        .bind(key.timestamp)
        .bind(shape.granularity)
        .bind(key.element_name)
        .bind(sqlx::types::Json(key.filters))
        .execute(&mut *transaction)
        .await?;
        let affected = usize::try_from(result.rows_affected()).map_err(|error| {
            ApiError::InternalServerError(format!("Invalid affected-row count: {error}"))
        })?;
        processed = processed.saturating_add(affected);
    }
    let status = refresh_stream_status(&mut transaction, stream_id).await?;
    transaction.commit().await?;
    Ok(success(TelemetryMutationResponse {
        stream: name,
        processed,
        status,
    }))
}

struct StreamShape {
    granularity: &'static str,
    filter_keys: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
enum Mutation {
    Sum,
    Replace,
}

async fn mutate_records(
    state: &AppState,
    name: String,
    records: Vec<AllocationTelemetryRecord>,
    mutation: Mutation,
) -> ApiResult<TelemetryMutationResponse> {
    validate_stream_name(&name)?;
    validate_batch_size(records.len())?;
    let measurements = records
        .into_iter()
        .map(Measurement::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    let shape = record_shape(measurements.iter().map(|record| &record.key))?;
    let mut transaction = state.pool.begin().await?;
    let stream_id = lock_or_create_stream(&mut transaction, &name, &shape).await?;
    let processed = measurements.len();
    let update = match mutation {
        Mutation::Sum => {
            "value = allocation_telemetry_records.value + EXCLUDED.value, deleted_at = NULL, updated_at = NOW()"
        }
        Mutation::Replace => "value = EXCLUDED.value, deleted_at = NULL, updated_at = NOW()",
    };
    let sql = format!(
        "INSERT INTO allocation_telemetry_records \
         (stream_id, recorded_at, granularity, element_name, value, filters) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (stream_id, recorded_at, granularity, element_name, filters) \
         DO UPDATE SET {update}"
    );
    for Measurement { key, value } in measurements {
        let _result = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(stream_id)
            .bind(key.timestamp)
            .bind(shape.granularity)
            .bind(key.element_name)
            .bind(value.into_inner())
            .bind(sqlx::types::Json(key.filters))
            .execute(&mut *transaction)
            .await?;
    }
    let status = refresh_stream_status(&mut transaction, stream_id).await?;
    transaction.commit().await?;
    Ok(success(TelemetryMutationResponse {
        stream: name,
        processed,
        status,
    }))
}

async fn lock_or_create_stream(
    connection: &mut PgConnection,
    name: &str,
    shape: &StreamShape,
) -> Result<i64, ApiError> {
    let _result = sqlx::query(
        "INSERT INTO allocation_streams (name, granularity, filter_keys) \
         VALUES ($1, $2, $3) ON CONFLICT (name) DO NOTHING",
    )
    .bind(name)
    .bind(shape.granularity)
    .bind(&shape.filter_keys)
    .execute(&mut *connection)
    .await?;
    lock_existing_stream(connection, name, shape).await
}

async fn lock_existing_stream(
    connection: &mut PgConnection,
    name: &str,
    shape: &StreamShape,
) -> Result<i64, ApiError> {
    let row: Option<(i64, String, Vec<String>)> = sqlx::query_as(
        "SELECT id, granularity, filter_keys FROM allocation_streams WHERE name = $1 FOR UPDATE",
    )
    .bind(name)
    .fetch_optional(&mut *connection)
    .await?;
    let (id, granularity, filter_keys) =
        row.ok_or_else(|| ApiError::NotFound(format!("Allocation stream '{name}' not found")))?;
    if granularity != shape.granularity || filter_keys != shape.filter_keys {
        return Err(ApiError::BadRequest {
            message: format!("Allocation stream '{name}' shape does not match"),
            details: Some(format!(
                "expected granularity={granularity}, filter_keys={filter_keys:?}"
            )),
        });
    }
    Ok(id)
}

async fn refresh_stream_status(
    connection: &mut PgConnection,
    stream_id: i64,
) -> Result<String, ApiError> {
    sqlx::query_scalar(
        "UPDATE allocation_streams s SET \
           status = CASE WHEN EXISTS (SELECT 1 FROM allocation_telemetry_records r \
                                      WHERE r.stream_id = s.id AND r.deleted_at IS NULL) \
                         THEN 'available' ELSE 'pending' END, \
           last_record_at = (SELECT MAX(recorded_at) FROM allocation_telemetry_records r \
                             WHERE r.stream_id = s.id AND r.deleted_at IS NULL), \
           updated_at = NOW() \
         WHERE s.id = $1 RETURNING status",
    )
    .bind(stream_id)
    .fetch_one(&mut *connection)
    .await
    .map_err(ApiError::from)
}

/// A normalized key and a strictly positive quantity representable by `PostgreSQL`.
struct Measurement {
    key: RecordKey,
    value: PgDecimal,
}

impl TryFrom<AllocationTelemetryRecord> for Measurement {
    type Error = ApiError;

    fn try_from(record: AllocationTelemetryRecord) -> Result<Self, Self::Error> {
        // Rust callers can construct the public DTO without going through Serde.
        let value = PgDecimal::try_from(record.value)
            .map_err(|_| bad_request("Telemetry value is outside the supported decimal range"))?;
        if *value.as_decimal() <= 0 {
            return Err(bad_request("Telemetry values must be greater than zero"));
        }
        if record.timestamp.nanosecond() != 0 {
            return Err(bad_request(
                "Telemetry timestamps must align to the start of their granularity bucket",
            ));
        }
        let key = RecordKey::parse(
            record.timestamp,
            record.granularity,
            record.element_name,
            record.filters,
        )?;
        Ok(Self { key, value })
    }
}

/// Canonical natural key shared by writes and soft deletes.
struct RecordKey {
    timestamp: DateTime<Utc>,
    granularity: Granularity,
    element_name: String,
    filters: BTreeMap<String, Vec<String>>,
}

impl RecordKey {
    fn parse(
        timestamp: DateTime<Utc>,
        granularity: Granularity,
        element_name: String,
        mut filters: BTreeMap<String, Vec<String>>,
    ) -> Result<Self, ApiError> {
        validate_element_name(&element_name)?;
        validate_bucket_alignment(timestamp, granularity)?;
        normalize_filters(&mut filters)?;
        Ok(Self {
            timestamp,
            granularity,
            element_name,
            filters,
        })
    }
}

fn record_shape<'a>(
    mut keys: impl Iterator<Item = &'a RecordKey>,
) -> Result<StreamShape, ApiError> {
    let first = keys
        .next()
        .ok_or_else(|| bad_request("Telemetry batches require at least one record"))?;
    if keys.any(|key| {
        key.granularity != first.granularity || key.filters.keys().ne(first.filters.keys())
    }) {
        return Err(bad_request(
            "Every record in a stream must use the same granularity and filter keys",
        ));
    }
    Ok(StreamShape {
        granularity: granularity_name(first.granularity),
        filter_keys: first.filters.keys().cloned().collect(),
    })
}

fn normalize_filters(filters: &mut BTreeMap<String, Vec<String>>) -> Result<(), ApiError> {
    if filters.len() > MAX_FILTERS {
        return Err(bad_request(
            "Telemetry records support at most five filters",
        ));
    }
    for (key, values) in filters {
        validate_filter_key(key)?;
        values.sort();
        values.dedup();
        if values.is_empty() || values.len() > MAX_FILTER_VALUES {
            return Err(bad_request(
                "Telemetry filters require between one and twenty values",
            ));
        }
        if values.iter().any(String::is_empty) {
            return Err(bad_request("Telemetry filter values cannot be empty"));
        }
        if values.iter().any(|value| value.contains('\0')) {
            return Err(bad_request("Telemetry filter values cannot contain NUL"));
        }
    }
    Ok(())
}

fn validate_stream_name(name: &str) -> Result<(), ApiError> {
    if !super::valid_stream_name(name) {
        return Err(bad_request("Invalid allocation stream name"));
    }
    Ok(())
}

fn validate_filter_key(key: &str) -> Result<(), ApiError> {
    let valid = key.strip_prefix("tag:").map_or_else(
        || costtorch_query::is_safe_identifier(key),
        costtorch_query::is_safe_tag_key,
    );
    if valid {
        Ok(())
    } else {
        Err(bad_request("Invalid telemetry filter key"))
    }
}

fn validate_element_name(name: &str) -> Result<(), ApiError> {
    if name.contains('\0') {
        return Err(bad_request("Telemetry element names cannot contain NUL"));
    }
    if name.trim().is_empty() || name.len() > 256 {
        Err(bad_request(
            "Telemetry element names must contain 1 to 256 characters",
        ))
    } else {
        Ok(())
    }
}

fn validate_batch_size(size: usize) -> Result<(), ApiError> {
    if size == 0 || size > MAX_BATCH_RECORDS {
        Err(bad_request(
            "Telemetry batches require between 1 and 10000 records",
        ))
    } else {
        Ok(())
    }
}

fn validate_bucket_alignment(
    timestamp: DateTime<Utc>,
    granularity: Granularity,
) -> Result<(), ApiError> {
    // Legacy writes could include fractional seconds. Deletes must still be
    // able to address those keys exactly at PostgreSQL's microsecond resolution.
    let on_hour = timestamp.minute() == 0
        && timestamp.second() == 0
        && timestamp.nanosecond().is_multiple_of(1000);
    let midnight = on_hour && timestamp.hour() == 0;
    let aligned = match granularity {
        Granularity::Hourly => on_hour,
        Granularity::Daily => midnight,
        Granularity::Weekly => midnight && timestamp.weekday() == chrono::Weekday::Mon,
        Granularity::Monthly => midnight && timestamp.day() == 1,
    };
    if aligned {
        Ok(())
    } else {
        Err(bad_request(
            "Telemetry timestamps must align to the start of their granularity bucket",
        ))
    }
}

const fn granularity_name(granularity: Granularity) -> &'static str {
    match granularity {
        Granularity::Hourly => "hourly",
        Granularity::Daily => "daily",
        Granularity::Weekly => "weekly",
        Granularity::Monthly => "monthly",
    }
}

fn stream_summary_sql(where_clause: &str) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(format!(
        "SELECT s.name, s.granularity, s.filter_keys, s.status, \
                COUNT(r.id)::BIGINT AS record_count, \
                COALESCE(SUM(r.value), 0)::TEXT AS total_value, \
                s.last_record_at \
         FROM allocation_streams s \
         LEFT JOIN allocation_telemetry_records r \
           ON r.stream_id = s.id AND r.deleted_at IS NULL \
         {where_clause} \
         GROUP BY s.id ORDER BY s.name"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    const KEY_FIELDS: &str = r#"
        "timestamp":"2026-08-01T00:00:00Z", "granularity":"daily",
        "element_name":"checkout", "filters":{"provider_name":["GCP","AWS","AWS"]}
    "#;

    fn record(value: &str) -> String {
        format!(r#"{{{KEY_FIELDS},"value":{value}}}"#)
    }

    #[test]
    fn checked_measurement_preserves_exact_usage_and_canonicalizes_its_key() {
        let exact = "9007199254740993.000000000000000001";
        let raw: AllocationTelemetryRecord = serde_json::from_str(&record(exact)).unwrap();
        let measurement = Measurement::try_from(raw).unwrap();
        assert_eq!(measurement.value.as_decimal().to_string(), exact);
        assert_eq!(measurement.key.filters["provider_name"], ["AWS", "GCP"]);
        let other = RecordKey::parse(
            measurement.key.timestamp,
            Granularity::Daily,
            "other".into(),
            BTreeMap::from([("provider_name".into(), vec!["Azure".into()])]),
        )
        .unwrap();
        let shape = record_shape([&measurement.key, &other].into_iter()).unwrap();
        assert_eq!(shape.filter_keys, ["provider_name"]);
        assert_eq!(shape.granularity, "daily");
    }

    #[test]
    fn direct_rust_input_cannot_bypass_decimal_bounds() {
        for scale in [16_384, i64::MIN, i64::MAX] {
            let mut raw: AllocationTelemetryRecord = serde_json::from_str(&record("1")).unwrap();
            raw.value = bigdecimal::BigDecimal::new(1.into(), scale);
            assert!(
                matches!(Measurement::try_from(raw), Err(ApiError::BadRequest { .. })),
                "scale {scale}"
            );
        }
    }

    async fn closed_pool_app() -> axum::Router {
        let pool = sqlx::PgPool::connect_lazy("postgres://localhost/unused").unwrap();
        pool.close().await;
        crate::routes::api_router(AppState::for_trusted_embedding(pool))
    }

    #[tokio::test]
    async fn rejects_invalid_keys_and_mixed_shapes_before_opening_a_transaction() {
        let app = closed_pool_app().await;
        for operation in ["sum", "replace", "delete"] {
            let valid = if operation == "delete" {
                format!("{{{KEY_FIELDS}}}")
            } else {
                record("9007199254740993.000000000000000001")
            };
            // Control: a valid batch reaches the closed pool and gets a database error.
            let response = post(&app, operation, &valid, &valid).await;
            assert_eq!(
                response.status(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "{operation}"
            );
            for invalid in [
                valid.replace("daily", "hourly"),
                valid.replace("provider_name", "service_category"),
                valid.replace("00:00:00Z", "12:00:00Z"),
                valid.replace("00:00:00Z", "00:00:00.000000001Z"),
                valid.replace("checkout", " "),
                valid.replace("GCP", ""),
                valid.replace("checkout", r"check\u0000out"),
                valid.replace("GCP", r"GC\u0000P"),
            ] {
                let response = post(&app, operation, &valid, &invalid).await;
                assert_eq!(
                    response.status(),
                    StatusCode::BAD_REQUEST,
                    "{operation}: {invalid}"
                );
            }
        }
    }

    #[tokio::test]
    async fn rejects_invalid_usage_before_opening_a_transaction() {
        let app = closed_pool_app().await;
        let valid = record("1");
        for operation in ["sum", "replace"] {
            let fractional = valid.replace("00:00:00Z", "00:00:00.001Z");
            assert_eq!(
                post(&app, operation, &valid, &fractional).await.status(),
                StatusCode::BAD_REQUEST
            );
            for value in ["0", r#""0.00""#, "-1", r#""-0.000000000000000001""#] {
                let response = post(&app, operation, &valid, &record(value)).await;
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
                let error: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    error["error"]["message"],
                    "Telemetry values must be greater than zero"
                );
            }
            for value in [
                "1e-16384",
                "1.0e-9223372036854775807",
                r#""1e9223372036854775808""#,
                r#""1_0""#,
                r#"" 1""#,
            ] {
                let response = post(&app, operation, &valid, &record(value)).await;
                assert_eq!(
                    response.status(),
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{operation}: {value}"
                );
            }
        }
    }

    async fn post(
        app: &axum::Router,
        operation: &str,
        first: &str,
        second: &str,
    ) -> axum::response::Response {
        let request = Request::post(format!(
            "/api/v1/allocation-streams/test/records/{operation}"
        ))
        .header("Content-Type", "application/json")
        .body(Body::from(format!(r#"{{"records":[{first},{second}]}}"#)))
        .unwrap();
        app.clone().oneshot(request).await.unwrap()
    }
}

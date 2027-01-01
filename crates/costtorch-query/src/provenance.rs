//! Read immutable Cost and Usage delivery evidence without changing its active revision.

use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;

/// Failures while reading archived delivery evidence.
#[derive(Debug, thiserror::Error)]
pub enum ProvenanceError {
    /// The row cursor or page size is outside the supported range.
    #[error("delivery row pagination requires after >= 0 and limit between 1 and 1000")]
    InvalidPagination,
    /// `PostgreSQL` could not read the archive.
    #[error("failed to read ingestion provenance")]
    Database(#[from] sqlx::Error),
}

/// A bounded, ordinal-ordered page of immutable source observations.
#[derive(Debug, Serialize)]
pub struct DeliveryRowPage {
    /// Delivery containing these observations.
    pub delivery_id: i64,
    /// Source rows, including rejected records and accepted normalized snapshots.
    pub rows: Vec<Value>,
    /// Last returned ordinal when another page exists; otherwise null.
    pub next_after: Option<i64>,
}

/// Return delivery metadata and its original outcome, excluding raw CSV bytes.
///
/// The active flag and metadata are read in one `PostgreSQL` statement snapshot.
///
/// # Errors
///
/// Returns a database error if the archive cannot be read.
pub async fn get_delivery(pool: &PgPool, id: i64) -> Result<Option<Value>, ProvenanceError> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id', d.id, 'source_id', d.source_id, 'source', s.name, 'key', d.delivery_key,
            'policy', d.policy, 'request_mode', d.request_mode,
            'content_sha256', encode(d.content_sha256, 'hex'),
            'validation_version', d.validation_version,
            'normalization_version', d.normalization_version,
            'supersedes_delivery_id', d.supersedes_delivery_id,
            'active', COALESCE((d.result->>'records_ingested')::bigint, 0) > 0 AND NOT EXISTS (SELECT 1 FROM ingestion_deliveries newer
                WHERE newer.supersedes_delivery_id = d.id AND newer.result IS NOT NULL),
            'result', d.result)
         FROM ingestion_deliveries d JOIN sources s ON s.id = d.source_id
         WHERE d.id = $1 AND d.result IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// Return the exact decoded CSV string originally submitted for this delivery.
///
/// # Errors
///
/// Returns a database error if the original content cannot be read.
pub async fn get_delivery_content(
    pool: &PgPool,
    id: i64,
) -> Result<Option<String>, ProvenanceError> {
    Ok(sqlx::query_scalar(
        "SELECT raw_csv FROM ingestion_deliveries WHERE id = $1 AND result IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// Validated exclusive-ordinal cursor pagination bounds (`after >= 0`, `1..=1000`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CursorPage {
    after: i64,
    limit: i64,
}

impl CursorPage {
    fn new(after: i64, limit: i64) -> Result<Self, ProvenanceError> {
        if after < 0 || !(1..=1000).contains(&limit) {
            return Err(ProvenanceError::InvalidPagination);
        }
        Ok(Self { after, limit })
    }

    const fn fetch_limit(self) -> i64 {
        self.limit + 1
    }
}

/// Read source rows after an exclusive logical-record ordinal.
///
/// A missing delivery returns `None`; an existing empty delivery returns an empty
/// page. Fetching one sentinel row makes `next_after` exact without a count query.
///
/// # Errors
///
/// Rejects a negative cursor or a page size outside 1–1000. Returns a database
/// error if the immutable source observations cannot be read.
pub async fn get_delivery_rows(
    pool: &PgPool,
    id: i64,
    after: i64,
    limit: i64,
) -> Result<Option<DeliveryRowPage>, ProvenanceError> {
    let cursor = CursorPage::new(after, limit)?;
    let page: Vec<(Option<i64>, Option<Value>)> = sqlx::query_as(
        "SELECT page.row_ordinal, page.record
         FROM ingestion_deliveries d LEFT JOIN LATERAL (
             SELECT r.row_ordinal, to_jsonb(r) AS record
             FROM ingestion_source_rows r
             WHERE r.delivery_id = d.id AND r.row_ordinal > $2
             ORDER BY r.row_ordinal LIMIT $3
         ) page ON TRUE
         WHERE d.id = $1 AND d.result IS NOT NULL ORDER BY page.row_ordinal",
    )
    .bind(id)
    .bind(cursor.after)
    .bind(cursor.fetch_limit())
    .fetch_all(pool)
    .await?;
    Ok(slice_delivery_rows(id, cursor, page))
}

/// Slice a sentinel-fetched delivery-row batch into a bounded page, converting
/// exact-decimal metric numbers in `normalized_record` to strings while preserving
/// the JSON types of non-metric fields.
fn slice_delivery_rows(
    delivery_id: i64,
    cursor: CursorPage,
    page: Vec<(Option<i64>, Option<Value>)>,
) -> Option<DeliveryRowPage> {
    if page.is_empty() {
        return None;
    }
    let mut rows = Vec::new();
    let mut last = None;
    let mut next_after = None;
    for (ordinal, record) in page {
        if i64::try_from(rows.len()).is_ok_and(|count| count == cursor.limit) {
            next_after = last;
            break;
        }
        if let (Some(ordinal), Some(mut record)) = (ordinal, record) {
            if let Some(Value::Object(normalized)) = record.get_mut("normalized_record") {
                for (name, value) in normalized {
                    if costtorch_core::metric::exact_decimal_result(name)
                        && let Value::Number(number) = value
                    {
                        *value = Value::String(number.to_string());
                    }
                }
            }
            rows.push(record);
            last = Some(ordinal);
        }
    }
    Some(DeliveryRowPage {
        delivery_id,
        rows,
        next_after,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cursor_page_validates_bounds_synchronously() {
        assert_eq!(
            CursorPage::new(0, 1).unwrap(),
            CursorPage { after: 0, limit: 1 }
        );
        assert_eq!(CursorPage::new(50, 1000).unwrap().fetch_limit(), 1001);
        for (after, limit) in [
            (-1, 100),
            (0, 0),
            (0, -1),
            (0, 1001),
            (0, i64::MAX),
            (i64::MIN, 1),
        ] {
            assert!(matches!(
                CursorPage::new(after, limit),
                Err(ProvenanceError::InvalidPagination)
            ));
        }
    }

    #[test]
    fn slice_delivery_rows_handles_missing_empty_sentinel_and_exact_decimals() {
        let two = CursorPage::new(0, 2).unwrap();
        assert!(slice_delivery_rows(7, two, Vec::new()).is_none());

        // LEFT JOIN returns one (None, None) row for an existing delivery with no source rows.
        let empty = slice_delivery_rows(7, two, vec![(None, None)]).unwrap();
        assert_eq!(empty.delivery_id, 7);
        assert!(empty.rows.is_empty());
        assert_eq!(empty.next_after, None);

        let exact_row: Value = serde_json::from_str(
            r#"{"normalized_record":{"id":9007199254740993,"billed_cost":1234567890123456.789012345}}"#,
        )
        .unwrap();
        let with_sentinel = slice_delivery_rows(
            7,
            two,
            vec![
                (Some(1), Some(exact_row)),
                (
                    Some(2),
                    Some(json!({"normalized_record":{"billed_cost":2}})),
                ),
                (
                    Some(3),
                    Some(json!({"normalized_record":{"billed_cost":3}})),
                ),
            ],
        )
        .unwrap();
        assert_eq!(with_sentinel.rows.len(), 2);
        assert_eq!(with_sentinel.next_after, Some(2));
        assert_eq!(
            with_sentinel.rows[0]["normalized_record"]["billed_cost"],
            json!("1234567890123456.789012345")
        );
        // Non-metric integers retain their original JSON numeric type.
        assert!(with_sentinel.rows[0]["normalized_record"]["id"].is_number());

        let exact_fit = slice_delivery_rows(
            7,
            two,
            vec![(Some(10), Some(json!({}))), (Some(11), Some(json!({})))],
        )
        .unwrap();
        assert_eq!(exact_fit.rows.len(), 2);
        assert_eq!(exact_fit.next_after, None);
    }
}

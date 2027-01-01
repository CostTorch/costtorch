//! Durable publication receipts preserve the boundary around unknown S3 writes.

use costtorch_test_utils::setup_pool;

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn publication_payload_and_completed_evidence_cannot_be_rewritten_or_erased() {
    let pool = setup_pool("daily_publication_evidence_guards").await;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO demo_s3_publications \
            (storage_identity, stream_version, object_key, billing_day, \
             baseline_generation_version, scale_bps, baseline_sha256, \
             content_sha256, content_csv, row_count) \
         VALUES ('test-store', 'daily-v1', 'daily/example.csv', '2026-10-11', \
                 'b2c-v1', 100, repeat('a', 64), repeat('b', 64), 'fixture', 1) \
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        sqlx::query("UPDATE demo_s3_publications SET content_csv='changed' WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .is_err()
    );
    let _ = sqlx::query(
        "UPDATE demo_s3_publications SET state='uploading', put_started_at=NOW() WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        sqlx::query(
            "UPDATE demo_s3_publications SET state='prepared', put_started_at=NULL WHERE id=$1"
        )
        .bind(id)
        .execute(&pool)
        .await
        .is_err()
    );
    let _ = sqlx::query(
        "UPDATE demo_s3_publications SET state='published', published_at=NOW(), object_etag='revision' WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        sqlx::query("UPDATE demo_s3_publications SET object_etag='other-revision' WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM demo_s3_publications WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("TRUNCATE demo_s3_publications")
            .execute(&pool)
            .await
            .is_err()
    );
    let retained: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM demo_s3_publications WHERE id=$1 AND state='published'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retained, 1);
}

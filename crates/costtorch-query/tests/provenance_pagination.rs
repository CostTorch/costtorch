//! Pagination errors must be rejected without attempting database access.

use costtorch_query::provenance::{ProvenanceError, get_delivery_rows};

#[tokio::test]
async fn invalid_archive_pagination_never_connects() {
    let pool = sqlx::PgPool::connect_lazy("postgres://unused@127.0.0.1:1/unused").unwrap();
    for (after, limit) in [
        (-1, 100),
        (0, 0),
        (0, -1),
        (0, 1001),
        (0, i64::MAX),
        (i64::MIN, 1),
    ] {
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            get_delivery_rows(&pool, 1, after, limit),
        )
        .await
        .expect("invalid bounds must be rejected before connecting");
        assert!(matches!(result, Err(ProvenanceError::InvalidPagination)));
    }
}

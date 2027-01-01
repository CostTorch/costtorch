//! Shared warning-policy submission for delivery, concurrency, and tracking tests.

use costtorch_ingest::{
    ConformancePolicy, DeliveryOptions, IngestError, IngestResult, IngestionPipeline,
};
use sqlx::PgPool;

pub async fn deliver(
    pool: &PgPool,
    csv: &str,
    options: &DeliveryOptions,
) -> Result<IngestResult, IngestError> {
    IngestionPipeline::ingest_csv_with_delivery(pool, csv, ConformancePolicy::Warn, options).await
}

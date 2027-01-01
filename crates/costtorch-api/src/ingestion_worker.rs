//! Durable S3 scans run independently of HTTP request deadlines.

use crate::AppState;
use costtorch_ingest::connectors::{ConnectorError, storage};
use std::sync::{Arc, atomic::Ordering};
use std::time::Duration;

/// Own the task so a stopped server cannot leave an orphan worker in its runtime.
pub struct IngestionWorker(tokio::task::JoinHandle<()>);

impl IngestionWorker {
    pub fn start(state: Arc<AppState>) -> Self {
        Self(tokio::spawn(run(state)))
    }

    pub async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for IngestionWorker {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn run(state: Arc<AppState>) {
    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let _ = interval.tick().await;
        if state.draining.load(Ordering::Acquire) {
            break;
        }
        if let Err(error) = tick(&state).await {
            // Display is intentionally sanitized; no input bytes or credential values.
            tracing::warn!(%error, "Managed ingestion worker could not complete its cycle");
        }
    }
}

async fn tick(state: &AppState) -> Result<(), ConnectorError> {
    let _ = storage::recover_interrupted(&state.pool).await?;
    let _ = storage::enqueue_due(&state.pool, 20).await?;
    for id in storage::pending_syncs(&state.pool, 20).await? {
        if state.draining.load(Ordering::Acquire) {
            break;
        }
        if let Err(error) = storage::run_sync(&state.pool, &state.s3_profiles, id).await {
            tracing::warn!(sync_id = id, %error, "Managed ingestion scan failed");
        }
    }
    Ok(())
}

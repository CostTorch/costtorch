#![deny(missing_docs)]
//! Serve the CostTorch HTTP API and embedded web interface with Axum.
//!
//! ## Endpoints
//!
//! | Method | Path | Purpose |
//! | --- | --- | --- |
//! | `GET` | `/api/v1/health`, `/ready`, `/live` | Check API and database readiness and liveness |
//! | `GET` | `/api/v1/capabilities` | Discover active deployment access mode and actor permissions |
//! | `GET` | `/api/v1/summary` | Summarize stored cost data |
//! | `GET` | `/api/v1/schema` | List columns, tags, metrics, and dimensions |
//! | `POST` | `/api/v1/query` | Query Cost and Usage data |
//! | `POST` | `/api/v1/{dataset}/query` | Query another FOCUS dataset |
//! | `GET` | `/api/v1/dimensions`, `/dimensions/{name}`, `/dimensions/{name}/values` | Read stored dimensions and values |
//! | `POST` | `/api/v1/dimensions/validate`, `/dimensions/preview` | Validate or preview dimension drafts |
//! | `GET`, `POST` | `/api/v1/allocation-streams`, `/allocation-streams/{name}/records/{op}` | Inspect and manage allocation telemetry streams |
//! | `GET`, `POST` | `/api/v1/change-sets`, `/change-sets/{id}`, `/rebase`, `/validate`, `/commit` | Author, validate, and publish durable proposals |
//! | `GET`, `POST` | `/api/v1/validation-runs/{id}`, `/validation-runs/{id}/cancel` | Inspect or cancel proposal validation runs |
//! | `GET`, `POST` | `/api/v1/charts`, `/charts/{name}/result`, `/releases`, `/releases/{id}/rollback` | Read published charts and manage model releases |
//! | `POST` | `/api/v1/assistant` | Invoke the bounded proposal authoring assistant |
//! | `GET`, `POST` | `/api/v1/actors`, `/actors/{id}/revoke` | Manage revocable human and agent principals |
//! | `POST` | `/api/v1/ingest` | Validate or ingest FOCUS CSV data |
//! | `GET` | `/api/v1/ingestion/deliveries/{id}`, `/rows`, `/content` | Inspect immutable delivery provenance and source data |
//! | `POST` | `/api/v1/reconciliation/invoice-tie-out` | Reconcile billed cost |
//!
//! ## Starting the server
//!
//! The server embeds the compiled web files with `rust-embed`. The fallback
//! serves the single-page application for paths outside `/api/v1/`.
//!
//! ```no_run
//! use costtorch_api::serve;
//! use sqlx::PgPool;
//!
//! #[tokio::main]
//! async fn main() {
//!     let pool = PgPool::connect("postgres://...").await.unwrap();
//!     serve(pool, "0.0.0.0:8080").await.unwrap();
//! }
//! ```

async fn shutdown_signal(state: std::sync::Arc<AppState>) {
    let interrupt = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "Signal registration failed");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                let _ = signal.recv().await;
            }
            Err(error) => tracing::error!(%error, "SIGTERM registration failed"),
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { () = interrupt => {}, () = terminate => {} }
    state
        .draining
        .store(true, std::sync::atomic::Ordering::Release);
    let mut tasks = state.validation_tasks.lock().await;
    for (_, handle) in tasks.drain() {
        handle.abort();
    }
    drop(tasks);
    tracing::info!("Draining HTTP requests before closing database connections");
}

mod assistant;
mod auth_primitives;
mod browser_sessions;
pub mod error;
mod http_client;
mod identities;
mod ingestion_management;
mod ingestion_worker;
pub mod oidc;
mod proposals;
pub mod routes;
pub mod scim;
pub mod security;
pub mod sso;
pub mod state;

pub use http_client::http_client_builder;
pub use state::AppState;

use costtorch_core::config::AppConfig;
use sqlx::PgPool;

/// Start the HTTP API server using environment configuration.
///
/// The server binds to `bind_addr` and uses the specified connection pool.
///
/// # Errors
///
/// Returns an I/O error if configuration is invalid or the TCP listener fails to bind.
pub async fn serve(pool: PgPool, bind_addr: &str) -> Result<(), std::io::Error> {
    serve_with_config(pool, bind_addr, &AppConfig::default()).await
}

/// Start the HTTP API server with optional file defaults overridden by environment variables.
///
/// # Errors
///
/// Returns an I/O error if configuration is invalid or the TCP listener fails to bind.
pub async fn serve_with_config(
    pool: PgPool,
    bind_addr: &str,
    config: &AppConfig,
) -> Result<(), std::io::Error> {
    let app_state = AppState::from_config_and_env(pool.clone(), config)
        .await
        .map_err(std::io::Error::other)?;
    let app = routes::api_router(app_state.clone());

    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    tracing::info!("Listening on {bind_addr}");

    let worker = ingestion_worker::IngestionWorker::start(app_state.clone());
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(app_state))
        .await;
    worker.stop().await;
    pool.close().await;
    result
}

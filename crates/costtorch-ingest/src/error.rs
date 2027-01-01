//! Ingestion error types.
//!
//! Variants preserve underlying error sources so callers and observability
//! tooling can inspect the complete causal chain.

use std::path::PathBuf;

use crate::conformance::ConformanceVerdict;

/// Errors that can occur during ingestion.
#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    /// A source file could not be opened or read.
    #[error("failed to read source file {}", path.display())]
    ReadError {
        /// Path that could not be read.
        path: PathBuf,
        /// Underlying filesystem error.
        #[source]
        source: std::io::Error,
    },

    /// CSV decoding or encoding failed.
    #[error("failed to {operation}")]
    CsvError {
        /// Operation being attempted when the error occurred.
        operation: String,
        /// Underlying CSV error.
        #[source]
        source: csv::Error,
    },

    /// Non-CSV I/O failed while preparing an ingest batch.
    #[error("failed to {operation}")]
    IoError {
        /// Operation being attempted when the error occurred.
        operation: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// Prepared CSV bytes were not valid UTF-8.
    #[error("failed to decode prepared CSV as UTF-8")]
    EncodingError {
        /// Underlying UTF-8 conversion error.
        #[source]
        source: std::string::FromUtf8Error,
    },

    /// A record violated a FOCUS or ingestion parsing contract.
    #[error("failed to parse billing record: {0}")]
    ParseError(String),

    /// A `PostgreSQL` operation failed.
    #[error("database error while attempting to {operation}")]
    DatabaseError {
        /// Database operation that failed.
        operation: &'static str,
        /// Underlying `SQLx` error.
        #[source]
        source: sqlx::Error,
    },

    /// A source/key identity was reused with different bytes or intent.
    #[error("delivery identity conflict: {0}")]
    IdentityConflict(String),

    /// Delivery metadata, scope, overlap, or correction intent was invalid.
    #[error("invalid delivery: {0}")]
    InvalidDelivery(String),

    /// Strict-mode FOCUS conformance rejection — a mandatory column is missing.
    /// Carries the verdict so the API layer can surface it to the caller.
    #[error("FOCUS conformance check failed: missing mandatory column(s): {0}")]
    ConformanceViolation(String, Box<ConformanceVerdict>),
}

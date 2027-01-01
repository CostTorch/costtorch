//! Read-only object-storage connectors for independent immutable FOCUS drops.

pub mod config;
pub mod s3;
pub mod storage;
mod worker;

/// Connector failures retain diagnostic causes but expose only safe summaries.
#[derive(Debug, thiserror::Error)]
pub enum ConnectorError {
    /// A source or queued sync no longer exists.
    #[error("ingestion source or sync run was not found")]
    NotFound,
    /// An operation conflicts with a source's existing immutable configuration.
    #[error("ingestion source conflict: {0}")]
    Conflict(&'static str),
    /// The source is paused; no new sync can be queued.
    #[error("enable this ingestion source before requesting a sync")]
    SourceDisabled,
    /// Listing succeeded, but the bounded object-read probe failed.
    #[error("S3 list access succeeded but object read access could not be verified")]
    ReadProbe(#[source] Box<Self>),
    /// Operational state could not be persisted.
    #[error("ingestion connector database operation failed")]
    Database(#[from] sqlx::Error),
    /// A decoded FOCUS file failed ingestion.
    #[error("FOCUS object processing failed")]
    Ingestion(#[from] crate::IngestError),
    /// Operator JSON could not be decoded.
    #[error("invalid operator S3 connection profile configuration")]
    ProfileJson(#[source] serde_json::Error),
    /// A typed setting is invalid; the message never includes credentials.
    #[error("invalid S3 connector setting: {0}")]
    Configuration(&'static str),
    /// A profile's operator-owned credential reference could not be resolved.
    #[error("the configured S3 credential profile is unavailable")]
    Credentials,
    /// The object-storage operation failed.
    #[error("S3 storage request failed")]
    Storage(#[from] object_store::Error),
    /// An object exceeded the bounded transfer or expansion budget.
    #[error("FOCUS object exceeds the 64 MiB transfer or decoded-content limit")]
    ObjectTooLarge,
    /// The download did not match the listed immutable object revision.
    #[error("FOCUS object changed between listing and download; retry after it settles")]
    ObjectChanged,
    /// Object bytes could not be expanded.
    #[error("FOCUS object could not be decompressed")]
    Decompression(#[source] std::io::Error),
    /// Decoded content was not valid UTF-8.
    #[error("FOCUS object is not UTF-8 text")]
    Encoding(#[source] std::string::FromUtf8Error),
    /// FOCUS JSON Lines could not be re-encoded for the ingestion boundary.
    #[error("FOCUS JSON Lines could not be decoded")]
    JsonLines(#[source] crate::focus_jsonl::FocusJsonLinesError),
    /// Listing or downloading exceeded the overall connector operation budget.
    #[error("S3 connector operation timed out")]
    Timeout,
}

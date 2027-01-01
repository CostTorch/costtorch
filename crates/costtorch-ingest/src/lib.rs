#![deny(missing_docs)]
//! Validate and ingest FOCUS CSV data into `PostgreSQL`.
//!
//! The crate accepts data that already uses FOCUS. Configured S3-compatible
//! connectors discover independent immutable FOCUS files; provider-native
//! schemas and conversion adapters remain outside the ingestion boundary.
//!
//! The ingestion pipeline:
//!
//! 1. Detects the FOCUS dataset from the CSV header
//! 2. Runs structural checks
//! 3. Copies text into a connection-local staging table
//! 4. Runs the applicable typed SQL transformation
//! 5. Applies the dataset conflict rules.

pub mod conformance;
pub mod connectors;
pub mod delivery;

pub mod error;
pub mod focus_csv;
mod import_history;
pub mod pipeline;
pub mod trust;
pub mod validator;

pub use costtorch_focus_spec::focus_jsonl;
pub use costtorch_focus_spec::focus13;

pub use conformance::{
    ConformanceDeviation, ConformancePolicy, ConformanceVerdict, SemanticFinding, ValidationReport,
    validate_csv,
};
pub use delivery::{DeliveryMode, DeliveryOptions, DeliveryReceipt};

pub use error::IngestError;
pub use focus_csv::ParsedFocusData;
pub use pipeline::{IngestIssue, IngestResult, IngestionPipeline};
pub use trust::{DeliveryTrust, ExportProfile};
pub use validator::{ValidationRule, ValidationWarning, validate_record};

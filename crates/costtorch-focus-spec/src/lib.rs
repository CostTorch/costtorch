#![deny(missing_docs)]
//! Database-free FOCUS specification validation and transport decoding.
//!
//! This crate isolates FOCUS 1.3 conformance evaluation, evidence manifests,
//! and FOCUS JSON Lines decoding from `PostgreSQL` ingestion so CLI tools and
//! offline validators compile and execute without database dependencies.

pub mod columns;
pub mod focus13;
pub mod focus_jsonl;

pub use focus13::*;

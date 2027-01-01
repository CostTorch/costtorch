//! Typed request, model, and assertion payloads for durable proposals.

use costtorch_core::decimal::PgDecimal;
use costtorch_core::dimension::{Dimension, QuerySpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;

pub(super) const ENGINE: &str = "proposal-v3";

/// Saved chart definition staged or published as part of a model release.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Chart {
    /// Stable chart identifier.
    pub name: String,
    /// Human-readable chart title.
    pub title: String,
    /// Chart presentation kind.
    pub kind: ChartKind,
    /// Underlying query specification.
    pub spec: QuerySpec,
}

/// Supported chart visualizations for published charts.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    /// Bar chart grouped by one dimension.
    Bar,
    /// Time-series chart with bucketed periods.
    TimeSeries,
    /// Tabular breakdown.
    Table,
}

/// Complete durable proposal payload overlaying dimensions, charts, and assertions.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    /// Short human-readable summary of the proposal.
    pub title: String,
    /// Optional rationale or business context.
    #[serde(default)]
    pub description: String,
    /// Dimension definitions to create or replace.
    #[serde(default)]
    pub dimensions: Vec<Value>,
    /// Chart definitions to create or replace.
    #[serde(default)]
    pub charts: Vec<Chart>,
    /// Stored dimension names to delete upon publication.
    #[serde(default)]
    pub delete_dimensions: Vec<String>,
    /// Stored chart names to delete upon publication.
    #[serde(default)]
    pub delete_charts: Vec<String>,
    /// Exact decimal assertions verified during snapshot validation.
    #[serde(default)]
    pub assertions: Vec<Assertion>,
    /// Optional explicit query scope used for dimension coverage validation.
    #[serde(default)]
    pub validation_scope: Option<QuerySpec>,
}

/// Retain the original decimal string for durable drafts and the exact operand
/// for comparisons. Never reinterpret the presentation string as a number.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct AssertionAmount {
    pub(super) text: String,
    pub(super) amount: PgDecimal,
}

impl TryFrom<String> for AssertionAmount {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        if text.len() > 256 {
            return Err("Cost assertion exceeds 256 bytes");
        }
        let amount = text.parse().map_err(|_| "Invalid exact cost assertion")?;
        Ok(Self { text, amount })
    }
}

impl From<AssertionAmount> for String {
    fn from(value: AssertionAmount) -> Self {
        value.text
    }
}

/// Exact financial invariant evaluated during proposal validation.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Assertion {
    /// Assert exact metric total for one chart bucket.
    BucketCost {
        /// Target chart name in the proposal.
        chart: String,
        /// Dimension column name in the chart result.
        dimension: String,
        /// Expected bucket label.
        value: String,
        /// Canonical metric name.
        metric: String,
        /// Exact decimal string expected.
        expected: AssertionAmount,
    },
    /// Assert an upper bound on unassigned positive spend for a classification dimension.
    MaxUnassignedPositiveCost {
        /// Dimension name evaluated for classification coverage.
        dimension: String,
        /// Canonical money metric name.
        metric: String,
        /// Nonnegative exact decimal maximum.
        maximum: AssertionAmount,
    },
}

/// Request body to edit an existing draft proposal at an expected revision.
#[derive(Debug, Deserialize)]
pub struct Edit {
    /// Optimistic concurrency revision observed by the caller.
    pub expected_revision: i64,
    /// Complete replacement proposal payload.
    pub proposal: Proposal,
}

/// Request body carrying only the caller's expected draft revision.
#[derive(Debug, Deserialize)]
pub struct Revision {
    /// Optimistic concurrency revision observed by the caller.
    pub expected_revision: i64,
}

/// Request body to atomically publish a validated proposal.
#[derive(Debug, Deserialize)]
pub struct Commit {
    /// Expected draft revision matching the validation run.
    pub expected_revision: i64,
    /// Identifier of the passed validation run.
    pub validation_id: i64,
    /// Caller-supplied idempotency key for safe retries.
    pub idempotency_key: String,
}

/// Optional query parameters for listing change sets.
#[derive(Debug, Deserialize)]
pub struct ListParams {
    /// Filter change sets by lifecycle status (`draft` or `committed`).
    pub status: Option<ChangeSetStatus>,
}

/// Lifecycle status filter for change sets.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeSetStatus {
    /// Uncommitted draft proposal.
    Draft,
    /// Published model release proposal.
    Committed,
}

impl ChangeSetStatus {
    pub(super) const fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Committed => "committed",
        }
    }
}

/// Snapshot of the organization's published dimensions and charts.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub(super) struct Model {
    pub(super) dimensions: Vec<Dimension>,
    pub(super) charts: Vec<Chart>,
}

pub(super) fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::UnprocessableEntity(message.into())
}

pub(super) fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, ApiError> {
    serde_json::from_value(v).map_err(|e| invalid(e.to_string()))
}

pub(super) fn value<T: Serialize>(v: &T) -> Result<Value, ApiError> {
    serde_json::to_value(v).map_err(|_| invalid("Cannot serialize proposal"))
}

pub(super) fn key(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

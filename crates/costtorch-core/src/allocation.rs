//! Shared-cost allocation definitions and telemetry wire types.

use std::collections::BTreeMap;

use bigdecimal::BigDecimal;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::decimal::PgDecimal;
use crate::dimension::Granularity;
use crate::filter::FilterTree;

/// Complete shared-cost allocation attached to an allocation dimension.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllocationDefinition {
    /// Existing grouping dimension whose elements receive direct and allocated spend.
    pub base_dimension: String,
    /// Ordered shared-spend rules. The first matching rule owns a cost row.
    pub rules: Vec<AllocationRule>,
}

/// One shared-spend pool and the method used to distribute it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllocationRule {
    /// Stable human-readable rule identifier.
    pub name: String,
    /// Cost rows that make up this shared-spend pool.
    pub spend_filter: FilterTree,
    /// Distribution method and its method-specific inputs.
    pub method: AllocationMethod,
    /// Optional include and exclude lists for recipient elements.
    #[serde(default)]
    pub recipients: RecipientSelection,
}

/// How a shared-spend pool is distributed across elements.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AllocationMethod {
    /// Every eligible element receives the same share.
    Even,
    /// Shares follow each element's effective cost in the same time bucket.
    Proportional {
        /// Optional filter narrowing the attributable spend used as the basis.
        #[serde(default)]
        basis_filter: Option<FilterTree>,
    },
    /// Shares follow exact-decimal usage measurements in a named stream.
    Telemetry {
        /// Allocation telemetry stream name.
        stream: String,
    },
}

/// Optional recipient include and exclude lists for rule-based allocation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecipientSelection {
    /// When non-empty, only these base-dimension elements receive spend.
    #[serde(default)]
    pub include: Vec<String>,
    /// Elements excluded after applying the include list.
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// One exact-decimal operational measurement used for telemetry allocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllocationTelemetryRecord {
    /// Start timestamp of the measurement bucket.
    pub timestamp: DateTime<Utc>,
    /// Bucket size. A stream uses one granularity consistently.
    pub granularity: Granularity,
    /// Allocation recipient such as a microservice, team, or customer.
    pub element_name: String,
    /// Positive usage quantity. This is never converted through floating point.
    #[serde(deserialize_with = "deserialize_usage")]
    pub value: BigDecimal,
    /// Optional FOCUS dimension filters scoping the measurement.
    #[serde(default)]
    pub filters: BTreeMap<String, Vec<String>>,
}

// Read the original token: arbitrary-precision Value decoding can also treat
// an object containing serde_json's private number key as a decimal.
fn deserialize_usage<'de, D: serde::Deserializer<'de>>(input: D) -> Result<BigDecimal, D::Error> {
    use serde::de::Error;
    use serde_json::value::RawValue;

    let raw = Box::<RawValue>::deserialize(input)?;
    let decoded;
    let text = if raw.get().starts_with('"') {
        decoded = serde_json::from_str::<String>(raw.get()).map_err(D::Error::custom)?;
        &decoded
    } else {
        raw.get()
    };
    text.parse::<PgDecimal>()
        .map(PgDecimal::into_inner)
        .map_err(D::Error::custom)
}

/// Batched telemetry ingestion request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllocationTelemetryBatch {
    /// Measurements to sum or replace.
    pub records: Vec<AllocationTelemetryRecord>,
}

/// Natural key of a telemetry record used by the delete operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllocationTelemetryRecordKey {
    /// Start timestamp of the measurement bucket.
    pub timestamp: DateTime<Utc>,
    /// Bucket size.
    pub granularity: Granularity,
    /// Allocation recipient.
    pub element_name: String,
    /// Optional FOCUS dimension filters scoping the measurement.
    #[serde(default)]
    pub filters: BTreeMap<String, Vec<String>>,
}

/// Batched telemetry soft-delete request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllocationTelemetryDeleteBatch {
    /// Natural keys of measurements to hide.
    pub records: Vec<AllocationTelemetryRecordKey>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserialize_proportional_allocation_definition() {
        let definition: AllocationDefinition = serde_json::from_str(
            r#"{
                "base_dimension": "microservice",
                "rules": [{
                    "name": "shared-networking",
                    "spend_filter": {
                        "type": "condition",
                        "column": "service_category",
                        "op": "eq",
                        "value": "Networking"
                    },
                    "method": {
                        "type": "proportional",
                        "basis_filter": {
                            "type": "condition",
                            "column": "service_category",
                            "op": "neq",
                            "value": "Networking"
                        }
                    }
                }]
            }"#,
        )
        .expect("allocation definition should parse");

        assert_eq!(definition.base_dimension, "microservice");
        assert_eq!(definition.rules.len(), 1);
        assert!(matches!(
            definition.rules[0].method,
            AllocationMethod::Proportional { .. }
        ));
    }

    fn telemetry_record(value: &str) -> serde_json::Result<AllocationTelemetryRecord> {
        serde_json::from_str(&format!(
            r#"{{
                "timestamp": "2026-08-01T00:00:00Z",
                "granularity": "daily",
                "element_name": "checkout",
                "value": {value}
            }}"#
        ))
    }

    #[test]
    fn telemetry_numbers_and_strings_preserve_precision_and_scale() {
        let expected = "12345678901234567890.12345678901234567890";
        for value in [expected.to_owned(), format!(r#""{expected}""#)] {
            let record = telemetry_record(&value).expect("exact usage");
            assert_eq!(record.value.to_string(), expected);
            assert!(record.filters.is_empty());
            let wire = serde_json::to_value(record).unwrap();
            assert_eq!(wire["value"], expected);
        }
        for token in ["125e-2", r#""125e-2""#, r#""1\u002e25""#] {
            assert_eq!(telemetry_record(token).unwrap().value.to_string(), "1.25");
        }
    }

    #[test]
    fn malformed_and_unbounded_usage_fails_during_deserialization() {
        for token in [
            "null",
            "true",
            "[]",
            "{}",
            r#""""#,
            r#""1_0""#,
            r#"" 1""#,
            r#""1 ""#,
            r#""1e""#,
            r#""NaN""#,
            r#"{"$serde_json::private::Number":"10"}"#,
        ] {
            assert!(telemetry_record(token).is_err(), "{token}");
        }
        for number in [
            "1e-16384",
            "1.1e-16383",
            "1e131072",
            "1e-9223372036854775808",
            "1.0e-9223372036854775807",
            "1e9223372036854775808",
        ] {
            assert!(telemetry_record(number).is_err(), "{number}");
            assert!(
                telemetry_record(&format!(r#""{number}""#)).is_err(),
                "{number}"
            );
        }
    }
}

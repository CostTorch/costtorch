//! Delivery identity and correction options for Cost and Usage ingestion.

#![expect(
    clippy::empty_enums,
    reason = "Serde generates empty field enums for tagged variants with no accepted fields"
)]

use serde::{Deserialize, Serialize};

/// Identity and overlap intent for one Cost and Usage delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeliveryOptions {
    /// Stable source namespace. The default is the shared file-upload namespace.
    pub source: String,
    /// Idempotency key scoped to the source. Exact CSV SHA-256 is used when absent.
    pub key: Option<String>,
    /// Explicit overlap or correction intent.
    pub mode: DeliveryMode,
    /// Optional declared export contract, frozen with the delivery outcome.
    pub profile: Option<crate::trust::ExportProfile>,
}

impl Default for DeliveryOptions {
    fn default() -> Self {
        Self {
            source: "file-upload".to_string(),
            key: None,
            mode: DeliveryMode::default(),
            profile: None,
        }
    }
}

/// How a Cost and Usage delivery may affect the active projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeliveryMode {
    /// Reject any overlap with the active provider/account billing scope.
    #[default]
    RejectOverlap,
    /// Append despite provenanced overlap, while still blocking legacy rows.
    Append,
    /// Atomically replace one completed active delivery from the same source.
    Replace {
        /// Delivery being corrected.
        delivery_id: i64,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum DeliveryModeWire {
    RejectOverlap {},
    Append {},
    Replace { delivery_id: i64 },
}

impl<'de> Deserialize<'de> for DeliveryMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match DeliveryModeWire::deserialize(deserializer)? {
            DeliveryModeWire::RejectOverlap {} => Ok(Self::RejectOverlap),
            DeliveryModeWire::Append {} => Ok(Self::Append),
            DeliveryModeWire::Replace { delivery_id } => Ok(Self::Replace { delivery_id }),
        }
    }
}

/// Delivery ledger information returned after ingestion or replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryReceipt {
    /// Immutable delivery identifier.
    pub id: i64,
    /// Whether this attempt replayed a completed delivery.
    pub replayed: bool,
    /// Whether this delivery currently contributes to the active projection.
    pub active: bool,
    /// Delivery replaced by this revision, when applicable.
    pub supersedes_delivery_id: Option<i64>,
    /// Number of active records removed by this correction.
    pub records_replaced: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_reject_unknown_fields() {
        let error =
            serde_json::from_value::<DeliveryOptions>(serde_json::json!({"unexpected": true}))
                .expect_err("unknown fields must be rejected");
        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn replace_mode_uses_tagged_snake_case_shape() {
        let mode = DeliveryMode::Replace { delivery_id: 42 };
        assert_eq!(
            serde_json::to_value(mode).expect("serialize"),
            serde_json::json!({"type":"replace", "delivery_id":42})
        );
    }

    #[test]
    fn modes_reject_extra_or_misspelled_target_fields() {
        for value in [
            serde_json::json!({"type":"append", "extra":true}),
            serde_json::json!({"type":"replace", "delivery_id":42, "extra":true}),
            serde_json::json!({"type":"replace", "delivery_Id":42}),
        ] {
            assert!(serde_json::from_value::<DeliveryMode>(value).is_err());
        }
    }
}

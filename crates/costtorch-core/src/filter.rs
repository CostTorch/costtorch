//! Filter tree types for parameterized SQL `WHERE` clauses.
//!
//! Filters are expressed as a recursive tree of AND/OR/NOT nodes with leaf
//! conditions on FOCUS columns, tags, or stored column expressions.

use serde::{Deserialize, Serialize};

/// A recursive logical node or condition.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FilterTree {
    /// All child filters must match.
    And {
        /// Child predicates that must all match.
        filters: Vec<Self>,
    },
    /// At least one child filter must match.
    Or {
        /// Child predicates where at least one must match.
        filters: Vec<Self>,
    },
    /// Inverts the child filter.
    Not {
        /// Child predicate whose result is inverted.
        filter: Box<Self>,
    },

    /// Matches rows where the complete child predicate is false or SQL NULL.
    /// This predicate is reserved for internal allocation classification.
    #[serde(skip)]
    NotTrue {
        /// Predicate whose TRUE rows are excluded.
        filter: Box<Self>,
    },

    /// Leaf condition comparing a column to a value.
    Condition(Condition),
}

impl FilterTree {
    /// Whether this tree fits external depth, node, field, and value budgets.
    pub fn within_budget(&self) -> bool {
        let mut pending = vec![(self, 1_usize)];
        let mut nodes = 0_usize;
        while let Some((filter, depth)) = pending.pop() {
            nodes += 1;
            if nodes > 256 || depth > 32 {
                return false;
            }
            match filter {
                Self::And { filters } | Self::Or { filters } => {
                    if filters.len() > 256 {
                        return false;
                    }
                    pending.extend(filters.iter().map(|child| (child, depth + 1)));
                }
                Self::Not { filter } | Self::NotTrue { filter } => {
                    pending.push((filter, depth + 1));
                }
                Self::Condition(condition) => {
                    if condition.column.len() > 128
                        || condition.value.to_string().len() > 16_384
                        || condition
                            .value
                            .as_array()
                            .is_some_and(|values| values.len() > 500)
                    {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// A single comparison condition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Condition {
    /// The column or expression to compare.
    /// Can be a FOCUS column, `tag:<key>`, or a built-in or tag dimension.
    pub column: String,
    /// The comparison operator.
    pub op: FilterOp,
    /// The value to compare against.
    ///
    /// Required for most operators. Ignored for `is_null` and `is_not_null`
    /// (omit or set to `null`).
    #[serde(default = "default_null_value")]
    pub value: serde_json::Value,
}

/// Supported filter operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    /// Equals
    #[serde(rename = "eq")]
    Eq,
    /// Not equals
    #[serde(rename = "neq")]
    Neq,
    /// Greater than
    #[serde(rename = "gt")]
    Gt,
    /// Greater than or equal
    #[serde(rename = "gte")]
    Gte,
    /// Less than
    #[serde(rename = "lt")]
    Lt,
    /// Less than or equal
    #[serde(rename = "lte")]
    Lte,
    /// Value is in a list
    #[serde(rename = "in")]
    In,
    /// Value is not in a list
    #[serde(rename = "not_in")]
    NotIn,
    /// SQL LIKE pattern
    #[serde(rename = "like")]
    Like,
    /// SQL ILIKE pattern (case-insensitive)
    #[serde(rename = "ilike")]
    Ilike,
    /// IS NULL (value is ignored)
    #[serde(rename = "is_null")]
    IsNull,
    /// IS NOT NULL (value is ignored)
    #[serde(rename = "is_not_null")]
    IsNotNull,
    /// JSONB contains
    #[serde(rename = "contains")]
    Contains,
    /// JSONB is contained by
    #[serde(rename = "contained_in")]
    ContainedIn,
    /// Between two values (value should be an array of two elements)
    #[serde(rename = "between")]
    Between,
}

/// Default value for `Condition::value` — returns `Value::Null`.
/// Used by serde when the `value` field is omitted from JSON.
const fn default_null_value() -> serde_json::Value {
    serde_json::Value::Null
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserialize_complex_filter() {
        let json = r#"{
            "type": "and",
            "filters": [
                {
                    "type": "or",
                    "filters": [
                        {"type": "condition", "column": "provider_name", "op": "eq", "value": "SomeCloud"},
                        {"type": "condition", "column": "provider_name", "op": "eq", "value": "OtherCloud"}
                    ]
                },
                {
                    "type": "not",
                    "filter": {
                        "type": "condition",
                        "column": "service_name",
                        "op": "eq",
                        "value": "Amazon EC2"
                    }
                },
                {
                    "type": "condition",
                    "column": "billing_period_start",
                    "op": "gte",
                    "value": "2026-04-01"
                }
            ]
        }"#;

        let filter: FilterTree = serde_json::from_str(json).unwrap();

        // Verify structure
        match filter {
            FilterTree::And { filters } => assert_eq!(filters.len(), 3),
            _ => panic!("Expected And node"),
        }
    }

    // ── P1-4: Optional value tests ──────────────────────────────────

    #[test]
    fn deserialize_is_null_without_value() {
        let json = r#"{
            "type": "condition",
            "column": "service_name",
            "op": "is_null"
        }"#;
        let tree: FilterTree = serde_json::from_str(json).unwrap();
        match tree {
            FilterTree::Condition(cond) => {
                assert_eq!(cond.column, "service_name");
                assert_eq!(cond.op, FilterOp::IsNull);
                assert!(cond.value.is_null(), "value should default to null");
            }
            _ => panic!("Expected Condition"),
        }
    }

    #[test]
    fn deserialize_is_not_null_without_value() {
        let json = r#"{
            "type": "condition",
            "column": "region_id",
            "op": "is_not_null"
        }"#;
        let tree: FilterTree = serde_json::from_str(json).unwrap();
        match tree {
            FilterTree::Condition(cond) => {
                assert_eq!(cond.column, "region_id");
                assert_eq!(cond.op, FilterOp::IsNotNull);
                assert!(cond.value.is_null());
            }
            _ => panic!("Expected Condition"),
        }
    }

    #[test]
    fn deserialize_is_null_with_explicit_null_value() {
        let json = r#"{
            "type": "condition",
            "column": "tags",
            "op": "is_null",
            "value": null
        }"#;
        let tree: FilterTree = serde_json::from_str(json).unwrap();
        match tree {
            FilterTree::Condition(cond) => {
                assert!(cond.value.is_null());
            }
            _ => panic!("Expected Condition"),
        }
    }

    #[test]
    fn deserialize_is_null_with_ignored_value() {
        // Agents can still pass a value, it's just ignored
        let json = r#"{
            "type": "condition",
            "column": "tags",
            "op": "is_null",
            "value": "anything"
        }"#;
        let tree: FilterTree = serde_json::from_str(json).unwrap();
        match tree {
            FilterTree::Condition(cond) => {
                assert_eq!(
                    cond.value,
                    serde_json::Value::String("anything".to_string())
                );
            }
            _ => panic!("Expected Condition"),
        }
    }

    #[test]
    fn deserialize_eq_without_value_defaults_to_null() {
        // eq without value → value defaults to null (validated at compile time)
        let json = r#"{
            "type": "condition",
            "column": "provider_name",
            "op": "eq"
        }"#;
        let tree: FilterTree = serde_json::from_str(json).unwrap();
        match tree {
            FilterTree::Condition(cond) => {
                assert_eq!(cond.op, FilterOp::Eq);
                assert!(cond.value.is_null());
            }
            _ => panic!("Expected Condition"),
        }
    }

    #[test]
    fn not_true_is_internal_only() {
        let json = r#"{"type": "not_true", "filter": {"type": "condition", "column": "service_name", "op": "eq", "value": "shared"}}"#;
        assert!(serde_json::from_str::<FilterTree>(json).is_err());
    }
}

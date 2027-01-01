//! Authored tag namespaces, source history and finalization, independent of CSV cells.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ReferenceError, SourceWorld};

/// Complete tag history for the explicitly bounded fictional reference profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceTags {
    pub generator_id: String,
    pub scope_id: String,
    pub coverage: SourceTagCoverage,
    pub schemes: Vec<SourceTagScheme>,
    pub resource_layers: BTreeMap<String, Vec<SourceTagLayer>>,
    pub precedence: SourceTagPrecedence,
    pub reserved_prefixes: Vec<String>,
    pub reserved_prefix_action: SourcePrefixAction,
}

/// Exhaustive source scope, authored for this fictional profile only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceTagCoverage {
    CompleteProfile,
}

/// A source-defined provider or user namespace with its exact prescribed prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceTagScheme {
    pub id: String,
    pub owner: SourceTagOwner,
    pub prefix: Option<String>,
}

/// Ownership of a source namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceTagOwner {
    Provider,
    User,
}

/// Original source scalar, distinguishing unsupported values from explicit null.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SourceTagValue {
    String(String),
    Number(String),
    Boolean(bool),
    Null,
    Valueless,
}

/// Original assignment under a scheme; no final output map is authored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceTagAssignment {
    pub scheme_id: String,
    pub key: String,
    pub value: SourceTagValue,
}

/// One explicitly ordered account or resource assignment source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceTagLayer {
    pub source_id: String,
    pub priority: i64,
    pub assignments: Vec<SourceTagAssignment>,
}

/// The fictional service resolves inheritance by the greatest explicit priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceTagPrecedence {
    HigherPriorityWins,
}

/// Accepted assignments in the prefixless user scheme cannot use reserved prefixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePrefixAction {
    RejectAssignments,
}

pub(super) fn profile(resource: &str, account: &str, provider_prefix: &str) -> SourceTags {
    let user = |key: &str, value: &str| SourceTagAssignment {
        scheme_id: "user".to_owned(),
        key: key.to_owned(),
        value: SourceTagValue::String(value.to_owned()),
    };
    SourceTags {
        generator_id: super::GENERATOR_ID.to_owned(),
        scope_id: "entire-fictional-reference-profile".to_owned(),
        coverage: SourceTagCoverage::CompleteProfile,
        schemes: vec![
            SourceTagScheme {
                id: "user".to_owned(),
                owner: SourceTagOwner::User,
                prefix: None,
            },
            SourceTagScheme {
                id: "provider".to_owned(),
                owner: SourceTagOwner::Provider,
                prefix: Some(provider_prefix.to_owned()),
            },
        ],
        resource_layers: BTreeMap::from([(
            resource.to_owned(),
            vec![
                SourceTagLayer {
                    source_id: format!("account:{account}"),
                    priority: 10,
                    assignments: vec![
                        user("Environment", "Sandbox"),
                        user("Owner", "Reference Team"),
                    ],
                },
                SourceTagLayer {
                    source_id: format!("resource:{resource}"),
                    priority: 20,
                    assignments: vec![
                        user("Environment", "Test"),
                        SourceTagAssignment {
                            scheme_id: "provider".to_owned(),
                            key: "Scenario".to_owned(),
                            value: SourceTagValue::String("reference13".to_owned()),
                        },
                        SourceTagAssignment {
                            scheme_id: "provider".to_owned(),
                            key: "Managed".to_owned(),
                            value: SourceTagValue::Valueless,
                        },
                    ],
                },
            ],
        )]),
        precedence: SourceTagPrecedence::HigherPriorityWins,
        reserved_prefixes: vec![provider_prefix.to_owned()],
        reserved_prefix_action: SourcePrefixAction::RejectAssignments,
    }
}

pub(super) fn finalized(
    world: &SourceWorld,
    resource: &str,
) -> Result<BTreeMap<String, Value>, ReferenceError> {
    let mut layers: Vec<_> = world
        .tags
        .resource_layers
        .get(resource)
        .ok_or_else(|| ReferenceError::TagSource(format!("missing history for {resource}")))?
        .iter()
        .collect();
    layers.sort_by_key(|layer| layer.priority);
    let schemes: BTreeMap<_, _> = world
        .tags
        .schemes
        .iter()
        .map(|scheme| (scheme.id.as_str(), scheme))
        .collect();
    let mut result = BTreeMap::new();
    for layer in layers {
        for assignment in &layer.assignments {
            let scheme = schemes.get(assignment.scheme_id.as_str()).ok_or_else(|| {
                ReferenceError::TagSource(format!("unknown scheme {}", assignment.scheme_id))
            })?;
            let key = format!(
                "{}{}",
                scheme.prefix.as_deref().unwrap_or_default(),
                assignment.key
            );
            let value = match &assignment.value {
                SourceTagValue::String(value) => Value::String(value.clone()),
                SourceTagValue::Number(value) => serde_json::from_str(value)?,
                SourceTagValue::Boolean(value) => Value::Bool(*value),
                SourceTagValue::Null => Value::Null,
                SourceTagValue::Valueless => Value::Bool(true),
            };
            let _ = result.insert(key, value);
        }
    }
    Ok(result)
}

pub(super) fn evidence(
    world: &SourceWorld,
    instance: &str,
    artifact_hash: &str,
    source_hash: &str,
) -> Value {
    let artifact = json!({"reference":"cost_and_usage.csv","sha256":artifact_hash});
    let source = json!({"reference":"source-world.json","sha256":source_hash});
    let complete = json!({"coverage":"complete","basis":source});
    let scope = json!({"generator_id":world.tags.generator_id,"scope_id":world.tags.scope_id});
    let charges:Vec<_> = world.charges.iter().enumerate().map(|(index,charge)| {
        let layers:Vec<_> = world.tags.resource_layers[&charge.resource_id].iter().map(|layer|json!({"priority":layer.priority,"document":{"reference":format!("source-world.json#tag-layer/{}",layer.source_id),"sha256":source_hash},"tags":layer.assignments})).collect();
        json!({"artifact":artifact,"row":index+1,"layers":layers,"completeness":complete,"finalization":{"precedence":world.tags.precedence,"document":source}})
    }).collect();
    json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":instance,"artifact":artifact}],
        "registry":{"scope":scope,"schemes":world.tags.schemes,"completeness":complete,"document":source,"reserved_prefix_policy":{"prefixes":world.tags.reserved_prefixes,"completeness":complete,"action":world.tags.reserved_prefix_action,"document":source}},"charges":charges})
}

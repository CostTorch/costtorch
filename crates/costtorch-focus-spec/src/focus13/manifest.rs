//! Common checks at the strict source-manifest boundary. Report DTOs remain permissive.

use std::collections::{BTreeMap, BTreeSet};

use costtorch_core::FocusDataset;
use serde::Deserialize;
use serde_json::Value;

use super::collection::{CollectionScope, DatasetAvailabilityInventory};
use super::evidence::Sources;
use super::formats;
use super::invoice_evidence::{ArtifactIdentity, EvidenceArtifact};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InstanceBinding {
    pub dataset_instance_id: String,
    pub artifact: ArtifactIdentity,
}

pub(super) fn parse(raw: &str) -> Result<Value, String> {
    if raw.len() > 64 * 1024 * 1024 {
        return Err("64 MiB input budget exceeded".to_owned());
    }
    formats::parse_json(raw)
}

pub(super) fn valid_scope(version: &str, scope: &CollectionScope) -> bool {
    version == "1.3" && !scope.generator_id.trim().is_empty() && !scope.scope_id.trim().is_empty()
}

#[derive(Clone, Copy)]
pub(super) enum Unique {
    Reference,
    // Invoice and period manifests allow distinct bytes at the same reference.
    Identity,
}

pub(super) fn validate_instances<'a>(
    instances: impl Iterator<Item = (&'a String, &'a mut ArtifactIdentity)>,
    unique: Unique,
) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    let mut identities = BTreeSet::new();
    let mut references = BTreeSet::new();
    for (id, artifact) in instances {
        artifact.sha256.make_ascii_lowercase();
        let distinct = match unique {
            Unique::Reference => references.insert(&artifact.reference),
            Unique::Identity => identities.insert(&*artifact),
        };
        if id.trim().is_empty()
            || artifact.reference.trim().is_empty()
            || !super::evidence::valid_hash(&artifact.sha256)
            || !ids.insert(id)
            || !distinct
        {
            return Err(
                "Instance IDs and original artifact references must be valid and unique".to_owned(),
            );
        }
    }
    Ok(())
}

pub(super) fn validate_usage_instances(instances: &mut [InstanceBinding]) -> Result<(), String> {
    validate_instances(
        instances
            .iter_mut()
            .map(|instance| (&instance.dataset_instance_id, &mut instance.artifact)),
        Unique::Reference,
    )
}

pub(super) fn instance_map(instances: Vec<InstanceBinding>) -> BTreeMap<String, ArtifactIdentity> {
    instances
        .into_iter()
        .map(|instance| (instance.dataset_instance_id, instance.artifact))
        .collect()
}

fn sources(artifacts: &[EvidenceArtifact]) -> Sources<'_> {
    artifacts
        .iter()
        .map(|artifact| (artifact.identity(), artifact))
        .collect()
}

// Verified artifacts use lowercase hex; declared hashes are normalized at decode.
pub(super) fn verified<'a, 'b>(
    artifacts: &'a [EvidenceArtifact],
    mut declared: impl ExactSizeIterator<Item = &'b ArtifactIdentity>,
) -> Option<Sources<'a>> {
    if artifacts.len() != declared.len() {
        return None;
    }
    let sources = sources(artifacts);
    (sources.len() == artifacts.len() && declared.all(|id| sources.contains_key(id)))
        .then_some(sources)
}

pub(super) const UNVERIFIED: &str =
    "Every declared instance must match exactly one verified original artifact";

pub(super) fn bind_rows<'a>(
    artifacts: &[EvidenceArtifact],
    instances: &[InstanceBinding],
    rows: impl Iterator<Item = (&'a ArtifactIdentity, usize)>,
    invalid_row: &str,
) -> Result<(), String> {
    let sources = verified(
        artifacts,
        instances.iter().map(|instance| &instance.artifact),
    )
    .ok_or_else(|| UNVERIFIED.to_owned())?;
    let mut seen = BTreeSet::new();
    for (id, row) in rows {
        if !seen.insert((id, row))
            || !sources
                .get(id)
                .is_some_and(|artifact| (1..=artifact.table().rows.len()).contains(&row))
        {
            return Err(invalid_row.to_owned());
        }
    }
    Ok(())
}

pub(super) fn validate_usage_inventory(
    inventory: &DatasetAvailabilityInventory,
    scope: &CollectionScope,
    instances: &BTreeMap<String, ArtifactIdentity>,
    artifacts: &[EvidenceArtifact],
) -> Result<(), String> {
    let usage = inventory
        .instances
        .iter()
        .filter(|instance| instance.dataset == FocusDataset::CostAndUsage);
    let mut ids = BTreeSet::new();
    let sources = sources(artifacts);
    if scope != &inventory.scope
        || usage.count() != instances.len()
        || !inventory.instances.iter().all(|instance| {
            let id = &instance.dataset_instance_id;
            if !ids.insert(id) {
                return false;
            }
            if instance.dataset != FocusDataset::CostAndUsage {
                return !instances.contains_key(id);
            }
            instances.get(id).is_some_and(|identity| {
                identity.reference == instance.artifact_reference
                    && sources
                        .get(identity)
                        .is_some_and(|artifact| artifact.table() == &instance.table)
            })
        })
    {
        return Err("All Cost and Usage instance IDs, references, exact raw tables and wire types must match the declared scope".to_owned());
    }
    Ok(())
}

pub(super) fn array<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value
        .get(field)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub(super) fn unknown_fields(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().any(|key| !allowed.contains(&key.as_str())))
}

// Serde accepts surplus fields on internally tagged unit variants even with deny_unknown_fields.
pub(super) fn unit(value: &Value, tag: &str, variant: &str) -> Result<(), String> {
    if value[tag] == variant && unknown_fields(value, &[tag]) {
        return Err("Unknown source evidence enum payload field".to_owned());
    }
    Ok(())
}

// Bound conversion work before deserializing a BigDecimal, without rounding the token.
pub(super) fn decimal(value: Option<&Value>, invalid: &str, excessive: &str) -> Result<(), String> {
    let length = match value {
        None => return Ok(()),
        Some(Value::String(text)) => text.len(),
        Some(Value::Number(number)) => number.as_str().len(),
        _ => return Err(invalid.to_owned()),
    };
    if length > 64 * 1024 {
        return Err(excessive.to_owned());
    }
    Ok(())
}

pub(super) enum WireBudget {
    Strings,
    StringsAndNumbers,
}

impl WireBudget {
    pub(super) fn check(self, value: &Value, kind: &str) -> Result<(), String> {
        let mut budget = Remaining {
            nodes: 100_000,
            bytes: 16 * 1024 * 1024,
            count_numbers: matches!(self, Self::StringsAndNumbers),
        };
        if !budget.inspect(value) {
            return Err(format!(
                "{kind} evidence exceeds the 100000-node, 16 MiB string or 64 KiB per-string decoder resource limit"
            ));
        }
        Ok(())
    }
}

struct Remaining {
    nodes: usize,
    bytes: usize,
    count_numbers: bool,
}

impl Remaining {
    const fn text(&mut self, value: &str) -> bool {
        if value.len() > 65_536 || value.len() > self.bytes {
            return false;
        }
        self.bytes -= value.len();
        true
    }

    fn inspect(&mut self, value: &Value) -> bool {
        let Some(remaining) = self.nodes.checked_sub(1) else {
            return false;
        };
        self.nodes = remaining;
        match value {
            Value::String(value) => self.text(value),
            Value::Number(value) => !self.count_numbers || self.text(value.as_str()),
            Value::Array(values) => {
                values.len() <= self.nodes && values.iter().all(|value| self.inspect(value))
            }
            Value::Object(values) => {
                values.len() <= self.nodes
                    && values
                        .iter()
                        .all(|(key, value)| self.text(key) && self.inspect(value))
            }
            Value::Null | Value::Bool(_) => true,
        }
    }
}

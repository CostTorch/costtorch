//! Parse user-supplied dimension definitions.
//!
//! Stored builtin dimensions still carry SQL expressions from migrations, but API
//! callers must use structured shapes only.

use costtorch_core::dimension::{Dimension, DimensionType, MAX_QUERY_LIMIT, QuerySpec};
use serde_json::Value;

use crate::error::{ApiError, bad_request};

/// Parse one user-supplied dimension definition into the internal model.
///
/// # Errors
///
/// Returns `BadRequest` when the definition is malformed, contains raw SQL,
/// or references an unsafe rule field.
pub fn parse_dimension_value(mut value: Value) -> Result<Dimension, ApiError> {
    if serde_json::to_vec(&value)
        .map_err(|_| bad_request("Invalid dimension definition"))?
        .len()
        > 65_536
    {
        return Err(bad_request(
            "Dimension definition exceeds the 64 KiB budget",
        ));
    }
    let object = value
        .as_object_mut()
        .ok_or_else(|| bad_request("Invalid dimension definition"))?;

    if object.remove("expression").is_some() {
        return Err(bad_request(
            "Dimension definitions must not include raw SQL expression",
        ));
    }

    let key = match object.remove("key") {
        Some(Value::String(key)) => Some(key),
        Some(_) => return Err(bad_request("Tag dimension key must be a string")),
        None => None,
    };

    if !object.contains_key("label")
        && let Some(Value::String(name)) = object.get("name")
    {
        let _ = object.insert("label".to_string(), Value::String(name.clone()));
    }

    let mut dim: Dimension = serde_json::from_value(value).map_err(|e| ApiError::BadRequest {
        message: "Invalid dimension definition".to_string(),
        details: Some(e.to_string()),
    })?;

    if dim.dim_type == DimensionType::Builtin {
        return Err(bad_request("Cannot create builtin dimensions"));
    }

    validate_dimension_bounds(&dim)?;
    match dim.dim_type {
        DimensionType::Builtin => unreachable!(),
        DimensionType::Tag => {
            let key = key
                .or_else(|| dim.name.strip_prefix("tag:").map(str::to_string))
                .ok_or_else(|| bad_request("Tag dimensions require a key"))?;
            validate_tag_key(&key)?;
            dim.expression = Some(format!("tags->>'{key}'"));
            dim.rules.clear();
        }
        DimensionType::Custom => {
            if key.is_some() {
                return Err(bad_request("Custom dimensions must use rules, not key"));
            }
            dim.expression = None;
            dim.allocation = None;
            validate_custom_dimension(&dim)?;
        }
        DimensionType::Allocation => {
            if key.is_some() || !dim.rules.is_empty() {
                return Err(bad_request(
                    "Allocation dimensions use allocation rules, not grouping rules or a tag key",
                ));
            }
            dim.expression = None;
            validate_allocation_dimension(&dim)?;
        }
    }

    Ok(dim)
}

/// Group a query scope for dimension evidence without inheriting presentation settings.
pub(crate) fn dimension_scope(mut spec: QuerySpec, name: &str, metric: &str) -> QuerySpec {
    spec.dimensions = vec![name.into()];
    spec.metrics = vec![metric.into(), "count".into()];
    spec.sort.clear();
    spec.limit = MAX_QUERY_LIMIT;
    spec.include_time_series = false;
    spec.distinct = false;
    spec.comparison = None;
    spec
}

pub(crate) fn dimension_key(name: &str) -> bool {
    name.len() <= 128
        && (costtorch_query::is_safe_identifier(name)
            || name
                .strip_prefix("tag:")
                .is_some_and(costtorch_query::is_safe_tag_key))
}

fn validate_dimension_bounds(dim: &Dimension) -> Result<(), ApiError> {
    let name = dim.name.to_ascii_lowercase();
    let metric = ["_previous", "_delta_pct", "_delta"]
        .into_iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(&name);
    if name.starts_with('_')
        || ["id_", "cc_", "bp_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        || costtorch_core::metric::metric_definition(metric).is_some()
        || costtorch_core::dimension::cost_attribution_column(&name).is_some()
        || costtorch_core::dimension::private_cost_field(&name)
        || [
            "provider",
            "account",
            "account_name",
            "service_category",
            "region",
            "region_name",
            "resource",
            "resource_name",
            "resource_type",
            "charge_category",
            "charge_frequency",
            "sku",
            "sub_account",
            "sub_account_name",
            "publisher",
            "invoice_detail_id",
            "commitment_program_eligibility",
            "contract_applied",
            "allocated_tags",
            "allocated_method_details",
            "billing_period_status",
            "billing_currency",
            "pricing_currency",
            "consumed_unit",
            "pricing_unit",
            "commitment_unit",
            "commitment_discount_unit",
            "time_bucket",
            "period",
        ]
        .contains(&name.as_str())
    {
        return Err(bad_request(
            "Dimension name is reserved for a built-in grouping, metric, denomination, or result field",
        ));
    }
    if !dimension_key(&dim.name)
        || dim.label.len() > 256
        || dim.fallback.len() > 1024
        || dim.rules.len() > 256
        || dim
            .rules
            .iter()
            .map(|rule| rule.conditions.len())
            .sum::<usize>()
            > 1024
    {
        return Err(bad_request(
            "Dimension definition exceeds its name or rule complexity budget",
        ));
    }
    Ok(())
}

fn validate_allocation_dimension(dim: &Dimension) -> Result<(), ApiError> {
    let allocation = dim
        .allocation
        .as_ref()
        .ok_or_else(|| bad_request("Allocation dimensions require an allocation definition"))?;
    if !costtorch_query::is_safe_identifier(&allocation.base_dimension) {
        return Err(bad_request("Invalid allocation base dimension"));
    }
    if allocation.base_dimension == dim.name {
        return Err(bad_request(
            "Allocation dimension cannot use itself as its base dimension",
        ));
    }
    if allocation.rules.is_empty() {
        return Err(bad_request(
            "Allocation dimensions require at least one shared-spend rule",
        ));
    }
    if allocation.rules.len() > 64 {
        return Err(bad_request(
            "Allocation definition exceeds the 64-rule budget",
        ));
    }
    for rule in &allocation.rules {
        if rule.name.len() > 128
            || rule.recipients.include.len() > 500
            || rule.recipients.exclude.len() > 500
        {
            return Err(bad_request(
                "Allocation rule exceeds its recipient or name budget",
            ));
        }
        if !rule.spend_filter.within_budget() {
            return Err(bad_request(
                "Allocation filter exceeds its complexity budget",
            ));
        }
        if rule.name.trim().is_empty() {
            return Err(bad_request("Allocation rule names cannot be empty"));
        }
        validate_filter_fields(&rule.spend_filter)?;
        if let costtorch_core::allocation::AllocationMethod::Proportional {
            basis_filter: Some(filter),
        } = &rule.method
        {
            if !filter.within_budget() {
                return Err(bad_request(
                    "Allocation basis filter exceeds its complexity budget",
                ));
            }
            validate_filter_fields(filter)?;
        }
        if let costtorch_core::allocation::AllocationMethod::Telemetry { stream } = &rule.method
            && !super::valid_stream_name(stream)
        {
            return Err(bad_request("Invalid allocation telemetry stream name"));
        }
    }
    Ok(())
}

fn validate_filter_fields(filter: &costtorch_core::filter::FilterTree) -> Result<(), ApiError> {
    use costtorch_core::filter::FilterTree;
    match filter {
        FilterTree::And { filters } | FilterTree::Or { filters } => {
            for child in filters {
                validate_filter_fields(child)?;
            }
        }
        FilterTree::Not { filter } | FilterTree::NotTrue { filter } => {
            validate_filter_fields(filter)?;
        }
        FilterTree::Condition(condition) => validate_field(&condition.column)?,
    }
    Ok(())
}

/// Parse multiple user-supplied dimension definitions.
///
/// # Errors
///
/// Returns `BadRequest` for the first invalid definition.
pub fn parse_dimension_values(values: Vec<Value>) -> Result<Vec<Dimension>, ApiError> {
    if values.len() > 16 {
        return Err(bad_request("At most 16 inline dimensions are supported"));
    }
    let dimensions: Vec<Dimension> = values
        .into_iter()
        .map(parse_dimension_value)
        .collect::<Result<_, _>>()?;
    let mut names = std::collections::BTreeSet::new();
    if dimensions
        .iter()
        .any(|dimension| !names.insert(&dimension.name))
    {
        return Err(bad_request("Inline dimension names must be unique"));
    }
    Ok(dimensions)
}

fn validate_custom_dimension(dim: &Dimension) -> Result<(), ApiError> {
    for rule in &dim.rules {
        if rule.conditions.is_empty() {
            return Err(bad_request(
                "Custom dimension rules require at least one condition; use fallback for the catch-all bucket",
            ));
        }
        for condition in &rule.conditions {
            if condition.column.len() > 128
                || condition.value.to_string().len() > 16_384
                || condition
                    .value
                    .as_array()
                    .is_some_and(|values| values.len() > 500)
            {
                return Err(bad_request("Dimension condition exceeds its value budget"));
            }
            validate_field(&condition.column)?;
        }
        if let Some(value_from) = &rule.value_from {
            validate_field(value_from)?;
        }
        if let Some(extract) = &rule.extract {
            if extract.pattern.len() > 1024 || extract.group > 128 {
                return Err(bad_request("Dimension extraction exceeds its regex budget"));
            }
            validate_field(&extract.column)?;
        }
    }
    Ok(())
}

fn validate_field(field: &str) -> Result<(), ApiError> {
    if let Some(key) = field.strip_prefix("tag:") {
        return validate_tag_key(key);
    }
    if costtorch_query::is_safe_identifier(field)
        && !costtorch_core::dimension::private_cost_field(field)
    {
        Ok(())
    } else {
        Err(bad_request(format!(
            "Invalid dimension rule field '{field}'"
        )))
    }
}

fn validate_tag_key(key: &str) -> Result<(), ApiError> {
    if costtorch_query::is_safe_tag_key(key) {
        Ok(())
    } else {
        Err(bad_request("Invalid tag key"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_reserved_output_names_and_excessive_rules() {
        for name in [
            "effective_cost",
            "Effective_Cost",
            "effective_cost_previous",
            "billing_currency",
            "consumed_unit",
            "time_bucket",
            "provider",
            "allocated_service",
            "Principal_Id",
            "credential_id",
            "requester_details",
        ] {
            assert!(
                parse_dimension_value(
                    json!({"name":name,"type":"custom","rules":[],"fallback":"Other"})
                )
                .is_err(),
                "reserved name {name}"
            );
        }
        let rule = json!({"conditions":[{"column":"service_name","op":"eq","value":"Compute"}],"value":"Compute"});
        assert!(
            parse_dimension_value(json!({"name":"bounded","type":"custom","rules":vec![rule;257]}))
                .is_err()
        );
    }

    #[test]
    fn rejects_requester_data_as_a_rule_output() {
        for field in ["Requester_Details", "cost_lines"] {
            let draft = json!({
                "name": "team",
                "type": "custom",
                "rules": [{
                    "conditions": [{"column": "principal_id", "op": "eq", "value": "007"}],
                    "value_from": field,
                    "value": "fallback"
                }]
            });
            assert!(parse_dimension_value(draft).is_err());
        }
    }

    #[test]
    fn all_seeded_builtin_names_are_reserved() {
        for migration in [
            include_str!("../../../../migrations/002_create_dimensions_and_sources.sql"),
            include_str!("../../../../migrations/012_seed_v1_4_dimensions.sql"),
            include_str!("../../../../migrations/016_seed_new_dataset_dimensions.sql"),
            include_str!("../../../../migrations/031_focus_15_attribution.sql"),
        ] {
            for line in migration.lines().filter(|line| line.contains("'builtin'")) {
                let name = line.split('\'').nth(1).unwrap();
                assert!(
                    parse_dimension_value(
                        json!({"name":name,"type":"custom","rules":[],"fallback":"Other"})
                    )
                    .is_err(),
                    "builtin alias {name}"
                );
            }
        }
    }

    #[test]
    fn rejects_raw_expression() {
        let err = parse_dimension_value(json!({
            "name": "x",
            "type": "tag",
            "expression": "tags->>'x'"
        }))
        .unwrap_err();
        assert!(err.to_string().contains("raw SQL expression"));
    }

    #[test]
    fn parses_tag_shortcut() {
        let dim = parse_dimension_value(json!({
            "name": "Environment",
            "type": "tag",
            "key": "Environment"
        }))
        .unwrap();
        assert_eq!(dim.expression.as_deref(), Some("tags->>'Environment'"));
        assert_eq!(dim.label, "Environment");
    }

    #[test]
    fn parses_custom_when_then_aliases() {
        let dim = parse_dimension_value(json!({
            "name": "Team",
            "type": "custom",
            "rules": [{
                "when": [{"field": "tag:owner", "op": "eq", "value": "payments"}],
                "then": "Payments"
            }],
            "default": "Unallocated"
        }))
        .unwrap();
        assert_eq!(dim.rules[0].conditions[0].column, "tag:owner");
        assert_eq!(dim.rules[0].value, "Payments");
        assert_eq!(dim.fallback, "Unallocated");
    }
}

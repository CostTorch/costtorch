//! Proposal structural validation, model overlays, snapshot evidence, and assertions.

use std::collections::BTreeSet;

use costtorch_core::dimension::{Dimension, DimensionType, MAX_QUERY_LIMIT, QuerySpec};
use costtorch_core::filter::{Condition, FilterOp, FilterTree};
use costtorch_query::{QuerySession, calculate_in_session};
use serde_json::{Value, json};

use crate::AppState;
use crate::error::ApiError;
use crate::routes::dimension_input::{dimension_key, dimension_scope, parse_dimension_value};

use super::service::model;
use super::types::{Assertion, Model, Proposal, decode, invalid, key, value};

/// Keep the wire payload for persistence and its parsed definitions for every model check.
pub(super) struct ValidatedProposal {
    pub(super) proposal: Proposal,
    pub(super) dimensions: Vec<Dimension>,
}

pub(super) fn validate(p: Proposal) -> Result<ValidatedProposal, ApiError> {
    if p.title.trim().is_empty()
        || p.title.len() > 200
        || p.description.len() > 16000
        || p.dimensions.len() + p.charts.len() + p.delete_dimensions.len() + p.delete_charts.len()
            > 64
        || p.assertions.len() > 64
    {
        return Err(invalid(
            "Provide a title and at most 64 changed assets/assertions",
        ));
    }
    if let Some(scope) = &p.validation_scope {
        let _ = costtorch_core::metric::ValidatedQuerySpec::try_from(scope.clone())
            .map_err(|e| invalid(e.to_string()))?;
    }
    // Durable proposals have their own 64-asset budget; inline queries remain capped at 16.
    let dims = p
        .dimensions
        .iter()
        .cloned()
        .map(parse_dimension_value)
        .collect::<Result<Vec<_>, _>>()?;
    let mut names = BTreeSet::new();
    for d in &dims {
        if !names.insert(&d.name) {
            return Err(invalid("Duplicate dimension"));
        }
    }
    for name in &p.delete_dimensions {
        if !dimension_key(name) || !names.insert(name) {
            return Err(invalid("Invalid or duplicate deleted dimension"));
        }
    }
    let mut names = BTreeSet::new();
    for c in &p.charts {
        if !key(&c.name)
            || c.title.trim().is_empty()
            || c.title.len() > 200
            || !names.insert(&c.name)
        {
            return Err(invalid("Invalid or duplicate chart"));
        }
        let _ = costtorch_core::metric::ValidatedQuerySpec::try_from(c.spec.clone())
            .map_err(|e| invalid(e.to_string()))?;
    }
    for name in &p.delete_charts {
        if !key(name) || !names.insert(name) {
            return Err(invalid("Invalid or duplicate deleted chart"));
        }
    }
    for assertion in &p.assertions {
        let (dimension, metric) = match assertion {
            Assertion::BucketCost {
                dimension, metric, ..
            } => (dimension, metric),
            Assertion::MaxUnassignedPositiveCost {
                dimension,
                metric,
                maximum,
            } => {
                if *maximum.amount.as_decimal() < 0 {
                    return Err(invalid(
                        "Unassigned cost assertions require a nonnegative maximum",
                    ));
                }
                (dimension, metric)
            }
        };
        if !dimension_key(dimension)
            || !costtorch_core::metric::metric_definition(metric)
                .is_some_and(|metric| metric.kind == costtorch_core::metric::MetricKind::Money)
        {
            return Err(invalid(
                "Cost assertions require a dimension and a money metric",
            ));
        }
    }
    Ok(ValidatedProposal {
        proposal: p,
        dimensions: dims,
    })
}

pub(super) fn overlay(mut base: Model, changes: &ValidatedProposal) -> Result<Model, ApiError> {
    let p = &changes.proposal;
    let replaced = |d: &Dimension| {
        p.delete_dimensions.contains(&d.name) || changes.dimensions.iter().any(|n| n.name == d.name)
    };
    if base
        .dimensions
        .iter()
        .any(|d| d.dim_type == DimensionType::Builtin && replaced(d))
    {
        return Err(invalid("Built-in dimensions cannot change"));
    }
    base.dimensions.retain(|d| !replaced(d));
    base.dimensions.extend_from_slice(&changes.dimensions);
    base.charts.retain(|c| {
        !p.delete_charts.contains(&c.name) && !p.charts.iter().any(|n| n.name == c.name)
    });
    base.charts.extend_from_slice(&p.charts);
    for assertion in &p.assertions {
        if let Assertion::BucketCost { chart, .. } = assertion
            && !base.charts.iter().any(|c| c.name == *chart)
        {
            return Err(invalid("Assertion refers to an unknown chart"));
        }
    }
    for chart in &base.charts {
        for deleted in &p.delete_dimensions {
            if chart.spec.dimensions.contains(deleted)
                || chart.spec.sort.iter().any(|sort| sort.column == *deleted)
                || chart
                    .spec
                    .filters
                    .as_ref()
                    .is_some_and(|filter| filter_references(filter, deleted))
            {
                return Err(invalid(format!(
                    "Chart {} still references deleted dimension {deleted}; update or delete that chart in the same proposal",
                    chart.name
                )));
            }
        }
    }
    for d in &base.dimensions {
        if let Some(a) = &d.allocation {
            let parent = base.dimensions.iter().find(|d| d.name == a.base_dimension);
            if parent.is_none_or(|d| d.dim_type == DimensionType::Allocation) {
                return Err(invalid(format!(
                    "Allocation {} needs a non-allocation base {}",
                    d.name, a.base_dimension
                )));
            }
        }
    }
    Ok(base)
}

fn filter_references(filter: &FilterTree, dimension: &str) -> bool {
    match filter {
        FilterTree::And { filters } | FilterTree::Or { filters } => filters
            .iter()
            .any(|filter| filter_references(filter, dimension)),
        FilterTree::Not { filter } | FilterTree::NotTrue { filter } => {
            filter_references(filter, dimension)
        }
        FilterTree::Condition(condition) => condition.column == dimension,
    }
}

pub(super) async fn validate_snapshot(
    state: &AppState,
    record: &Value,
) -> Result<(i64, Value), ApiError> {
    let p: Proposal = decode(record["proposal"].clone())?;
    let mut session = QuerySession::begin(&state.pool, state.query_timeout).await?;
    let epoch: i64 = sqlx::query_scalar("SELECT revision FROM publication_epoch WHERE singleton")
        .fetch_one(session.connection())
        .await?;
    let before = model(session.connection()).await?;
    if value(&before)? != record["base_model"] {
        return Err(ApiError::Conflict(
            "Published model changed; inspect changes and rebase before validating".into(),
        ));
    }
    let changes = validate(p)?;
    let after = overlay(before.clone(), &changes)?;
    let p = changes.proposal;
    let mut evidence = Vec::new();
    // Validate every published chart, including charts affected indirectly by an allocation base.
    for chart in &after.charts {
        let old = before.charts.iter().find(|c| c.name == chart.name);
        let previous = if let Some(old) = old {
            Some(
                calculate_in_session(
                    &mut session,
                    old.spec.clone(),
                    &before.dimensions,
                    "cost_lines",
                )
                .await?,
            )
        } else {
            None
        };
        // A displayed top-N slice cannot prove a bucket total across other
        // dimensions or time periods. Compute once, then trim for presentation.
        let mut spec = chart.spec.clone();
        let asserted = p
            .assertions
            .iter()
            .any(|a| matches!(a, Assertion::BucketCost { chart: name, .. } if name == &chart.name));
        if asserted {
            spec.limit = MAX_QUERY_LIMIT;
        }
        let mut current =
            calculate_in_session(&mut session, spec, &after.dimensions, "cost_lines").await?;
        costtorch_query::require_complete_allocation_inputs(&current.coverage)?;
        if asserted {
            reject_capped_coverage(&current)?;
            check_buckets(&chart.name, &p.assertions, &current)?;
            current.query.limit = chart.spec.limit;
            current.rows.truncate(
                usize::try_from(chart.spec.limit).map_err(|_| invalid("Invalid chart limit"))?,
            );
            current.row_count = current.rows.len();
        }
        evidence.push(
            json!({"chart":chart.name,"title":chart.title,"before":previous,"after":current}),
        );
    }
    let scope = p
        .validation_scope
        .or_else(|| after.charts.first().map(|c| c.spec.clone()))
        .ok_or_else(|| invalid("Add a chart to define the validation scope"))?;
    let scope = costtorch_core::metric::ValidatedQuerySpec::try_from(scope)
        .map_err(|e| invalid(e.to_string()))?
        .into_spec();
    let impact_metric = scope
        .metrics
        .iter()
        .find(|m| m.as_str() != "count")
        .cloned()
        .unwrap_or_else(|| "effective_cost".into());
    let mut impact = Vec::new();
    let mut impacted = changes.dimensions;
    for assertion in &p.assertions {
        if let Assertion::MaxUnassignedPositiveCost { dimension, .. } = assertion
            && !impacted.iter().any(|d| d.name == *dimension)
        {
            impacted.push(
                after
                    .dimensions
                    .iter()
                    .find(|d| d.name == *dimension)
                    .cloned()
                    .ok_or_else(|| {
                        invalid("Unassigned cost assertion refers to an unknown dimension")
                    })?,
            );
        }
    }
    for dim in impacted {
        let spec = dimension_scope(scope.clone(), &dim.name, &impact_metric);
        let result =
            calculate_in_session(&mut session, spec.clone(), &after.dimensions, "cost_lines")
                .await?;
        reject_capped_coverage(&result)?;
        costtorch_query::require_complete_allocation_inputs(&result.coverage)?;
        let mut total_spec = spec.clone();
        total_spec.dimensions.clear();
        let total =
            calculate_in_session(&mut session, total_spec, &after.dimensions, "cost_lines").await?;
        if sum(&result.rows, &impact_metric)? != sum(&total.rows, &impact_metric)? {
            return Err(invalid("Dimension does not conserve effective cost"));
        }
        let previous = if before.dimensions.iter().any(|d| d.name == dim.name) {
            Some(
                calculate_in_session(&mut session, spec.clone(), &before.dimensions, "cost_lines")
                    .await?,
            )
        } else {
            None
        };
        if let Some(previous) = &previous {
            for column in ["billing_currency", "pricing_currency", "payment_currency"] {
                let old = previous.rows.first().and_then(|r| r.get(column));
                let new = result.rows.first().and_then(|r| r.get(column));
                if old.is_some() && new.is_some() && old != new {
                    return Err(invalid(
                        "Before/after impact has different currencies; use a consistent currency filter",
                    ));
                }
            }
        }
        let mut examples = None;
        let mut rule_warnings = Vec::new();
        let coverage;
        let rules = if dim.dim_type == DimensionType::Custom {
            let mut diagnostic = dim.clone();
            diagnostic.name = format!("costtorch_rule_{}", uuid::Uuid::new_v4().simple());
            let diagnostic_name = diagnostic.name.clone();
            diagnostic.fallback = "fallback".into();
            for (index, rule) in diagnostic.rules.iter_mut().enumerate() {
                rule.value = format!("rule_{}", index + 1);
                rule.value_from = None;
                rule.extract = None;
            }
            let mut definitions = after.dimensions.clone();
            definitions.retain(|d| d.name != diagnostic.name);
            definitions.push(diagnostic);
            let mut rule_spec = spec;
            rule_spec.dimensions.push(diagnostic_name.clone());
            let mut matched =
                calculate_in_session(&mut session, rule_spec.clone(), &definitions, "cost_lines")
                    .await?;
            reject_capped_coverage(&matched)?;
            coverage = Some(
                classification_coverage(
                    &mut session,
                    &rule_spec,
                    &dim,
                    &definitions,
                    &impact_metric,
                    &matched.rows,
                    Some(&diagnostic_name),
                )
                .await?,
            );
            for index in 0..dim.rules.len() {
                if !matched
                    .rows
                    .iter()
                    .any(|r| r.get(&diagnostic_name) == Some(&json!(format!("rule_{}", index + 1))))
                {
                    rule_warnings.push(format!(
                        "Rule {} assigned no records in this scope; it may be shadowed or have no matching data.",
                        index + 1
                    ));
                }
            }
            rule_spec
                .dimensions
                .extend(["resource", "service", "provider"].map(str::to_owned));
            rule_spec.limit = 20;
            let mut sample =
                calculate_in_session(&mut session, rule_spec, &definitions, "cost_lines").await?;
            for row in matched.rows.iter_mut().chain(sample.rows.iter_mut()) {
                if let Some(v) = row.remove(&diagnostic_name) {
                    let _ = row.insert("matched_rule".into(), v);
                }
            }
            examples = Some(sample);
            Some(matched)
        } else {
            coverage = if dim.dim_type == DimensionType::Allocation {
                rule_warnings.push("Signed record coverage is available for classification dimensions. Allocation results show redistributed net amounts and exact conservation.".into());
                None
            } else {
                Some(
                    classification_coverage(
                        &mut session,
                        &spec,
                        &dim,
                        &after.dimensions,
                        &impact_metric,
                        &result.rows,
                        None,
                    )
                    .await?,
                )
            };
            None
        };
        impact.push(json!({"dimension":dim.name,"metric":impact_metric,"before":previous,"after":result,"rule_matches":rules,"examples":examples,"warnings":rule_warnings,"total":total,"coverage":coverage}));
    }
    if json!({"charts":evidence,"impact":impact}).to_string().len() > 16 * 1024 * 1024 {
        return Err(invalid(
            "Validation evidence exceeded 16 MiB; reduce the proposal scope",
        ));
    }
    for assertion in &p.assertions {
        check_unassigned(assertion, &impact)?;
    }
    session.finish().await?;
    Ok((
        epoch,
        json!({"charts":evidence,"impact":impact,"scope":scope,"assertions_passed":p.assertions.len(),"qualification":"Observed coverage and cost conservation are not provider semantic certification."}),
    ))
}

fn reject_capped_coverage(result: &costtorch_query::CalculationResult) -> Result<(), ApiError> {
    if result.row_count
        >= usize::try_from(MAX_QUERY_LIMIT).map_err(|_| invalid("Invalid result limit"))?
    {
        return Err(invalid(
            "Dimension validation reached the bucket limit; narrow the scope",
        ));
    }
    Ok(())
}

/// Observe source-record signs in the same snapshot; cancellation between charges and credits
/// cannot conceal unassigned spend. Diagnostic rule identity distinguishes fallback labels.
async fn classification_coverage(
    session: &mut QuerySession,
    scope: &QuerySpec,
    dimension: &Dimension,
    definitions: &[Dimension],
    metric: &str,
    net_rows: &[serde_json::Map<String, Value>],
    matched_rule: Option<&str>,
) -> Result<Value, ApiError> {
    let net = assignment_amounts(net_rows, &dimension.name, metric, matched_rule)?;
    let mut signed = Vec::new();
    for operation in [FilterOp::Gt, FilterOp::Lt] {
        let sign = FilterTree::Condition(Condition {
            column: metric.into(),
            op: operation,
            value: json!(0),
        });
        let mut spec = scope.clone();
        spec.filters = Some(match spec.filters {
            Some(filter) => FilterTree::And {
                filters: vec![filter, sign],
            },
            None => sign,
        });
        let result = calculate_in_session(session, spec, definitions, "cost_lines").await?;
        reject_capped_coverage(&result)?;
        signed.push(assignment_amounts(
            &result.rows,
            &dimension.name,
            metric,
            matched_rule,
        )?);
    }
    let positive = &signed[0];
    let credits = &signed[1];
    if &positive.amount + &credits.amount != net.amount
        || &positive.unassigned_amount + &credits.unassigned_amount != net.unassigned_amount
    {
        return Err(ApiError::InternalServerError(
            "Signed classification coverage did not conserve the selected metric".into(),
        ));
    }
    Ok(json!({
        "metric":metric,
        "positive_amount":positive.amount.to_string(),
        "credit_amount":credits.amount.to_string(),
        "net_amount":net.amount.to_string(),
        "records":net.records.to_string(),
        "unassigned_positive_amount":positive.unassigned_amount.to_string(),
        "unassigned_credit_amount":credits.unassigned_amount.to_string(),
        "unassigned_net_amount":net.unassigned_amount.to_string(),
        "unassigned_records":net.unassigned_records.to_string(),
        "fallback_records":net.fallback_records.to_string(),
        "missing_value_records":net.missing_value_records.to_string(),
    }))
}

#[derive(Default)]
struct AssignmentAmounts {
    amount: bigdecimal::BigDecimal,
    records: bigdecimal::BigDecimal,
    unassigned_amount: bigdecimal::BigDecimal,
    unassigned_records: bigdecimal::BigDecimal,
    fallback_records: bigdecimal::BigDecimal,
    missing_value_records: bigdecimal::BigDecimal,
}

fn assignment_amounts(
    rows: &[serde_json::Map<String, Value>],
    dimension: &str,
    metric: &str,
    matched_rule: Option<&str>,
) -> Result<AssignmentAmounts, ApiError> {
    let mut totals = AssignmentAmounts::default();
    for row in rows {
        let amount = decimal(row.get(metric).unwrap_or(&Value::Null))?;
        let records = decimal(row.get("count").unwrap_or(&Value::Null))?;
        let fallback =
            matched_rule.is_some_and(|marker| row.get(marker) == Some(&json!("fallback")));
        let missing = row.get(dimension).is_none_or(Value::is_null);
        totals.amount += &amount;
        totals.records += &records;
        if fallback || missing {
            totals.unassigned_amount += amount;
            totals.unassigned_records += &records;
        }
        if fallback {
            totals.fallback_records += &records;
        }
        if missing {
            totals.missing_value_records += records;
        }
    }
    Ok(totals)
}

fn decimal(v: &Value) -> Result<bigdecimal::BigDecimal, ApiError> {
    let text = match v {
        Value::String(s) => s.as_str(),
        Value::Number(n) => n.as_str(),
        _ => return Err(invalid("Missing observed decimal in financial evidence")),
    };
    text.parse().map_err(|_| invalid("Invalid exact decimal"))
}

fn sum(
    rows: &[serde_json::Map<String, Value>],
    metric: &str,
) -> Result<bigdecimal::BigDecimal, ApiError> {
    rows.iter()
        .try_fold(bigdecimal::BigDecimal::from(0), |total, row| {
            // An ungrouped SUM over an empty scope has no monetary observation.
            if row.get("count").is_some_and(|n| n == 0) {
                return Ok(total);
            }
            Ok(total + decimal(row.get(metric).unwrap_or(&Value::Null))?)
        })
}

fn check_unassigned(assertion: &Assertion, impact: &[Value]) -> Result<(), ApiError> {
    if let Assertion::MaxUnassignedPositiveCost {
        dimension,
        metric,
        maximum,
    } = assertion
    {
        let metric = costtorch_core::metric::metric_definition(metric)
            .ok_or_else(|| invalid("Assertion refers to an unknown metric"))?
            .name;
        let coverage = &impact
            .iter()
            .find(|item| item["dimension"] == *dimension)
            .ok_or_else(|| invalid("Missing unassigned cost evidence"))?["coverage"];
        if !coverage.is_object() || coverage["metric"] != metric {
            return Err(invalid(
                "Unassigned cost assertions require classification coverage with the validation scope's selected money metric",
            ));
        }
        if decimal(&coverage["records"])? <= 0 {
            return Err(invalid(
                "Unassigned cost assertions require observed records",
            ));
        }
        let actual = decimal(&coverage["unassigned_positive_amount"])?;
        if &actual > maximum.amount.as_decimal() {
            let maximum = &maximum.text;
            return Err(invalid(format!(
                "Assertion failed for {dimension}: unassigned positive {metric} maximum {maximum}, observed {actual}"
            )));
        }
    }
    Ok(())
}

fn check_buckets(
    chart: &str,
    assertions: &[Assertion],
    current: &costtorch_query::CalculationResult,
) -> Result<(), ApiError> {
    for assertion in assertions {
        let Assertion::BucketCost {
            chart: target,
            dimension,
            value,
            metric,
            expected,
        } = assertion
        else {
            continue;
        };
        if chart != target {
            continue;
        }
        let metric = metric.to_ascii_lowercase();
        let grouped = current.query.dimensions.contains(dimension)
            || (dimension == "period" && current.query.include_time_series);
        if current.query.distinct || !grouped || !current.query.metrics.contains(&metric) {
            return Err(invalid(
                "Cost assertions require a grouped dimension and observed chart metric",
            ));
        }
        let mut matches = current
            .rows
            .iter()
            .filter(|row| row.get(dimension).and_then(Value::as_str) == Some(value))
            .map(|row| decimal(row.get(&metric).unwrap_or(&Value::Null)));
        let first = matches
            .next()
            .ok_or_else(|| invalid("Assertion bucket is absent from the chart"))??;
        let actual = matches.try_fold(first, |sum, amount| amount.map(|amount| sum + amount))?;
        if &actual != expected.amount.as_decimal() {
            let expected = &expected.text;
            return Err(invalid(format!(
                "Assertion failed for {chart}: {dimension}={value}, {metric} expected {expected}, observed {actual}"
            )));
        }
    }
    Ok(())
}

pub(super) fn rollback_proposal(
    id: i64,
    current: &Model,
    target: &Model,
) -> Result<Proposal, ApiError> {
    let mut dimensions = Vec::new();
    for dimension in target
        .dimensions
        .iter()
        .filter(|d| d.dim_type != DimensionType::Builtin)
    {
        let definition = dimension_wire(dimension)?;
        let unchanged = current
            .dimensions
            .iter()
            .find(|d| d.name == dimension.name)
            .map(dimension_wire)
            .transpose()?
            .is_some_and(|d| d == definition);
        if !unchanged {
            dimensions.push(definition);
        }
    }
    let mut charts = Vec::new();
    for chart in &target.charts {
        let definition = value(chart)?;
        let unchanged = current
            .charts
            .iter()
            .find(|c| c.name == chart.name)
            .map(value)
            .transpose()?
            .is_some_and(|c| c == definition);
        if !unchanged {
            charts.push(chart.clone());
        }
    }
    Ok(Proposal {
        title: format!("Undo release {id}"),
        description: "Restore the definitions from before this release. Review and validate against current data before committing.".into(),
        dimensions,
        charts,
        delete_dimensions: current
            .dimensions
            .iter()
            .filter(|d| {
                d.dim_type != DimensionType::Builtin
                    && !target.dimensions.iter().any(|t| t.name == d.name)
            })
            .map(|d| d.name.clone())
            .collect(),
        delete_charts: current
            .charts
            .iter()
            .filter(|c| !target.charts.iter().any(|t| t.name == c.name))
            .map(|c| c.name.clone())
            .collect(),
        assertions: vec![],
        validation_scope: target.charts.first().or_else(|| current.charts.first()).map(|c| {
            let mut scope = c.spec.clone();
            scope.dimensions.clear();
            scope.sort.clear();
            scope.include_time_series = false;
            scope.comparison = None;
            scope.distinct = false;
            scope
        }),
    })
}

/// Convert trusted stored definitions back to the structured external input contract.
fn dimension_wire(dimension: &Dimension) -> Result<Value, ApiError> {
    let mut definition = value(dimension)?;
    let object = definition
        .as_object_mut()
        .ok_or_else(|| invalid("Invalid stored dimension"))?;
    let _ = object.remove("expression");
    let _ = object.remove("revision");
    let _ = object.remove("definition_hash");
    if dimension.dim_type == DimensionType::Tag {
        let key = dimension
            .expression
            .as_deref()
            .and_then(|expression| expression.strip_prefix("tags->>'"))
            .and_then(|expression| expression.strip_suffix('\''))
            .filter(|key| costtorch_query::is_safe_tag_key(key))
            .ok_or_else(|| {
                invalid(format!(
                    "Stored tag dimension {} cannot be restored as a structured tag key",
                    dimension.name
                ))
            })?;
        let _ = object.insert("key".into(), json!(key));
    }
    Ok(definition)
}

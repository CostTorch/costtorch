//! Currency preconditions emitted alongside aggregate SQL.
use costtorch_core::dimension::QuerySpec;
use costtorch_query::{QueryParam, compile_query, compile_query_for_table};
use serde_json::json;

fn spec(metrics: &[&str]) -> QuerySpec {
    serde_json::from_value(json!({"dimensions": [], "metrics": metrics,
        "time_range": {"start":"2024-09-01", "end":"2024-10-01", "granularity":"monthly"},
        "filters": {"type":"condition", "column":"provider_name", "op":"eq", "value":"AWS"},
        "limit": 1}))
    .unwrap()
}

#[test]
fn monetary_scope_precedes_limit_and_reuses_actual_predicates() {
    let compiled = compile_query(&spec(&["effective_cost", "billed_cost"]), &[]).unwrap();
    assert_eq!(compiled.currency_checks.len(), 1);
    let check = &compiled.currency_checks[0];
    assert_eq!(check.column, "billing_currency");
    assert!(check.sql.contains("provider_name = $3"));
    assert!(
        check
            .sql
            .contains("COALESCE(charge_period_start, billing_period_start)")
    );
    assert!(check.sql.ends_with("LIMIT 2"));
    assert_eq!(check.params.len(), 3);
    assert_eq!(check.params[2], QueryParam::Text("AWS".to_string()));
}

#[test]
fn metric_denominations_are_independent_and_case_insensitive() {
    let compiled = compile_query(
        &spec(&["EFFECTIVE_COST", "pricing_currency_effective_cost", "count"]),
        &[],
    )
    .unwrap();
    assert_eq!(
        compiled
            .currency_checks
            .iter()
            .map(|check| check.column.as_str())
            .collect::<Vec<_>>(),
        ["billing_currency", "pricing_currency"]
    );
    let compiled = compile_query_for_table(
        &spec(&["billed_cost", "payment_currency_billed_cost"]),
        &[],
        "invoice_details",
    )
    .unwrap();
    assert_eq!(
        compiled
            .currency_checks
            .iter()
            .map(|check| check.column.as_str())
            .collect::<Vec<_>>(),
        ["billing_currency", "payment_currency"]
    );
}

#[test]
fn quantities_need_unit_scope_while_counts_and_distinct_need_no_money_scope() {
    let compiled = compile_query(&spec(&["count", "consumed_quantity"]), &[]).unwrap();
    assert_eq!(compiled.currency_checks.len(), 1);
    assert_eq!(compiled.currency_checks[0].column, "consumed_unit");
    assert!(
        compile_query(&spec(&["count"]), &[])
            .unwrap()
            .currency_checks
            .is_empty()
    );
    let mut request = spec(&["effective_cost"]);
    request.dimensions = vec!["billing_currency".to_string()];
    request.distinct = true;
    let compiled = compile_query(&request, &[]).unwrap();
    assert!(compiled.currency_checks.is_empty());
    assert!(compiled.sql.contains("SELECT DISTINCT billing_currency"));
}

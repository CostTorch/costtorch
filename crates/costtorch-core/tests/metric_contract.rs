//! Metric identity, aggregation, and representation are explicit trust boundaries.
use bigdecimal::BigDecimal;
use costtorch_core::{
    decimal::PgDecimal,
    dimension::QuerySpec,
    metric::{MetricKind, ValidatedQuerySpec, metric_definition, postgres_numeric_representable},
};
use serde_json::json;

#[test]
fn official_contract_metrics_keep_currency_and_unit_identity() {
    let cost = metric_definition("contract_commitment_cost").unwrap();
    assert_eq!(cost.kind, MetricKind::Money);
    assert_eq!(cost.currency_column.as_deref(), Some("billing_currency"));
    let quantity = metric_definition("contract_commitment_quantity").unwrap();
    assert_eq!(quantity.kind, MetricKind::Quantity);
    assert_eq!(
        quantity.unit_column.as_deref(),
        Some("contract_commitment_unit")
    );
}

#[test]
fn non_additive_prices_have_no_implicit_sum() {
    let price = metric_definition("LIST_UNIT_PRICE").unwrap();
    assert_eq!(price.name, "list_unit_price");
    assert_eq!(price.kind, MetricKind::UnitPrice);
    assert!(price.aggregation.is_none());
    assert!(!price.supports_allocation);
    assert!(!price.supports_comparison);
    assert_eq!(
        metric_definition("consumed_quantity")
            .unwrap()
            .unit_column
            .as_deref(),
        Some("consumed_unit")
    );
}

#[test]
fn canonical_requests_preserve_metric_identity_and_reject_duplicate_aliases() {
    let mut wire = json!({"dimensions":[],"metrics":["EFFECTIVE_COST"],"sort":[{"column":"EFFECTIVE_COST","direction":"desc"}],
        "time_range":{"start":"2024-09-01","end":"2024-10-01","granularity":"monthly"}, "limit":10});
    let spec: QuerySpec = serde_json::from_value(wire.clone()).unwrap();
    let validated = ValidatedQuerySpec::try_from(spec).unwrap();
    assert_eq!(validated.spec().metrics, ["effective_cost"]);
    assert_eq!(validated.spec().sort[0].column, "effective_cost");
    wire["metrics"] = json!(["effective_cost", "EFFECTIVE_COST"]);
    assert!(
        ValidatedQuerySpec::try_from(serde_json::from_value::<QuerySpec>(wire).unwrap()).is_err()
    );
}

#[test]
fn numeric_bounds_reject_extreme_exponents_without_panicking_or_discarding_values() {
    for (text, accepted) in [
        ("1e131071", true),
        ("1e131072", false),
        ("1e-16383", true),
        ("1e-16384", false),
        ("0e200000", false),
        ("0e-200000", false),
        ("1e9223372036854775807", false),
        ("1e-9223372036854775807", false),
    ] {
        let number: BigDecimal = text.parse().unwrap();
        assert_eq!(postgres_numeric_representable(&number), accepted, "{text}");
        assert_eq!(text.parse::<PgDecimal>().is_ok(), accepted, "{text}");
    }
}

#[test]
fn decimal_inputs_preserve_signed_precision_and_reject_ambiguous_literals() {
    for text in [
        "0",
        "-.5",
        "12.3400",
        "+1.",
        "-9007199254740993.000000000000000001",
        "1E+12",
        "1e-12",
    ] {
        let exact = text.parse::<BigDecimal>().unwrap();
        let parsed = text.parse::<PgDecimal>().unwrap().into_inner();
        assert_eq!(parsed, exact);
        assert_eq!(
            parsed.fractional_digit_count(),
            exact.fractional_digit_count()
        );
    }
    assert!("9".repeat(147_456).parse::<PgDecimal>().is_err());
    for text in [
        "",
        "NULL",
        " 1 ",
        "1_000",
        ".-1",
        "1e+",
        "1..0",
        "NaN",
        "-Infinity",
    ] {
        assert!(text.parse::<PgDecimal>().is_err(), "{text}");
    }
}

#[test]
fn decimal_result_fields_distinguish_counts_from_percent_changes() {
    use costtorch_core::metric::exact_decimal_result;

    for suffix in ["", "_previous", "_delta", "_delta_pct"] {
        assert!(exact_decimal_result(&format!("BILLED_COST{suffix}")));
        assert_eq!(
            exact_decimal_result(&format!("COUNT{suffix}")),
            suffix == "_delta_pct"
        );
        assert!(!exact_decimal_result(&format!("unknown{suffix}")));
    }
    assert!(!exact_decimal_result("count_previous_delta_pct"));
}

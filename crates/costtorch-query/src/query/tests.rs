use super::identifiers::{is_safe_dimension_name, is_safe_metric_name, resolve_column};
use super::*;
use costtorch_core::dimension::{
    Dimension, DimensionRule, DimensionType, Granularity, QuerySpec, RuleOp, SortDirection,
    SortSpec, TimeRange,
};
use costtorch_core::filter::{Condition, FilterOp, FilterTree};
use costtorch_test_utils::helpers::{
    builtin, custom_dim, extract_spec, rule, rule_cond, rule_extract, rule_from,
};
use serde_json::{Value, json};

// ── Helpers ───────────────────────────────────────────────────────

fn cond(column: &str, op: FilterOp, value: Value) -> FilterTree {
    FilterTree::Condition(Condition {
        column: column.to_string(),
        op,
        value,
    })
}

fn tag_dim(name: &str, key: &str) -> Dimension {
    Dimension {
        dim_type: DimensionType::Tag,
        ..builtin(name, &format!("tags->>'{key}'"))
    }
}

fn simple_spec(dimensions: &[&str]) -> QuerySpec {
    QuerySpec {
        dimensions: dimensions.iter().map(ToString::to_string).collect(),
        metrics: vec!["effective_cost".to_string()],
        filters: None,
        time_range: TimeRange {
            start: "2024-09-01".to_string(),
            end: "2024-10-01".to_string(),
            granularity: Granularity::Monthly,
        },
        sort: vec![],
        limit: 100,
        include_time_series: false,
        distinct: false,
        comparison: None,
    }
}

fn compile_custom(
    name: &str,
    rules: Vec<DimensionRule>,
    fallback: &str,
) -> Result<CompiledQuery, QueryError> {
    let dim = custom_dim(name, rules, fallback);
    compile_query(&simple_spec(&[name]), &[dim])
}

fn when(label: &str, column: &str, op: RuleOp, value: Value) -> DimensionRule {
    rule(label, vec![rule_cond(column, op, value)])
}

fn compile_regex(pattern: Value) -> Result<CompiledQuery, QueryError> {
    let rule = when("uppercase", "service_name", RuleOp::Regex, pattern);
    compile_custom("shape", vec![rule], "other")
}

fn compile_capture(column: &str, pattern: &str, group: usize) -> Result<CompiledQuery, QueryError> {
    let rule = rule_extract(
        extract_spec(column, pattern, group),
        vec![rule_cond(column, RuleOp::IsNotNull, Value::Null)],
    );
    compile_custom("prefix", vec![rule], "none")
}

#[test]
fn cost_attribution_uses_direct_columns_and_bound_filters() {
    for (name, column) in [
        ("service", "service_name"),
        ("allocated_service", "allocated_service_name"),
        ("principal_id", "principal_id"),
        ("credential_id", "credential_id"),
    ] {
        let query = compile_query(&simple_spec(&[name]), &[]).unwrap();
        assert!(query.sql.contains(&format!(r#"{column} AS "{name}""#)));
        assert!(query.sql.contains(&format!("GROUP BY {column}")));
        let filter = compile_filter(&cond(name, FilterOp::Eq, json!("0007"))).unwrap();
        assert_eq!(filter.sql, format!("{column} = $1"));
        assert_eq!(filter.params, vec![QueryParam::Text("0007".into())]);
    }
}

#[test]
fn requester_evidence_is_not_queryable_even_through_casts_or_custom_rules() {
    let historical = compile_filter(&cond(
        "extended_attributes::text",
        FilterOp::Eq,
        json!("{}"),
    ))
    .unwrap();
    assert!(
        historical
            .sql
            .contains("(extended_attributes - 'RequesterDetails')::text")
    );
    for field in [
        "requester_details",
        "Requester_Details::text",
        "cost_lines",
        "COST_LINES::text",
    ] {
        assert!(compile_query(&simple_spec(&[field]), &[]).is_err());
        assert!(compile_filter(&cond(field, FilterOp::IsNotNull, Value::Null)).is_err());
        assert!(compile_capture(field, "(.*)", 1).is_err());
    }
}

// ── Identifier safety tests ───────────────────────────────────────

#[test]
fn test_safe_identifier_allows_valid_names() {
    assert!(is_safe_identifier("provider_name"));
    assert!(is_safe_identifier("region_id"));
    assert!(is_safe_identifier("_private"));
    assert!(is_safe_identifier("a"));
    assert!(is_safe_identifier("X123"));
}

#[test]
fn test_safe_identifier_rejects_invalid_names() {
    assert!(!is_safe_identifier(""));
    assert!(!is_safe_identifier("1starts_with_digit"));
    assert!(!is_safe_identifier("has space"));
    assert!(!is_safe_identifier("has-dash"));
    assert!(!is_safe_identifier("has.dot"));
    assert!(!is_safe_identifier("'; DROP TABLE --"));
    assert!(!is_safe_identifier("col\"name"));
}

#[test]
fn test_resolve_column_rejects_unsafe_names() {
    let err = resolve_column("1=1 OR 1").unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));

    let err = resolve_column("'; DROP TABLE cost_lines; --").unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_resolve_column_rejects_unsafe_tag_key() {
    let err = resolve_column("tag:env'; DROP TABLE cost_lines; --").unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_tag_key_allows_real_world_keys() {
    // Real cloud tag keys contain '.', '-', '/', and stray whitespace.
    // They land inside `tags->>'...'` (a string literal) where only the
    // single quote can break out — so they must be accepted.
    assert!(is_safe_tag_key("kubernetes.io-created-for-pvc-name"));
    assert!(is_safe_tag_key("kubernetes.io/created-for/pvc/name"));
    assert!(is_safe_tag_key("Project ")); // trailing space (real data artifact)
    assert!(is_safe_tag_key(" org")); // leading space (real data artifact)
    assert!(is_safe_tag_key("env"));
    assert!(is_safe_tag_key("business_unit"));
}

#[test]
fn test_tag_key_rejects_breakout_and_control() {
    // The only chars that can break out of a quoted literal/identifier:
    assert!(!is_safe_tag_key("foo'bar")); // single quote → string-literal breakout
    assert!(!is_safe_tag_key("foo\"bar")); // double quote → identifier breakout
    assert!(!is_safe_tag_key("foo\0bar")); // NUL
    assert!(!is_safe_tag_key("foo\nbar")); // control char
    assert!(!is_safe_tag_key("")); // empty
    // SQL injection attempts that relied on the strict charset are still blocked:
    assert!(!is_safe_tag_key("env'; DROP TABLE cost_lines; --"));
    assert!(!is_safe_tag_key("env\"; --"));
}

#[test]
fn test_filter_tag_key_with_dots_and_dashes() {
    // Reported bug: filtering by tag:kubernetes.io-created-for-pvc-name
    let f = compile_filter(&cond(
        "tag:kubernetes.io-created-for-pvc-name",
        FilterOp::Eq,
        json!("my-pvc"),
    ))
    .unwrap();
    assert_eq!(f.sql, "tags->>'kubernetes.io-created-for-pvc-name' = $1");
    assert_eq!(f.params, vec![QueryParam::Text("my-pvc".to_string())]);
}

#[test]
fn filter_casts_apply_to_raw_columns_not_tag_keys() {
    let range = compile_filter(&cond("cost::numeric", FilterOp::Between, json!([1, 2]))).unwrap();
    assert_eq!(
        range.sql,
        "cost::numeric BETWEEN $1::numeric AND $2::numeric"
    );
    let tag = compile_filter(&cond("tag:owner::team", FilterOp::Eq, json!("ops"))).unwrap();
    assert_eq!(tag.sql, "tags->>'owner::team' = $1");
}

#[test]
fn test_filter_tag_key_with_trailing_space() {
    // Reported bug: data contains `Project` and `Project ` (trailing space);
    // both must compile so the user can target either.
    let f = compile_filter(&cond("tag:Project ", FilterOp::IsNotNull, json!(null))).unwrap();
    assert_eq!(f.sql, "tags->>'Project ' IS NOT NULL");
}

#[test]
fn test_group_by_tag_key_with_special_chars() {
    // Group-by path goes through is_safe_dimension_name + resolve_dimension.
    let spec = simple_spec(&["tag:kubernetes.io-created-for-pvc-name"]);
    let q = compile_query(&spec, &[]).unwrap();
    assert!(q.sql.contains(
        "tags->>'kubernetes.io-created-for-pvc-name' AS \"tag:kubernetes.io-created-for-pvc-name\""
    ));
}

#[test]
fn test_resolve_column_allows_type_casts() {
    assert_eq!(
        resolve_column("sku_price_details::text").unwrap(),
        "sku_price_details::text"
    );
    assert_eq!(
        resolve_column("charge_period_start::timestamptz").unwrap(),
        "charge_period_start::timestamptz"
    );
    assert_eq!(
        resolve_column("effective_unit_price::numeric").unwrap(),
        "effective_unit_price::numeric"
    );
    // Reject if base is unsafe
    let err = resolve_column("1=1::text").unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
    // Reject if cast type is unsafe
    let err = resolve_column("col; DROP--::text").unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_filter_with_unsafe_column_rejected() {
    let err = compile_filter(&cond("1=1", FilterOp::Eq, json!("x"))).unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_query_with_unsafe_dimension_rejected() {
    let spec = simple_spec(&["'; DROP TABLE cost_lines; --"]);
    let err = compile_query(&spec, &[]).unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_query_with_unsafe_tag_key_rejected() {
    let spec = simple_spec(&["tag:env'; --"]);
    let err = compile_query(&spec, &[]).unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_custom_dimension_rule_values_are_parameterized() {
    // Ensure rule values go through bind params, not string interpolation
    let malicious_value = "'; DROP TABLE cost_lines; --";
    let q = compile_custom(
        "team",
        vec![when(
            malicious_value,
            "service_name",
            RuleOp::Eq,
            json!("EC2"),
        )],
        "Other",
    )
    .unwrap();

    // The malicious value should appear as a bind parameter, NOT in the SQL text
    assert!(!q.sql.contains("DROP TABLE"));
    assert!(q.params.iter().any(|p| {
        p.as_str()
            .is_some_and(|s| s.contains("DROP TABLE cost_lines"))
    }));
}

#[test]
fn test_safe_dimension_name_allows_valid() {
    assert!(is_safe_dimension_name("provider_name"));
    assert!(is_safe_dimension_name("tag:env"));
    assert!(is_safe_dimension_name("tag:team"));
    assert!(is_safe_dimension_name("_private"));
    assert!(is_safe_dimension_name("region_id"));
}

#[test]
fn test_safe_dimension_name_rejects_injection() {
    assert!(!is_safe_dimension_name(""));
    assert!(!is_safe_dimension_name("foo\"bar"));
    assert!(!is_safe_dimension_name("; DROP TABLE"));
    assert!(!is_safe_dimension_name("tag:env'; --"));
    assert!(!is_safe_dimension_name("tag:"));
    assert!(!is_safe_dimension_name("1starts_with_digit"));
}

#[test]
fn test_safe_metric_name_allows_valid() {
    assert!(is_safe_metric_name("effective_cost"));
    assert!(is_safe_metric_name("billed_cost"));
    assert!(is_safe_metric_name("count"));
}

#[test]
fn test_safe_metric_name_rejects_injection() {
    assert!(!is_safe_metric_name("effective_cost) FROM cost_lines; --"));
    assert!(!is_safe_metric_name(""));
    assert!(!is_safe_metric_name("1invalid"));
    assert!(!is_safe_metric_name("has space"));
}

#[test]
fn test_query_rejects_unsafe_metric_name() {
    let spec = QuerySpec {
        metrics: vec!["effective_cost) FROM cost_lines; --".to_string()],
        ..simple_spec(&["provider"])
    };
    let dims = vec![builtin("provider", "provider_name")];
    let err = compile_query(&spec, &dims).unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
    assert!(err.to_string().contains("effective_cost)"));
}

#[test]
fn test_query_rejects_unsafe_dimension_alias() {
    // A dimension name containing a double quote should be rejected
    let spec = simple_spec(&["foo\"bar"]);
    let err = compile_query(&spec, &[]).unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_query_rejects_unsafe_sort_column() {
    let spec = QuerySpec {
        sort: vec![SortSpec {
            column: "1; DROP TABLE cost_lines".to_string(),
            direction: SortDirection::Desc,
        }],
        ..simple_spec(&["provider"])
    };
    let dims = vec![builtin("provider", "provider_name")];
    let err = compile_query(&spec, &dims).unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn selected_tag_sort_keeps_punctuation_inside_tag_literal() {
    let mut spec = simple_spec(&["tag:key; --"]);
    spec.sort.push(SortSpec {
        column: "tag:key; --".to_string(),
        direction: SortDirection::Asc,
    });
    let query = compile_query(&spec, &[]).unwrap();
    assert!(query.sql.contains("ORDER BY tags->>'key; --' ASC"));
}

#[test]
fn ungrouped_tag_cannot_order_aggregates() {
    let mut spec = simple_spec(&[]);
    spec.sort.push(SortSpec {
        column: "tag:env".to_owned(),
        direction: SortDirection::Asc,
    });
    assert!(matches!(
        compile_query(&spec, &[]),
        Err(QueryError::InvalidColumnName(_))
    ));
}

#[test]
fn test_query_tag_dimension_name_accepted() {
    // tag:env should pass dimension name validation
    let spec = simple_spec(&["tag:env"]);
    let q = compile_query(&spec, &[]).unwrap();
    assert!(q.sql.contains("tags->>'env' AS \"tag:env\""));
}

// ── Filter tests (kept from refactor) ─────────────────────────────

#[test]
fn test_tag_column_resolution() {
    let f = compile_filter(&cond("tag:env", FilterOp::Eq, json!("prod"))).unwrap();
    assert_eq!(f.sql, "tags->>'env' = $1");
}

#[test]
fn test_nested_and_or_not() {
    let tree = FilterTree::And {
        filters: vec![
            FilterTree::Or {
                filters: vec![
                    cond("provider_name", FilterOp::Eq, json!("AWS")),
                    cond("provider_name", FilterOp::Eq, json!("Azure")),
                ],
            },
            FilterTree::Not {
                filter: Box::new(cond("service_name", FilterOp::Eq, json!("EC2"))),
            },
        ],
    };
    let f = compile_filter(&tree).unwrap();

    assert_eq!(
        f.sql,
        "((provider_name = $1 OR provider_name = $2) AND NOT(service_name = $3))"
    );
}

#[test]
fn test_not_true_compiles_as_total_complement() {
    let total = FilterTree::NotTrue {
        filter: Box::new(FilterTree::And {
            filters: vec![
                cond("tag:team", FilterOp::Eq, json!("platform")),
                cond("service_name", FilterOp::Eq, json!("shared")),
            ],
        }),
    };
    let compiled = compile_filter(&total).unwrap();
    assert_eq!(
        compiled.sql,
        "((tags->>'team' = $1 AND service_name = $2)) IS NOT TRUE"
    );
}

#[test]
fn test_between_rejects_non_array() {
    let err = compile_filter(&cond("cost", FilterOp::Between, json!(42))).unwrap_err();
    assert!(err.to_string().contains("exactly two elements"));
}

#[test]
fn test_between_rejects_wrong_length() {
    let err = compile_filter(&cond("cost", FilterOp::Between, json!([1, 2, 3]))).unwrap_err();
    assert!(err.to_string().contains("exactly two elements"));
}

#[test]
fn rule_membership_accepts_scalars_and_empty_sets_but_filters_require_lists() {
    let dims = [custom_dim(
        "tier",
        vec![
            when("one", "service_name", RuleOp::In, json!("compute")),
            when("none", "service_name", RuleOp::In, json!([])),
            when("all", "service_name", RuleOp::NotIn, json!([])),
        ],
        "other",
    )];
    let query = compile_query(&simple_spec(&["tier"]), &dims).unwrap();
    assert!(
        query
            .sql
            .contains("WHEN service_name IN ($1) THEN $2 WHEN FALSE THEN $3 WHEN TRUE THEN $4")
    );
    assert_eq!(query.params[0].as_str(), Some("compute"));
    let coverage = query.metric_coverage.unwrap();
    let currency = &query.currency_checks[0];
    assert_eq!(coverage.params, query.params[..query.params.len() - 1]);
    assert_eq!(currency.params, coverage.params);
    for sql in [&currency.sql, &coverage.sql] {
        assert!(sql.contains("ELSE $5 END AS scope_dim_0"));
        assert!(sql.contains(">= $6::timestamptz"));
    }
    for value in [json!("compute"), json!([])] {
        assert!(matches!(
            compile_filter(&cond("service_name", FilterOp::NotIn, value)),
            Err(QueryError::InvalidFilterValue { .. })
        ));
    }
}

#[test]
fn test_in_rejects_empty_array() {
    let err = compile_filter(&cond("x", FilterOp::In, json!([]))).unwrap_err();
    assert!(err.to_string().contains("non-empty"));
}

#[test]
fn test_integer_filter_compiles_to_integer_param() {
    let filter = compile_filter(&cond("usage_quantity", FilterOp::Eq, json!(42))).unwrap();

    assert_eq!(filter.sql, "usage_quantity = $1");
    assert_eq!(filter.params, vec![QueryParam::Integer(42)]);
}

#[test]
fn test_large_and_decimal_filters_compile_to_exact_numeric_params() {
    for (input, expected) in [
        ("9223372036854775808", "9223372036854775808"),
        (
            "12345678901234567890.12345678901234567890",
            "12345678901234567890.12345678901234567890",
        ),
    ] {
        let value: Value = serde_json::from_str(input).expect("valid arbitrary-precision JSON");
        let filter = compile_filter(&cond("effective_cost", FilterOp::Eq, value)).unwrap();

        assert_eq!(filter.sql, "effective_cost = $1");
        assert_eq!(filter.params.len(), 1);
        assert!(matches!(
            &filter.params[0],
            QueryParam::Numeric(value) if value.to_string() == expected
        ));
    }
}

#[test]
fn numeric_filters_reject_overflow_before_binding() {
    for input in ["1e131072", "-1e-16384", "1e9223372036854775807"] {
        let value = serde_json::from_str(input).unwrap();
        let filter = cond("effective_cost", FilterOp::Eq, value);
        assert!(
            matches!(
                compile_filter(&filter),
                Err(QueryError::InvalidFilterValue { .. })
            ),
            "{input}"
        );
    }
}

#[test]
fn test_scalar_filter_explicitly_rejects_null_param() {
    let err = compile_filter(&cond("provider_name", FilterOp::Eq, json!(null))).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
    assert!(err.to_string().contains("non-null"));
}

#[test]
fn test_scalar_filter_rejects_array_and_object_params() {
    for value in [json!(["nested"]), json!({"nested": true})] {
        let err = compile_filter(&cond("provider_name", FilterOp::Eq, value)).unwrap_err();
        assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
        assert!(err.to_string().contains("scalar"));
    }
}

#[test]
fn test_in_rejects_nested_non_scalar_params() {
    let err = compile_filter(&cond(
        "provider_name",
        FilterOp::In,
        json!(["AWS", {"nested": true}]),
    ))
    .unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_query_param_count_matches_highest_placeholder() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        filters: Some(FilterTree::And {
            filters: vec![
                cond("provider_name", FilterOp::Eq, json!("AWS")),
                cond("effective_cost", FilterOp::Gte, json!("1.25")),
            ],
        }),
        ..simple_spec(&["provider"])
    };
    let query = compile_query(&spec, &dims).unwrap();

    assert_eq!(query.params.len(), 5);
    for index in 1..=query.params.len() {
        assert!(query.sql.contains(&format!("${index}")));
    }
    assert!(!query.sql.contains(&format!("${}", query.params.len() + 1)));
}

#[test]
fn test_roundtrip_from_json() {
    let json = r#"{
            "type": "and",
            "filters": [
                {"type": "condition", "column": "tag:env", "op": "in", "value": ["prod","staging"]},
                {"type": "not", "filter": {"type": "condition", "column": "provider_name", "op": "eq", "value": "GCP"}}
            ]
        }"#;
    let tree: FilterTree = serde_json::from_str(json).unwrap();
    let f = compile_filter(&tree).unwrap();
    assert_eq!(
        f.sql,
        "(tags->>'env' IN ($1, $2) AND NOT(provider_name = $3))"
    );
    assert_eq!(
        f.params,
        vec![
            QueryParam::Text("prod".to_string()),
            QueryParam::Text("staging".to_string()),
            QueryParam::Text("GCP".to_string()),
        ]
    );
}

// ── Filter alias resolution tests ──────────────────────────────────

#[test]
fn test_filter_uses_dimension_alias_to_resolve_column() {
    // "provider" is a dimension alias for "provider_name".
    // Filters should resolve it just like dimensions do.
    let dims = vec![builtin("provider", "provider_name")];
    let tree = cond("provider", FilterOp::Eq, json!("AWS"));
    let f = compile_filter_with_dims(&tree, &dims).unwrap();
    assert_eq!(f.sql, "provider_name = $1");
    assert_eq!(f.params, vec![QueryParam::Text("AWS".to_string())]);
}

#[test]
fn test_filter_uses_dimension_alias_service() {
    let dims = vec![builtin("service", "service_name")];
    let tree = cond("service", FilterOp::In, json!(["EC2", "S3"]));
    let f = compile_filter_with_dims(&tree, &dims).unwrap();
    assert_eq!(f.sql, "service_name IN ($1, $2)");
    assert_eq!(
        f.params,
        vec![
            QueryParam::Text("EC2".to_string()),
            QueryParam::Text("S3".to_string()),
        ]
    );
}

#[test]
fn test_filter_tag_prefix_still_works_with_dims() {
    // tag:env should still resolve to tags->>'env' even when dims are provided
    let dims = vec![builtin("provider", "provider_name")];
    let tree = cond("tag:env", FilterOp::Eq, json!("prod"));
    let f = compile_filter_with_dims(&tree, &dims).unwrap();
    assert_eq!(f.sql, "tags->>'env' = $1");
}

#[test]
fn test_filter_raw_column_still_works_with_dims() {
    // A raw column name not in dims should pass through as-is
    let dims = vec![builtin("provider", "provider_name")];
    let tree = cond("service_category", FilterOp::Eq, json!("Compute"));
    let f = compile_filter_with_dims(&tree, &dims).unwrap();
    assert_eq!(f.sql, "service_category = $1");
}

#[test]
fn test_filter_without_dims_raw_column_passthrough() {
    // When no dims provided, raw column names should work as before
    let tree = cond("provider_name", FilterOp::Eq, json!("AWS"));
    let f = compile_filter(&tree).unwrap();
    assert_eq!(f.sql, "provider_name = $1");
}

#[test]
fn test_filter_uses_tag_dimension_definition() {
    // A tag-type dimension should resolve the column for filters
    let dims = vec![tag_dim("environment", "env")];
    let tree = cond("environment", FilterOp::Eq, json!("prod"));
    let f = compile_filter_with_dims(&tree, &dims).unwrap();
    assert_eq!(f.sql, "tags->>'env' = $1");
}

#[test]
fn test_compile_query_filter_uses_dimension_alias() {
    // Full query: dimensions use "provider" alias, filter also uses "provider" alias
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        filters: Some(cond("provider", FilterOp::Eq, json!("AWS"))),
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    // The filter should use the resolved column, not the alias
    assert!(
        q.sql.contains("provider_name = $3"),
        "Expected filter to use provider_name, got: {}",
        q.sql
    );
    // The dimension SELECT/GROUP BY should also use provider_name
    assert!(q.sql.contains("provider_name AS \"provider\""));
}

#[test]
fn test_filter_unsafe_alias_rejected() {
    // If someone passes a dimension alias that's an unsafe name, it should still be rejected
    let tree = cond("1=1", FilterOp::Eq, json!("x"));
    let err = compile_filter(&tree).unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

// ── Query builder tests ───────────────────────────────────────────

#[test]
fn test_query_simple_group_by_provider() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = simple_spec(&["provider"]);
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.starts_with("SELECT provider_name AS \"provider\""));
    assert!(q.sql.contains("SUM(effective_cost) AS \"effective_cost\""));
    assert!(q.sql.contains("FROM cost_lines"));
    assert!(
        q.sql
            .contains("COALESCE(charge_period_start, billing_period_start) >= $1::timestamptz")
    );
    assert!(!q.sql.contains("billing_period_start < $2"));
    assert!(
        q.sql
            .contains("COALESCE(charge_period_start, billing_period_start) >= $1")
    );
    assert!(q.sql.contains("GROUP BY provider_name"));
    assert!(q.sql.contains("LIMIT $3"));
    assert_eq!(q.params.len(), 3); // start, end, limit
}

#[test]
fn test_query_multiple_dimensions() {
    let dims = vec![
        builtin("provider", "provider_name"),
        builtin("service", "service_name"),
    ];
    let spec = simple_spec(&["provider", "service"]);
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("provider_name AS \"provider\""));
    assert!(q.sql.contains("service_name AS \"service\""));
    assert!(q.sql.contains("GROUP BY provider_name, service_name"));
}

#[test]
fn test_query_tag_dimension_shorthand() {
    // "tag:env" without a definition → auto-resolves to tags->>'env'
    let spec = simple_spec(&["tag:env"]);
    let q = compile_query(&spec, &[]).unwrap();

    assert!(q.sql.contains("tags->>'env' AS \"tag:env\""));
    assert!(q.sql.contains("GROUP BY tags->>'env'"));
}

#[test]
fn test_query_tag_dimension_via_definition() {
    let dims = vec![tag_dim("environment", "env")];
    let spec = simple_spec(&["environment"]);
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("tags->>'env' AS \"environment\""));
    assert!(q.sql.contains("GROUP BY tags->>'env'"));
}

#[test]
fn test_query_custom_dimension_case_when() {
    let q = compile_custom(
        "team_allocation",
        vec![
            when(
                "Platform",
                "service_name",
                RuleOp::StartsWith,
                json!("Amazon EC2"),
            ),
            when("Data", "tag:team", RuleOp::Eq, json!("data")),
        ],
        "Other",
    )
    .unwrap();

    assert!(q.sql.contains("CASE WHEN service_name LIKE $1 THEN $2"));
    assert!(q.sql.contains("WHEN tags->>'team' = $3 THEN $4"));
    assert!(q.sql.contains("ELSE $5 END"));
    assert!(q.sql.contains("AS \"team_allocation\""));

    // Verify parameter values (5 dimension params + 2 time + 1 limit = 8)
    assert_eq!(q.params.len(), 8);
    assert_eq!(q.params[0].as_str(), Some("Amazon EC2%"));
    assert_eq!(q.params[1].as_str(), Some("Platform"));
    assert_eq!(q.params[2].as_str(), Some("data"));
    assert_eq!(q.params[3].as_str(), Some("Data"));
    assert_eq!(q.params[4].as_str(), Some("Other"));
}

// ── value_from, extract, null, and regex rules ─────────────────────

#[test]
fn test_value_from_emits_column_expression_not_bind_param() {
    // value_from: "tag:team" → THEN emits the resolved column directly,
    // NOT a $N bind parameter.
    let q = compile_custom(
        "team",
        vec![rule_from(
            "tag:team",
            vec![rule_cond("tag:team", RuleOp::IsNotNull, Value::Null)],
        )],
        "Untagged",
    )
    .unwrap();
    assert!(
        q.sql
            .contains("WHEN tags->>'team' IS NOT NULL THEN tags->>'team' "),
        "expected THEN column expr, got: {}",
        q.sql
    );
}

#[test]
fn test_value_from_rejects_unsafe_column() {
    let err = compile_custom(
        "team",
        vec![rule_from(
            "; DROP",
            vec![rule_cond("service_name", RuleOp::Eq, json!("EC2"))],
        )],
        "x",
    )
    .unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_rule_is_null_and_is_not_null() {
    let q = compile_custom(
        "presence",
        vec![
            when("missing", "tag:team", RuleOp::IsNull, Value::Null),
            when("present", "tag:team", RuleOp::IsNotNull, Value::Null),
        ],
        "other",
    )
    .unwrap();
    assert!(q.sql.contains("WHEN tags->>'team' IS NULL THEN $"));
    assert!(q.sql.contains("WHEN tags->>'team' IS NOT NULL THEN $"));
}

#[test]
fn test_rule_regex_uses_bind_param() {
    let q = compile_regex(json!("^[A-Z]")).unwrap();
    // Operator must be bind-parameterized, never a string literal in SQL.
    assert!(q.sql.contains("service_name ~ $"), "got: {}", q.sql);
    assert!(
        !q.sql.contains("~ '"),
        "regex must not be interpolated: {}",
        q.sql
    );
    // The pattern lives in params, not SQL text.
    assert!(q.params.iter().any(|p| p.as_str() == Some("^[A-Z]")));
}

#[test]
fn test_rule_regex_rejects_newline_pattern() {
    let err = compile_regex(json!("foo\nbar")).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
    assert!(err.to_string().contains("newline"));
}

#[test]
fn test_rule_regex_rejects_malformed_pattern() {
    let err = compile_regex(json!("[unclosed")).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_rule_regex_rejects_non_string_value() {
    let err = compile_regex(json!(42)).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_extract_group_one_emits_regexp_matches() {
    let q = compile_capture("resource_id", "^([a-z]+)-", 1).unwrap();
    assert!(
        q.sql.contains("THEN (regexp_match(resource_id, $"),
        "got: {}",
        q.sql
    );
    assert!(
        q.sql.contains(")[1] "),
        "group index must appear, got: {}",
        q.sql
    );
    // Pattern is bind-parameterized, never interpolated.
    assert!(!q.sql.contains("^([a-z]+)-"));
    assert!(q.params.iter().any(|p| p.as_str() == Some("^([a-z]+)-")));
}

#[test]
fn test_extract_resolves_tag_column() {
    let q = compile_capture("tag:cost_center", "^CC-(\\d+)", 1).unwrap();
    assert!(
        q.sql.contains("regexp_match(tags->>'cost_center', $"),
        "tag: prefix must resolve, got: {}",
        q.sql
    );
}

#[test]
fn test_extract_rejects_group_zero() {
    let err = compile_capture("resource_id", ".*", 0).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
    assert!(err.to_string().contains(">= 1"));
}

#[test]
fn test_extract_rejects_bad_regex() {
    let err = compile_capture("resource_id", "[unclosed", 1).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_then_clause_precedence_extract_over_value_from_over_value() {
    // All three sources set on one rule → extract wins.
    let q = compile_custom(
        "winner",
        vec![DimensionRule {
            conditions: vec![rule_cond("service_name", RuleOp::Eq, json!("EC2"))],
            value: "static-value".to_string(),
            value_from: Some("tag:owner".to_string()),
            extract: Some(extract_spec("resource_id", "^([a-z]+)-", 1)),
        }],
        "none",
    )
    .unwrap();
    assert!(
        q.sql.contains("THEN (regexp_match(resource_id, $"),
        "extract must win, got: {}",
        q.sql
    );
    // value_from column and static value must NOT leak into the THEN clause.
    assert!(!q.sql.contains("THEN tags->>'owner'"));
    assert!(!q.sql.contains("static-value"));
}

#[test]
fn test_then_clause_value_from_beats_value() {
    // value_from set, extract unset → value_from wins over static value.
    let q = compile_custom(
        "winner",
        vec![DimensionRule {
            conditions: vec![rule_cond("service_name", RuleOp::Eq, json!("EC2"))],
            value: "static-value".to_string(),
            value_from: Some("tag:owner".to_string()),
            extract: None,
        }],
        "none",
    )
    .unwrap();
    assert!(q.sql.contains("THEN tags->>'owner' "), "got: {}", q.sql);
    assert!(!q.sql.contains("static-value"));
}

#[test]
fn test_query_with_filter() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        filters: Some(cond("service_category", FilterOp::Eq, json!("Compute"))),
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("service_category = $3"));
    assert_eq!(q.params.len(), 4); // start, end, filter value, limit
}

#[test]
fn test_query_with_sort() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        sort: vec![SortSpec {
            column: "effective_cost".to_string(),
            direction: SortDirection::Desc,
        }],
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("ORDER BY SUM(effective_cost) DESC"));
}

#[test]
fn test_query_with_sort_by_dimension() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        sort: vec![SortSpec {
            column: "provider".to_string(),
            direction: SortDirection::Asc,
        }],
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("ORDER BY provider_name ASC"));
}

#[test]
fn test_query_with_custom_limit() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        limit: 10,
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    // The limit value should be in params
    assert!(q.params.contains(&QueryParam::Integer(10)));
}

#[test]
fn test_query_multiple_metrics() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        metrics: vec!["effective_cost".to_string(), "billed_cost".to_string()],
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("SUM(effective_cost) AS \"effective_cost\""));
    assert!(q.sql.contains("SUM(billed_cost) AS \"billed_cost\""));
}

fn provider_series(start: &str, end: &str, granularity: Granularity) -> CompiledQuery {
    let mut spec = simple_spec(&["provider"]);
    spec.time_range = TimeRange {
        start: start.into(),
        end: end.into(),
        granularity,
    };
    spec.include_time_series = true;
    compile_query(&spec, &[builtin("provider", "provider_name")]).unwrap()
}

#[test]
fn test_query_time_series_daily() {
    let q = provider_series("2024-09-01", "2024-10-01", Granularity::Daily);

    assert!(q.sql.contains(
        "date_trunc('day', COALESCE(charge_period_start, billing_period_start)) AS \"period\""
    ));
    assert!(
            q.sql
                .contains("GROUP BY provider_name, date_trunc('day', COALESCE(charge_period_start, billing_period_start))")
        );
}

#[test]
fn test_time_series_hourly_uses_charge_period_for_cost_lines() {
    let q = provider_series("2026-07-10", "2026-07-11", Granularity::Hourly);
    assert!(q.sql.contains(
        "date_trunc('hour', COALESCE(charge_period_start, billing_period_start)) AS \"period\""
    ));
    assert!(
        q.sql
            .contains("COALESCE(charge_period_start, billing_period_start) >= $1::timestamptz")
    );
}

#[test]
fn test_query_time_series_monthly() {
    let q = provider_series("2024-09-01", "2024-12-01", Granularity::Monthly);

    assert!(
        q.sql
            .contains("date_trunc('month', COALESCE(charge_period_start, billing_period_start))")
    );
}

#[test]
fn test_query_defined_column_named_dimension() {
    // A dimension whose name matches its underlying column resolves
    // through the registry (builtins / inline defs). This is the supported
    // way to query a raw column by name. Unregistered names are unknown.
    let dims = vec![builtin("region_id", "region_id")];
    let spec = simple_spec(&["region_id"]);
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("region_id AS \"region_id\""));
    assert!(q.sql.contains("GROUP BY region_id"));
}

#[test]
fn test_unknown_dimension_returns_unknown_dimension_error() {
    // A safe but unregistered name must return UnknownDimension.
    let spec = simple_spec(&["nonexistent_dim"]);
    let err = compile_query(&spec, &[]).unwrap_err();
    assert!(
        matches!(err, QueryError::UnknownDimension(ref n) if n == "nonexistent_dim"),
        "expected UnknownDimension, got: {err:?}"
    );
    // The message must identify the unknown dimension.
    assert!(err.to_string().contains("nonexistent_dim"));
}

#[test]
fn test_unknown_dimension_even_with_registry_loaded() {
    // A populated registry must still reject a name that is absent.
    let dims = vec![builtin("provider", "provider_name")];
    let spec = simple_spec(&["totally_bogus_dimension"]);
    let err = compile_query(&spec, &dims).unwrap_err();
    assert!(
        matches!(err, QueryError::UnknownDimension(ref n) if n == "totally_bogus_dimension"),
        "expected UnknownDimension, got: {err:?}"
    );
}

#[test]
fn test_unknown_dimension_message_contains_name() {
    // The error message includes the invalid name.
    let spec = simple_spec(&["bogus"]);
    let err = compile_query(&spec, &[]).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("bogus"),
        "message must name the bad dimension: {msg}"
    );
}

// ── Count metric tests ──────────────────────────────────────────

#[test]
fn test_query_count_metric() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        metrics: vec!["count".to_string()],
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("COUNT(*) AS \"count\""));
    assert!(!q.sql.contains("SUM(count)"));
}

#[test]
fn test_query_count_metric_with_cost() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        metrics: vec!["effective_cost".to_string(), "count".to_string()],
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("SUM(effective_cost) AS \"effective_cost\""));
    assert!(q.sql.contains("COUNT(*) AS \"count\""));
}

#[test]
fn test_query_count_metric_sort() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        metrics: vec!["count".to_string()],
        sort: vec![SortSpec {
            column: "count".to_string(),
            direction: SortDirection::Desc,
        }],
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("ORDER BY COUNT(*) DESC"));
}

// ── Distinct mode tests ──────────────────────────────────────────

#[test]
fn test_query_distinct_no_metrics() {
    let dims = vec![
        builtin("provider", "provider_name"),
        builtin("service", "service_name"),
    ];
    let spec = QuerySpec {
        metrics: vec![],
        distinct: true,
        ..simple_spec(&["provider", "service"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.starts_with("SELECT DISTINCT"));
    assert!(q.sql.contains("provider_name AS \"provider\""));
    assert!(q.sql.contains("service_name AS \"service\""));
    assert!(!q.sql.contains("GROUP BY"));
    assert!(!q.sql.contains("SUM("));
}

#[test]
fn test_query_distinct_with_filter() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        metrics: vec![],
        distinct: true,
        filters: Some(cond("service_category", FilterOp::Eq, json!("Compute"))),
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.starts_with("SELECT DISTINCT"));
    assert!(q.sql.contains("service_category = $3"));
    assert!(!q.sql.contains("GROUP BY"));
}

#[test]
fn test_query_distinct_json_deserialization() {
    let json = r#"{
            "dimensions": ["provider", "account"],
            "metrics": [],
            "time_range": {"start": "2024-01-01", "end": "2025-01-01", "granularity": "monthly"},
            "distinct": true
        }"#;
    let spec: QuerySpec = serde_json::from_str(json).unwrap();

    assert!(spec.distinct);
    assert!(spec.metrics.is_empty());
    assert_eq!(spec.dimensions, vec!["provider", "account"]);
}

#[test]
fn test_query_distinct_false_by_default() {
    let json = r#"{
            "dimensions": ["provider"],
            "metrics": ["effective_cost"],
            "time_range": {"start": "2024-01-01", "end": "2025-01-01", "granularity": "monthly"}
        }"#;
    let spec: QuerySpec = serde_json::from_str(json).unwrap();

    assert!(!spec.distinct);
}

#[test]
fn test_query_distinct_ignores_metrics() {
    // When distinct=true and metrics are provided, still uses DISTINCT mode
    // (metrics are simply ignored in distinct mode)
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        distinct: true,
        ..simple_spec(&["provider"])
    };
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.starts_with("SELECT DISTINCT"));
    assert!(!q.sql.contains("GROUP BY"));
    assert!(!q.sql.contains("SUM("));
}

// ── Multi-table query tests ────────────────────────────────────

#[test]
fn test_compile_query_for_table_billing_periods() {
    let dims = vec![builtin("status", "billing_period_status")];
    let spec = QuerySpec {
        metrics: vec!["count".to_string()],
        ..simple_spec(&["status"])
    };
    let q = compile_query_for_table(&spec, &dims, "billing_periods").unwrap();

    assert!(q.sql.contains("FROM billing_periods"));
    assert!(q.sql.contains("billing_period_status AS \"status\""));
    assert!(!q.sql.contains("cost_lines"));
}

#[test]
fn test_compile_query_for_table_invoice_details() {
    let dims = vec![builtin("issuer", "invoice_issuer_name")];
    let spec = QuerySpec {
        metrics: vec!["billed_cost".to_string()],
        ..simple_spec(&["issuer"])
    };
    let q = compile_query_for_table(&spec, &dims, "invoice_details").unwrap();

    assert!(q.sql.contains("FROM invoice_details"));
    assert!(q.sql.contains("SUM(billed_cost)"));
    assert!(!q.sql.contains("cost_lines"));
}

#[test]
fn test_compile_query_for_table_contract_commitments() {
    let dims = vec![builtin("category", "commitment_category")];
    let spec = QuerySpec {
        metrics: vec!["commitment_cost".to_string()],
        ..simple_spec(&["category"])
    };
    let q = compile_query_for_table(&spec, &dims, "contract_commitments").unwrap();

    assert!(q.sql.contains("FROM contract_commitments"));
    assert!(q.sql.contains("SUM(commitment_cost)"));
    assert!(
        q.sql
            .contains("COALESCE(contract_commitment_period_start, billing_period_start) >= $1")
    );
}

#[test]
fn test_compile_query_for_table_rejects_unsafe_table_name() {
    let spec = simple_spec(&[]);
    let err =
        compile_query_for_table(&spec, &[], "cost_lines; DROP TABLE cost_lines; --").unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_compile_query_for_table_rejects_empty_table_name() {
    let spec = simple_spec(&[]);
    let err = compile_query_for_table(&spec, &[], "").unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_compile_query_default_still_uses_cost_lines() {
    let dims = vec![builtin("provider", "provider_name")];
    let spec = simple_spec(&["provider"]);
    let q = compile_query(&spec, &dims).unwrap();
    assert!(q.sql.contains("FROM cost_lines"));
}

#[test]
fn test_query_full_roundtrip_from_json() {
    let dims = vec![
        builtin("provider", "provider_name"),
        builtin("service", "service_name"),
    ];

    let json = r#"{
            "dimensions": ["provider", "service"],
            "metrics": ["effective_cost"],
            "filters": {
                "type": "and",
                "filters": [
                    {"type": "condition", "column": "service_category", "op": "eq", "value": "Compute"},
                    {"type": "condition", "column": "billing_period_start", "op": "gte", "value": "2024-09-01"}
                ]
            },
            "time_range": {"start": "2024-09-01", "end": "2024-10-01", "granularity": "monthly"},
            "sort": [{"column": "effective_cost", "direction": "desc"}],
            "limit": 50
        }"#;

    let spec: QuerySpec = serde_json::from_str(json).unwrap();
    let q = compile_query(&spec, &dims).unwrap();

    assert!(q.sql.contains("provider_name AS \"provider\""));
    assert!(q.sql.contains("service_name AS \"service\""));
    assert!(q.sql.contains("GROUP BY provider_name, service_name"));
    assert!(q.sql.contains("ORDER BY SUM(effective_cost) DESC"));
    assert!(q.sql.contains("LIMIT $5"));
    // start=$1, end=$2, filter_category=$3, filter_start=$4, limit=$5
    assert_eq!(q.params.len(), 5);
}

// ── Null value validation tests ──────────────────────────────────

#[test]
fn test_filter_is_null_without_value_compiles() {
    // is_null should compile fine with null value (value ignored)
    let f = compile_filter(&cond("service_name", FilterOp::IsNull, Value::Null)).unwrap();
    assert_eq!(f.sql, "service_name IS NULL");
    assert!(f.params.is_empty());
}

#[test]
fn test_filter_is_not_null_without_value_compiles() {
    let f = compile_filter(&cond("region_id", FilterOp::IsNotNull, Value::Null)).unwrap();
    assert_eq!(f.sql, "region_id IS NOT NULL");
    assert!(f.params.is_empty());
}

#[test]
fn test_filter_eq_with_null_value_rejected() {
    let err = compile_filter(&cond("provider_name", FilterOp::Eq, Value::Null)).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
    assert!(err.to_string().contains("non-null value"));
}

#[test]
fn test_filter_gt_with_null_value_rejected() {
    let err = compile_filter(&cond("effective_cost", FilterOp::Gt, Value::Null)).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_filter_like_with_null_value_rejected() {
    let err = compile_filter(&cond("service_name", FilterOp::Like, Value::Null)).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_filter_in_with_null_value_rejected() {
    let err = compile_filter(&cond("provider_name", FilterOp::In, Value::Null)).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_filter_between_with_null_value_rejected() {
    let err = compile_filter(&cond("effective_cost", FilterOp::Between, Value::Null)).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_filter_contains_with_null_value_rejected() {
    let err = compile_filter(&cond("tags", FilterOp::Contains, Value::Null)).unwrap_err();
    assert!(matches!(err, QueryError::InvalidFilterValue { .. }));
}

#[test]
fn test_filter_deserialized_is_null_without_value_compiles() {
    // Full roundtrip: JSON without value → compile → IS NULL
    let json = r#"{
            "type": "condition",
            "column": "service_name",
            "op": "is_null"
        }"#;
    let tree: FilterTree = serde_json::from_str(json).unwrap();
    let f = compile_filter(&tree).unwrap();
    assert_eq!(f.sql, "service_name IS NULL");
}

// ── Dimension value discovery ─────────────────────────────────────

#[test]
fn test_dimension_values_builtin_resolves_to_column() {
    // A builtin dimension resolves to its column expression; spend-desc is
    // the default sort; effective_cost renders as TO_JSONB (NUMERIC-as-JSON-string).
    let dims = vec![builtin("provider", "provider_name")];
    let opts = DimensionValuesOptions::default();
    let compiled = compile_dimension_values_query("provider", &dims, &opts, "").unwrap();

    let v = &compiled.values_query;
    assert!(v.sql.contains("provider_name AS \"value\""));
    assert!(
        v.sql
            .contains("TO_JSONB(SUM(effective_cost)) AS \"effective_cost\"")
    );
    assert!(v.sql.contains("COUNT(*) AS \"records\""));
    assert!(v.sql.contains("GROUP BY provider_name"));
    assert!(v.sql.contains("ORDER BY SUM(effective_cost) DESC, 1"));
    // No bind params for a plain builtin column; only LIMIT.
    assert_eq!(v.params.len(), 1);
}

#[test]
fn test_dimension_values_tag_resolves_to_tags_extraction() {
    // A tag dimension returns distinct tag values.
    let opts = DimensionValuesOptions::default();
    let compiled = compile_dimension_values_query("tag:Team", &[], &opts, "").unwrap();
    assert!(
        compiled
            .values_query
            .sql
            .contains("tags->>'Team' AS \"value\"")
    );
    assert!(compiled.values_query.sql.contains("GROUP BY tags->>'Team'"));
}

#[test]
fn test_dimension_values_custom_resolves_to_case_expression() {
    // A custom dimension returns its calculated CASE buckets.
    let dims = vec![custom_dim(
        "team",
        vec![
            when("Platform", "tag:team", RuleOp::Eq, json!("platform")),
            when("Backend", "tag:team", RuleOp::Eq, json!("backend")),
        ],
        "Unallocated",
    )];
    let opts = DimensionValuesOptions::default();
    let compiled = compile_dimension_values_query("team", &dims, &opts, "").unwrap();

    let v = &compiled.values_query;
    assert!(
        v.sql.contains("CASE "),
        "custom dimension must compile to a CASE expression, got: {}",
        v.sql
    );
    // The CASE (with its bind params) appears in SELECT, GROUP BY, and ORDER BY-by-position.
    assert!(v.sql.contains("AS \"value\""));
    assert!(v.sql.contains("GROUP BY CASE "));
    assert!(v.sql.contains("ORDER BY SUM(effective_cost) DESC, 1"));
    // CASE binds: each rule = 1 condition-value + 1 then-value (×2 rules = 4),
    // + 1 fallback, + LIMIT = 6.
    assert_eq!(v.params.len(), 6);
}

#[test]
fn test_dimension_values_unknown_returns_unknown_dimension_error() {
    // An unknown dimension produces the typed query error.
    let opts = DimensionValuesOptions::default();
    let err = compile_dimension_values_query("totally_bogus", &[], &opts, "").unwrap_err();
    assert!(matches!(err, QueryError::UnknownDimension(ref n) if n == "totally_bogus"));
}

#[test]
fn test_dimension_values_unsafe_name_returns_invalid_column() {
    let opts = DimensionValuesOptions::default();
    let err = compile_dimension_values_query("tag:bad'name", &[], &opts, "").unwrap_err();
    assert!(matches!(err, QueryError::InvalidColumnName(_)));
}

#[test]
fn test_dimension_values_search_adds_prefix_like_filter() {
    let dims = vec![builtin("provider", "provider_name")];
    let opts = DimensionValuesOptions {
        search: Some("Am".to_string()),
        ..DimensionValuesOptions::default()
    };
    let compiled = compile_dimension_values_query("provider", &dims, &opts, "").unwrap();

    // Both queries gain a prefix LIKE on the dimension expression.
    for query in [&compiled.values_query, &compiled.count_query] {
        assert!(
            query.sql.contains("provider_name LIKE $1"),
            "got: {}",
            query.sql
        );
        assert!(
            query
                .params
                .iter()
                .any(|param| param.as_str() == Some("Am%"))
        );
    }
}

#[test]
fn test_dimension_values_search_empty_string_is_no_filter() {
    let dims = vec![builtin("provider", "provider_name")];
    let opts = DimensionValuesOptions {
        search: Some(String::new()),
        ..DimensionValuesOptions::default()
    };
    let compiled = compile_dimension_values_query("provider", &dims, &opts, "").unwrap();
    assert!(
        !compiled.values_query.sql.contains("LIKE"),
        "empty search must not add a LIKE filter, got: {}",
        compiled.values_query.sql
    );
}

#[test]
fn test_dimension_values_sort_value_uses_positional_order() {
    let dims = vec![builtin("provider", "provider_name")];
    let opts = DimensionValuesOptions {
        sort: ValueSort::Value,
        ..DimensionValuesOptions::default()
    };
    let compiled = compile_dimension_values_query("provider", &dims, &opts, "").unwrap();
    assert!(
        compiled.values_query.sql.contains("ORDER BY 1 ASC"),
        "sort=value must order by position 1 ascending, got: {}",
        compiled.values_query.sql
    );
    assert!(
        !compiled
            .values_query
            .sql
            .contains("SUM(effective_cost) DESC")
    );
}

#[test]
fn test_dimension_values_count_query_has_no_limit() {
    // The count query yields the untruncated cardinality — it must NOT carry
    // a LIMIT bind param, even though the values query does.
    let dims = vec![builtin("provider", "provider_name")];
    let opts = DimensionValuesOptions {
        limit: 5,
        ..DimensionValuesOptions::default()
    };
    let compiled = compile_dimension_values_query("provider", &dims, &opts, "").unwrap();
    assert!(compiled.values_query.sql.contains("LIMIT $1"));
    assert_eq!(compiled.values_query.params.len(), 1); // only limit
    assert!(!compiled.count_query.sql.contains("LIMIT"));
    assert!(compiled.count_query.params.is_empty());
}

#[test]
fn test_dimension_values_extra_where_is_spliced_into_both_queries() {
    // The test-provider exclusion predicate (a compile-time constant, never
    // user input) must appear in both the values and count queries.
    let dims = vec![builtin("provider", "provider_name")];
    let opts = DimensionValuesOptions::default();
    let exclusion = "provider_name NOT IN ('F64Probe', 'TestProbe')";
    let compiled = compile_dimension_values_query("provider", &dims, &opts, exclusion).unwrap();
    assert!(compiled.values_query.sql.contains(exclusion));
    assert!(compiled.count_query.sql.contains(exclusion));
}

#[test]
fn metric_coverage_combines_currency_checks_in_single_scan() {
    let dims = [Dimension {
        label: "Provider".to_string(),
        ..builtin("provider", "provider_name")
    }];
    let spec = QuerySpec {
        metrics: vec![
            "effective_cost".to_string(),
            "consumed_quantity".to_string(),
        ],
        ..simple_spec(&["provider"])
    };
    let compiled = compile_query(&spec, &dims).unwrap();
    let coverage = compiled.metric_coverage.expect("coverage query present");
    assert_eq!(
        coverage.currency_columns,
        vec!["billing_currency".to_string(), "consumed_unit".to_string()]
    );
    assert!(coverage.sql.contains("currency_non_null_count_0"));
    assert!(coverage.sql.contains("currency_blank_count_0"));
    assert!(coverage.sql.contains("currency_sample_0"));
    assert!(coverage.sql.contains("currency_non_null_count_1"));
}

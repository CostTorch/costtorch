//! Tag finalization is computed from original source assignments, never attested.
use super::fixtures::{outcome, source_document as doc};
use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::collection::CollectionScope;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, Coverage, EvidenceArtifact};
use costtorch_ingest::focus13::tag_evidence::*;
use std::collections::BTreeMap;

const ALL: &str = "CAU-Tags-C-004-M";
const FINAL: &str = "CAU-Tags-C-005-M";
const VALUELESS: &str = "CAU-Tags-C-008-M";
const ORIGINAL: &str = "CAU-Tags-C-010-C";
const PROVIDER: &str = "CAU-Tags-C-012-M";
const MULTI: &str = "CAU-Tags-C-015-C";
const SINGLE: &str = "CAU-Tags-C-016-C";
const RESERVED: &str = "CAU-Tags-C-017-M";
const SHAPE: &str = "COSTTORCH-TagEvidenceShape";
const VALID: &str = r#"{"team":"web","env":"prod","p/flag":true}"#;
fn complete() -> Coverage {
    Coverage::Complete { basis: doc() }
}
fn tag(scheme: &str, key: &str, value: TagValue) -> SourceTag {
    SourceTag {
        scheme_id: scheme.to_owned(),
        key: key.to_owned(),
        value,
    }
}
fn text(value: &str) -> TagValue {
    TagValue::String(value.to_owned())
}
fn input(raw: Option<&str>) -> TagEvidence {
    let artifact = super::fixtures::csv_row(
        "tags.csv",
        &[
            ("BillingAccountId", "Account"),
            ("Tags", raw.unwrap_or_default()),
        ],
        &[],
    );
    let scope = CollectionScope {
        generator_id: "provider".to_owned(),
        scope_id: "account exports".to_owned(),
    };
    TagEvidence {
        scope: scope.clone(),
        registry: Some(TagRegistry {
            scope,
            schemes: vec![
                TagScheme {
                    id: "user".to_owned(),
                    owner: TagOwner::User,
                    prefix: None,
                },
                TagScheme {
                    id: "provider".to_owned(),
                    owner: TagOwner::Provider,
                    prefix: Some("p/".to_owned()),
                },
            ],
            completeness: complete(),
            document: doc(),
            reserved_prefix_policy: Some(ReservedPrefixPolicy {
                prefixes: vec!["p/".to_owned()],
                completeness: complete(),
                action: ReservedPrefixAction::RejectAssignments,
                document: doc(),
            }),
        }),
        charges: vec![ChargeTagFact {
            artifact: artifact.identity().clone(),
            row: 1,
            layers: vec![
                TagLayer {
                    priority: 1,
                    document: doc(),
                    tags: vec![
                        tag("user", "team", text("ops")),
                        tag("user", "env", text("prod")),
                        tag("provider", "flag", TagValue::Valueless),
                    ],
                },
                TagLayer {
                    priority: 2,
                    document: doc(),
                    tags: vec![tag("user", "team", text("web"))],
                },
            ],
            completeness: complete(),
            finalization: Some(TagFinalizationPolicy {
                precedence: TagPrecedence::HigherPriorityWins,
                document: doc(),
            }),
        }],
        artifacts: vec![artifact],
    }
}
#[track_caller]
fn status(report: &TagEvidenceReport, id: &str) -> RuleStatus {
    outcome(report.outcomes(), id).status
}
#[test]
fn finalized_map_is_computed_from_ordered_inheritance_and_valueless_keys() {
    let report = evaluate(&input(Some(VALID)));
    for id in [
        SHAPE, ALL, FINAL, VALUELESS, ORIGINAL, PROVIDER, SINGLE, RESERVED,
    ] {
        assert_eq!(status(&report, id), RuleStatus::Passed, "{id}");
    }
    assert_eq!(status(&report, MULTI), RuleStatus::NotApplicable);
    assert_eq!(
        report.rows()[0].finalized_tags(),
        Some(&BTreeMap::from([
            ("team".to_owned(), text("web")),
            ("env".to_owned(), text("prod")),
            ("p/flag".to_owned(), TagValue::Boolean(true))
        ]))
    );
    assert_eq!(report.rows()[0].location().row, 1);
    assert_eq!(report.rows()[0].status(FINAL), Some(RuleStatus::Passed));
}
#[test]
fn incorrect_precedence_and_altered_values_are_distinguished() {
    let raw = VALID.replace("web", "ops");
    let mut evidence = input(Some(&raw));
    let report = evaluate(&evidence);
    assert_eq!(status(&report, FINAL), RuleStatus::Failed);
    assert_eq!(status(&report, ORIGINAL), RuleStatus::Passed);
    evidence.charges[0]
        .finalization
        .as_mut()
        .unwrap()
        .precedence = TagPrecedence::LowerPriorityWins;
    assert_eq!(status(&evaluate(&evidence), FINAL), RuleStatus::Passed);
    assert_eq!(
        status(
            &evaluate(&input(Some(&VALID.replace("web", "WEB")))),
            ORIGINAL
        ),
        RuleStatus::Failed
    );
}
#[test]
fn missing_and_extra_tags_are_not_complete_finalized_maps() {
    let report = evaluate(&input(Some(
        r#"{"team":"web","p/flag":true,"invented":"value"}"#,
    )));
    assert_eq!(status(&report, ALL), RuleStatus::Failed);
    assert_eq!(status(&report, FINAL), RuleStatus::Failed);
}
#[test]
fn valueless_tags_require_boolean_true_not_strings_null_or_false() {
    for wrong in ["\"true\"", "null", "false"] {
        let report = evaluate(&input(Some(&VALID.replace("true", wrong))));
        assert_eq!(status(&report, VALUELESS), RuleStatus::Failed);
    }
}
#[test]
fn null_tags_remain_inapplicable_even_without_source_registry_or_history() {
    let mut evidence = input(None);
    evidence.registry = None;
    evidence.charges.clear();
    let report = evaluate(&evidence);
    for id in [
        ALL, FINAL, VALUELESS, ORIGINAL, PROVIDER, MULTI, SINGLE, RESERVED,
    ] {
        assert_eq!(status(&report, id), RuleStatus::NotApplicable, "{id}");
    }
}
#[test]
fn missing_or_partial_source_history_and_registry_cannot_prove_finalization() {
    for mode in 0..4 {
        let mut evidence = input(Some(VALID));
        match mode {
            0 => evidence.registry.as_mut().unwrap().completeness = Coverage::Partial,
            1 => evidence.charges[0].completeness = Coverage::Partial,
            2 => evidence.charges[0].finalization = None,
            _ => evidence.registry = None,
        }
        let report = evaluate(&evidence);
        for id in [ALL, FINAL, ORIGINAL] {
            assert_eq!(status(&report, id), RuleStatus::Unknown);
        }
    }
}
#[test]
fn scheme_prefix_rules_use_the_complete_known_registry() {
    let mut evidence = input(Some(VALID));
    evidence.registry.as_mut().unwrap().schemes.push(TagScheme {
        id: "other-provider".to_owned(),
        owner: TagOwner::Provider,
        prefix: Some("p/".to_owned()),
    });
    assert_eq!(status(&evaluate(&evidence), PROVIDER), RuleStatus::Failed);
    let mut evidence = input(Some(VALID));
    evidence.registry.as_mut().unwrap().schemes.push(TagScheme {
        id: "other-user".to_owned(),
        owner: TagOwner::User,
        prefix: None,
    });
    assert_eq!(status(&evaluate(&evidence), MULTI), RuleStatus::Failed);
    let mut evidence = input(Some(VALID));
    evidence.registry.as_mut().unwrap().schemes[0].prefix = Some("u/".to_owned());
    assert_eq!(status(&evaluate(&evidence), SINGLE), RuleStatus::Failed);
}
#[test]
fn reserved_prefix_policy_is_enforced_against_original_user_assignments() {
    let mut evidence = input(Some(
        r#"{"team":"web","env":"prod","p/flag":true,"p/illegal":"value"}"#,
    ));
    evidence.charges[0].layers[0]
        .tags
        .push(tag("user", "p/illegal", text("value")));
    assert_eq!(status(&evaluate(&evidence), RESERVED), RuleStatus::Failed);
    let mut evidence = input(Some(VALID));
    evidence
        .registry
        .as_mut()
        .unwrap()
        .reserved_prefix_policy
        .as_mut()
        .unwrap()
        .action = ReservedPrefixAction::AllowAssignments;
    assert_eq!(status(&evaluate(&evidence), RESERVED), RuleStatus::Failed);
    evidence.registry.as_mut().unwrap().reserved_prefix_policy = None;
    assert_eq!(status(&evaluate(&evidence), RESERVED), RuleStatus::Unknown);
}
#[test]
fn duplicate_layer_priority_and_scheme_key_are_ambiguous_evidence() {
    for duplicate in [true, false] {
        let mut evidence = input(Some(VALID));
        if duplicate {
            evidence.charges[0].layers[1].priority = 1;
        } else {
            let repeated = evidence.charges[0].layers[0].tags[0].clone();
            evidence.charges[0].layers[0].tags.push(repeated);
        }
        let report = evaluate(&evidence);
        assert_eq!(status(&report, SHAPE), RuleStatus::Failed);
        assert_eq!(status(&report, FINAL), RuleStatus::Unknown);
    }
}
#[test]
fn original_hash_row_and_registry_scope_cannot_be_substituted() {
    for mode in 0..3 {
        let mut evidence = input(Some(VALID));
        match mode {
            0 => evidence.charges[0].artifact.sha256 = "b".repeat(64),
            1 => evidence.charges[0].row = 2,
            _ => evidence.registry.as_mut().unwrap().scope.generator_id = "other".to_owned(),
        }
        assert_eq!(status(&evaluate(&evidence), SHAPE), RuleStatus::Failed);
    }
}
#[test]
fn exact_decimals_strings_and_explicit_nulls_preserve_source_meaning() {
    let raw = r#"{"team":"web","env":"prod","p/flag":true,"number":9007199254740993.0000000000000000001,"one":1.0,"nothing":null,"literal":" null "}"#;
    let mut evidence = input(Some(raw));
    evidence.charges[0].layers[0].tags.extend([
        tag(
            "user",
            "number",
            TagValue::Number("9007199254740993.0000000000000000001".to_owned()),
        ),
        tag("user", "one", TagValue::Number("1E0".to_owned())),
        tag("user", "nothing", TagValue::Null),
        tag("user", "literal", text(" null ")),
    ]);
    let report = evaluate(&evidence);
    assert_eq!(status(&report, FINAL), RuleStatus::Passed);
    assert_eq!(status(&report, ORIGINAL), RuleStatus::Passed);
}
#[test]
fn duplicate_raw_json_keys_do_not_silently_choose_a_final_value() {
    let report = evaluate(&input(Some(r#"{"team":"ops","team":"web"}"#)));
    assert_ne!(status(&report, FINAL), RuleStatus::Passed);
}
#[test]
fn large_decimal_exponents_remain_unresolved_without_expansion() {
    let mut evidence = input(Some(
        r#"{"team":"web","env":"prod","p/flag":true,"large":1E999999999999}"#,
    ));
    evidence.charges[0].layers[0].tags.push(tag(
        "user",
        "large",
        TagValue::Number("1E999999999999".to_owned()),
    ));
    let report = evaluate(&evidence);
    assert_eq!(status(&report, FINAL), RuleStatus::Unknown);
    assert_eq!(status(&report, ORIGINAL), RuleStatus::Unknown);
}
#[test]
fn tag_fact_wire_contract_rejects_unknown_fields_and_distinguishes_null_from_valueless() {
    assert!(
        serde_json::from_str::<SourceTag>(
            r#"{"scheme_id":"user","key":"k","value":{"kind":"null"},"passed":true}"#
        )
        .is_err()
    );
    assert_ne!(
        serde_json::from_str::<TagValue>(r#"{"kind":"null"}"#).unwrap(),
        serde_json::from_str::<TagValue>(r#"{"kind":"valueless"}"#).unwrap()
    );
}

#[test]
fn partial_registry_missing_a_referenced_scheme_is_missing_evidence() {
    let mut evidence = input(Some(VALID));
    let registry = evidence.registry.as_mut().unwrap();
    registry.completeness = Coverage::Partial;
    let _ = registry.schemes.pop();
    let report = evaluate(&evidence);
    assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
    assert_eq!(status(&report, FINAL), RuleStatus::Unknown);
}

#[test]
fn three_user_schemes_have_exactly_one_prefixless_namespace() {
    let mut evidence = input(Some(
        r#"{"team":"web","env":"prod","p/flag":true,"u2/team":"two","u3/team":"three"}"#,
    ));
    let registry = evidence.registry.as_mut().unwrap();
    for id in ["u2", "u3"] {
        registry.schemes.push(TagScheme {
            id: id.to_owned(),
            owner: TagOwner::User,
            prefix: Some(format!("{id}/")),
        });
        registry
            .reserved_prefix_policy
            .as_mut()
            .unwrap()
            .prefixes
            .push(format!("{id}/"));
    }
    evidence.charges[0].layers[0].tags.extend([
        tag("u2", "team", text("two")),
        tag("u3", "team", text("three")),
    ]);
    let report = evaluate(&evidence);
    assert_eq!(status(&report, MULTI), RuleStatus::Passed);
    assert_eq!(status(&report, SINGLE), RuleStatus::NotApplicable);
    assert_eq!(status(&report, FINAL), RuleStatus::Passed);
}

#[test]
fn an_unseen_source_override_prevents_partial_history_mismatch_claims() {
    let mut evidence = input(Some(&VALID.replace("web", "an unseen value")));
    evidence.charges[0].completeness = Coverage::Partial;
    let report = evaluate(&evidence);
    assert_eq!(status(&report, FINAL), RuleStatus::Unknown);
    assert_eq!(status(&report, ORIGINAL), RuleStatus::Unknown);
}

#[test]
fn rendered_key_collisions_cannot_silently_remove_source_tags() {
    let mut evidence = input(Some(VALID));
    let registry = evidence.registry.as_mut().unwrap();
    registry.schemes.push(TagScheme {
        id: "other".to_owned(),
        owner: TagOwner::Provider,
        prefix: Some("p/f".to_owned()),
    });
    registry
        .reserved_prefix_policy
        .as_mut()
        .unwrap()
        .prefixes
        .push("p/f".to_owned());
    evidence.charges[0].layers[0]
        .tags
        .push(tag("other", "lag", text("different")));
    let report = evaluate(&evidence);
    assert_eq!(status(&report, ALL), RuleStatus::Failed);
    assert!(report.rows()[0].finalized_tags().is_none());
}

#[test]
fn repeated_long_prefixes_are_bounded_before_computed_map_expansion() {
    let mut evidence = input(Some(VALID));
    let registry = evidence.registry.as_mut().unwrap();
    registry.schemes[1].prefix = Some("p".repeat(65_536));
    evidence.charges[0].layers[0]
        .tags
        .extend((0..300).map(|index| tag("provider", &format!("key-{index}"), text("value"))));
    let report = evaluate(&evidence);
    assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
    assert_eq!(status(&report, FINAL), RuleStatus::Unknown);
    assert!(report.rows()[0].finalized_tags().is_none());
}

#[test]
fn omitted_tags_do_not_make_exported_final_values_unfinalized() {
    let report = evaluate(&input(Some(r#"{"team":"web"}"#)));
    assert_eq!(status(&report, ALL), RuleStatus::Failed);
    assert_eq!(status(&report, FINAL), RuleStatus::Passed);
    let report = evaluate(&input(Some("{}")));
    assert_eq!(status(&report, ALL), RuleStatus::Failed);
    assert_eq!(status(&report, FINAL), RuleStatus::Passed);
}

#[test]
fn empty_string_source_keys_preserve_valid_key_value_maps() {
    let mut evidence = input(Some(r#"{"":"value"}"#));
    evidence.charges[0].layers.truncate(1);
    evidence.charges[0].layers[0].tags = vec![tag("user", "", text("value"))];
    let report = evaluate(&evidence);
    assert_eq!(status(&report, SHAPE), RuleStatus::Passed);
    assert_eq!(status(&report, ALL), RuleStatus::Passed);
    assert_eq!(status(&report, FINAL), RuleStatus::Passed);
}

#[test]
fn an_empty_prescribed_prefix_is_ambiguous_source_evidence() {
    let mut evidence = input(Some(VALID));
    evidence.registry.as_mut().unwrap().schemes[0].prefix = Some(String::new());
    let report = evaluate(&evidence);
    assert_eq!(status(&report, SHAPE), RuleStatus::Failed);
    assert_eq!(status(&report, SINGLE), RuleStatus::Unknown);
}

#[test]
fn large_registry_prefix_comparison_work_is_bounded_before_evaluation() {
    let mut evidence = input(Some("{}"));
    evidence.charges[0].layers.clear();
    let registry = evidence.registry.as_mut().unwrap();
    registry.schemes = (0..10_000)
        .map(|index| TagScheme {
            id: format!("scheme{index}"),
            owner: TagOwner::Provider,
            prefix: Some(format!("provider{index}/")),
        })
        .collect();
    let report = evaluate(&evidence);
    assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
    assert_eq!(status(&report, PROVIDER), RuleStatus::Unknown);
}

fn artifact_with_rows(
    reference: &str,
    headers: &[String],
    row: &[String],
    count: usize,
) -> EvidenceArtifact {
    let mut csv = csv::Writer::from_writer(Vec::new());
    csv.write_record(headers).unwrap();
    for _ in 0..count {
        csv.write_record(row).unwrap();
    }
    let bytes = csv.into_inner().unwrap();
    super::fixtures::artifact(reference, ArtifactEncoding::Csv, &bytes)
}

#[test]
fn row_locations_and_passive_audit_copies_are_bounded_before_allocation() {
    let mut evidence = input(Some(VALID));
    evidence.registry = None;
    evidence.charges.clear();
    evidence.artifacts = vec![artifact_with_rows(
        &"r".repeat(32_768),
        &["Tags".to_owned()],
        &["{}".to_owned()],
        2100,
    )];
    let report = evaluate(&evidence);
    assert!(report.rows().is_empty());
    assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
    assert_eq!(status(&report, FINAL), RuleStatus::Unknown);
}

#[test]
fn empty_artifacts_and_header_shape_work_are_bounded_before_indexing() {
    for (header, count) in [
        ("Tags".to_owned(), 100_001),
        ("x_".to_owned() + &"h".repeat(2_000_000), 34),
    ] {
        let artifact = artifact_with_rows("empty.csv", &[header], &[], 0);
        let mut evidence = input(Some(VALID));
        evidence.registry = None;
        evidence.charges.clear();
        evidence.artifacts = vec![artifact; count];
        let report = evaluate(&evidence);
        assert!(report.rows().is_empty());
        assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
        assert_eq!(status(&report, FINAL), RuleStatus::Unknown);
    }
}

#[test]
fn a_thousand_rows_with_sixty_six_columns_fit_the_source_evaluation_budget() {
    let mut headers = vec!["BillingAccountId".to_owned(), "Tags".to_owned()];
    headers.extend((0..64).map(|index| format!("x_Context{index}")));
    let mut row = vec!["Account".to_owned(), VALID.to_owned()];
    row.extend((0..64).map(|index| format!("source-context-{index}")));
    let artifact = artifact_with_rows("cost-and-usage.csv", &headers, &row, 1000);
    assert_eq!(artifact.table().headers.len(), 66);
    let mut evidence = input(Some(VALID));
    evidence.charges = (1..=1000)
        .map(|row| {
            let mut fact = evidence.charges[0].clone();
            fact.artifact = artifact.identity().clone();
            fact.row = row;
            fact
        })
        .collect();
    evidence.artifacts = vec![artifact];
    let report = evaluate(&evidence);
    assert_eq!(report.rows().len(), 1000);
    assert_eq!(status(&report, SHAPE), RuleStatus::Passed);
    assert_eq!(status(&report, FINAL), RuleStatus::Passed);
}

//! Source contracts, identifier namespaces and application amounts are independent evidence.
use super::fixtures::outcome;
use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::collection::CollectionScope;
use costtorch_ingest::focus13::contract_evidence::*;
use costtorch_ingest::focus13::entity_evidence::IdentityCoverage;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use serde_json::{Value, json};

const SHAPE: &str = "COSTTORCH-ContractEvidenceShape";
const CONTEXT: &str = "COSTTORCH-ContractSourceContext";
const CORRESPONDENCE: &str = "COSTTORCH-ContractCorrespondence";
const COST: &str = "CAU-ContractAppliedObject-O-049-M";
const CCT_COST: &str = "CCT-ContractCommitmentCost-C-007-M";
const IDS: [&str; 4] = [
    "CAU-ContractAppliedObject-O-026-M",
    "CAU-ContractAppliedObject-O-036-M",
    "CCT-ContractId-C-005-M",
    "CCT-ContractCommitmentId-C-005-M",
];
fn proof(name: &str, value: &Value) -> EvidenceArtifact {
    let raw = value.to_string();
    super::fixtures::artifact(name, ArtifactEncoding::JsonLines, raw.as_bytes())
}
pub fn fixture(
    usage_changes: &[(&str, Value)],
    commitment_changes: &[(&str, Value)],
) -> ContractEvidence {
    let mut usage = json!({"ServiceProviderName":"Service","InvoiceIssuerName":"Separate Issuer","BillingAccountId":"account","BillingCurrency":"USD","x_Event":"source-event","ContractApplied":applied(&json!("contract"),&json!("commitment"),&json!(1.25))});
    let mut commitment = json!({"ContractId":"contract","ContractCommitmentId":"commitment","ContractCommitmentCategory":"Spend","ContractCommitmentType":"Monthly spend obligation","ContractCommitmentCost":10,"ContractCommitmentQuantity":null,"ContractCommitmentUnit":null,"BillingCurrency":"USD","ContractPeriodStart":"2026-04-01T00:00:00Z","ContractPeriodEnd":"2026-05-01T00:00:00Z","ContractCommitmentPeriodStart":"2026-04-01T00:00:00Z","ContractCommitmentPeriodEnd":"2026-05-01T00:00:00Z"});
    for (key, value) in usage_changes {
        usage[*key] = value.clone();
    }
    for (key, value) in commitment_changes {
        commitment[*key] = value.clone();
    }
    let usage = proof("usage.jsonl", &usage);
    let commitment = proof("commitments.jsonl", &commitment);
    let document = json!({"reference":"original-source","sha256":"a".repeat(64)});
    let contract_key = json!({"provider":"true-provider","source_id":"true-contract"});
    let commitment_key = json!({"provider":"true-provider","source_id":"true-commitment"});
    let customer = json!({"invoice_issuer":"Separate Issuer","billing_account_id":"account"});
    let period = json!({"start":"2026-04-01T00:00:00Z","end":"2026-05-01T00:00:00Z"});
    let complete = json!({"coverage":"complete_namespace_history","basis":document});
    ContractEvidence {
        scope:CollectionScope { generator_id:"generator".to_owned(),scope_id:"all fictional history".to_owned() },
        providers:serde_json::from_value(json!([{"source_id":"true-provider","name":"Service","document":document}])).unwrap(),
        contracts:serde_json::from_value(json!([{"key":contract_key,"exported_ids":["contract","contract-alias"],"customer":customer,"period":period,"document":document}])).unwrap(),
        commitments:serde_json::from_value(json!([{"key":commitment_key,"parent":contract_key,"exported_ids":["commitment","commitment-alias"],"period":period,"category":"spend","cost":{"amount":"10","currency":"USD"},"quantity":null,"commitment_type":{"source_id":"monthly-spend","display_name":"Monthly spend obligation"},"snapshot_id":"snapshot-April","document":document}])).unwrap(),
        inventories:serde_json::from_value(json!([{"provider":"true-provider","kind":"contract","coverage":complete},{"provider":"true-provider","kind":"commitment","coverage":complete}])).unwrap(),
        charges:serde_json::from_value(json!([{"location":{"artifact":usage.identity(),"row":1},"provider":"true-provider","customer":customer,"source_charge_id":"source-event","source_id_column":"x_Event","relationship":{"relationship":"related","commitments":[commitment_key]},"applications":[{"source_id":"application","commitment":commitment_key,"cost":{"amount":"1.25","currency":"USD"},"quantity":null,"document":document}],"application_coverage":{"coverage":"complete","basis":document},"elements":[{"element":1,"commitment":commitment_key,"application":"application"}],"document":document}])).unwrap(),
        commitment_rows:serde_json::from_value(json!([{"location":{"artifact":commitment.identity(),"row":1},"commitment":commitment_key,"snapshot_id":"snapshot-April","document":document}])).unwrap(),
        cost_and_usage:vec![usage],contract_commitments:vec![commitment],
    }
}
#[track_caller]
fn status(evidence: &ContractEvidence, id: &str) -> RuleStatus {
    outcome(evaluate(evidence).outcomes(), id).status
}
fn applied(contract: &Value, commitment: &Value, cost: &Value) -> Value {
    json!({"Elements": [{
        "ContractId": contract,
        "ContractCommitmentId": commitment,
        "ContractCommitmentAppliedCost": cost,
        "ContractCommitmentAppliedQuantity": null,
        "ContractCommitmentAppliedUnit": null
    }]})
}
#[test]
fn original_contracts_applications_and_snapshot_money_are_verified() {
    let input = fixture(&[], &[]);
    let report = evaluate(&input);
    for id in [
        SHAPE,
        CONTEXT,
        CORRESPONDENCE,
        COST,
        CCT_COST,
        "CAU-ContractApplied-C-002-C",
        "CAU-ContractAppliedObject-O-024-C",
        "CAU-ContractAppliedObject-O-034-C",
    ]
    .into_iter()
    .chain(IDS)
    {
        assert_eq!(
            outcome(report.outcomes(), id).status,
            RuleStatus::Passed,
            "{id}"
        );
    }
    assert_eq!(
        outcome(report.outcomes(), "CCT-ContractCommitmentType-C-004-M").status,
        RuleStatus::Unknown
    );
}
#[test]
fn partial_namespace_history_cannot_prove_unobserved_identifier_uniqueness() {
    let mut input = fixture(&[], &[]);
    for inventory in &mut input.inventories {
        inventory.coverage = IdentityCoverage::Partial;
    }
    let report = evaluate(&input);
    for id in IDS {
        assert_eq!(
            outcome(report.outcomes(), id).status,
            RuleStatus::Unknown,
            "{id}"
        );
    }
}
#[test]
fn observed_true_identity_collisions_fail_even_with_partial_history() {
    let mut input = fixture(&[], &[]);
    let mut contract = input.contracts[0].clone();
    contract.key.source_id = "second-agreement".to_owned();
    let mut commitment = input.commitments[0].clone();
    commitment.key.source_id = "second-term".to_owned();
    commitment.parent = contract.key.clone();
    input.contracts.push(contract);
    input.commitments.push(commitment);
    for inventory in &mut input.inventories {
        inventory.coverage = IdentityCoverage::Partial;
    }
    let report = evaluate(&input);
    for id in IDS {
        assert_eq!(
            outcome(report.outcomes(), id).status,
            RuleStatus::Failed,
            "{id}"
        );
    }
}
#[test]
fn aliases_are_allowed_and_other_providers_have_independent_identifier_scopes() {
    let mut input = fixture(
        &[(
            "ContractApplied",
            applied(
                &json!("contract-alias"),
                &json!("commitment-alias"),
                &json!(1.25),
            ),
        )],
        &[
            ("ContractId", json!("contract-alias")),
            ("ContractCommitmentId", json!("commitment-alias")),
        ],
    );
    let mut provider = input.providers[0].clone();
    provider.source_id = "another-provider".to_owned();
    let mut contract = input.contracts[0].clone();
    contract.key.provider = provider.source_id.clone();
    let mut commitment = input.commitments[0].clone();
    commitment.key.provider = provider.source_id.clone();
    commitment.parent = contract.key.clone();
    input.providers.push(provider);
    input.contracts.push(contract);
    input.commitments.push(commitment);
    let report = evaluate(&input);
    for id in IDS {
        assert_eq!(
            outcome(report.outcomes(), id).status,
            RuleStatus::Passed,
            "{id}"
        );
    }
}
#[test]
fn money_denomination_requires_exact_original_amounts_and_separate_source_currency() {
    let input = fixture(
        &[("BillingCurrency", json!("EUR"))],
        &[("BillingCurrency", json!("EUR"))],
    );
    assert_eq!(status(&input, COST), RuleStatus::Failed);
    assert_eq!(status(&input, CCT_COST), RuleStatus::Failed);
    let input = fixture(
        &[(
            "ContractApplied",
            applied(&json!("contract"), &json!("commitment"), &json!(7)),
        )],
        &[("ContractCommitmentCost", json!(99))],
    );
    assert_eq!(status(&input, COST), RuleStatus::Unknown);
    assert_eq!(status(&input, CCT_COST), RuleStatus::Unknown);
    assert_eq!(status(&input, CORRESPONDENCE), RuleStatus::Failed);
}
#[test]
fn actual_applied_relationship_requires_column_and_nonnull_element_identifiers() {
    let input = fixture(&[("ContractApplied", Value::Null)], &[]);
    assert_eq!(
        status(&input, "CAU-ContractApplied-C-002-C"),
        RuleStatus::Failed
    );
    let input = fixture(
        &[(
            "ContractApplied",
            applied(&Value::Null, &Value::Null, &json!(1.25)),
        )],
        &[],
    );
    assert_eq!(
        status(&input, "CAU-ContractAppliedObject-O-024-C"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(&input, "CAU-ContractAppliedObject-O-034-C"),
        RuleStatus::Failed
    );
}
#[test]
fn source_context_namespace_parent_and_snapshot_substitutions_cannot_pass() {
    for (column, value) in [
        ("ServiceProviderName", "Wrong provider"),
        ("InvoiceIssuerName", "Wrong issuer"),
        ("BillingAccountId", "Wrong account"),
        ("x_Event", "Wrong event"),
    ] {
        let input = fixture(&[(column, json!(value))], &[]);
        assert_eq!(status(&input, CONTEXT), RuleStatus::Failed, "{column}");
        assert_eq!(status(&input, COST), RuleStatus::Unknown, "{column}");
    }
    let mut input = fixture(&[], &[]);
    input.commitments[0].parent.provider = "other".to_owned();
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
    let mut input = fixture(&[], &[]);
    input.commitment_rows[0].snapshot_id = "other snapshot".to_owned();
    assert_eq!(status(&input, CONTEXT), RuleStatus::Unknown);
    assert_eq!(status(&input, CCT_COST), RuleStatus::Unknown);
}

#[test]
fn absent_relationship_nulls_are_distinct_from_omitted_properties() {
    let mut input = fixture(
        &[(
            "ContractApplied",
            applied(&Value::Null, &Value::Null, &Value::Null),
        )],
        &[],
    );
    input.charges[0].relationship = ContractRelationship::None {};
    input.charges[0].applications.clear();
    input.charges[0].elements[0].commitment = None;
    input.charges[0].elements[0].application = None;
    let report = evaluate(&input);
    for id in [
        "CAU-ContractAppliedObject-O-023-C",
        "CAU-ContractAppliedObject-O-033-C",
    ] {
        assert_eq!(
            outcome(report.outcomes(), id).status,
            RuleStatus::Passed,
            "{id}"
        );
    }
    assert_eq!(
        status(&input, "CAU-ContractApplied-C-002-C"),
        RuleStatus::NotApplicable
    );
    let mut missing = applied(&Value::Null, &Value::Null, &Value::Null);
    let _ = missing["Elements"][0]
        .as_object_mut()
        .unwrap()
        .remove("ContractId");
    let raw = proof(
        "usage.jsonl",
        &json!({"ServiceProviderName":"Service","InvoiceIssuerName":"Separate Issuer","BillingAccountId":"account","BillingCurrency":"USD","x_Event":"source-event","ContractApplied":missing}),
    );
    input.charges[0].location.artifact = raw.identity().clone();
    input.cost_and_usage = vec![raw];
    assert_eq!(
        status(&input, "CAU-ContractAppliedObject-O-023-C"),
        RuleStatus::Unknown
    );
}
#[test]
fn every_original_element_is_evaluated_without_one_null_hiding_another() {
    let mut objects = applied(&json!("contract"), &json!("commitment"), &json!(1.25));
    let second = applied(&Value::Null, &json!("commitment"), &json!(1.25))["Elements"][0].clone();
    objects["Elements"].as_array_mut().unwrap().push(second);
    let mut input = fixture(&[("ContractApplied", objects)], &[]);
    let mut application = input.charges[0].applications[0].clone();
    application.source_id = "application-2".to_owned();
    let mut binding = input.charges[0].elements[0].clone();
    binding.element = 2;
    binding.application = Some(application.source_id.clone());
    input.charges[0].applications.push(application);
    input.charges[0].elements.push(binding);
    assert_eq!(
        status(&input, "CAU-ContractAppliedObject-O-024-C"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(&input, "CAU-ContractAppliedObject-O-034-C"),
        RuleStatus::Passed
    );
    let _ = input.charges[0].elements.pop().unwrap();
    assert_eq!(status(&input, COST), RuleStatus::Unknown);
}
#[test]
fn incomplete_application_and_registry_facts_do_not_invent_source_absence() {
    let mut input = fixture(&[], &[]);
    input.charges[0].applications.clear();
    input.charges[0].elements.clear();
    input.charges[0].application_coverage = ApplicationCoverage::Partial {};
    assert_eq!(
        status(&input, "CAU-ContractApplied-C-002-C"),
        RuleStatus::Unknown
    );
    assert_eq!(status(&input, COST), RuleStatus::Unknown);
    let mut input = fixture(&[], &[]);
    input.contracts.clear();
    assert_eq!(status(&input, COST), RuleStatus::Unknown);
    assert_eq!(status(&input, CCT_COST), RuleStatus::Unknown);
}
#[test]
fn duplicate_element_bindings_and_unbound_original_rows_are_invalid_source_evidence() {
    let mut input = fixture(&[], &[]);
    let duplicate = input.charges[0].elements[0].clone();
    input.charges[0].elements.push(duplicate);
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
    let mut input = fixture(&[], &[]);
    input.charges[0].location.row = 2;
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
    let mut input = fixture(&[], &[]);
    input.charges[0].location.artifact.sha256 = "b".repeat(64);
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
}

#[test]
fn identifier_inventory_clones_are_bounded_before_alias_index_expansion() {
    let mut input = fixture(&[], &[]);
    input.contracts[0].key.source_id = "source-contract-".repeat(2300);
    input.commitments[0].parent = input.contracts[0].key.clone();
    input.contracts[0]
        .exported_ids
        .extend((0..1024).map(|index| format!("alias-{index}")));
    assert_eq!(status(&input, SHAPE), RuleStatus::Unknown);
    assert_eq!(status(&input, COST), RuleStatus::Unknown);
}
#[test]
fn element_bindings_cannot_introduce_a_relationship_absent_from_original_source() {
    let mut input = fixture(&[], &[]);
    input.charges[0].elements[0]
        .commitment
        .as_mut()
        .unwrap()
        .source_id = "unrelated-term".to_owned();
    input.charges[0].elements[0].application = None;
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
}
#[test]
fn omitted_identifier_property_is_unknown_rather_than_an_explicit_null_scope() {
    let mut objects = applied(&json!("contract"), &json!("commitment"), &json!(1.25));
    let _ = objects["Elements"][0]
        .as_object_mut()
        .unwrap()
        .remove("ContractId");
    let input = fixture(&[("ContractApplied", objects)], &[]);
    assert_eq!(
        status(&input, "CAU-ContractAppliedObject-O-026-M"),
        RuleStatus::Unknown
    );
}

#[test]
fn checked_commitment_identity_requires_original_snapshot_and_identifier_binding() {
    let input = fixture(&[], &[]);
    let location = (input.contract_commitments[0].identity().clone(), 1);
    let resolved = resolve_commitments(&input);
    let identity = resolved.get(&location).unwrap();
    assert_eq!(identity.commitment(), &input.commitments[0].key);
    assert_eq!(identity.contract(), &input.contracts[0].key);
    assert_eq!(identity.customer(), &input.contracts[0].customer);
    assert_eq!(identity.snapshot_id(), "snapshot-April");
    // Amount correctness is independent of the verified original identity.
    let wrong_amount = fixture(&[], &[("ContractCommitmentCost", json!(9))]);
    assert_eq!(resolve_commitments(&wrong_amount).len(), 1);
    for column in ["ContractId", "ContractCommitmentId"] {
        let wrong_id = fixture(&[], &[(column, json!("unassigned"))]);
        assert!(resolve_commitments(&wrong_id).is_empty());
    }
    let mut missing = input.clone();
    missing.commitment_rows[0].snapshot_id = "unavailable".to_owned();
    assert!(resolve_commitments(&missing).is_empty());
    missing = input.clone();
    missing.providers.clear();
    assert!(resolve_commitments(&missing).is_empty());
    assert_eq!(status(&missing, CONTEXT), RuleStatus::Unknown);
    missing = input;
    missing.commitment_rows[0].location.artifact.sha256 = "b".repeat(64);
    assert!(resolve_commitments(&missing).is_empty());
}
#[test]
fn compact_json_expansion_has_a_shared_cache_allocation_budget() {
    let input = fixture(
        &[(
            "ContractApplied",
            json!({"Elements": vec![json!({}); 50_000]}),
        )],
        &[],
    );
    assert_eq!(status(&input, SHAPE), RuleStatus::Unknown);
    assert_eq!(status(&input, COST), RuleStatus::Unknown);
}

#[test]
fn unbound_rows_cannot_expand_long_artifact_identities_without_budget_accounting() {
    let mut input = fixture(&[], &[]);
    let bytes = "{\"ContractApplied\":null}\n".repeat(500);
    let artifact = super::fixtures::artifact(
        &"r".repeat(40_000),
        ArtifactEncoding::JsonLines,
        bytes.as_bytes(),
    );
    input.cost_and_usage = vec![artifact];
    input.contract_commitments.clear();
    input.charges.clear();
    input.commitment_rows.clear();
    assert_eq!(status(&input, SHAPE), RuleStatus::Unknown);
    assert!(resolve_commitments(&input).is_empty());
}

#[test]
fn original_amounts_retain_arbitrary_decimal_precision_and_bounded_scale() {
    let amount = "12345678901234567890.123456789012345678901234567890123456789";
    let number: Value = serde_json::from_str(amount).unwrap();
    let mut input = fixture(
        &[(
            "ContractApplied",
            applied(&json!("contract"), &json!("commitment"), &number),
        )],
        &[("ContractCommitmentCost", number)],
    );
    input.charges[0].applications[0]
        .cost
        .as_mut()
        .unwrap()
        .amount = amount.parse().unwrap();
    input.commitments[0].cost.as_mut().unwrap().amount = amount.parse().unwrap();
    assert_eq!(status(&input, COST), RuleStatus::Passed);
    assert_eq!(status(&input, CCT_COST), RuleStatus::Passed);
    input.charges[0].applications[0]
        .cost
        .as_mut()
        .unwrap()
        .amount = "12345678901234567890.123456789012345678901234567890123456788"
        .parse()
        .unwrap();
    assert_eq!(status(&input, COST), RuleStatus::Unknown);
    assert_eq!(status(&input, CORRESPONDENCE), RuleStatus::Failed);
    input.commitments[0].cost.as_mut().unwrap().amount = "1e100000000".parse().unwrap();
    assert_eq!(status(&input, SHAPE), RuleStatus::Unknown);
    assert!(resolve_commitments(&input).is_empty());
}

#[test]
fn a_selected_snapshot_does_not_claim_obligation_immutability_across_history() {
    let mut input = fixture(&[], &[]);
    let mut revised = input.commitments[0].clone();
    revised.snapshot_id = "source revision".to_owned();
    revised.cost.as_mut().unwrap().amount = 20.into();
    input.commitments.push(revised);
    assert_eq!(status(&input, CCT_COST), RuleStatus::Passed);
    assert_eq!(status(&input, CORRESPONDENCE), RuleStatus::Passed);
    input.commitment_rows[0].snapshot_id = "source revision".to_owned();
    assert_eq!(status(&input, CCT_COST), RuleStatus::Unknown);
    assert_eq!(status(&input, CORRESPONDENCE), RuleStatus::Failed);
    assert_eq!(resolve_commitments(&input).len(), 1);
}

#[test]
fn observed_exported_aliases_collide_even_when_missing_from_original_entity_aliases() {
    let mut input = fixture(
        &[],
        &[
            ("ContractId", json!("other-contract")),
            ("ContractCommitmentId", json!("other-commitment")),
        ],
    );
    let mut contract = input.contracts[0].clone();
    contract.key.source_id = "another true contract".to_owned();
    contract.exported_ids = vec!["other-contract".to_owned()];
    let mut commitment = input.commitments[0].clone();
    commitment.key.source_id = "another true term".to_owned();
    commitment.parent = contract.key.clone();
    commitment.exported_ids = vec!["other-commitment".to_owned()];
    input.contracts.push(contract);
    input.commitments.push(commitment);
    input.inventories.clear();
    let report = evaluate(&input);
    for id in ["CCT-ContractId-C-005-M", "CCT-ContractCommitmentId-C-005-M"] {
        assert_eq!(outcome(report.outcomes(), id).status, RuleStatus::Failed);
    }
    assert!(resolve_commitments(&input).is_empty());
}

#[test]
fn a_claim_of_no_relationship_cannot_also_bind_an_original_commitment() {
    let mut input = fixture(&[], &[]);
    input.charges[0].relationship = ContractRelationship::None {};
    input.charges[0].applications.clear();
    input.charges[0].elements[0].application = None;
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
}

#[test]
fn exact_applied_quantities_and_units_are_bound_to_the_original_application() {
    let mut object = applied(&json!("contract"), &json!("commitment"), &json!(1.25));
    object["Elements"][0]["ContractCommitmentAppliedQuantity"] =
        serde_json::from_str("1.234567890123456789012345678901").unwrap();
    object["Elements"][0]["ContractCommitmentAppliedUnit"] = json!("GiB");
    let mut input = fixture(&[("ContractApplied", object.clone())], &[]);
    input.charges[0].applications[0].quantity = Some(ContractQuantity {
        amount: "1.234567890123456789012345678901".parse().unwrap(),
        unit: "GiB".to_owned(),
    });
    assert_eq!(status(&input, CORRESPONDENCE), RuleStatus::Passed);
    assert_eq!(status(&input, COST), RuleStatus::Passed);
    object["Elements"][0]["ContractCommitmentAppliedUnit"] = json!("GB");
    let replaced = fixture(&[("ContractApplied", object)], &[]);
    input.charges[0].location = replaced.charges[0].location.clone();
    input.cost_and_usage = replaced.cost_and_usage;
    assert_eq!(status(&input, CORRESPONDENCE), RuleStatus::Failed);
    assert_eq!(status(&input, COST), RuleStatus::Unknown);
}

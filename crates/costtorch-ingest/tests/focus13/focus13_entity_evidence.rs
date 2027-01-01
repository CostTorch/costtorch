//! Source identities remain distinct from labels, aliases and incomplete history.

use super::fixtures::{csv_row, outcome, source_document as document};
use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::entity_evidence::*;
use costtorch_ingest::focus13::invoice_evidence::{
    ArtifactEncoding, EvidenceArtifact, RowLocation,
};

const SHAPE: &str = "COSTTORCH-EntityEvidenceShape";
const MATCH: &str = "COSTTORCH-EntityCorrespondence";
const BILLING_UNIQUE: &str = "CAU-BillingAccountId-C-004-M";
const RESOURCE_UNIQUE: &str = "CAU-ResourceId-C-007-M";
fn namespace(kind: NamespaceKind, id: &str) -> NamespaceKey {
    NamespaceKey {
        kind,
        source_id: id.to_owned(),
    }
}
fn issuer() -> NamespaceKey {
    namespace(NamespaceKind::InvoiceIssuer, "issuer-original")
}
fn provider() -> NamespaceKey {
    namespace(NamespaceKind::ServiceProvider, "provider-original")
}
fn host() -> NamespaceKey {
    namespace(NamespaceKind::ServiceProvider, "host-original")
}
fn key(kind: EntityKind, owner: NamespaceKey, id: &str) -> EntityKey {
    EntityKey {
        kind,
        namespace: owner,
        source_id: id.to_owned(),
    }
}
fn billing() -> EntityKey {
    key(EntityKind::BillingAccount, issuer(), "original-account")
}
fn resource() -> EntityKey {
    key(EntityKind::Resource, provider(), "original-resource")
}
fn subaccount() -> EntityKey {
    key(EntityKind::SubAccount, provider(), "original-subaccount")
}
fn region() -> EntityKey {
    key(EntityKind::Region, host(), "original-region")
}
pub fn assigned(name: &str) -> SourceName {
    SourceName::Assigned(name.to_owned())
}
fn artifact(overrides: &[(&str, &str)]) -> EvidenceArtifact {
    csv_row(
        "entities.csv",
        &[
            ("InvoiceIssuerName", "Issuer"),
            ("ServiceProviderName", "Provider"),
            ("ServiceName", "Compute"),
            ("BillingAccountId", "account"),
            ("BillingAccountName", "Account"),
            ("ResourceId", "resource"),
            ("ResourceName", "Resource"),
            ("SubAccountId", "subaccount"),
            ("SubAccountName", "Subaccount"),
            ("RegionId", "region"),
            ("RegionName", "Region"),
            ("HostProviderName", "Host"),
        ],
        overrides,
    )
}
pub fn evidence(overrides: &[(&str, &str)]) -> EntityEvidence {
    let artifact = artifact(overrides);
    let entities: Vec<_> = [
        (billing(), "account"),
        (resource(), "resource"),
        (subaccount(), "subaccount"),
        (region(), "region"),
    ]
    .into_iter()
    .map(|(key, id)| SourceEntity {
        key,
        exported_ids: vec![id.to_owned()],
        document: document(),
    })
    .collect();
    let inventories = entities
        .iter()
        .map(|entity| NamespaceInventory {
            namespace: entity.key.namespace.clone(),
            kind: entity.key.kind,
            coverage: IdentityCoverage::CompleteNamespaceHistory { basis: document() },
        })
        .collect();
    EntityEvidence {
        scope: super::fixtures::scope("all fictional identities"),
        namespaces: [
            (issuer(), "Issuer"),
            (provider(), "Provider"),
            (host(), "Host"),
        ]
        .into_iter()
        .map(|(key, name)| SourceNamespace {
            key,
            exported_name: name.to_owned(),
            billing_account_display_names: Some(true),
            provisioned_resources: Some(true),
            subaccounts: Some(true),
            regions: Some(true),
            document: document(),
        })
        .collect(),
        entities,
        inventories,
        charges: vec![ChargeEntityFact {
            location: RowLocation {
                artifact: artifact.identity().clone(),
                row: 1,
            },
            invoice_issuer: issuer(),
            service_provider: provider(),
            service_name: "Compute".to_owned(),
            billing_account: billing(),
            billing_account_name: assigned("Account"),
            resource: EntityRelation::Related { entity: resource() },
            resource_properties: Some(ResourceProperties {
                name: assigned("Resource"),
                provisioned_interactively: Some(false),
                only_system_generated_id: Some(true),
            }),
            subaccount: EntityRelation::Related {
                entity: subaccount(),
            },
            subaccount_name: assigned("Subaccount"),
            region: RegionRelation::Distinct {
                entity: region(),
                name: assigned("Region"),
            },
            hosting: HostingFacts {
                infrastructure: Infrastructure::Identified { provider: host() },
                customer_selected: Some(true),
                provider_exposed: Some(true),
            },
            document: document(),
        }],
        artifacts: vec![artifact],
    }
}
#[track_caller]
fn status(evidence: &EntityEvidence, id: &str) -> RuleStatus {
    outcome(&evaluate(evidence).outcomes, id).status
}

#[test]
fn complete_namespaced_identities_and_row_relationships_are_checked() {
    let input = evidence(&[]);
    let report = evaluate(&input);
    for id in [
        SHAPE,
        MATCH,
        BILLING_UNIQUE,
        RESOURCE_UNIQUE,
        "CAU-BillingAccountName-C-003-C",
        "CAU-ResourceId-C-005-C",
        "CAU-ResourceName-C-005-C",
        "CAU-ResourceName-C-006-C",
        "CAU-SubAccountId-C-005-C",
        "CAU-RegionId-C-004-C",
        "CAU-HostProviderName-C-006-M",
        "CAU-HostProviderName-C-008-C",
        "CAU-HostProviderName-C-009-C",
    ] {
        assert_eq!(
            outcome(&report.outcomes, id).status,
            RuleStatus::Passed,
            "{id}"
        );
    }
    assert_eq!(
        outcome(&report.outcomes, "CAU-ResourceId-C-004-C").status,
        RuleStatus::NotApplicable
    );
    assert_eq!(
        outcome(&report.outcomes, "CAU-HostProviderName-C-010-M").status,
        RuleStatus::NotApplicable
    );
}
#[test]
fn matching_snapshot_ids_do_not_prove_unobserved_namespace_history() {
    let mut input = evidence(&[]);
    input.inventories.clear();
    assert_eq!(status(&input, BILLING_UNIQUE), RuleStatus::Unknown);
    assert_eq!(status(&input, RESOURCE_UNIQUE), RuleStatus::Unknown);
    assert_eq!(status(&input, MATCH), RuleStatus::Passed);
}
#[test]
fn aliases_of_one_true_entity_are_not_distinct_entity_collisions() {
    let mut input = evidence(&[("ResourceId", "alias")]);
    input.entities[1].exported_ids.push("alias".to_owned());
    assert_eq!(status(&input, RESOURCE_UNIQUE), RuleStatus::Passed);
    assert_eq!(status(&input, MATCH), RuleStatus::Passed);
}
#[test]
fn observed_distinct_entity_identifier_collision_fails_even_partial_history() {
    for (position, rule) in [(0, BILLING_UNIQUE), (1, RESOURCE_UNIQUE)] {
        let mut input = evidence(&[]);
        input.inventories.clear();
        let mut distinct = input.entities[position].clone();
        distinct.key.source_id.push_str("-different");
        input.entities.push(distinct);
        assert_eq!(status(&input, SHAPE), RuleStatus::Passed);
        assert_eq!(status(&input, rule), RuleStatus::Failed);
    }
}
#[test]
fn identifiers_are_unique_within_the_issuer_or_provider_not_globally() {
    let mut input = evidence(&[]);
    for position in [0, 1] {
        let mut distinct = input.entities[position].clone();
        distinct.key.namespace.source_id.push_str("-other");
        let mut owner = input
            .namespaces
            .iter()
            .find(|owner| owner.key.kind == distinct.key.namespace.kind)
            .unwrap()
            .clone();
        owner.key = distinct.key.namespace.clone();
        owner.exported_name.push_str(" Other");
        input.namespaces.push(owner);
        input.entities.push(distinct);
    }
    assert_eq!(status(&input, BILLING_UNIQUE), RuleStatus::Passed);
    assert_eq!(status(&input, RESOURCE_UNIQUE), RuleStatus::Passed);
}
#[test]
fn wrong_original_identifiers_names_or_regions_do_not_pass_correspondence() {
    for column in [
        "InvoiceIssuerName",
        "ServiceProviderName",
        "ServiceName",
        "BillingAccountId",
        "ResourceId",
        "SubAccountId",
        "RegionId",
        "ResourceName",
        "RegionName",
    ] {
        assert_eq!(
            status(&evidence(&[(column, "wrong")]), MATCH),
            RuleStatus::Failed,
            "{column}"
        );
    }
}
#[test]
fn explicit_absent_resource_and_subaccount_require_null_identifiers() {
    let mut input = evidence(&[]);
    input.charges[0].resource = EntityRelation::NotRelated;
    input.charges[0].resource_properties = None;
    input.charges[0].subaccount = EntityRelation::NotRelated;
    input.charges[0].subaccount_name = SourceName::Unassigned;
    assert_eq!(status(&input, "CAU-ResourceId-C-004-C"), RuleStatus::Failed);
    assert_eq!(
        status(&input, "CAU-SubAccountId-C-004-C"),
        RuleStatus::Failed
    );
    let mut absent = evidence(&[
        ("ResourceId", ""),
        ("ResourceName", ""),
        ("SubAccountId", ""),
        ("SubAccountName", ""),
    ]);
    absent.charges[0].resource = EntityRelation::NotRelated;
    absent.charges[0].resource_properties = None;
    absent.charges[0].subaccount = EntityRelation::NotRelated;
    absent.charges[0].subaccount_name = SourceName::Unassigned;
    assert_eq!(
        status(&absent, "CAU-ResourceId-C-004-C"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&absent, "CAU-SubAccountId-C-004-C"),
        RuleStatus::Passed
    );
    assert_eq!(status(&absent, RESOURCE_UNIQUE), RuleStatus::NotApplicable);
}
#[test]
fn related_entities_and_named_resources_require_nonnull_fields() {
    for (column, rule) in [
        ("ResourceId", "CAU-ResourceId-C-005-C"),
        ("SubAccountId", "CAU-SubAccountId-C-005-C"),
        ("ResourceName", "CAU-ResourceName-C-005-C"),
        ("RegionId", "CAU-RegionId-C-004-C"),
        ("BillingAccountName", "CAU-BillingAccountName-C-003-C"),
    ] {
        assert_eq!(status(&evidence(&[(column, "")]), rule), RuleStatus::Failed);
    }
}
#[test]
fn resource_name_absence_and_provisioning_rules_use_actual_source_facts() {
    let mut input = evidence(&[]);
    input.charges[0].resource_properties.as_mut().unwrap().name = SourceName::Unassigned;
    assert_eq!(
        status(&input, "CAU-ResourceName-C-004-C"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(
            &evidence(&[("ResourceName", "resource")]),
            "CAU-ResourceName-C-006-C"
        ),
        RuleStatus::Failed
    );
    let mut interactive = evidence(&[("ResourceName", "resource")]);
    let facts = interactive.charges[0].resource_properties.as_mut().unwrap();
    facts.name = assigned("resource");
    facts.provisioned_interactively = Some(true);
    facts.only_system_generated_id = Some(false);
    assert_eq!(
        status(&interactive, "CAU-ResourceName-C-006-C"),
        RuleStatus::NotApplicable
    );
}
#[test]
fn selected_and_exposed_hosts_must_match_the_actual_underlying_provider() {
    let input = evidence(&[("HostProviderName", "Provider")]);
    assert_eq!(
        status(&input, "CAU-HostProviderName-C-008-C"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(&input, "CAU-HostProviderName-C-009-C"),
        RuleStatus::Failed
    );
    let mut fallback = evidence(&[("HostProviderName", "Provider")]);
    fallback.charges[0].hosting.customer_selected = Some(false);
    fallback.charges[0].hosting.provider_exposed = Some(false);
    assert_eq!(
        status(&fallback, "CAU-HostProviderName-C-010-M"),
        RuleStatus::Passed
    );
}
#[test]
fn host_nullability_does_not_infer_infrastructure_from_charge_category() {
    let mut input = evidence(&[("HostProviderName", ""), ("ChargeCategory", "Tax")]);
    assert_eq!(
        status(&input, "CAU-HostProviderName-C-006-M"),
        RuleStatus::Failed
    );
    input.charges[0].hosting.infrastructure = Infrastructure::ProviderUndetermined;
    input.charges[0].hosting.customer_selected = Some(false);
    input.charges[0].hosting.provider_exposed = Some(false);
    assert_eq!(
        status(&input, "CAU-HostProviderName-C-006-M"),
        RuleStatus::NotApplicable
    );
    input.charges[0].hosting.infrastructure = Infrastructure::None;
    assert_eq!(
        status(&input, "CAU-HostProviderName-C-006-M"),
        RuleStatus::NotApplicable
    );
    input.charges[0].hosting.infrastructure = Infrastructure::Unknown;
    assert_eq!(
        status(&input, "CAU-HostProviderName-C-006-M"),
        RuleStatus::Unknown
    );
}
#[test]
fn unknown_relationships_and_selection_are_not_guessed_from_output_values() {
    let mut input = evidence(&[]);
    input.charges[0].resource = EntityRelation::Unknown;
    input.charges[0].resource_properties = None;
    input.charges[0].subaccount = EntityRelation::Unknown;
    input.charges[0].region = RegionRelation::Unknown;
    input.charges[0].hosting.customer_selected = None;
    input.charges[0].hosting.provider_exposed = None;
    let report = evaluate(&input);
    for id in [
        "CAU-ResourceId-C-004-C",
        "CAU-ResourceId-C-005-C",
        "CAU-SubAccountId-C-005-C",
        "CAU-RegionId-C-004-C",
        "CAU-HostProviderName-C-008-C",
        "CAU-HostProviderName-C-010-M",
    ] {
        assert_eq!(
            outcome(&report.outcomes, id).status,
            RuleStatus::Unknown,
            "{id}"
        );
    }
}
#[test]
fn nonregional_service_does_not_require_null_region_values() {
    let mut input = evidence(&[]);
    input.charges[0].region = RegionRelation::NonRegional;
    assert_eq!(
        status(&input, "CAU-RegionId-C-004-C"),
        RuleStatus::NotApplicable
    );
    assert_ne!(status(&input, MATCH), RuleStatus::Failed);
}
#[test]
fn source_namespace_kind_capability_and_hash_contradictions_are_invalid_evidence() {
    for mode in 0..4 {
        let mut input = evidence(&[]);
        match mode {
            0 => input.charges[0].location.artifact.sha256 = "b".repeat(64),
            1 => input.charges[0].billing_account.namespace = provider(),
            2 => input.namespaces[1].provisioned_resources = Some(false),
            _ => {
                input.charges[0].hosting.infrastructure =
                    Infrastructure::Identified { provider: issuer() }
            }
        }
        assert_eq!(status(&input, SHAPE), RuleStatus::Failed, "{mode}");
        assert_eq!(status(&input, RESOURCE_UNIQUE), RuleStatus::Unknown);
    }
}
#[test]
fn missing_source_rows_are_unknown_and_wire_rules_cannot_be_attested() {
    let mut input = evidence(&[]);
    input.charges.clear();
    assert_eq!(status(&input, RESOURCE_UNIQUE), RuleStatus::Unknown);
    assert!(serde_json::from_str::<NamespaceInventory>(r#"{"namespace":{"kind":"service_provider","source_id":"source"},"kind":"resource","coverage":{"coverage":"partial"},"passed":true}"#).is_err());
}

#[test]
fn repeated_long_source_identities_are_bounded_before_alias_index_expansion() {
    let mut input = evidence(&[]);
    input.entities[1].key.source_id = "r".repeat(20_000);
    input.entities[1]
        .exported_ids
        .extend((0..1000).map(|index| format!("alias-{index}")));
    input.charges[0].resource = EntityRelation::Related {
        entity: input.entities[1].key.clone(),
    };
    assert_eq!(status(&input, SHAPE), RuleStatus::Unknown);
    assert_eq!(status(&input, RESOURCE_UNIQUE), RuleStatus::Unknown);
}

#[test]
fn native_empty_identifiers_are_not_upgraded_from_should_to_must_failures() {
    let mut input = evidence(&[]);
    let table = input.artifacts[0].table();
    let mut values: serde_json::Map<String, serde_json::Value> = table
        .headers
        .iter()
        .cloned()
        .zip(table.rows[0].iter().cloned().map(serde_json::Value::String))
        .collect();
    for column in [
        "InvoiceIssuerName",
        "ServiceProviderName",
        "ServiceName",
        "BillingAccountId",
        "ResourceId",
    ] {
        let _ = values.insert(column.to_owned(), serde_json::Value::String(String::new()));
    }
    let raw = serde_json::to_vec(&values).unwrap();
    let artifact = super::fixtures::artifact("entities.jsonl", ArtifactEncoding::JsonLines, &raw);
    input.charges[0].location.artifact = artifact.identity().clone();
    input.artifacts = vec![artifact];
    input.namespaces[0].exported_name.clear();
    input.namespaces[1].exported_name.clear();
    input.charges[0].service_name.clear();
    input.entities[0].exported_ids[0].clear();
    input.entities[1].exported_ids[0].clear();
    assert_eq!(status(&input, SHAPE), RuleStatus::Passed);
    assert_eq!(status(&input, MATCH), RuleStatus::Passed);
    assert_eq!(status(&input, BILLING_UNIQUE), RuleStatus::Passed);
    assert_eq!(status(&input, RESOURCE_UNIQUE), RuleStatus::Passed);
}

#[test]
fn actual_rows_reusing_an_id_for_two_true_entities_fail_uniqueness() {
    let mut input = evidence(&[]);
    let artifact = super::fixtures::with_second_row(&input.artifacts[0], &[]);
    input.charges[0].location.artifact = artifact.identity().clone();
    let mut other = input.entities[1].clone();
    other.key.source_id = "another-source-resource".to_owned();
    other.exported_ids = vec!["another-exported-id".to_owned()];
    let mut fact = input.charges[0].clone();
    fact.location.row = 2;
    fact.resource = EntityRelation::Related {
        entity: other.key.clone(),
    };
    input.charges.push(fact);
    input.entities.push(other);
    input.artifacts = vec![artifact];
    input.inventories.clear();
    assert_eq!(status(&input, SHAPE), RuleStatus::Passed);
    assert_eq!(status(&input, RESOURCE_UNIQUE), RuleStatus::Failed);
    assert_eq!(status(&input, MATCH), RuleStatus::Failed);
}

#[test]
fn permitted_null_host_cases_do_not_turn_incomplete_selection_knowledge_into_failure() {
    for infrastructure in [Infrastructure::None, Infrastructure::ProviderUndetermined] {
        let mut input = evidence(&[("HostProviderName", "")]);
        input.charges[0].hosting.infrastructure = infrastructure.clone();
        assert_eq!(status(&input, SHAPE), RuleStatus::Passed);
        assert_eq!(
            status(&input, "CAU-HostProviderName-C-006-M"),
            RuleStatus::NotApplicable
        );
        assert_eq!(
            status(&input, "CAU-HostProviderName-C-008-C"),
            RuleStatus::NotApplicable
        );
        let mut populated = evidence(&[]);
        populated.charges[0].hosting.infrastructure = infrastructure;
        assert_eq!(
            status(&populated, "CAU-HostProviderName-C-008-C"),
            RuleStatus::Unknown
        );
        assert_eq!(
            status(&populated, "CAU-HostProviderName-C-009-C"),
            RuleStatus::Unknown
        );
    }
}

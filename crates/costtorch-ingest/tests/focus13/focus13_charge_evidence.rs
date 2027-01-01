//! Charge source facts establish narrow conditional semantics without inferred capabilities.

use super::fixtures::{april_period as period, csv_row, outcome, source_document as doc};
use costtorch_ingest::focus13::RuleStatus::{self, Failed, NotApplicable, Passed, Unknown};
use costtorch_ingest::focus13::catalog_evidence::HalfOpenPeriod;
use costtorch_ingest::focus13::charge_evidence::*;
use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, InvoiceKey, RowLocation};

const SHAPE: &str = "COSTTORCH-ChargeEvidenceShape";
const CONTEXT: &str = "COSTTORCH-ChargeEvidenceContext";
fn identity(id: &str) -> ChargeIdentity {
    ChargeIdentity {
        provider: "Provider".to_owned(),
        invoice_issuer: "Issuer".to_owned(),
        billing_account_id: "Account".to_owned(),
        event_id: id.to_owned(),
    }
}
fn basis() -> PricingBasis {
    PricingBasis {
        id: "agreed rate".to_owned(),
        provider: "Provider".to_owned(),
        billing_account_id: "Account".to_owned(),
        validity: period(),
        pricing_currency: "USD".to_owned(),
        document: doc(),
    }
}
fn fixture(changes: &[(&str, &str)]) -> ChargeEvidence {
    let artifact = csv_row(
        "usage.csv",
        &[
            ("ServiceProviderName", "Provider"),
            ("InvoiceIssuerName", "Issuer"),
            ("BillingAccountId", "Account"),
            ("BillingCurrency", "USD"),
            ("PricingCurrency", "USD"),
            ("ChargeCategory", "Usage"),
            ("x_SourceChargeId", "event"),
            ("BillingPeriodStart", "2026-04-01T00:00:00Z"),
            ("BillingPeriodEnd", "2026-05-01T00:00:00Z"),
            ("ChargePeriodStart", "2026-04-01T00:00:00Z"),
            ("ChargePeriodEnd", "2026-05-01T00:00:00Z"),
            ("AllocatedMethodId", ""),
            ("AllocatedMethodDetails", ""),
            ("AllocatedResourceId", ""),
            ("AllocatedTags", ""),
            ("AvailabilityZone", ""),
            ("CapacityReservationId", ""),
            ("ChargeClass", ""),
            ("CommitmentDiscountId", ""),
            ("PricingCategory", "Standard"),
            ("PricingCurrencyEffectiveCost", "10"),
        ],
        changes,
    );
    let fact = ChargeFact {
        location: RowLocation {
            artifact: artifact.identity().clone(),
            row: 1,
        },
        source: identity("event"),
        source_id_column: Some("x_SourceChargeId".to_owned()),
        document: doc(),
        kind: ChargeKind::Usage,
        billing_period: period(),
        charge_period: period(),
        billing_currency: "USD".to_owned(),
        pricing_currency: Some("USD".to_owned()),
        allocation: SplitAllocation::NotSplit {},
        availability_zone: ChargeRelation::None {},
        capacity_reservation: ChargeRelation::None {},
        commitment: CommitmentUse::None {},
        correction: Correction::None {},
        purchase: PurchaseIntent::NotPurchase {},
        pricing: PricingMechanism::PredeterminedAgreement { basis: basis() },
    };
    ChargeEvidence {
        scope: super::fixtures::scope("account"),
        artifacts: vec![artifact],
        charges: vec![fact],
    }
}
#[track_caller]
fn status(report: &ChargeEvidenceReport, id: &str) -> RuleStatus {
    outcome(report.outcomes(), id).status
}

#[track_caller]
fn assert_charge(evidence: &ChargeEvidence, id: &str, expected: RuleStatus) {
    let report = evaluate(evidence);
    assert_eq!(status(&report, id), expected, "{id}: {report:?}");
}

#[test]
fn ordinary_usage_establishes_explicit_absence_without_inventing_other_obligations() {
    let report = evaluate(&fixture(&[]));
    assert_eq!(status(&report, SHAPE), Passed);
    assert_eq!(status(&report, CONTEXT), Passed);
    for id in [
        "CAU-AllocatedMethodDetails-C-005-C",
        "CAU-AllocatedMethodId-C-004-C",
        "CAU-AllocatedResourceId-C-004-C",
        "CAU-AllocatedTags-C-003-C",
        "CAU-AvailabilityZone-C-003-C",
        "CAU-CapacityReservationId-C-004-C",
        "CAU-ChargeClass-C-003-C",
        "CAU-CommitmentDiscountId-C-004-C",
        "CAU-PricingCategory-C-008-C",
    ] {
        assert_eq!(status(&report, id), Passed, "{id}");
    }
    for id in [
        "CAU-AllocatedMethodId-C-005-C",
        "CAU-AllocatedResourceId-C-005-C",
        "CAU-AllocatedResourceId-C-006-C",
        "CAU-ChargeClass-C-004-C",
        "CAU-CommitmentDiscountId-C-005-C",
        "CAU-PricingCategory-C-009-C",
        "CAU-PricingCategory-C-010-C",
        "CAU-PricingCategory-C-011-C",
        "CAU-PricingCurrencyEffectiveCost-C-005-M",
    ] {
        assert_eq!(status(&report, id), NotApplicable, "{id}");
    }
}

#[test]
fn split_allocation_distinguishes_allocated_target_and_unallocated_remainder() {
    let mut allocated = fixture(&[
        ("AllocatedMethodId", "method"),
        ("AllocatedResourceId", "target"),
    ]);
    allocated.charges[0].allocation = SplitAllocation::Allocated {
        origin: identity("origin"),
        method_id: "method".to_owned(),
        target_id: "target".to_owned(),
    };
    assert_charge(&allocated, "CAU-AllocatedMethodId-C-005-C", Passed);
    assert_charge(&allocated, "CAU-AllocatedResourceId-C-006-C", Passed);
    assert_charge(&allocated, "CAU-AllocatedResourceId-C-005-C", NotApplicable);
    allocated.charges[0].allocation = SplitAllocation::Unallocated {
        origin: identity("origin"),
        method_id: "method".to_owned(),
    };
    assert_charge(&allocated, "CAU-AllocatedResourceId-C-005-C", Failed);
    let mut remainder = fixture(&[("AllocatedMethodId", "method")]);
    remainder.charges[0].allocation = allocated.charges[0].allocation.clone();
    assert_charge(&remainder, "CAU-AllocatedResourceId-C-005-C", Passed);
    assert_charge(&remainder, "CAU-AllocatedMethodId-C-005-C", Passed);
    assert_charge(
        &fixture(&[("AllocatedTags", "{}")]),
        "CAU-AllocatedTags-C-003-C",
        Failed,
    );
}

#[test]
fn absent_missing_and_existing_relationships_are_distinct() {
    for (column, value, suffix) in [
        ("CapacityReservationId", "reservation", "004-C"),
        ("AvailabilityZone", "zone", "003-C"),
        ("CommitmentDiscountId", "discount", "004-C"),
    ] {
        let id = format!("CAU-{column}-C-{suffix}");
        assert_charge(&fixture(&[(column, value)]), &id, Failed);
    }
    let mut evidence = fixture(&[]);
    evidence.charges[0].commitment = CommitmentUse::AppliedDiscount {
        discount_id: "discount".to_owned(),
    };
    assert_charge(&evidence, "CAU-CommitmentDiscountId-C-005-C", Failed);
    evidence.charges[0].allocation = SplitAllocation::Unknown {};
    evidence.charges[0].commitment = CommitmentUse::Unknown {};
    evidence.charges[0].capacity_reservation = ChargeRelation::Unknown {};
    let report = evaluate(&evidence);
    for id in [
        "CAU-AllocatedMethodId-C-004-C",
        "CAU-CommitmentDiscountId-C-004-C",
        "CAU-CapacityReservationId-C-004-C",
    ] {
        assert_eq!(status(&report, id), Unknown, "{id}");
    }
}

fn correction(invoice: OriginalInvoice) -> Correction {
    Correction::Adjustment {
        target: identity("original"),
        billing_period: HalfOpenPeriod {
            start: "2026-03-01T00:00:00Z".to_owned(),
            end: "2026-04-01T00:00:00Z".to_owned(),
        },
        invoice: Box::new(invoice),
        occurred_at: Some("2026-04-03T00:00:00Z".to_owned()),
    }
}
fn issued() -> OriginalInvoice {
    OriginalInvoice::Issued {
        key: InvoiceKey {
            issuer: "Issuer".to_owned(),
            billing_account_id: "Account".to_owned(),
            invoice_id: "original invoice".to_owned(),
            billing_currency: "USD".to_owned(),
        },
        document: doc(),
        issued_at: Some("2026-04-01T00:00:00Z".to_owned()),
    }
}
#[test]
fn corrections_require_original_invoicing_and_distinguish_current_period() {
    let mut evidence = fixture(&[]);
    evidence.charges[0].correction = correction(issued());
    assert_charge(&evidence, "CAU-ChargeClass-C-004-C", Failed);
    let mut corrected = fixture(&[("ChargeClass", "Correction")]);
    corrected.charges[0].correction = correction(issued());
    assert_charge(&corrected, "CAU-ChargeClass-C-004-C", Passed);
    corrected.charges[0].correction = Correction::Adjustment {
        target: identity("original"),
        billing_period: period(),
        invoice: Box::new(OriginalInvoice::Unknown {}),
        occurred_at: None,
    };
    assert_charge(&corrected, "CAU-ChargeClass-C-003-C", Failed);
    evidence.charges[0].correction = correction(OriginalInvoice::Unknown {});
    assert_charge(&evidence, "CAU-ChargeClass-C-004-C", Unknown);
    evidence.charges[0].correction = correction(OriginalInvoice::NotInvoiced {});
    assert_charge(&evidence, "CAU-ChargeClass-C-004-C", NotApplicable);
}

#[test]
fn prior_invoice_requires_exact_source_order_before_the_correction() {
    for (issued_at, occurred_at, expected) in [
        (None, Some("2026-04-03T00:00:00Z"), Unknown),
        (Some("2026-04-01T00:00:00Z"), None, Unknown),
        (
            Some("2026-04-04T00:00:00Z"),
            Some("2026-04-03T00:00:00Z"),
            NotApplicable,
        ),
        (
            Some("2026-04-03T00:00:00.0Z"),
            Some("2026-04-03T00:00:00Z"),
            Unknown,
        ),
        (
            Some("2026-04-03T00:00:00.000000000001Z"),
            Some("2026-04-03T00:00:00.000000000002Z"),
            Passed,
        ),
    ] {
        let mut evidence = fixture(&[("ChargeClass", "Correction")]);
        let mut source = issued();
        if let OriginalInvoice::Issued {
            issued_at: value, ..
        } = &mut source
        {
            *value = issued_at.map(str::to_owned);
        }
        evidence.charges[0].correction = correction(source);
        if let Correction::Adjustment {
            occurred_at: value, ..
        } = &mut evidence.charges[0].correction
        {
            *value = occurred_at.map(str::to_owned);
        }
        assert_charge(&evidence, "CAU-ChargeClass-C-004-C", expected);
    }
}

#[test]
fn conflicting_or_misbound_pricing_facts_are_reported_without_normative_failure() {
    let mut unrelated = basis();
    unrelated.billing_account_id = "unrelated account".to_owned();
    for (pricing, expected) in [
        (
            PricingMechanism::ProviderVariableWithoutNotice { basis: basis() },
            Unknown,
        ),
        (
            PricingMechanism::PredeterminedAgreement { basis: unrelated },
            Failed,
        ),
    ] {
        let mut evidence = fixture(&[("PricingCategory", "Committed")]);
        evidence.charges[0].commitment = CommitmentUse::AppliedDiscount {
            discount_id: "discount".to_owned(),
        };
        evidence.charges[0].pricing = pricing;
        assert_charge(&evidence, "CAU-PricingCategory-C-009-C", Unknown);
        assert!(
            evaluate(&evidence)
                .outcomes()
                .iter()
                .any(
                    |outcome| outcome.result.rule_id == "COSTTORCH-ChargePricingMechanism"
                        && outcome.result.status == expected
                )
        );
    }
}

#[test]
fn pricing_models_use_source_mechanism_and_commitment_purpose() {
    let mut purchase = fixture(&[
        ("ChargeCategory", "Purchase"),
        ("CommitmentDiscountId", "discount"),
    ]);
    purchase.charges[0].kind = ChargeKind::Purchase;
    purchase.charges[0].purchase = PurchaseIntent::CurrentUse {};
    purchase.charges[0].commitment = CommitmentUse::Purchase {
        discount_id: "discount".to_owned(),
    };
    assert_charge(&purchase, "CAU-PricingCategory-C-008-C", Passed);
    assert_charge(&purchase, "CAU-PricingCategory-C-009-C", NotApplicable);
    let mut applied = fixture(&[
        ("PricingCategory", "Committed"),
        ("CommitmentDiscountId", "discount"),
    ]);
    applied.charges[0].commitment = CommitmentUse::AppliedDiscount {
        discount_id: "discount".to_owned(),
    };
    assert_charge(&applied, "CAU-PricingCategory-C-009-C", Passed);
    assert_charge(&applied, "CAU-PricingCategory-C-008-C", NotApplicable);
    let mut dynamic = fixture(&[("PricingCategory", "Dynamic")]);
    dynamic.charges[0].pricing = PricingMechanism::ProviderVariableWithoutNotice { basis: basis() };
    assert_charge(&dynamic, "CAU-PricingCategory-C-010-C", Passed);
    let mut other = fixture(&[("PricingCategory", "Other")]);
    other.charges[0].pricing = PricingMechanism::OtherNamedModel { basis: basis() };
    assert_charge(&other, "CAU-PricingCategory-C-011-C", Passed);
    applied.charges[0].pricing = PricingMechanism::ProviderVariableWithoutNotice { basis: basis() };
    assert_charge(&applied, "CAU-PricingCategory-C-009-C", Unknown);
    assert_charge(&applied, "CAU-PricingCategory-C-010-C", Unknown);
    let absent = fixture(&[("PricingCategory", "")]);
    assert_charge(&absent, "CAU-PricingCategory-C-008-C", NotApplicable);
}

#[test]
fn only_prepaid_or_prior_usage_purchases_require_exact_zero() {
    for (amount, expected) in [
        ("0", Passed),
        ("-0.000", Passed),
        ("0.000000000000000001", Failed),
        ("0E999999999999", Unknown),
    ] {
        let mut evidence = fixture(&[
            ("ChargeCategory", "Purchase"),
            ("PricingCurrencyEffectiveCost", amount),
        ]);
        evidence.charges[0].kind = ChargeKind::Purchase;
        evidence.charges[0].purchase = PurchaseIntent::Prepaid {
            covered_periods: vec![period()],
        };
        assert_charge(
            &evidence,
            "CAU-PricingCurrencyEffectiveCost-C-005-M",
            expected,
        );
        evidence.charges[0].purchase = PurchaseIntent::PreviousUsage {
            source_charges: vec![identity("previous usage")],
        };
        assert_charge(
            &evidence,
            "CAU-PricingCurrencyEffectiveCost-C-005-M",
            expected,
        );
        evidence.charges[0].purchase = PurchaseIntent::CurrentUse {};
        assert_charge(
            &evidence,
            "CAU-PricingCurrencyEffectiveCost-C-005-M",
            NotApplicable,
        );
    }
}

#[test]
fn identity_document_period_and_currency_substitutions_cannot_activate_rules() {
    for mode in 0..7 {
        let mut evidence = fixture(&[]);
        match mode {
            0 => evidence.charges[0].location.row = 2,
            1 => evidence.charges[0].location.artifact.sha256 = "b".repeat(64),
            2 => evidence.charges[0].source.event_id = "other".to_owned(),
            3 => evidence.charges[0].source.billing_account_id = "Other".to_owned(),
            4 => evidence.charges[0].billing_currency = "EUR".to_owned(),
            5 => {
                evidence.charges[0].charge_period.start =
                    "2026-04-01T00:00:00.000000000001Z".to_owned();
            }
            _ => evidence.charges[0].document.reference.clear(),
        }
        assert_charge(&evidence, "CAU-AllocatedMethodId-C-004-C", Unknown);
        let report = evaluate(&evidence);
        assert!(
            report.outcomes().iter().any(|outcome| outcome
                .result
                .rule_id
                .starts_with("COSTTORCH-")
                && outcome.result.status == Failed),
            "mode{mode}"
        );
    }
}

#[test]
fn source_wire_types_reject_generic_outcomes_and_unknown_nested_fields() {
    let evidence = fixture(&[]);
    let mut value = serde_json::to_value(&evidence.charges[0]).unwrap();
    value["passed"] = serde_json::json!(true);
    assert!(serde_json::from_value::<ChargeFact>(value).is_err());
}

#[test]
fn every_empty_enum_payload_rejects_unknown_source_attestations() {
    let fact = &fixture(&[]).charges[0];
    for (field, tag, kind) in [
        ("allocation", "allocation", "not_split"),
        ("availability_zone", "relationship", "none"),
        ("capacity_reservation", "relationship", "unknown"),
        ("commitment", "commitment", "none"),
        ("correction", "correction", "none"),
        ("purchase", "purchase", "not_purchase"),
        ("pricing", "mechanism", "unknown"),
    ] {
        let mut value = serde_json::to_value(fact).unwrap();
        value[field] = serde_json::json!({tag:kind,"passed":true});
        assert!(
            serde_json::from_value::<ChargeFact>(value).is_err(),
            "{field}"
        );
    }
}

#[test]
fn exact_currency_and_fractional_context_do_not_infer_exchange_rates() {
    let mut evidence = fixture(&[("PricingCurrency", "EUR")]);
    evidence.charges[0].pricing_currency = Some("EUR".to_owned());
    if let PricingMechanism::PredeterminedAgreement { basis } = &mut evidence.charges[0].pricing {
        basis.pricing_currency = "EUR".to_owned();
    }
    evidence.charges[0].charge_period.start = "2026-04-01T00:00:00,000000000000Z".to_owned();
    assert_charge(&evidence, "CAU-PricingCategory-C-008-C", Passed);
    evidence.charges[0].charge_period.start = "2026-04-01T00:00:00.000000000001Z".to_owned();
    assert_charge(&evidence, "CAU-PricingCategory-C-008-C", Unknown);
    assert_eq!(status(&evaluate(&evidence), CONTEXT), Failed);
}

#[test]
fn native_empty_string_is_not_a_source_absence_marker() {
    let mut evidence = fixture(&[]);
    let table = evidence.artifacts[0].table();
    let mut fields = serde_json::Map::new();
    for (header, value) in table.headers.iter().zip(&table.rows[0]) {
        let _ = fields.insert(
            header.clone(),
            if value.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(value.clone())
            },
        );
    }
    let _ = fields.insert("ChargeClass".to_owned(), serde_json::json!(""));
    let bytes = format!("{}\n", serde_json::Value::Object(fields));
    let artifact =
        super::fixtures::artifact("usage.jsonl", ArtifactEncoding::JsonLines, bytes.as_bytes());
    evidence.charges[0].location.artifact = artifact.identity().clone();
    evidence.artifacts = vec![artifact];
    assert_charge(&evidence, "CAU-ChargeClass-C-003-C", Failed);
}

#[test]
fn output_resource_budget_precedes_row_copying_and_binding_expansion() {
    let mut evidence = fixture(&[]);
    evidence.artifacts = vec![evidence.artifacts[0].clone(); 17_000];
    let report = evaluate(&evidence);
    assert_eq!(status(&report, SHAPE), Unknown);
    assert!(report.rows().is_empty());
    assert_eq!(status(&report, "CAU-ChargeClass-C-003-C"), Unknown);
}

#[test]
fn empty_artifacts_and_repeated_header_bytes_still_consume_the_shape_budget() {
    for (header, copies) in [
        ("x_EventId".to_owned(), 100_001),
        ("x_".to_owned() + &"x".repeat(2_000_000), 34),
    ] {
        let raw = format!("{header}\n");
        let artifact =
            super::fixtures::artifact("empty.csv", ArtifactEncoding::Csv, raw.as_bytes());
        let mut evidence = fixture(&[]);
        evidence.artifacts = vec![artifact; copies];
        evidence.charges.clear();
        let report = evaluate(&evidence);
        assert!(report.rows().is_empty());
        assert_eq!(report.outcomes()[0].result.status, Unknown);
    }
}

#[test]
fn wrong_original_invoice_namespace_cannot_prove_a_prior_invoice() {
    let mut evidence = fixture(&[]);
    let mut invoice = issued();
    if let OriginalInvoice::Issued { key, .. } = &mut invoice {
        key.issuer = "Unrelated Issuer".to_owned();
    }
    evidence.charges[0].correction = correction(invoice);
    assert_eq!(status(&evaluate(&evidence), SHAPE), Failed);
    assert_charge(&evidence, "CAU-ChargeClass-C-004-C", Unknown);
}

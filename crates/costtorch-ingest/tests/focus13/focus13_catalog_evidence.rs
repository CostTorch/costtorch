//! Catalog evidence must compare actual source relationships, units and rates.

use super::fixtures::{amount, april_period as period, csv_row, outcome};
use std::collections::BTreeMap;

use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::catalog_evidence::*;
use costtorch_ingest::focus13::invoice_evidence::{Coverage, EvidenceArtifact, EvidenceDocument};

const SHAPE: &str = "COSTTORCH-CatalogEvidenceShape";
const UNIT: &str = "CAU-PricingUnit-C-008-M";
const LOOKUP: &str = "CAU-SkuPriceId-C-013-M";
const LIST: &str = "CAU-SkuPriceId-C-014-C";
const CONTRACTED: &str = "CAU-SkuPriceId-C-015-C";
const PROPERTIES: &str = "CAU-SkuPriceDetails-C-008-M";
const PROPERTY_BASIS: &str = "CAU-SkuPriceDetails-C-018-C";
const STANDARD_PROPERTY_UNIT: &str = "CAU-SkuPriceDetails-C-022-C";

pub const CATALOG_RULES: &[&str] = &[
    UNIT,
    LOOKUP,
    LIST,
    CONTRACTED,
    PROPERTIES,
    PROPERTY_BASIS,
    STANDARD_PROPERTY_UNIT,
    "CAU-SkuId-C-011-C",
    "CAU-SkuPriceId-C-012-C",
    "CAU-SkuPriceDetails-C-007-M",
    "CAU-ListUnitPrice-C-009-M",
    "CAU-ContractedUnitPrice-C-010-M",
    "CAU-PricingCurrencyListUnitPrice-C-009-M",
    "CAU-PricingCurrencyContractedUnitPrice-C-009-C",
];

fn document() -> EvidenceDocument {
    EvidenceDocument {
        reference: "source/catalog".to_owned(),
        sha256: "a".repeat(64),
    }
}
fn complete() -> Coverage {
    Coverage::Complete { basis: document() }
}
fn key() -> PriceKey {
    PriceKey {
        provider: "Provider".to_owned(),
        sku_price_id: "stable-price".to_owned(),
    }
}
fn artifact(changes: &[(&str, &str)]) -> EvidenceArtifact {
    csv_row(
        "source.csv",
        &[
            ("BillingAccountId", "account"),
            ("ServiceProviderName", "Provider"),
            ("ServiceName", "Compute"),
            ("ResourceId", "resource"),
            ("ChargeCategory", "Usage"),
            ("SkuId", "sku"),
            ("SkuPriceId", "stable-price"),
            ("PricingUnit", "Hours"),
            ("BillingCurrency", "USD"),
            ("PricingCurrency", "USD"),
            ("ListUnitPrice", "1.25"),
            ("ContractedUnitPrice", "1.25"),
            ("PricingCurrencyListUnitPrice", "1.25"),
            ("PricingCurrencyContractedUnitPrice", "1.25"),
            ("ChargePeriodStart", "2026-04-01T00:00:00Z"),
            ("ChargePeriodEnd", "2026-04-01T01:00:00Z"),
            (
                "SkuPriceDetails",
                r#"{"CoreCount":2,"MemorySize":4,"OperatingSystem":"Linux"}"#,
            ),
        ],
        changes,
    )
}
pub fn evidence(overrides: &[(&str, &str)]) -> CatalogEvidence {
    let artifact = artifact(overrides);
    let charges = vec![ChargePricingFact {
        artifact: artifact.identity().clone(),
        row: 1,
        price: key(),
        billing_account_id: "account".to_owned(),
        contract_id: None,
        resource_id: Some("resource".to_owned()),
        service_name: "Compute".to_owned(),
        period: HalfOpenPeriod {
            start: "2026-04-01T00:00:00Z".to_owned(),
            end: "2026-04-01T01:00:00Z".to_owned(),
        },
        billing_currency: "USD".to_owned(),
        pricing_currency: "USD".to_owned(),
        list_rate_revision: Some("april".to_owned()),
        contracted_rate: Some(ContractedRateSelection::NoNegotiatedDiscountUsesList {
            revision_id: "april".to_owned(),
        }),
    }];
    let units = [
        ("Hours", MeasurementDimension::Time, "3600"),
        ("Hrs", MeasurementDimension::Time, "3600"),
        ("Seconds", MeasurementDimension::Time, "1"),
        ("Cores", MeasurementDimension::Cores, "1"),
        ("GiB", MeasurementDimension::Bytes, "1073741824"),
        ("MiB", MeasurementDimension::Bytes, "1048576"),
    ]
    .into_iter()
    .map(|(label, dimension, scale)| UnitDefinition {
        provider: "Provider".to_owned(),
        label: label.to_owned(),
        dimension,
        scale_to_base: amount(scale),
        document: document(),
    })
    .collect();
    CatalogEvidence {
        artifacts: vec![artifact],
        charges,
        units,
        prices: vec![SourceSkuPrice {
            key: key(),
            sku_id: "sku".to_owned(),
            service_name: "Compute".to_owned(),
            pricing_unit: "Hours".to_owned(),
            properties: BTreeMap::from([
                (
                    "CoreCount".to_owned(),
                    SourceProperty::Numeric {
                        value: amount("2"),
                        source_unit: "Cores".to_owned(),
                        per_pricing_quantity: amount("1"),
                        custom_output_unit: None,
                    },
                ),
                (
                    "MemorySize".to_owned(),
                    SourceProperty::Numeric {
                        value: amount("4096"),
                        source_unit: "MiB".to_owned(),
                        per_pricing_quantity: amount("1"),
                        custom_output_unit: None,
                    },
                ),
                (
                    "OperatingSystem".to_owned(),
                    SourceProperty::Text {
                        value: "Linux".to_owned(),
                    },
                ),
            ]),
            property_coverage: complete(),
            document: document(),
        }],
        rates: vec![SourceRateRevision {
            price: key(),
            revision_id: "april".to_owned(),
            validity: period(),
            applicability: RateApplicability::PublicList,
            quotes: vec![MoneyPerUnit {
                amount: amount("1.25"),
                currency: "USD".to_owned(),
                unit: "Hours".to_owned(),
            }],
            document: document(),
        }],
        policies: vec![PricingPolicy {
            provider: "Provider".to_owned(),
            publishes_discount_exclusive_unit_prices: Some(true),
            negotiated_pricing: Some(true),
            document: document(),
        }],
    }
}
#[track_caller]
fn status(evidence: &CatalogEvidence, id: &str) -> RuleStatus {
    outcome(&evaluate(evidence).outcomes, id).status
}

#[test]
fn exact_catalog_rates_units_and_property_basis_are_checked() {
    let input = evidence(&[]);
    let report = evaluate(&input);
    assert_eq!(outcome(&report.outcomes, SHAPE).status, RuleStatus::Passed);
    for &id in CATALOG_RULES {
        assert_eq!(
            outcome(&report.outcomes, id).status,
            RuleStatus::Passed,
            "{id}"
        );
    }
    for id in [
        "CAU-SkuPriceId-C-009-M",
        "CAU-SkuPriceId-C-010-M",
        "CAU-SkuId-C-008-M",
    ] {
        assert_eq!(
            outcome(&report.outcomes, id).status,
            RuleStatus::Unknown,
            "{id}"
        );
    }
}

#[test]
fn unit_aliases_require_equal_dimensions_and_scales() {
    for (unit, expected) in [
        ("Hrs", RuleStatus::Passed),
        ("Seconds", RuleStatus::Failed),
        ("Unspecified", RuleStatus::Unknown),
    ] {
        assert_eq!(
            status(&evidence(&[("PricingUnit", unit)]), UNIT),
            expected,
            "{unit}"
        );
    }
    let mut input = evidence(&[]);
    input.units[0].dimension = MeasurementDimension::Requests;
    assert_eq!(
        status(&input, UNIT),
        RuleStatus::Passed,
        "Same declared unit is reflexively equal; independent source authenticity is not claimed"
    );
}

#[test]
fn changing_rates_do_not_change_the_stable_price_identity() {
    let mut input = evidence(&[]);
    let mut next = input.rates[0].clone();
    next.revision_id = "may".to_owned();
    next.validity = HalfOpenPeriod {
        start: "2026-05-01T00:00:00Z".to_owned(),
        end: "2026-06-01T00:00:00Z".to_owned(),
    };
    next.quotes[0].amount = amount("2.00");
    input.rates.push(next);
    assert_eq!(status(&input, SHAPE), RuleStatus::Passed);
    assert_eq!(status(&input, LIST), RuleStatus::Passed);
    input.charges[0].list_rate_revision = Some("may".to_owned());
    assert_eq!(
        status(&input, SHAPE),
        RuleStatus::Failed,
        "The chosen revision contradicts the source event interval"
    );
    assert_eq!(status(&input, LIST), RuleStatus::Unknown);
}

#[test]
fn rate_and_currency_mutations_do_not_pass_source_lookup() {
    for (column, id) in [
        ("ListUnitPrice", LIST),
        ("ContractedUnitPrice", CONTRACTED),
        (
            "PricingCurrencyListUnitPrice",
            "COSTTORCH-CatalogRateValues",
        ),
        (
            "PricingCurrencyContractedUnitPrice",
            "COSTTORCH-CatalogRateValues",
        ),
    ] {
        assert_eq!(
            status(&evidence(&[(column, "1.250000000000000001")]), id),
            RuleStatus::Failed,
            "{column}"
        );
    }
    assert_eq!(
        status(
            &evidence(&[("BillingCurrency", "EUR")]),
            "CAU-ListUnitPrice-C-009-M"
        ),
        RuleStatus::Failed
    );
    let mut input = evidence(&[("BillingCurrency", "EUR")]);
    input.charges[0].billing_currency = "EUR".to_owned();
    assert_eq!(
        status(&input, LIST),
        RuleStatus::Unknown,
        "Missing EUR source quote is not an implied FX rate"
    );
}

#[test]
fn property_measurement_units_and_per_pricing_quantity_are_exact() {
    let wrong = r#"{"CoreCount":2,"MemorySize":4096,"OperatingSystem":"Linux"}"#;
    assert_eq!(
        status(
            &evidence(&[("SkuPriceDetails", wrong)]),
            STANDARD_PROPERTY_UNIT
        ),
        RuleStatus::Failed
    );
    let mut input = evidence(&[]);
    if let SourceProperty::Numeric {
        per_pricing_quantity,
        ..
    } = input.prices[0].properties.get_mut("MemorySize").unwrap()
    {
        *per_pricing_quantity = amount("2");
    }
    assert_eq!(status(&input, PROPERTY_BASIS), RuleStatus::Failed);
    let unknown = r#"{"x_Unknown":1}"#;
    let mut input = evidence(&[("SkuPriceDetails", unknown)]);
    assert_eq!(status(&input, PROPERTIES), RuleStatus::Failed);
    input.prices[0].property_coverage = Coverage::Partial;
    assert_eq!(status(&input, PROPERTIES), RuleStatus::Unknown);
}

#[test]
fn negotiated_agreements_require_matching_account_contract_and_explicit_selection() {
    let mut input = evidence(&[
        ("ContractedUnitPrice", "1"),
        ("PricingCurrencyContractedUnitPrice", "1"),
    ]);
    let mut negotiated = input.rates[0].clone();
    negotiated.revision_id = "agreement".to_owned();
    negotiated.applicability = RateApplicability::Negotiated {
        billing_account_id: "account".to_owned(),
        contract_id: Some("contract".to_owned()),
    };
    negotiated.quotes[0].amount = amount("1");
    input.rates.push(negotiated);
    input.charges[0].contract_id = Some("contract".to_owned());
    input.charges[0].contracted_rate = Some(ContractedRateSelection::Negotiated {
        revision_id: "agreement".to_owned(),
    });
    assert_eq!(status(&input, CONTRACTED), RuleStatus::Passed);
    input.charges[0].contract_id = Some("other".to_owned());
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
    input.charges[0].contracted_rate = None;
    assert_eq!(status(&input, CONTRACTED), RuleStatus::Unknown);
}

#[test]
fn missing_or_inconsistent_source_bindings_never_prove_catalog_semantics() {
    let mut input = evidence(&[]);
    input.charges.clear();
    assert_eq!(status(&input, LOOKUP), RuleStatus::Unknown);
    let mut input = evidence(&[]);
    input.charges[0].artifact.sha256 = "b".repeat(64);
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
    assert_eq!(status(&input, LOOKUP), RuleStatus::Unknown);
    assert_eq!(
        status(&evidence(&[("SkuId", "wrong-parent")]), "CAU-SkuId-C-011-C"),
        RuleStatus::Failed
    );
    assert_eq!(
        status(&evidence(&[("ServiceProviderName", "Other")]), LOOKUP),
        RuleStatus::Failed
    );
}

#[test]
fn valid_numbers_beyond_the_arithmetic_budget_remain_unresolved() {
    let mut input = evidence(&[("ListUnitPrice", "1E100000")]);
    input.rates[0].quotes[0].amount = amount("1E100000");
    assert_eq!(status(&input, SHAPE), RuleStatus::Unknown);
    assert_eq!(status(&input, LIST), RuleStatus::Unknown);
}

#[test]
fn an_incorrect_amount_alone_does_not_prove_an_incorrect_currency() {
    for (column, rule) in [
        ("ListUnitPrice", "CAU-ListUnitPrice-C-009-M"),
        ("ContractedUnitPrice", "CAU-ContractedUnitPrice-C-010-M"),
        (
            "PricingCurrencyListUnitPrice",
            "CAU-PricingCurrencyListUnitPrice-C-009-M",
        ),
        (
            "PricingCurrencyContractedUnitPrice",
            "CAU-PricingCurrencyContractedUnitPrice-C-009-C",
        ),
    ] {
        let input = evidence(&[(column, "12.5")]);
        assert_eq!(status(&input, rule), RuleStatus::Unknown);
        assert_eq!(
            status(&input, "COSTTORCH-CatalogRateValues"),
            RuleStatus::Failed
        );
    }
}

#[test]
fn sku_property_association_checks_values_and_pricing_unit_basis() {
    let wrong = r#"{"CoreCount":2,"MemorySize":4,"OperatingSystem":"Windows"}"#;
    assert_eq!(
        status(
            &evidence(&[("SkuPriceDetails", wrong)]),
            "CAU-SkuPriceDetails-C-007-M"
        ),
        RuleStatus::Failed
    );
    for rule in [PROPERTY_BASIS, STANDARD_PROPERTY_UNIT] {
        assert_eq!(
            status(&evidence(&[("PricingUnit", "Seconds")]), rule),
            RuleStatus::Failed
        );
    }
}

#[test]
fn rate_applicability_requires_the_exported_account_and_exact_charge_period() {
    for (column, value) in [
        ("BillingAccountId", "other-account"),
        ("ChargePeriodStart", "2026-04-01T00:00:00.0000000001Z"),
        ("ChargePeriodEnd", "2026-06-01T01:00:00Z"),
    ] {
        let input = evidence(&[(column, value)]);
        let report = evaluate(&input);
        for id in [
            LIST,
            LOOKUP,
            UNIT,
            PROPERTIES,
            PROPERTY_BASIS,
            CONTRACTED,
            "CAU-ListUnitPrice-C-009-M",
        ] {
            assert_eq!(
                outcome(&report.outcomes, id).status,
                RuleStatus::Unknown,
                "{column}: {id}"
            );
        }
        assert_eq!(
            outcome(&report.outcomes, "COSTTORCH-CatalogContext").status,
            RuleStatus::Failed
        );
    }
    let input = evidence(&[("ChargePeriodStart", "2026-04-01T00:00:00.0000000000Z")]);
    assert_eq!(status(&input, LIST), RuleStatus::Passed);
    for (column, value) in [
        ("BillingAccountId", ""),
        ("ChargePeriodStart", "not-a-timestamp"),
    ] {
        let input = evidence(&[(column, value)]);
        assert_eq!(status(&input, LIST), RuleStatus::Unknown);
        assert_eq!(
            status(&input, "COSTTORCH-CatalogContext"),
            RuleStatus::Unknown
        );
    }
}

#[test]
fn a_non_reversed_empty_charge_interval_is_not_a_conformance_violation() {
    let mut input = evidence(&[("ChargePeriodEnd", "2026-04-01T00:00:00Z")]);
    input.charges[0].period.end = input.charges[0].period.start.clone();
    assert_eq!(status(&input, SHAPE), RuleStatus::Passed);
    assert_eq!(status(&input, LIST), RuleStatus::Passed);
}

#[test]
fn explicit_service_only_evidence_does_not_ignore_a_resource_contradiction() {
    let mut input = evidence(&[]);
    input.charges[0].resource_id = None;
    assert_eq!(
        status(&input, "COSTTORCH-CatalogContext"),
        RuleStatus::Failed
    );
    assert_eq!(status(&input, LIST), RuleStatus::Unknown);
    let mut service_only = evidence(&[("ResourceId", "")]);
    service_only.charges[0].resource_id = None;
    assert_eq!(
        status(&service_only, "COSTTORCH-CatalogContext"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&service_only, "CAU-SkuId-C-011-C"),
        RuleStatus::Passed
    );
}

#[test]
fn source_rates_cannot_contradict_explicit_provider_capabilities() {
    let mut input = evidence(&[]);
    input.policies[0].publishes_discount_exclusive_unit_prices = Some(false);
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
    assert_eq!(status(&input, LIST), RuleStatus::Unknown);
    let mut input = evidence(&[]);
    let mut negotiated = input.rates[0].clone();
    negotiated.revision_id = "negotiated".to_owned();
    negotiated.applicability = RateApplicability::Negotiated {
        billing_account_id: "account".to_owned(),
        contract_id: None,
    };
    input.rates.push(negotiated);
    input.policies[0].negotiated_pricing = Some(false);
    assert_eq!(status(&input, SHAPE), RuleStatus::Failed);
    assert_eq!(status(&input, CONTRACTED), RuleStatus::Unknown);
    input.policies[0].negotiated_pricing = None;
    assert_eq!(status(&input, SHAPE), RuleStatus::Passed);
    assert_eq!(status(&input, CONTRACTED), RuleStatus::Unknown);
}
